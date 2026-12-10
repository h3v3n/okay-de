//! `org.freedesktop.Notifications` server (Desktop Notifications Specification 1.2).
//!
//! The D-Bus side runs on its own thread (zbus blocking API). Incoming `Notify` /
//! `CloseNotification` calls are forwarded to the compositor loop through a calloop channel and end
//! up in the existing toast + Notification Center UI (`overlays.rs`). The compositor reports back
//! `NotificationClosed` / `ActionInvoked` through [`Outgoing`] messages, which this thread emits.
//!
//! Only started on a real (DRM) session: a nested compositor must not steal the host's daemon.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

use calloop::LoopHandle;
use zbus::{
    object_server::SignalEmitter,
    zvariant::{OwnedValue, Value},
};

use crate::{icons::DecodedIcon, state::OkayState};

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

/// Default toast lifetime when the client passes `expire_timeout = -1`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// Notifications kept in the Notification Center.
pub const HISTORY_LIMIT: usize = 20;
/// Largest `image-data` accepted (pixels), to bound memory per notification.
const MAX_IMAGE_PIXELS: i64 = 1024 * 1024;

/// `NotificationClosed` reasons from the specification.
pub mod reason {
    pub const EXPIRED: u32 = 1;
    pub const DISMISSED: u32 = 2;
    pub const CLOSED_BY_CALL: u32 = 3;
}

pub mod urgency {
    #[allow(dead_code)]
    pub const LOW: u8 = 0;
    pub const NORMAL: u8 = 1;
    pub const CRITICAL: u8 = 2;
}

/// Shared id counter for D-Bus and compositor-internal notifications (ids are never 0).
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

pub fn next_id() -> u32 {
    loop {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

#[derive(Debug, Clone)]
pub enum NotifyIcon {
    None,
    /// Icon theme name, absolute path or `file://` URI (resolved by `icons::load_system_icon`).
    Named(String),
    /// Raw pixels from the `image-data` hint, converted to RGBA.
    Image(Arc<DecodedIcon>),
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub icon: NotifyIcon,
    /// `(action_key, label)` pairs. The `default` action is invoked by clicking the notification.
    pub actions: Vec<(String, String)>,
    pub urgency: u8,
    /// `resident` hint: keep the notification after an action is invoked.
    pub resident: bool,
    /// `transient` hint: show as a toast only, never store in the Notification Center.
    pub transient: bool,
    /// Toast lifetime; `None` = until dismissed.
    pub timeout: Option<Duration>,
    /// Came over D-Bus (signals are only emitted for these).
    pub from_dbus: bool,
}

impl Notification {
    /// Compositor-internal notification (no D-Bus signals).
    pub fn internal(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            id: next_id(),
            app_name: "OKay DE".into(),
            title: title.into(),
            body: body.into(),
            icon: NotifyIcon::None,
            actions: Vec::new(),
            urgency: urgency::NORMAL,
            resident: false,
            transient: false,
            timeout: Some(DEFAULT_TIMEOUT),
            from_dbus: false,
        }
    }

    pub fn has_default_action(&self) -> bool {
        self.actions.iter().any(|(k, _)| k == "default")
    }

    /// Actions shown as buttons (`default` is bound to clicking the notification itself).
    pub fn button_actions(&self) -> impl Iterator<Item = &(String, String)> {
        self.actions.iter().filter(|(k, _)| k != "default")
    }
}

/// D-Bus thread -> compositor.
pub enum Incoming {
    Notify { note: Notification, replaces_id: u32 },
    Close(u32),
}

/// Compositor -> D-Bus thread.
#[derive(Debug)]
pub enum Outgoing {
    Closed { id: u32, reason: u32 },
    ActionInvoked { id: u32, key: String },
}

struct NotificationServer {
    tx: calloop::channel::Sender<Incoming>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationServer {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = if replaces_id != 0 { replaces_id } else { next_id() };
        let note = build_notification(id, app_name, app_icon, summary, body, actions, &hints, expire_timeout);
        if self.tx.send(Incoming::Notify { note, replaces_id }).is_err() {
            tracing::warn!("Notification received after the compositor loop stopped");
        }
        id
    }

    fn close_notification(&self, id: u32) {
        let _ = self.tx.send(Incoming::Close(id));
    }

    fn get_capabilities(&self) -> Vec<String> {
        ["actions", "body", "icon-static", "persistence"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "OKay DE".into(),
            "OKsavi".into(),
            env!("CARGO_PKG_VERSION").into(),
            "1.2".into(),
        )
    }

    // Declared for introspection; emitted from the signal thread via `Connection::emit_signal`.
    #[zbus(signal)]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: String) -> zbus::Result<()>;
}

#[allow(clippy::too_many_arguments)]
fn build_notification(
    id: u32,
    app_name: String,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: &HashMap<String, OwnedValue>,
    expire_timeout: i32,
) -> Notification {
    let hint_u8 = |k: &str| hints.get(k).and_then(|v| v.downcast_ref::<u8>().ok());
    let hint_bool = |k: &str| hints.get(k).and_then(|v| v.downcast_ref::<bool>().ok());
    let hint_str = |k: &str| {
        hints
            .get(k)
            .and_then(|v| v.downcast_ref::<String>().ok())
            .filter(|s| !s.trim().is_empty())
    };

    let urgency = hint_u8("urgency").unwrap_or(urgency::NORMAL).min(urgency::CRITICAL);

    // Spec priority: image-data > image-path > app_icon > icon_data; desktop-entry as a last resort.
    let image = ["image-data", "image_data"]
        .iter()
        .find_map(|k| hints.get(*k).and_then(decode_image_data));
    let icon = if let Some(img) = image {
        NotifyIcon::Image(Arc::new(img))
    } else if let Some(path) = hint_str("image-path").or_else(|| hint_str("image_path")) {
        NotifyIcon::Named(path)
    } else if !app_icon.trim().is_empty() {
        NotifyIcon::Named(app_icon)
    } else if let Some(img) = hints.get("icon_data").and_then(decode_image_data) {
        NotifyIcon::Image(Arc::new(img))
    } else if let Some(entry) = hint_str("desktop-entry") {
        NotifyIcon::Named(entry)
    } else {
        NotifyIcon::None
    };

    let actions = actions
        .chunks(2)
        .filter(|c| c.len() == 2 && !c[0].is_empty())
        .map(|c| (c[0].clone(), c[1].clone()))
        .take(6)
        .collect();

    let timeout = match expire_timeout {
        0 => None,
        t if t > 0 => Some(Duration::from_millis(t.clamp(1000, 120_000) as u64)),
        _ if urgency == urgency::CRITICAL => None,
        _ => Some(DEFAULT_TIMEOUT),
    };

    Notification {
        id,
        app_name,
        title: sanitize(&summary, 200),
        body: sanitize(&body, 1000),
        icon,
        actions,
        urgency,
        resident: hint_bool("resident").unwrap_or(false),
        transient: hint_bool("transient").unwrap_or(false),
        timeout,
        from_dbus: true,
    }
}

/// Bodies may contain a small markup subset; we do not advertise `body-markup`, but some apps send
/// it anyway. Strip tags, decode common entities and collapse control characters.
fn sanitize(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars * 4));
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            '\n' | '\t' | '\r' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    let out = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    out.trim().chars().take(max_chars).collect()
}

/// Decodes the `(iiibiiay)` image hint (width, height, rowstride, has_alpha, bits, channels, data).
fn decode_image_data(value: &OwnedValue) -> Option<DecodedIcon> {
    let value: Value<'_> = value.try_clone().ok()?.into();
    let (width, height, rowstride, has_alpha, bits, channels, data): (i32, i32, i32, bool, i32, i32, Vec<u8>) =
        value.try_into().ok()?;
    if width <= 0 || height <= 0 || bits != 8 || i64::from(width) * i64::from(height) > MAX_IMAGE_PIXELS {
        return None;
    }
    let channels_expected = if has_alpha { 4 } else { 3 };
    if channels != channels_expected || rowstride < width * channels {
        return None;
    }
    let (w, h, stride, ch) = (width as usize, height as usize, rowstride as usize, channels as usize);
    // The last row may be unpadded.
    if data.len() < stride * (h - 1) + w * ch {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &data[y * stride..y * stride + w * ch];
        for px in row.chunks_exact(ch) {
            rgba.extend_from_slice(&[px[0], px[1], px[2], if ch == 4 { px[3] } else { 255 }]);
        }
    }
    Some(DecodedIcon { width, height, rgba })
}

/// Registers the notification server on the session bus and connects it to the compositor loop.
/// Returns the sender used to emit `NotificationClosed` / `ActionInvoked`, or `None` if the bus or
/// the name is unavailable (e.g. another daemon such as mako or dunst already owns it).
pub fn start(loop_handle: &LoopHandle<'static, OkayState>) -> Option<mpsc::Sender<Outgoing>> {
    let (in_tx, in_rx) = calloop::channel::channel::<Incoming>();
    if let Err(err) = loop_handle.insert_source(in_rx, |event, _, state| {
        if let calloop::channel::Event::Msg(msg) = event {
            match msg {
                Incoming::Notify { note, replaces_id } => state.overlays.push_dbus_notification(note, replaces_id),
                Incoming::Close(id) => state.overlays.remove_notification(id, reason::CLOSED_BY_CALL),
            }
        }
    }) {
        tracing::warn!(?err, "Failed to attach notification channel to the event loop");
        return None;
    }

    let conn = match zbus::blocking::connection::Builder::session()
        .and_then(|b| b.name(BUS_NAME))
        .and_then(|b| b.serve_at(OBJECT_PATH, NotificationServer { tx: in_tx }))
        .and_then(|b| b.build())
    {
        Ok(conn) => conn,
        Err(err) => {
            tracing::warn!(
                ?err,
                "Notification server not started (no session bus, or {BUS_NAME} is owned by another daemon)"
            );
            return None;
        }
    };
    tracing::info!("Registered {BUS_NAME} on the session bus");

    let (out_tx, out_rx) = mpsc::channel::<Outgoing>();
    let spawned = std::thread::Builder::new()
        .name("okay-notify".into())
        .spawn(move || {
            // `conn` lives here: dropping it would release the bus name and stop the server.
            for msg in out_rx {
                let res = match &msg {
                    Outgoing::Closed { id, reason } => {
                        conn.emit_signal(None::<()>, OBJECT_PATH, BUS_NAME, "NotificationClosed", &(*id, *reason))
                    }
                    Outgoing::ActionInvoked { id, key } => {
                        conn.emit_signal(None::<()>, OBJECT_PATH, BUS_NAME, "ActionInvoked", &(*id, key.as_str()))
                    }
                };
                if let Err(err) = res {
                    tracing::debug!(?err, ?msg, "Failed to emit notification signal");
                }
            }
        });
    match spawned {
        Ok(_) => Some(out_tx),
        Err(err) => {
            tracing::warn!(?err, "Failed to start notification signal thread");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_markup_and_controls() {
        assert_eq!(sanitize("<b>Hi</b> &amp; bye\nnow", 100), "Hi & bye now");
        assert_eq!(sanitize("abcdef", 3), "abc");
    }

    #[test]
    fn image_data_rgb_with_padding() {
        // 2x1 RGB image, rowstride 8 (2 bytes padding).
        let v = Value::from((2i32, 1i32, 8i32, false, 8i32, 3i32, vec![1u8, 2, 3, 4, 5, 6, 0, 0]));
        let owned = OwnedValue::try_from(v).unwrap();
        let img = decode_image_data(&owned).unwrap();
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(img.rgba, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    /// End-to-end over a private bus: `dbus-run-session -- cargo test -- --ignored dbus_roundtrip`
    #[test]
    #[ignore = "needs a session bus (run under dbus-run-session)"]
    fn dbus_roundtrip() {
        let (tx, rx) = calloop::channel::channel::<Incoming>();
        let _server = zbus::blocking::connection::Builder::session()
            .and_then(|b| b.name(BUS_NAME))
            .and_then(|b| b.serve_at(OBJECT_PATH, NotificationServer { tx }))
            .and_then(|b| b.build())
            .expect("server");
        let client = zbus::blocking::Connection::session().expect("client");

        let info = client
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(BUS_NAME), "GetServerInformation", &())
            .unwrap();
        let (name, _, _, spec): (String, String, String, String) = info.body().deserialize().unwrap();
        assert_eq!((name.as_str(), spec.as_str()), ("OKay DE", "1.2"));

        let mut hints: HashMap<&str, Value> = HashMap::new();
        hints.insert("urgency", Value::U8(2));
        hints.insert("desktop-entry", Value::from("firefox"));
        let reply = client
            .call_method(
                Some(BUS_NAME),
                OBJECT_PATH,
                Some(BUS_NAME),
                "Notify",
                &("Steam", 0u32, "", "Friend online", "<b>Alice</b> is playing", vec!["default", "Open", "chat", "Chat"], hints, -1i32),
            )
            .unwrap();
        let id: u32 = reply.body().deserialize().unwrap();
        assert_ne!(id, 0);

        match rx.recv_timeout_compat() {
            Incoming::Notify { note, replaces_id } => {
                assert_eq!(replaces_id, 0);
                assert_eq!(note.id, id);
                assert_eq!(note.title, "Friend online");
                assert_eq!(note.body, "Alice is playing");
                assert_eq!(note.urgency, urgency::CRITICAL);
                assert_eq!(note.timeout, None, "critical notifications do not expire");
                assert!(note.has_default_action());
                assert_eq!(note.button_actions().count(), 1);
                assert!(matches!(note.icon, NotifyIcon::Named(ref n) if n == "firefox"));
            }
            Incoming::Close(_) => panic!("expected Notify"),
        }

        client
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(BUS_NAME), "CloseNotification", &(id,))
            .unwrap();
        assert!(matches!(rx.recv_timeout_compat(), Incoming::Close(i) if i == id));
    }

    trait RecvCompat {
        fn recv_timeout_compat(&self) -> Incoming;
    }
    impl RecvCompat for calloop::channel::Channel<Incoming> {
        fn recv_timeout_compat(&self) -> Incoming {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(msg) = self.try_recv() {
                    return msg;
                }
                assert!(std::time::Instant::now() < deadline, "timed out waiting for message");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    fn image_data_rejects_bad_geometry() {
        let v = Value::from((4i32, 4i32, 4i32, true, 8i32, 4i32, vec![0u8; 8]));
        assert!(decode_image_data(&OwnedValue::try_from(v).unwrap()).is_none());
    }
}
