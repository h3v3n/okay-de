use crate::window::WindowExt;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                Kind,
            },
            gles::GlesRenderer,
        },
    },
    output::Output,
    reexports::wayland_server::backend::ObjectId,
    utils::{Logical, Physical, Point, Rectangle, Scale, Transform},
};

use crate::{
    notifications::{self, Notification, NotifyIcon, Outgoing},
    panel::{contrast_fg, rect_contains, window_title_str, Canvas},
    render::OkayRenderElements,
    state::OkayState,
};

#[derive(Debug, Clone)]
pub struct NotificationToast {
    pub note: Notification,
    pub created_at: Instant,
}

impl NotificationToast {
    fn expired(&self, now: Instant) -> bool {
        self.note
            .timeout
            .is_some_and(|t| now.duration_since(self.created_at) >= t)
    }
}

#[derive(Debug, Clone)]
pub struct DesktopIcon {
    pub label: String,
    pub icon_name: Option<String>,
    pub kind: crate::icons::VectorIconKind,
    pub exec_cmd: Option<String>,
    pub grid_col: i32,
    pub grid_row: i32,
    pub action: DesktopIconAction,
}

#[derive(Debug, Clone)]
pub enum DesktopIconAction {
    OpenHome,
    OpenTerminal,
    OpenSettings,
    TakeScreenshot,
    OpenPath(PathBuf),
}

#[derive(Debug, Clone)]
pub struct CreatingFolderState {
    pub name: String,
    pub grid_col: i32,
    pub grid_row: i32,
}

#[derive(Debug, Clone)]
pub struct OsdState {
    pub title: String,
    pub value: String,
    pub progress: Option<i32>,
    pub expires_at: Instant,
}

#[derive(Debug, Clone)]
pub struct PropertiesInfo {
    pub name: String,
    pub kind_label: String,
    pub path: String,
    pub size_label: String,
}

#[derive(Debug)]
pub struct OverlaysState {
    pub notifications: Vec<NotificationToast>,
    /// Notification Center contents, newest first (also the source of truth for D-Bus ids).
    pub history: Vec<Notification>,
    /// D-Bus notification server signal channel (`None` when the server is not running).
    pub notify_out: Option<std::sync::mpsc::Sender<Outgoing>>,
    pub notif_drawer_open: bool,
    pub calendar_open: bool,
    pub cal_month_offset: i32,
    pub clipboard_open: bool,
    pub control_center_open: bool,
    pub overview_open: bool,
    pub cc_wifi_expanded: bool,
    pub cc_bt_expanded: bool,
    pub cc_volume_track: Option<Rectangle<i32, Logical>>,
    pub cc_dragging_volume: bool,
    pub cc_brightness_track: Option<Rectangle<i32, Logical>>,
    pub cc_dragging_brightness: bool,
    pub clipboard_items: Vec<String>,
    pub alttab_visible_until: Option<Instant>,
    pub osd: Option<OsdState>,
    pub snap_preview: Option<Rectangle<i32, Logical>>,
    pub locked: bool,
    pub lock_input: String,
    pub lock_pin: String,
    pub lock_error: bool,
    /// Pending background password check (PAM / unix_chkpwd).
    pub lock_check: Option<std::sync::mpsc::Receiver<crate::auth::AuthOutcome>>,
    /// Message shown under the prompt after a failed check (e.g. from pam_faillock).
    pub lock_message: Option<String>,
    pub screenshot_selecting: bool,
    pub screenshot_start: Option<Point<f64, Logical>>,
    pub screenshot_current: Option<Point<f64, Logical>>,
    pub properties_modal: Option<PropertiesInfo>,
    pub show_desktop_icons: bool,
    pub desktop_icons: Vec<DesktopIcon>,
    pub selected_icons: Vec<usize>,
    pub last_icon_click: Option<(usize, Instant)>,
    pub rubberband_start: Option<Point<f64, Logical>>,
    pub rubberband_current: Option<Point<f64, Logical>>,
    pub dragging_icon: Option<usize>,
    pub drag_anchor_pointer: Option<Point<f64, Logical>>,
    pub drag_offset: Point<i32, Logical>,
    pub creating_folder: Option<CreatingFolderState>,
    pub renaming_icon: Option<(usize, String)>,
    pub dnd_enabled: bool,
    pub sysmon_popup_open: bool,
    pub top_processes: Vec<crate::worker::TopProcessEntry>,
    pub color_picker_active: bool,
    pub clipboard_search: String,
    hit_regions: Vec<(Rectangle<i32, Logical>, OverlayClick)>,
}

#[derive(Debug, Clone)]
pub enum OverlayClick {
    /// Click on a toast body: invokes the `default` action if any, otherwise hides the toast.
    ToastClick(u32),
    /// Action button on a toast or Notification Center card: `(notification id, action key)`.
    NotificationAction(u32, String),
    /// Close button on a Notification Center card.
    DismissNotification(u32),
    ClearNotifications,
    SelectClipboard(usize),
    DeleteClipboard(usize),
    ClearClipboard,
    KillProcess(i32),
    CloseSysMon,
    CloseCalendar,
    CalPrevMonth,
    CalNextMonth,
    CalToday,
    CloseProperties,
    ControlToggleWifi,
    ControlToggleBt,
    ControlExpandWifi,
    ControlExpandBt,
    ControlConnectWifi(usize),
    ControlConnectBt(usize),
    ControlToggleTiling,
    ControlToggleAdShield,
    ControlCycleMinimize,
    ControlToggleLightMode,
    ControlOpenSettings,
    OverviewFocus(ObjectId),
    OverviewClose(ObjectId),
    OverviewDismiss,
    WinCtxMinimize(ObjectId),
    WinCtxMaximize(ObjectId),
    WinCtxPin(ObjectId),
    WinCtxCenter(ObjectId),
    WinCtxNextWs(ObjectId),
    WinCtxClose(ObjectId),
    DesktopIconClick(usize),
    IconCtxOpen(usize),
    IconCtxRename(usize),
    IconCtxPin(usize),
    IconCtxProperties(usize),
    IconCtxDelete(usize),
    ContextNewFolder,
    ContextOpenTerminal,
}

impl Default for OverlaysState {
    fn default() -> Self {
        let mut s = Self {
            notifications: Vec::new(),
            history: Vec::new(),
            notify_out: None,
            notif_drawer_open: false,
            calendar_open: false,
            cal_month_offset: 0,
            clipboard_open: false,
            control_center_open: false,
            overview_open: false,
            cc_wifi_expanded: false,
            cc_bt_expanded: false,
            cc_volume_track: None,
            cc_dragging_volume: false,
            cc_brightness_track: None,
            cc_dragging_brightness: false,
            clipboard_items: vec![
                "Welcome to OKay (Super+V opens the clipboard)".to_string(),
                "~/.config/okay-de/config.toml".to_string(),
            ],
            alttab_visible_until: None,
            osd: None,
            snap_preview: None,
            locked: false,
            lock_input: String::new(),
            lock_pin: String::new(),
            lock_check: None,
            lock_message: None,
            lock_error: false,
            screenshot_selecting: false,
            screenshot_start: None,
            screenshot_current: None,
            properties_modal: None,
            show_desktop_icons: true,
            desktop_icons: Vec::new(),
            selected_icons: Vec::new(),
            last_icon_click: None,
            rubberband_start: None,
            rubberband_current: None,
            dragging_icon: None,
            drag_anchor_pointer: None,
            drag_offset: Point::from((0, 0)),
            creating_folder: None,
            renaming_icon: None,
            dnd_enabled: false,
            sysmon_popup_open: false,
            top_processes: Vec::new(),
            color_picker_active: false,
            clipboard_search: String::new(),
            hit_regions: Vec::new(),
        };
        s.refresh_desktop_icons();
        s.push_notification(
            "OKay DE Ready",
            "Press Super+I for Settings, Super+D for Apps, Super+T to Tile",
        );
        s
    }
}

impl OverlaysState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_hit_regions(&mut self) {
        self.hit_regions.clear();
    }

    /// Starts inline folder creation on the desktop grid with an editable name input.
    pub fn begin_creating_folder(&mut self) {
        self.show_desktop_icons = true;
        self.selected_icons.clear();

        let mut col = 1;
        let row;
        'outer: loop {
            for r in 0..6 {
                let occupied = self
                    .desktop_icons
                    .iter()
                    .any(|ic| ic.grid_col == col && ic.grid_row == r);
                if !occupied {
                    row = r;
                    break 'outer;
                }
            }
            col += 1;
            if col > 12 {
                col = 1;
                row = 0;
                break;
            }
        }

        self.creating_folder = Some(CreatingFolderState {
            name: "New Folder".to_string(),
            grid_col: col,
            grid_row: row,
        });
    }

    /// Confirms inline folder creation, creates the directory in `~/Desktop`, and refreshes icons.
    pub fn confirm_creating_folder(&mut self) {
        let Some(cf) = self.creating_folder.take() else {
            return;
        };
        let sanitized: String = cf
            .name
            .trim()
            .chars()
            .map(|c| if c == '/' || c == '\0' { '_' } else { c })
            .collect();
        if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
            return;
        }
        if let Ok(home) = std::env::var("HOME") {
            let desktop_dir = PathBuf::from(home).join("Desktop");
            let mut target = desktop_dir.join(&sanitized);
            if target.exists() {
                for n in 1..=99 {
                    let candidate = desktop_dir.join(format!("{} ({})", sanitized, n));
                    if !candidate.exists() {
                        target = candidate;
                        break;
                    }
                }
            }
            if fs::create_dir_all(&target).is_ok() {
                let folder_name = target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&sanitized)
                    .to_string();
                self.refresh_desktop_icons();
                self.push_notification(
                    "Desktop",
                    format!("Created ~/Desktop/{}", folder_name),
                );
            }
        }
    }

    /// Cancels inline folder creation without writing to disk.
    pub fn cancel_creating_folder(&mut self) {
        self.creating_folder = None;
    }

    /// Shows a brief translucent HUD/OSD pill near the bottom-center of the screen.
    pub fn show_osd(&mut self, title: impl Into<String>, value: impl Into<String>, progress: Option<i32>) {
        self.osd = Some(OsdState {
            title: title.into(),
            value: value.into(),
            progress: progress.map(|p| p.clamp(0, 100)),
            expires_at: Instant::now() + Duration::from_millis(1450),
        });
    }

    /// Locks the session (built-in lock screen).
    pub fn lock(&mut self) {
        self.locked = true;
        crate::auth::wipe_string(&mut self.lock_input);
        self.lock_error = false;
        self.lock_message = None;
        self.lock_check = None;
    }

    fn unlock(&mut self) {
        self.locked = false;
        crate::auth::wipe_string(&mut self.lock_input);
        self.lock_error = false;
        self.lock_message = None;
        self.lock_check = None;
    }

    /// True while a password check is running (input is ignored meanwhile).
    pub fn lock_checking(&self) -> bool {
        self.lock_check.is_some()
    }

    /// Unlock attempt: the optional `lock_pin` from `config.toml` is checked locally; anything
    /// else is verified as the user's system password through PAM on a background thread.
    pub fn attempt_unlock(&mut self) {
        if !self.locked || self.lock_checking() {
            return;
        }
        if !self.lock_pin.is_empty()
            && crate::auth::constant_time_eq(self.lock_input.as_bytes(), self.lock_pin.as_bytes())
        {
            self.unlock();
            return;
        }
        let secret = crate::auth::Secret::new(&self.lock_input);
        crate::auth::wipe_string(&mut self.lock_input);
        self.lock_error = false;
        self.lock_message = None;
        self.lock_check = Some(crate::auth::spawn_check(secret));
    }

    /// Collects the result of a running password check.
    pub fn poll_lock_check(&mut self) {
        let Some(rx) = &self.lock_check else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                crate::auth::AuthOutcome::Unavailable("authentication thread failed".into())
            }
        };
        self.lock_check = None;
        match outcome {
            crate::auth::AuthOutcome::Success => self.unlock(),
            crate::auth::AuthOutcome::Failure(msg) => {
                self.lock_error = true;
                self.lock_message = msg;
            }
            crate::auth::AuthOutcome::Unavailable(err) => {
                tracing::error!(%err, "Lock screen cannot verify passwords");
                self.lock_error = true;
                self.lock_message = Some(if self.lock_pin.is_empty() {
                    "Password check unavailable (PAM). Set lock_pin in config.toml.".into()
                } else {
                    "Password check unavailable (PAM) - use your PIN.".into()
                });
            }
        }
    }

    /// Starts inline renaming for a desktop file/folder icon.
    pub fn begin_renaming_icon(&mut self, idx: usize) {
        if let Some(icon) = self.desktop_icons.get(idx) {
            if matches!(icon.action, DesktopIconAction::OpenPath(_)) {
                self.renaming_icon = Some((idx, icon.label.clone()));
            } else {
                self.push_notification("System Shortcut", "Built-in shortcuts cannot be renamed");
            }
        }
    }

    /// Confirms inline desktop icon rename on disk.
    pub fn confirm_renaming_icon(&mut self) {
        let Some((idx, new_name)) = self.renaming_icon.take() else {
            return;
        };
        let sanitized: String = new_name
            .trim()
            .chars()
            .map(|c| if c == '/' || c == '\0' { '_' } else { c })
            .collect();
        if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
            return;
        }
        if let Some(icon) = self.desktop_icons.get(idx).cloned() {
            if let DesktopIconAction::OpenPath(old_path) = icon.action {
                if let Some(parent) = old_path.parent() {
                    let target = parent.join(&sanitized);
                    if target != old_path && !target.exists() && fs::rename(&old_path, &target).is_ok() {
                        self.refresh_desktop_icons();
                        self.push_notification("Renamed", format!("Renamed to '{}'", sanitized));
                    }
                }
            }
        }
    }

    pub fn cancel_renaming_icon(&mut self) {
        self.renaming_icon = None;
    }

    /// Compositor-internal notification (toast + Notification Center).
    pub fn push_notification(&mut self, title: impl Into<String>, body: impl Into<String>) {
        self.push_note(Notification::internal(title, body));
    }

    fn emit(&self, msg: Outgoing) {
        if let Some(tx) = &self.notify_out {
            let _ = tx.send(msg);
        }
    }

    fn emit_closed(&self, note: &Notification, reason: u32) {
        if note.from_dbus {
            self.emit(Outgoing::Closed { id: note.id, reason });
        }
    }

    fn push_note(&mut self, note: Notification) {
        if !note.transient {
            self.history.retain(|n| n.id != note.id);
            self.history.insert(0, note.clone());
            if self.history.len() > notifications::HISTORY_LIMIT {
                for old in self.history.split_off(notifications::HISTORY_LIMIT) {
                    self.notifications.retain(|t| t.note.id != old.id);
                    self.emit_closed(&old, notifications::reason::EXPIRED);
                }
            }
        }
        // Do Not Disturb hides toasts, except for critical notifications.
        if !self.dnd_enabled || note.urgency == notifications::urgency::CRITICAL {
            self.notifications.retain(|t| t.note.id != note.id);
            self.notifications.push(NotificationToast { note, created_at: Instant::now() });
        } else if note.transient {
            self.emit_closed(&note, notifications::reason::EXPIRED);
        }
    }

    /// `Notify` from D-Bus; `replaces_id` updates an existing notification in place.
    pub fn push_dbus_notification(&mut self, note: Notification, replaces_id: u32) {
        if replaces_id != 0 {
            let mut replaced = false;
            if let Some(slot) = self.history.iter_mut().find(|n| n.id == replaces_id) {
                *slot = note.clone();
                replaced = true;
            }
            if let Some(toast) = self.notifications.iter_mut().find(|t| t.note.id == replaces_id) {
                toast.note = note.clone();
                toast.created_at = Instant::now();
                replaced = true;
            }
            if replaced {
                return;
            }
        }
        self.push_note(note);
    }

    /// Removes a notification from the toasts and the Notification Center.
    pub fn remove_notification(&mut self, id: u32, reason: u32) {
        let from_history = self.history.iter().position(|n| n.id == id).map(|i| self.history.remove(i));
        let from_toasts = self
            .notifications
            .iter()
            .position(|t| t.note.id == id)
            .map(|i| self.notifications.remove(i).note);
        if let Some(note) = from_history.or(from_toasts) {
            self.emit_closed(&note, reason);
        }
    }

    /// Sends `ActionInvoked` and closes the notification unless it is `resident`.
    pub fn invoke_notification_action(&mut self, id: u32, key: &str) {
        let note = self
            .history
            .iter()
            .find(|n| n.id == id)
            .or_else(|| self.notifications.iter().map(|t| &t.note).find(|n| n.id == id))
            .cloned();
        let Some(note) = note else {
            return;
        };
        if note.from_dbus {
            self.emit(Outgoing::ActionInvoked { id, key: key.to_string() });
        }
        if note.resident {
            self.notifications.retain(|t| t.note.id != id);
        } else {
            self.remove_notification(id, notifications::reason::DISMISSED);
        }
    }

    /// Hides a toast; transient notifications (not kept in the Notification Center) are closed.
    fn hide_toast(&mut self, id: u32, reason: u32) {
        if let Some(i) = self.notifications.iter().position(|t| t.note.id == id) {
            let toast = self.notifications.remove(i);
            if toast.note.transient {
                self.emit_closed(&toast.note, reason);
            }
        }
    }

    pub fn clear_notifications(&mut self) {
        let history = std::mem::take(&mut self.history);
        let toasts = std::mem::take(&mut self.notifications);
        for note in &history {
            self.emit_closed(note, notifications::reason::DISMISSED);
        }
        for toast in toasts.iter().filter(|t| !history.iter().any(|n| n.id == t.note.id)) {
            self.emit_closed(&toast.note, notifications::reason::DISMISSED);
        }
    }

    pub fn refresh_desktop_icons(&mut self) {
        let mut icons = vec![
            DesktopIcon {
                label: "Home".to_string(),
                icon_name: Some("user-home".to_string()),
                kind: crate::icons::VectorIconKind::Home,
                exec_cmd: None,
                grid_col: 0,
                grid_row: 0,
                action: DesktopIconAction::OpenHome,
            },
            DesktopIcon {
                label: "Terminal".to_string(),
                icon_name: Some("utilities-terminal".to_string()),
                kind: crate::icons::VectorIconKind::Terminal,
                exec_cmd: Some(crate::panel::OKAY_TERM.to_string()),
                grid_col: 0,
                grid_row: 1,
                action: DesktopIconAction::OpenTerminal,
            },
            DesktopIcon {
                label: "Settings".to_string(),
                icon_name: None,
                kind: crate::icons::VectorIconKind::Settings,
                exec_cmd: None,
                grid_col: 0,
                grid_row: 2,
                action: DesktopIconAction::OpenSettings,
            },
            DesktopIcon {
                label: "Screenshot".to_string(),
                icon_name: Some("applets-screenshooter".to_string()),
                kind: crate::icons::VectorIconKind::Screenshot,
                exec_cmd: None,
                grid_col: 0,
                grid_row: 3,
                action: DesktopIconAction::TakeScreenshot,
            },
        ];

        if let Ok(home) = std::env::var("HOME") {
            let desktop_dir = PathBuf::from(home).join("Desktop");
            if let Ok(entries) = fs::read_dir(desktop_dir) {
                let mut row = 0;
                let mut col = 1;
                for entry in entries.flatten().take(12) {
                    let raw_name = entry.file_name().to_string_lossy().to_string();
                    if raw_name.starts_with('.') {
                        continue;
                    }
                    let path = entry.path();
                    let is_desktop = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("desktop"))
                        .unwrap_or(false);

                    let (label, icon_name, exec_cmd, kind) = if is_desktop {
                        let txt = fs::read_to_string(&path).unwrap_or_default();
                        let mut parsed_name = None;
                        let mut parsed_icon = None;
                        let mut parsed_exec = None;
                        for line in txt.lines() {
                            let l = line.trim();
                            if l.starts_with('[') && l != "[Desktop Entry]" {
                                break;
                            }
                            if parsed_name.is_none() {
                                if let Some(v) = l.strip_prefix("Name=") {
                                    parsed_name = Some(v.trim().to_string());
                                }
                            }
                            if parsed_icon.is_none() {
                                if let Some(v) = l.strip_prefix("Icon=") {
                                    parsed_icon = Some(v.trim().to_string());
                                }
                            }
                            if parsed_exec.is_none() {
                                if let Some(v) = l.strip_prefix("Exec=") {
                                    let cleaned: Vec<&str> = v
                                        .split_whitespace()
                                        .filter(|tok| !tok.starts_with('%'))
                                        .collect();
                                    if !cleaned.is_empty() {
                                        parsed_exec = Some(cleaned.join(" "));
                                    }
                                }
                            }
                        }
                        let clean = parsed_name.unwrap_or_else(|| {
                            raw_name
                                .strip_suffix(".desktop")
                                .unwrap_or(&raw_name)
                                .to_string()
                        });
                        let k = crate::icons::VectorIconKind::from_hint(
                            &clean,
                            parsed_exec.as_deref().unwrap_or(""),
                            false,
                        );
                        (clean, parsed_icon, parsed_exec, k)
                    } else if path.is_dir() {
                        (
                            raw_name,
                            Some("folder".to_string()),
                            None,
                            crate::icons::VectorIconKind::Folder,
                        )
                    } else {
                        let k = crate::icons::VectorIconKind::from_hint(&raw_name, "", false);
                        (raw_name, None, None, k)
                    };

                    icons.push(DesktopIcon {
                        label,
                        icon_name,
                        kind,
                        exec_cmd,
                        grid_col: col,
                        grid_row: row,
                        action: DesktopIconAction::OpenPath(path),
                    });
                    row += 1;
                    if row >= 5 {
                        row = 0;
                        col += 1;
                    }
                }
            }
        }
        self.desktop_icons = icons;
    }

    /// Periodic maintenance: expires old toast notifications, checks external notification file,
    /// and polls clipboard if `wl-paste` is available.
    pub fn poll_background(&mut self) {
        self.poll_lock_check();
        let now = Instant::now();
        let expired: Vec<u32> = self
            .notifications
            .iter()
            .filter(|t| t.expired(now))
            .map(|t| t.note.id)
            .collect();
        for id in expired {
            // Persistent ones stay in the Notification Center; transient ones are closed now.
            self.hide_toast(id, notifications::reason::EXPIRED);
        }

        if let Some(until) = self.alttab_visible_until {
            if now >= until {
                self.alttab_visible_until = None;
            }
        }
        if let Some(ref osd) = self.osd {
            if now >= osd.expires_at {
                self.osd = None;
            }
        }

        // Check external notification spool (`/tmp/okay-de-notify`) so scripts/apps can push toasts
        let notify_file = PathBuf::from("/tmp/okay-de-notify");
        if notify_file.exists() {
            if let Ok(text) = fs::read_to_string(&notify_file) {
                let _ = fs::remove_file(&notify_file);
                for line in text.lines() {
                    let line = line.trim();
                    if !line.is_empty() {
                        if let Some((t, b)) = line.split_once('|') {
                            self.push_notification(t.trim(), b.trim());
                        } else {
                            self.push_notification("System Notification", line);
                        }
                    }
                }
            }
        }
    }

    pub fn push_clipboard_text(&mut self, text: String) {
        let trimmed = text.trim().to_string();
        if !trimmed.is_empty() && self.clipboard_items.first() != Some(&trimmed) {
            self.clipboard_items.retain(|x| x != &trimmed);
            self.clipboard_items.insert(0, trimmed);
            if self.clipboard_items.len() > 15 {
                self.clipboard_items.truncate(15);
            }
        }
    }

    pub fn poll_clipboard_now(&mut self) {
        crate::worker::dispatch(crate::worker::WorkerRequest::PollExternalClipboard);
    }
}

fn build_screenshot_path(prefix: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let dir = PathBuf::from(home).join("Pictures/Screenshots");
    let _ = fs::create_dir_all(&dir);

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    dir.join(format!("{}-{}.png", prefix, ts))
}

/// Captures a real full-output screenshot directly from the live GLES compositor framebuffer
/// (and saves to `~/Pictures/Screenshots/` on the background worker thread).
pub fn take_screenshot(state: &mut OkayState) {
    let path = build_screenshot_path("okay-screenshot");
    state.pending_native_screenshot = Some((path, None));
}

/// Captures a real region screenshot directly from the live GLES compositor framebuffer.
pub fn take_area_screenshot(state: &mut OkayState, region: Rectangle<i32, Logical>) {
    let path = build_screenshot_path("okay-region");
    state.pending_native_screenshot = Some((path, Some(region)));
}

/// Enters interactive drag-to-select area screenshot mode (`Super + Shift + S`).
pub fn begin_area_screenshot(state: &mut OkayState) {
    state.overlays.screenshot_selecting = true;
    state.overlays.screenshot_start = None;
    state.overlays.screenshot_current = None;
}

/// Handles right-click on the desktop background or on a desktop icon.
pub fn handle_desktop_right_click(state: &mut OkayState, pos: Point<f64, Logical>) -> bool {
    if state.overlays.locked || state.overlays.screenshot_selecting {
        return true;
    }
    if state.surface_under(pos).is_some() || state.window_under(pos).is_some() {
        return false;
    }
    let px = pos.x.round() as i32;
    let py = pos.y.round() as i32;

    // Right-click on a desktop icon -> file menu, otherwise the desktop menu.
    let icon_hit = state.overlays.hit_regions.iter().rev().find_map(|(rect, action)| match action {
        OverlayClick::DesktopIconClick(idx) if rect_contains(*rect, px, py) => Some(*idx),
        _ => None,
    });
    if let Some(idx) = icon_hit {
        if !state.overlays.selected_icons.contains(&idx) {
            state.overlays.selected_icons.clear();
            state.overlays.selected_icons.push(idx);
        }
        crate::context_menu::open_icon_menu(state, Point::from((px, py)), idx);
        return true;
    }
    crate::context_menu::open_desktop_menu(state, Point::from((px, py)));
    true
}

/// Starts a desktop rubber-band drag selection on empty desktop space.
pub fn start_desktop_rubberband(state: &mut OkayState, pos: Point<f64, Logical>) {
    state.overlays.selected_icons.clear();
    state.overlays.rubberband_start = Some(pos);
    state.overlays.rubberband_current = Some(pos);
}

/// Handles dragging a desktop icon across the desktop grid or dragging the rubber-band box.
pub fn handle_overlays_motion(state: &mut OkayState, pos: Point<f64, Logical>) -> bool {
    if state.overlays.screenshot_selecting {
        if state.overlays.screenshot_start.is_some() {
            state.overlays.screenshot_current = Some(pos);
        }
        return true;
    }
    if state.overlays.cc_dragging_volume {
        if let Some(track) = state.overlays.cc_volume_track {
            let px = pos.x.round() as i32;
            let pct = (((px - track.loc.x) * 100) / track.size.w.max(1)).clamp(0, 100);
            state.panel.set_volume(pct);
            return true;
        }
    }
    if state.overlays.cc_dragging_brightness {
        if let Some(track) = state.overlays.cc_brightness_track {
            let px = pos.x.round() as i32;
            let pct = (((px - track.loc.x) * 100) / track.size.w.max(1)).clamp(0, 100);
            state.panel.set_brightness(pct);
            return true;
        }
    }
    if state.overlays.dragging_icon.is_some() {
        if let Some(anchor) = state.overlays.drag_anchor_pointer {
            state.overlays.drag_offset = Point::from((
                (pos.x - anchor.x).round() as i32,
                (pos.y - anchor.y).round() as i32,
            ));
        }
        return true;
    }
    if let Some(start) = state.overlays.rubberband_start {
        state.overlays.rubberband_current = Some(pos);
        let sx = start.x.round() as i32;
        let sy = start.y.round() as i32;
        let cx = pos.x.round() as i32;
        let cy = pos.y.round() as i32;
        let rx = sx.min(cx);
        let ry = sy.min(cy);
        let rw = (sx - cx).abs();
        let rh = (sy - cy).abs();
        let sel_rect: Rectangle<i32, Logical> = Rectangle::new((rx, ry).into(), (rw, rh).into());

        state.overlays.selected_icons.clear();
        for (rect, action) in &state.overlays.hit_regions {
            if let OverlayClick::DesktopIconClick(idx) = action {
                let ix = rect.loc.x;
                let iy = rect.loc.y;
                let iw = rect.size.w;
                let ih = rect.size.h;
                let overlaps = ix < sel_rect.loc.x + sel_rect.size.w
                    && ix + iw > sel_rect.loc.x
                    && iy < sel_rect.loc.y + sel_rect.size.h
                    && iy + ih > sel_rect.loc.y;
                if overlaps && !state.overlays.selected_icons.contains(idx) {
                    state.overlays.selected_icons.push(*idx);
                }
            }
        }
        return true;
    }
    false
}

pub fn handle_overlays_release(state: &mut OkayState) -> bool {
    if state.overlays.screenshot_selecting {
        if let (Some(s), Some(c)) = (
            state.overlays.screenshot_start.take(),
            state.overlays.screenshot_current.take(),
        ) {
            state.overlays.screenshot_selecting = false;
            let sx = s.x.round() as i32;
            let sy = s.y.round() as i32;
            let cx = c.x.round() as i32;
            let cy = c.y.round() as i32;
            let rw = (sx - cx).abs();
            let rh = (sy - cy).abs();
            if rw >= 8 && rh >= 8 {
                let rect = Rectangle::new((sx.min(cx), sy.min(cy)).into(), (rw, rh).into());
                take_area_screenshot(state, rect);
            }
            return true;
        }
        return false;
    }
    if state.overlays.cc_dragging_volume {
        state.overlays.cc_dragging_volume = false;
        return true;
    }
    if state.overlays.cc_dragging_brightness {
        state.overlays.cc_dragging_brightness = false;
        return true;
    }
    if let Some(idx) = state.overlays.dragging_icon.take() {
        let off = state.overlays.drag_offset;
        state.overlays.drag_anchor_pointer = None;
        state.overlays.drag_offset = Point::from((0, 0));
        let dcol = (off.x as f32 / 98.0).round() as i32;
        let drow = (off.y as f32 / 94.0).round() as i32;
        if dcol != 0 || drow != 0 {
            let moving: Vec<usize> = if state.overlays.selected_icons.contains(&idx)
                && !state.overlays.selected_icons.is_empty()
            {
                state.overlays.selected_icons.clone()
            } else {
                vec![idx]
            };
            let mut can_move = true;
            for &m_idx in &moving {
                let Some(ic) = state.overlays.desktop_icons.get(m_idx) else {
                    can_move = false;
                    break;
                };
                let nc = ic.grid_col + dcol;
                let nr = ic.grid_row + drow;
                if !(0..=14).contains(&nc) || !(0..=8).contains(&nr) {
                    can_move = false;
                    break;
                }
                let hits_other = state
                    .overlays
                    .desktop_icons
                    .iter()
                    .enumerate()
                    .any(|(i, other)| !moving.contains(&i) && other.grid_col == nc && other.grid_row == nr)
                    || state
                        .overlays
                        .creating_folder
                        .as_ref()
                        .map(|cf| cf.grid_col == nc && cf.grid_row == nr)
                        .unwrap_or(false);
                if hits_other {
                    can_move = false;
                    break;
                }
            }
            if can_move {
                for m_idx in moving {
                    if let Some(icon) = state.overlays.desktop_icons.get_mut(m_idx) {
                        icon.grid_col += dcol;
                        icon.grid_row += drow;
                    }
                }
            }
        }
        return true;
    }
    if state.overlays.rubberband_start.take().is_some() {
        state.overlays.rubberband_current = None;
        return true;
    }
    false
}

/// Moves `src` into the FreeDesktop home trash (`$XDG_DATA_HOME/Trash`), writing the matching
/// `.trashinfo` so the item can be put back (e.g. from okay-files). Never overwrites an item
/// already in the trash: name clashes get a numbered trash name.
fn move_to_trash(src: &std::path::Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    use std::os::unix::ffi::OsStrExt;

    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "HOME is not set"))?;
    let files = data_home.join("Trash/files");
    let info = data_home.join("Trash/info");
    fs::create_dir_all(&files)?;
    fs::create_dir_all(&info)?;

    let name = src
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "invalid path"))?
        .to_string_lossy()
        .into_owned();
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name.as_str(), ""),
    };

    // Trash spec: `Path=` is URL-encoded, `DeletionDate=` is local time YYYY-MM-DDThh:mm:ss.
    let mut encoded = String::new();
    for &b in src.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // SAFETY: `localtime_r` only writes into the provided, zero-initialised `tm`.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let t = now as libc::time_t;
        libc::localtime_r(&t, &mut tm);
        tm
    };
    let body = format!(
        "[Trash Info]\nPath={encoded}\nDeletionDate={:04}-{:02}-{:02}T{:02}:{:02}:{:02}\n",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    );

    for n in 1..10_000u32 {
        let trashed = if n == 1 { name.clone() } else { format!("{stem}.{n}{ext}") };
        let info_path = info.join(format!("{trashed}.trashinfo"));
        // Creating the .trashinfo first atomically reserves the trash name.
        let mut f = match fs::OpenOptions::new().write(true).create_new(true).open(&info_path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if fs::symlink_metadata(files.join(&trashed)).is_ok() {
            drop(f);
            let _ = fs::remove_file(&info_path);
            continue;
        }
        f.write_all(body.as_bytes())?;
        drop(f);
        return fs::rename(src, files.join(&trashed)).inspect_err(|_| {
            let _ = fs::remove_file(&info_path);
        });
    }
    Err(Error::new(ErrorKind::AlreadyExists, "too many name clashes in Trash"))
}

fn launch_desktop_icon(state: &mut OkayState, icon: &DesktopIcon) {
    match &icon.action {
        DesktopIconAction::OpenHome => {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
            crate::panel::spawn_file_manager(
                &state.panel.default_file_manager,
                &state.socket_name,
                Some(std::path::Path::new(&home)),
            );
        }
        DesktopIconAction::OpenTerminal => {
            crate::panel::spawn_terminal(&state.panel.default_terminal, &state.socket_name);
        }
        DesktopIconAction::OpenSettings => {
            state.settings.open = true;
            state.settings.refresh_system_info();
        }
        DesktopIconAction::TakeScreenshot => {
            take_screenshot(state);
        }
        DesktopIconAction::OpenPath(p) => {
            if let Some(cmd) = &icon.exec_cmd {
                let _ = Command::new("sh")
                    .arg("-c")
                    .arg(cmd)
                    .env("WAYLAND_DISPLAY", &state.socket_name)
                    .spawn();
            } else if p.is_dir() {
                crate::panel::spawn_file_manager(&state.panel.default_file_manager, &state.socket_name, Some(p));
            } else {
                let _ = Command::new("xdg-open")
                    .arg(p)
                    .env("WAYLAND_DISPLAY", &state.socket_name)
                    .spawn();
            }
        }
    }
}

/// Executes an overlay hit action (also used by context menu entries). Returns `false` when
/// the action declined the click (e.g. a desktop icon covered by a window).
pub fn run_overlay_action(state: &mut OkayState, action: OverlayClick, pos: Point<f64, Logical>) -> bool {
    match action {
        OverlayClick::ToastClick(id) => {
            let has_default = state
                .overlays
                .notifications
                .iter()
                .any(|t| t.note.id == id && t.note.has_default_action());
            if has_default {
                state.overlays.invoke_notification_action(id, "default");
            } else {
                state.overlays.hide_toast(id, notifications::reason::DISMISSED);
            }
        }
        OverlayClick::NotificationAction(id, key) => {
            state.overlays.invoke_notification_action(id, &key);
        }
        OverlayClick::DismissNotification(id) => {
            state.overlays.remove_notification(id, notifications::reason::DISMISSED);
        }
        OverlayClick::ClearNotifications => {
            state.overlays.clear_notifications();
        }
        OverlayClick::SelectClipboard(idx) => {
            if let Some(text) = state.overlays.clipboard_items.get(idx).cloned() {
                state.overlays.push_clipboard_text(text.clone());
                state.set_compositor_clipboard(text);
                state
                    .overlays
                    .push_notification("Clipboard", "Copied selected entry to clipboard");
            }
            state.overlays.clipboard_open = false;
        }
        OverlayClick::DeleteClipboard(idx) => {
            if idx < state.overlays.clipboard_items.len() {
                state.overlays.clipboard_items.remove(idx);
            }
        }
        OverlayClick::ClearClipboard => {
            state.overlays.clipboard_items.clear();
            state.overlays.clipboard_search.clear();
        }
        OverlayClick::KillProcess(pid) => {
            crate::worker::dispatch(crate::worker::WorkerRequest::KillProcess { pid });
            state.overlays.show_osd("Process Killed", &format!("SIGTERM -> PID {}", pid), None);
        }
        OverlayClick::CloseSysMon => {
            state.overlays.sysmon_popup_open = false;
        }
        OverlayClick::CloseCalendar => {
            state.overlays.calendar_open = false;
        }
        OverlayClick::CalPrevMonth => {
            state.overlays.cal_month_offset = state.overlays.cal_month_offset.saturating_sub(1);
        }
        OverlayClick::CalNextMonth => {
            state.overlays.cal_month_offset = state.overlays.cal_month_offset.saturating_add(1);
        }
        OverlayClick::CalToday => {
            state.overlays.cal_month_offset = 0;
        }
        OverlayClick::CloseProperties => {
            state.overlays.properties_modal = None;
        }
        OverlayClick::ControlToggleWifi => {
            let is_on = !state.settings.wifi_status.to_lowercase().contains("off");
            let flag = if is_on { "off" } else { "on" };
            state.settings.wifi_status = if is_on { "Off".to_string() } else { "On".to_string() };
            crate::worker::dispatch(crate::worker::WorkerRequest::RunCommand {
                program: "nmcli".to_string(),
                args: vec!["radio".into(), "wifi".into(), flag.into()],
            });
        }
        OverlayClick::ControlToggleBt => {
            state.settings.bt_powered = !state.settings.bt_powered;
            let flag = if state.settings.bt_powered { "on" } else { "off" };
            crate::worker::dispatch(crate::worker::WorkerRequest::ToggleBluetoothPower {
                enable: state.settings.bt_powered,
            });
            state.settings.bt_status = format!("Bluetooth {}", flag);
        }
        OverlayClick::ControlToggleAdShield => {
            let next = state.adshield.toggle();
            state.panel.adshield_enabled = next;
            state.panel.save_full_config(
                state.pointer_sensitivity,
                state.natural_scroll,
                state.animations.enabled,
                state.animations.speed,
                state.animations.minimize_effect,
                &state.settings.xkb_layout,
            );
        }
        OverlayClick::ControlExpandWifi => {
            state.overlays.cc_wifi_expanded = !state.overlays.cc_wifi_expanded;
            if state.overlays.cc_wifi_expanded {
                state.overlays.cc_bt_expanded = false;
                state.settings.refresh_wifi(true);
            }
        }
        OverlayClick::ControlExpandBt => {
            state.overlays.cc_bt_expanded = !state.overlays.cc_bt_expanded;
            if state.overlays.cc_bt_expanded {
                state.overlays.cc_wifi_expanded = false;
                state.settings.refresh_bluetooth();
            }
        }
        OverlayClick::ControlConnectWifi(idx) => {
            if let Some(net) = state.settings.wifi_networks.get(idx).cloned() {
                if net.in_use {
                    crate::worker::dispatch(crate::worker::WorkerRequest::DisconnectWifi {
                        ssid: net.ssid.clone(),
                    });
                    state.settings.wifi_status = format!("Disconnecting {}...", net.ssid);
                } else {
                    crate::worker::dispatch(crate::worker::WorkerRequest::ConnectWifi {
                        ssid: net.ssid.clone(),
                        password: None,
                    });
                    state.settings.wifi_status = format!("Connecting to {}...", net.ssid);
                }
            }
        }
        OverlayClick::ControlConnectBt(idx) => {
            if let Some(dev) = state.settings.bt_devices.get_mut(idx) {
                let connect = !dev.connected;
                crate::worker::dispatch(crate::worker::WorkerRequest::ToggleBluetoothDevice {
                    mac: dev.mac.clone(),
                    connect,
                });
                dev.connected = connect;
                state.settings.bt_status = if connect {
                    format!("Connecting {}...", dev.name)
                } else {
                    format!("Disconnecting {}...", dev.name)
                };
            }
        }
        OverlayClick::ControlToggleTiling => {
            state.toggle_tiling();
        }
        OverlayClick::ControlCycleMinimize => {
            state.animations.minimize_effect = state.animations.minimize_effect.next();
            state.panel.save_full_config(
                state.pointer_sensitivity,
                state.natural_scroll,
                state.animations.enabled,
                state.animations.speed,
                state.animations.minimize_effect,
                &state.settings.xkb_layout,
            );
        }
        OverlayClick::ControlToggleLightMode => {
            state.panel.light_mode = !state.panel.light_mode;
            state.blur_dirty = true;
            state.panel.save_full_config(
                state.pointer_sensitivity,
                state.natural_scroll,
                state.animations.enabled,
                state.animations.speed,
                state.animations.minimize_effect,
                &state.settings.xkb_layout,
            );
        }
        OverlayClick::ControlOpenSettings => {
            state.overlays.control_center_open = false;
            state.settings.open = true;
            state.settings.refresh_system_info();
        }
        OverlayClick::OverviewFocus(win_id) => {
            state.overlays.overview_open = false;
            let target = state
                .space
                .elements()
                .find(|w| {
                    w.surface_id().is_some_and(|sid| sid == win_id)
                })
                .cloned();
            if let Some(win) = target {
                if state.workspaces.is_minimized(&win) {
                    state.toggle_minimize_window(&win);
                } else {
                    state.focus_window(&win);
                }
            }
        }
        OverlayClick::OverviewClose(win_id) => {
            let target = state
                .space
                .elements()
                .find(|w| {
                    w.surface_id().is_some_and(|sid| sid == win_id)
                })
                .cloned();
            if let Some(win) = target {
                win.close();
            }
        }
        OverlayClick::OverviewDismiss => {
            state.overlays.overview_open = false;
        }
        OverlayClick::WinCtxMinimize(win_id) => {
            if let Some(win) = find_window_by_id(state, &win_id) {
                state.toggle_minimize_window(&win);
            }
        }
        OverlayClick::WinCtxMaximize(win_id) => {
            if let Some(win) = find_window_by_id(state, &win_id) {
                state.toggle_maximize_window(&win);
            }
        }
        OverlayClick::WinCtxPin(win_id) => {
            if let Some(win) = find_window_by_id(state, &win_id) {
                if !state.workspaces.always_on_top.remove(&win_id) {
                    state.workspaces.always_on_top.insert(win_id);
                    state.space.raise_element(&win, true);
                }
            }
        }
        OverlayClick::WinCtxCenter(win_id) => {
            if let Some(win) = find_window_by_id(state, &win_id) {
                state.focus_window(&win);
                state.center_focused_window();
            }
        }
        OverlayClick::WinCtxNextWs(win_id) => {
            let cur = state.workspaces.window_workspace(&win_id);
            let next_ws = if cur >= state.workspaces.count { 1 } else { cur + 1 };
            state.workspaces.assign_window(win_id, next_ws);
            state.retile_workspace();
            state.refocus_topmost_visible();
            state
                .overlays
                .show_osd("Moved Window", &format!("Workspace {}", next_ws), None);
        }
        OverlayClick::WinCtxClose(win_id) => {
            if let Some(win) = find_window_by_id(state, &win_id) {
                win.close();
            }
        }
        OverlayClick::DesktopIconClick(idx) => {
            // Only interact with desktop icons if no window covers this point
            if state.window_under(pos).is_some() {
                return false;
            }
            if !state.overlays.selected_icons.contains(&idx) {
                state.overlays.selected_icons.clear();
                state.overlays.selected_icons.push(idx);
            }
            state.overlays.dragging_icon = Some(idx);
            state.overlays.drag_anchor_pointer = Some(pos);
            state.overlays.drag_offset = Point::from((0, 0));

            let now = std::time::Instant::now();
            let is_double_click = state
                .overlays
                .last_icon_click
                .map(|(last_idx, last_t)| {
                    last_idx == idx && now.duration_since(last_t).as_millis() <= 420
                })
                .unwrap_or(false);

            if is_double_click {
                state.overlays.last_icon_click = None;
                if let Some(icon) = state.overlays.desktop_icons.get(idx).cloned() {
                    launch_desktop_icon(state, &icon);
                }
            } else {
                state.overlays.last_icon_click = Some((idx, now));
            }
        }
        OverlayClick::IconCtxOpen(idx) => {
            if let Some(icon) = state.overlays.desktop_icons.get(idx).cloned() {
                launch_desktop_icon(state, &icon);
            }
        }
        OverlayClick::IconCtxRename(idx) => {
            state.overlays.begin_renaming_icon(idx);
        }
        OverlayClick::IconCtxPin(idx) => {
            if let Some(icon) = state.overlays.desktop_icons.get(idx).cloned() {
                let exec = match &icon.action {
                    DesktopIconAction::OpenHome => {
                        crate::panel::file_manager_program(&state.panel.default_file_manager)
                    }
                    DesktopIconAction::OpenTerminal => crate::panel::terminal_program(&state.panel.default_terminal),
                    DesktopIconAction::OpenSettings => "okay-settings".to_string(),
                    DesktopIconAction::TakeScreenshot => "grim".to_string(),
                    DesktopIconAction::OpenPath(p) => icon
                        .exec_cmd
                        .clone()
                        .unwrap_or_else(|| {
                            if p.is_dir() {
                                let fm = crate::panel::file_manager_program(&state.panel.default_file_manager);
                                format!("{fm} '{}'", p.display())
                            } else {
                                format!("xdg-open '{}'", p.display())
                            }
                        }),
                };
                if !state.panel.custom_pinned.iter().any(|p| p.name == icon.label) {
                    state.panel.custom_pinned.push(crate::panel::DesktopAppEntry {
                        name: icon.label.clone(),
                        exec,
                        icon_name: icon.icon_name.clone(),
                        category: "Pinned".to_string(),
                    });
                    state.panel.save_full_config(
                        state.pointer_sensitivity,
                        state.natural_scroll,
                        state.animations.enabled,
                        state.animations.speed,
                        state.animations.minimize_effect,
                        &state.settings.xkb_layout,
                    );
                }
                state.overlays.push_notification(
                    "Pinned to Dock",
                    format!("Added '{}' to your Dock", icon.label),
                );
            }
        }
        OverlayClick::IconCtxProperties(idx) => {
            if let Some(icon) = state.overlays.desktop_icons.get(idx).cloned() {
                let (kind_label, path, size_label) = match &icon.action {
                    DesktopIconAction::OpenPath(p) => {
                        let meta = fs::metadata(p).ok();
                        let is_dir = p.is_dir();
                        let k = if is_dir {
                            "Folder (Directory)".to_string()
                        } else if p.extension().and_then(|e| e.to_str()) == Some("desktop") {
                            "Desktop Application Entry".to_string()
                        } else {
                            "File".to_string()
                        };
                        let sz = if is_dir {
                            let count = fs::read_dir(p).map(|rd| rd.count()).unwrap_or(0);
                            format!("{} items inside", count)
                        } else if let Some(m) = meta {
                            let b = m.len();
                            if b >= 1024 * 1024 {
                                format!("{:.2} MiB ({} bytes)", b as f64 / (1024.0 * 1024.0), b)
                            } else if b >= 1024 {
                                format!("{:.1} KiB ({} bytes)", b as f64 / 1024.0, b)
                            } else {
                                format!("{} bytes", b)
                            }
                        } else {
                            "Unknown".to_string()
                        };
                        (k, p.to_string_lossy().into_owned(), sz)
                    }
                    _ => (
                        "Built-in System Shortcut".to_string(),
                        "OKay DE Virtual Desktop".to_string(),
                        "Built-in".to_string(),
                    ),
                };
                state.overlays.properties_modal = Some(PropertiesInfo {
                    name: icon.label,
                    kind_label,
                    path,
                    size_label,
                });
            }
        }
        OverlayClick::IconCtxDelete(idx) => {
            if let Some(icon) = state.overlays.desktop_icons.get(idx).cloned() {
                match &icon.action {
                    DesktopIconAction::OpenPath(p) => {
                        match move_to_trash(p) {
                            Ok(()) => {
                                state.overlays.selected_icons.clear();
                                state.overlays.refresh_desktop_icons();
                                state
                                    .overlays
                                    .push_notification("Moved to Trash", format!("Removed '{}'", icon.label));
                            }
                            Err(e) => {
                                tracing::warn!(path = %p.display(), error = %e, "Failed to move desktop item to Trash");
                                state.overlays.push_notification(
                                    "Couldn't Move to Trash",
                                    format!("'{}': {e}", icon.label),
                                );
                            }
                        }
                    }
                    _ => {
                        state.overlays.push_notification(
                            "System Shortcut",
                            "Built-in desktop shortcuts cannot be deleted",
                        );
                    }
                }
            }
        }
        OverlayClick::ContextNewFolder => {
            state.overlays.begin_creating_folder();
        }
        OverlayClick::ContextOpenTerminal => {
            crate::panel::spawn_terminal(&state.panel.default_terminal, &state.socket_name);
        }
    }
    true
}

/// Handles left-click on any active overlay (context menu, notifications, calendar, clipboard, desktop icons).
pub fn handle_overlays_click(state: &mut OkayState, pos: Point<f64, Logical>) -> bool {
    if state.overlays.locked {
        return true;
    }

    if state.overlays.screenshot_selecting {
        state.overlays.screenshot_start = Some(pos);
        state.overlays.screenshot_current = Some(pos);
        return true;
    }

    if state.overlays.creating_folder.is_some() {
        state.overlays.confirm_creating_folder();
        return true;
    }

    if state.overlays.renaming_icon.is_some() {
        state.overlays.confirm_renaming_icon();
        return true;
    }

    let px = pos.x.round() as i32;
    let py = pos.y.round() as i32;

    if state.overlays.control_center_open {
        if let Some(track) = state.overlays.cc_volume_track {
            if rect_contains(track, px, py) {
                let pct = (((px - track.loc.x) * 100) / track.size.w.max(1)).clamp(0, 100);
                state.panel.set_volume(pct);
                state.overlays.cc_dragging_volume = true;
                return true;
            }
        }
        if let Some(track) = state.overlays.cc_brightness_track {
            if rect_contains(track, px, py) {
                let pct = (((px - track.loc.x) * 100) / track.size.w.max(1)).clamp(0, 100);
                state.panel.set_brightness(pct);
                state.overlays.cc_dragging_brightness = true;
                return true;
            }
        }
    }

    let mut matched: Option<OverlayClick> = None;
    for (rect, action) in state.overlays.hit_regions.iter().rev() {
        if rect_contains(*rect, px, py) {
            matched = Some(action.clone());
            break;
        }
    }

    if let Some(action) = matched {
        return run_overlay_action(state, action, pos);
    }

    if state.overlays.properties_modal.is_some() {
        state.overlays.properties_modal = None;
        return true;
    }
    if state.overlays.overview_open {
        state.overlays.overview_open = false;
        return true;
    }
    if state.overlays.calendar_open {
        state.overlays.calendar_open = false;
    }
    if state.overlays.notif_drawer_open {
        state.overlays.notif_drawer_open = false;
    }
    if state.overlays.clipboard_open {
        state.overlays.clipboard_open = false;
    }
    if state.overlays.control_center_open {
        state.overlays.control_center_open = false;
    }

    false
}

/// Renders topmost overlays: Lockscreen, Alt+Tab switcher, Toasts, Notification Drawer,
/// Calendar Popup, Clipboard Manager, and Desktop Right-Click Context Menu.
pub fn render_top_overlays(
    state: &mut OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<OkayRenderElements> {
    let is_primary = state
        .space
        .outputs()
        .next()
        .map(|o| o == output)
        .unwrap_or(false);
    let Some(output_geo) = state.space.output_geometry(output) else {
        return Vec::new();
    };

    state.overlays.poll_background();
    let _ = is_primary;

    let accent = state.panel.accent_rgb();
    let pal = crate::panel::active_m3_palette();
    let fg_prim = pal.fg_primary();
    let fg_sec = pal.fg_secondary();
    let pill_bg = pal.pill_bg();
    let pill_hov = pal.pill_hover();
    let mut elements = Vec::new();

    // 0. Area Screenshot Drag-to-Select Overlay (`Super + Shift + S`)
    if state.overlays.screenshot_selecting {
        let w = output_geo.size.w.max(320);
        let h = output_geo.size.h.max(240);
        let mut canvas = Canvas::new(w, h);
        canvas.fill_rect(0, 0, w, h, [10, 12, 20, 130]);

        if let (Some(s), Some(c)) = (
            state.overlays.screenshot_start,
            state.overlays.screenshot_current,
        ) {
            let sx = (s.x.round() as i32 - output_geo.loc.x).clamp(0, w);
            let sy = (s.y.round() as i32 - output_geo.loc.y).clamp(0, h);
            let cx = (c.x.round() as i32 - output_geo.loc.x).clamp(0, w);
            let cy = (c.y.round() as i32 - output_geo.loc.y).clamp(0, h);
            let rx = sx.min(cx);
            let ry = sy.min(cy);
            let rw = (sx - cx).abs().max(2);
            let rh = (sy - cy).abs().max(2);

            // Cut out darkened mask inside selection rectangle
            canvas.fill_rect(rx, ry, rw, rh, [0, 0, 0, 0]);
            canvas.stroke_rect(rx, ry, rw, rh, [accent[0], accent[1], accent[2], 245]);

            let dim_txt = format!("{} x {} px", rw, rh);
            let dw = canvas.measure_text_px(&dim_txt, 12.0) + 18;
            let dx = (rx + rw - dw).clamp(8, (w - dw - 8).max(8));
            let dy = if ry >= 34 { ry - 30 } else { ry + rh + 6 };
            canvas.fill_rounded_rect_aa(dx, dy, dw, 24, 7, [20, 22, 34, 235]);
            canvas.draw_text_px(dx + 9, dy + 5, &dim_txt, 12.0, [244, 246, 255, 255]);
        } else {
            let hint = "Drag to capture screen region  •  Esc to cancel";
            let hw = canvas.measure_text_px(hint, 13.0) + 32;
            let hx = (w - hw) / 2;
            canvas.fill_glass_panel(hx, 44, hw, 36, 10);
            canvas.draw_text_px(hx + 16, 54, hint, 13.0, [244, 246, 255, 255]);
        }

        if let Some(elem) = upload_canvas(&canvas, (0, 0), renderer, scale) {
            elements.push(elem);
        }
        return elements;
    }

    // 1. Full-screen Lockscreen (`Super + L`)
    if state.overlays.locked {
        let w = output_geo.size.w.max(320);
        let h = output_geo.size.h.max(240);
        let mut canvas = Canvas::new(w, h);
        canvas.fill_rect(0, 0, w, h, [10, 12, 20, 242]);

        let (time_str, date_str) = current_lock_clock();
        let tw = canvas.measure_text_px(&time_str, 52.0);
        canvas.draw_text_px((w - tw) / 2, (h / 2 - 185).max(32), &time_str, 52.0, [246, 248, 255, 255]);
        let dw = canvas.measure_text_px(&date_str, 16.0);
        canvas.draw_text_px((w - dw) / 2, (h / 2 - 120).max(96), &date_str, 16.0, [186, 194, 220, 235]);

        let card_w = 390;
        let card_h = 196;
        let cx = (w - card_w) / 2;
        let cy = (h - card_h) / 2 + 24;
        canvas.fill_glass_panel(cx, cy, card_w, card_h, 16);

        let user = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
        let user_lbl = format!("Session Locked  •  {}", user);
        let uw = canvas.measure_text_px(&user_lbl, 14.5);
        canvas.draw_text_px(cx + (card_w - uw) / 2, cy + 24, &user_lbl, 14.5, [246, 248, 255, 255]);

        let prompt = if state.overlays.lock_checking() {
            "Checking…"
        } else if state.overlays.lock_error {
            if state.overlays.lock_pin.is_empty() {
                "Incorrect password — try again"
            } else {
                "Incorrect password or PIN — try again"
            }
        } else if state.overlays.lock_pin.is_empty() {
            "Enter your password and press Enter"
        } else {
            "Enter your password or PIN and press Enter"
        };
        // The lock screen is always a dark scene over the wallpaper, so dark-theme tokens apply.
        let lock_pal = crate::panel::MaterialPalette { light_mode: false, ..pal };
        let prompt_col = if state.overlays.lock_error {
            crate::ui::danger(lock_pal)
        } else {
            [176, 184, 210, 240]
        };
        let pw = canvas.measure_text_px(prompt, 12.5);
        canvas.draw_text_px(cx + (card_w - pw) / 2, cy + 56, prompt, 12.5, prompt_col);

        canvas.fill_rounded_rect_aa(cx + 42, cy + 96, card_w - 84, 38, crate::ui::radius::CONTROL, [14, 16, 26, 245]);
        let border_col = if state.overlays.lock_error {
            crate::ui::danger(lock_pal)
        } else {
            [accent[0], accent[1], accent[2], 220]
        };
        canvas.stroke_rounded_rect_aa(cx + 42, cy + 96, card_w - 84, 38, crate::ui::radius::CONTROL, border_col);

        if let Some(msg) = &state.overlays.lock_message {
            let msg = fit_text(&canvas, msg, 11.5, card_w - 40, false);
            let mw = canvas.measure_text_px(&msg, 11.5);
            canvas.draw_text_px(cx + (card_w - mw) / 2, cy + 150, &msg, 11.5, crate::ui::danger(lock_pal));
        }

        if state.overlays.lock_input.is_empty() {
            let ph = if state.overlays.lock_pin.is_empty() { "Password..." } else { "Password / PIN..." };
            canvas.draw_text_px(cx + 58, cy + 108, ph, 12.5, [120, 126, 150, 210]);
        } else {
            let bullets: String = std::iter::repeat('*')
                .take(state.overlays.lock_input.chars().count().min(20))
                .collect();
            canvas.draw_text_px(cx + 58, cy + 105, &bullets, 17.0, [246, 248, 255, 255]);
        }

        if let Some(elem) = upload_canvas(&canvas, (0, 0), renderer, scale) {
            elements.push(elem);
        }
        return elements;
    }

    if !is_primary {
        return elements;
    }

    // 1b. Live Snap Preview Overlay when dragging window near screen edges/corners
    if let Some(snap_rect) = state.overlays.snap_preview {
        let lx = snap_rect.loc.x - output_geo.loc.x;
        // `detect_snap_zone` already returns the outer frame (titlebar included).
        let ly = snap_rect.loc.y - output_geo.loc.y;
        let lw = snap_rect.size.w.max(60);
        let lh = snap_rect.size.h.max(60);
        let mut canvas = Canvas::new(lw, lh);
        canvas.fill_rounded_rect_aa(0, 0, lw, lh, crate::ui::radius::CARD, [accent[0], accent[1], accent[2], 52]);
        canvas.stroke_rounded_rect_aa(0, 0, lw, lh, crate::ui::radius::CARD, [accent[0], accent[1], accent[2], 220]);
        if let Some(elem) = upload_canvas(&canvas, (lx, ly), renderer, scale) {
            elements.push(elem);
        }
    }

    // 1c. Window Overview / Expose (`Super + O`)
    if state.overlays.overview_open {
        let w = output_geo.size.w.max(320);
        let h = output_geo.size.h.max(240);
        let ptr_x = state.pointer_location.x.round() as i32;
        let ptr_y = state.pointer_location.y.round() as i32;

        let mut canvas = Canvas::new(w, h);
        canvas.fill_rect(0, 0, w, h, [12, 14, 22, 185]);

        let wins: Vec<(ObjectId, String, usize, bool, bool)> = state
            .space
            .elements()
            .filter_map(|win| {
                let id = win.surface_id()?;
                let ws = state.workspaces.window_workspace(&id);
                let is_min = state.workspaces.is_minimized(win);
                let is_focused = !is_min && state.focused_window().as_ref() == Some(win);
                Some((id, window_title_str(win), ws, is_focused, is_min))
            })
            .collect();

        let header = format!("Window Overview  ({} open)  •  Click to focus or Esc to close", wins.len());
        let hw = canvas.measure_text_px(&header, 15.0);
        canvas.draw_text_px((w - hw) / 2, state.panel.topbar_h() + 24, &header, 15.0, [244, 246, 255, 255]);

        if wins.is_empty() {
            let empty_msg = "No windows currently open";
            let ew = canvas.measure_text_px(empty_msg, 14.0);
            canvas.draw_text_px((w - ew) / 2, h / 2, empty_msg, 14.0, [172, 180, 206, 235]);
        } else {
            let cols = (wins.len() as i32).clamp(1, 3);
            let card_w = 260;
            let card_h = 152;
            let gap = 18;
            let rows = (wins.len() as i32 + cols - 1) / cols;
            let total_w = cols * card_w + (cols - 1) * gap;
            let total_h = rows * card_h + (rows - 1) * gap;
            let x0 = (w - total_w) / 2;
            let y0 = ((h - total_h) / 2).max(state.panel.topbar_h() + 64);

            for (i, (wid, title, ws, is_focused, is_min)) in wins.into_iter().enumerate() {
                let c = i as i32 % cols;
                let r = i as i32 / cols;
                let cx = x0 + c * (card_w + gap);
                let cy = y0 + r * (card_h + gap);

                let card_rect = Rectangle::new(
                    (output_geo.loc.x + cx, output_geo.loc.y + cy).into(),
                    (card_w, card_h).into(),
                );
                let close_rect = Rectangle::new(
                    (output_geo.loc.x + cx + card_w - 30, output_geo.loc.y + cy + 10).into(),
                    (20, 20).into(),
                );

                let hovered = rect_contains(card_rect, ptr_x, ptr_y);
                let card_bg = if *(&is_focused) {
                    [accent[0], accent[1], accent[2], 62]
                } else if hovered {
                    [255, 255, 255, 34]
                } else {
                    [24, 26, 38, 232]
                };
                canvas.fill_glass_panel(cx, cy, card_w, card_h, crate::ui::radius::CARD);
                canvas.fill_rounded_rect_aa(cx + 2, cy + 2, card_w - 4, card_h - 4, 12, card_bg);
                if is_focused || hovered {
                    canvas.stroke_rounded_rect_aa(cx, cy, card_w, card_h, 14, [accent[0], accent[1], accent[2], 210]);
                }

                let kind = crate::icons::VectorIconKind::from_hint(&title, &title, false);
                crate::icons::draw_app_icon(&mut canvas, cx + 16, cy + 16, 40, Some(&title), kind);

                let ws_badge = if is_min {
                    format!("Desktop {} · Minimized", ws)
                } else {
                    format!("Desktop {}", ws)
                };
                let bw = canvas.measure_text_px(&ws_badge, 11.0) + 12;
                canvas.fill_rounded_rect_aa(cx + 68, cy + 20, bw, 20, 6, [255, 255, 255, 20]);
                canvas.draw_text_px(cx + 74, cy + 24, &ws_badge, 11.0, [196, 204, 228, 245]);

                let close_hovered = rect_contains(close_rect, ptr_x, ptr_y);
                let cbg = if close_hovered {
                    crate::panel::CLOSE_BUTTON_RED
                } else {
                    [255, 255, 255, 22]
                };
                canvas.fill_circle_aa((cx + card_w - 20) as f32, (cy + 20) as f32, 10.0, cbg);
                canvas.draw_text_px(cx + card_w - 23, cy + 13, "x", 11.5, [246, 248, 255, 255]);

                let short_t: String = title.chars().take(24).collect();
                canvas.draw_text_px(cx + 16, cy + 78, &short_t, 13.5, [244, 246, 255, 255]);
                let sub = if is_focused {
                    "Currently Focused"
                } else if is_min {
                    "Minimized in Dock"
                } else {
                    "Click to Switch"
                };
                canvas.draw_text_px(cx + 16, cy + 104, sub, 11.5, [164, 172, 198, 230]);

                state
                    .overlays
                    .hit_regions
                    .push((card_rect, OverlayClick::OverviewFocus(wid.clone())));
                state
                    .overlays
                    .hit_regions
                    .push((close_rect, OverlayClick::OverviewClose(wid)));
            }
        }

        state.overlays.hit_regions.insert(
            0,
            (output_geo, OverlayClick::OverviewDismiss),
        );

        if let Some(elem) = upload_canvas(&canvas, (0, 0), renderer, scale) {
            elements.push(elem);
        }
    }

    // 2e. File / Folder Properties Modal Card
    if let Some(ref props) = state.overlays.properties_modal {
        let pw = 380;
        let ph = 226;
        let px = (output_geo.size.w - pw) / 2;
        let py = (output_geo.size.h - ph) / 2;
        let ptr_x = state.pointer_location.x.round() as i32;
        let ptr_y = state.pointer_location.y.round() as i32;

        let mut canvas = Canvas::new(pw, ph);
        canvas.fill_frosted_backdrop_panel(0, 0, pw, ph, crate::ui::radius::PANEL);
        canvas.draw_text_px(18, 14, "Properties", 15.0, fg_prim);

        let close_rect = Rectangle::new(
            (output_geo.loc.x + px + pw - 74, output_geo.loc.y + py + 12).into(),
            (58, 24).into(),
        );
        let cbg = if rect_contains(close_rect, ptr_x, ptr_y) {
            [accent[0], accent[1], accent[2], 74]
        } else {
            pill_bg
        };
        canvas.fill_rounded_rect_aa(pw - 74, 12, 58, 24, 7, cbg);
        canvas.draw_text_px(pw - 60, 16, "Close", 11.5, fg_prim);
        state
            .overlays
            .hit_regions
            .push((close_rect, OverlayClick::CloseProperties));

        let rows = [
            ("Name", props.name.as_str()),
            ("Type", props.kind_label.as_str()),
            ("Size", props.size_label.as_str()),
            ("Location", props.path.as_str()),
        ];
        for (i, (k, v)) in rows.into_iter().enumerate() {
            let ry = 52 + i as i32 * 40;
            canvas.fill_rounded_rect_aa(14, ry, pw - 28, 34, 8, pill_bg);
            canvas.draw_text_px(24, ry + 10, k, 12.0, fg_sec);
            let val: String = v.chars().take(34).collect();
            canvas.draw_text_px(108, ry + 10, &val, 12.0, fg_prim);
        }

        if let Some(elem) = upload_canvas(&canvas, (px, py), renderer, scale) {
            elements.push(elem);
            if let Some(sh) = crate::render::panel_backdrop_element(
                state,
                renderer,
                output,
                scale,
                "properties",
                Rectangle::new((px, py).into(), (pw, ph).into()),
                crate::ui::radius::PANEL as f32,
                1.0,
            ) {
                elements.push(sh);
            }
        }
    }

    // 3. Alt+Tab Window Switcher Overlay (with app icons & workspace badges)
    if state.overlays.alttab_visible_until.is_some() {
        let mut wins: Vec<(String, usize, bool, bool)> = state
            .space
            .elements()
            .filter(|w| state.workspaces.is_on_active_workspace(w))
            .map(|w| {
                let is_min = state.workspaces.is_minimized(w);
                let is_focused = !is_min && state.focused_window().as_ref() == Some(w);
                let ws = w
                    .surface_id()
                    .map(|id| state.workspaces.window_workspace(&id))
                    .unwrap_or(state.workspaces.active);
                (window_title_str(w), ws, is_focused, is_min)
            })
            .collect();
        wins.reverse();

        if !wins.is_empty() {
            let sw = 420;
            let sh = 54 + wins.len() as i32 * 40;
            let sx = (output_geo.size.w - sw) / 2;
            let sy = (output_geo.size.h - sh) / 2;
            let mut canvas = Canvas::new(sw, sh);
            canvas.fill_frosted_backdrop_panel(0, 0, sw, sh, crate::ui::radius::PANEL);
            canvas.draw_text_px(
                16,
                14,
                "Window Switcher (Alt+Tab)",
                14.0,
                fg_prim,
            );

            for (i, (title, ws, focused, is_min)) in wins.iter().enumerate() {
                let ry = 44 + i as i32 * 38;
                let bg = if *focused {
                    [accent[0], accent[1], accent[2], 230]
                } else {
                    pill_bg
                };
                let fg = if *focused {
                    contrast_fg(accent)
                } else {
                    fg_prim
                };
                canvas.fill_rounded_rect_aa(12, ry, sw - 24, 34, 9, bg);
                let kind = crate::icons::VectorIconKind::from_hint(title, title, false);
                crate::icons::draw_app_icon(&mut canvas, 18, ry + 5, 24, Some(title), kind);

                let short: String = title.chars().take(30).collect();
                canvas.draw_text_px(50, ry + 9, &short, 13.0, fg);

                let tag = if *is_min {
                    format!("Desktop {} · Minimized", ws)
                } else {
                    format!("Desktop {}", ws)
                };
                let tw = canvas.measure_text_px(&tag, 11.0);
                canvas.draw_text_px(sw - 22 - tw, ry + 10, &tag, 11.0, fg);
            }

            if let Some(elem) = upload_canvas(&canvas, (sx, sy), renderer, scale) {
                elements.push(elem);
                if let Some(sh) = crate::render::panel_backdrop_element(
                    state,
                    renderer,
                    output,
                    scale,
                    "alttab",
                    Rectangle::new((sx, sy).into(), (sw, sh).into()),
                    crate::ui::radius::PANEL as f32,
                    1.0,
                ) {
                    elements.push(sh);
                }
            }
        }
    }

    // 4. Clipboard History Manager (`Super + V`) with Search, Delete & Clear All (last 15 items)
    if state.overlays.clipboard_open {
        let q = state.overlays.clipboard_search.trim().to_lowercase();
        let filtered: Vec<(usize, &String)> = state
            .overlays
            .clipboard_items
            .iter()
            .enumerate()
            .filter(|(_, item)| q.is_empty() || item.to_lowercase().contains(&q))
            .collect();
        let cw = 420;
        let ch = 108 + (filtered.len().max(1) as i32 * 36).min(15 * 36);
        let cx = (output_geo.size.w - cw) / 2;
        let cy = (output_geo.size.h - ch) / 2;
        let ptr_x = state.pointer_location.x.round() as i32;
        let ptr_y = state.pointer_location.y.round() as i32;

        let mut canvas = Canvas::new(cw, ch);
        canvas.fill_frosted_backdrop_panel(0, 0, cw, ch, crate::ui::radius::PANEL);
        canvas.draw_text_px(
            16,
            14,
            "Clipboard History (Super+V)",
            14.5,
            fg_prim,
        );

        let clear_rect = Rectangle::new(
            (output_geo.loc.x + cx + cw - 82, output_geo.loc.y + cy + 12).into(),
            (68, 22).into(),
        );
        let clear_bg = if rect_contains(clear_rect, ptr_x, ptr_y) {
            crate::ui::with_alpha(crate::ui::danger(pal), 185)
        } else {
            pill_bg
        };
        canvas.fill_rounded_rect_aa(cw - 82, 12, 68, 22, 6, clear_bg);
        canvas.draw_text_px(cw - 71, 16, "Clear All", 11.0, fg_prim);
        state
            .overlays
            .hit_regions
            .push((clear_rect, OverlayClick::ClearClipboard));

        // Search input box
        canvas.fill_rounded_rect_aa(12, 42, cw - 24, 28, 8, pill_bg);
        let search_txt = if state.overlays.clipboard_search.is_empty() {
            "Type to filter clipboard...".to_string()
        } else {
            format!("Search: {}", state.overlays.clipboard_search)
        };
        let search_col = if state.overlays.clipboard_search.is_empty() {
            fg_sec
        } else {
            fg_prim
        };
        canvas.draw_text_px(22, 49, &search_txt, 12.0, search_col);

        if filtered.is_empty() {
            canvas.draw_text_px(18, 84, "No matching clipboard entries", 12.5, fg_sec);
        } else {
            for (row_i, (orig_idx, item)) in filtered.into_iter().take(15).enumerate() {
                let iy = 78 + row_i as i32 * 36;
                let row_rect = Rectangle::new(
                    (output_geo.loc.x + cx + 12, output_geo.loc.y + cy + iy).into(),
                    (cw - 52, 30).into(),
                );
                let del_rect = Rectangle::new(
                    (output_geo.loc.x + cx + cw - 36, output_geo.loc.y + cy + iy + 3).into(),
                    (24, 24).into(),
                );
                let hovered = rect_contains(row_rect, ptr_x, ptr_y);
                let row_bg = if hovered {
                    [accent[0], accent[1], accent[2], 54]
                } else {
                    pill_bg
                };
                canvas.fill_rounded_rect_aa(12, iy, cw - 24, 30, 8, row_bg);
                if hovered || orig_idx == 0 {
                    canvas.fill_rounded_rect_aa(14, iy + 5, 3, 20, 2, [accent[0], accent[1], accent[2], 235]);
                }
                let short: String = item.chars().take(40).collect();
                canvas.draw_text_px(24, iy + 7, &short, 12.5, fg_prim);

                let del_hovered = rect_contains(del_rect, ptr_x, ptr_y);
                let dbg = if del_hovered {
                    crate::ui::with_alpha(crate::ui::danger(pal), 220)
                } else {
                    pill_bg
                };
                canvas.fill_rounded_rect_aa(cw - 36, iy + 3, 24, 24, 6, dbg);
                canvas.draw_text_px(cw - 27, iy + 8, "x", 11.5, fg_prim);

                state
                    .overlays
                    .hit_regions
                    .push((row_rect, OverlayClick::SelectClipboard(orig_idx)));
                state
                    .overlays
                    .hit_regions
                    .push((del_rect, OverlayClick::DeleteClipboard(orig_idx)));
            }
        }

        if let Some(elem) = upload_canvas(&canvas, (cx, cy), renderer, scale) {
            elements.push(elem);
            if let Some(sh) = crate::render::panel_backdrop_element(
                state,
                renderer,
                output,
                scale,
                "clipboard",
                Rectangle::new((cx, cy).into(), (cw, ch).into()),
                crate::ui::radius::PANEL as f32,
                1.0,
            ) {
                elements.push(sh);
            }
        }
    }

    // 4b. Topbar CPU / RAM Top-5 Processes Popup with Quick Kill
    {
        let sysmon_open = state.overlays.sysmon_popup_open;
        let popover_frame = if sysmon_open {
            let sw = 360;
            let rows = state.overlays.top_processes.len().max(1) as i32;
            let sh_h = 62 + rows * 34;
            let sx = (output_geo.size.w - sw - 120).max(16);
            let sy = state.panel.topbar_h() + 8;
            let ptr_x = state.pointer_location.x.round() as i32;
            let ptr_y = state.pointer_location.y.round() as i32;

            let mut canvas = Canvas::new(sw, sh_h);
            canvas.fill_frosted_backdrop_panel(0, 0, sw, sh_h, crate::ui::radius::PANEL);
            let hdr = format!(
                "Top Processes (CPU {}% · RAM {}%)",
                state.panel.cpu_usage_pct, state.panel.ram_usage_pct
            );
            canvas.draw_text_px(14, 14, &hdr, 13.5, fg_prim);

            let close_r = Rectangle::new(
                (output_geo.loc.x + sx + sw - 34, output_geo.loc.y + sy + 10).into(),
                (22, 22).into(),
            );
            canvas.fill_rounded_rect_aa(sw - 34, 10, 22, 22, 6, pill_bg);
            canvas.draw_text_px(sw - 27, 14, "x", 11.5, fg_prim);
            state.overlays.hit_regions.push((close_r, OverlayClick::CloseSysMon));

            if state.overlays.top_processes.is_empty() {
                canvas.draw_text_px(16, 48, "Loading top processes...", 12.0, fg_sec);
            } else {
                for (idx, p) in state.overlays.top_processes.iter().take(5).enumerate() {
                    let ry = 46 + idx as i32 * 34;
                    canvas.fill_rounded_rect_aa(12, ry, sw - 24, 28, 7, pill_bg);
                    let line = format!("{}  CPU:{}%  MEM:{}%", p.name, p.cpu, p.mem);
                    let short: String = line.chars().take(34).collect();
                    canvas.draw_text_px(18, ry + 7, &short, 11.5, fg_prim);

                    let kill_r = Rectangle::new(
                        (output_geo.loc.x + sx + sw - 58, output_geo.loc.y + sy + ry + 3).into(),
                        (40, 22).into(),
                    );
                    let kbg = if rect_contains(kill_r, ptr_x, ptr_y) {
                        crate::ui::with_alpha(crate::ui::danger(pal), 220)
                    } else {
                        crate::ui::with_alpha(crate::ui::danger(pal), 135)
                    };
                    canvas.fill_rounded_rect_aa(sw - 58, ry + 3, 40, 22, 6, kbg);
                    canvas.draw_text_px(sw - 49, ry + 7, "Kill", 11.0, [255, 255, 255, 255]);
                    state.overlays.hit_regions.push((kill_r, OverlayClick::KillProcess(p.pid)));
                }
            }

            let (anchor_x, anchor_y) =
                topbar_anchor(state, output_geo, state.panel.topbar_sysmon_rect.map(|r| r.loc.x + r.size.w / 2), sx + sw / 2);
            Some(crate::popover::PopoverFrame::new(
                std::mem::take(&mut canvas.pixels),
                sw,
                sh_h,
                (sx, sy),
                anchor_x,
                anchor_y,
                16.0,
            ))
        } else {
            None
        };
        let anim_t = state.animations.step_popover("sysmon_popup", sysmon_open);
        elements.extend(crate::popover::topbar_popover_elements(
            state,
            renderer,
            output,
            scale,
            "sysmon_popup",
            popover_frame,
            anim_t,
        ));
    }

    // 5. Real Calendar Popup (leap-year accurate weekday layout + month navigation)
    {
        let popover_frame = if state.overlays.calendar_open {
            let cal_w = 286;
            let cal_h = 282;
            let cal_x = (output_geo.size.w - cal_w - 12).max(8);
            let cal_y = if state.panel.dock_mode || state.panel.panel_top {
                state.panel.topbar_h() + 8
            } else {
                (output_geo.size.h - 36 - cal_h - 8).max(8)
            };
            let ptr_x = state.pointer_location.x.round() as i32;
            let ptr_y = state.pointer_location.y.round() as i32;

            let mut canvas = Canvas::new(cal_w, cal_h);
            canvas.fill_frosted_backdrop_panel(0, 0, cal_w, cal_h, crate::ui::radius::PANEL);

            let (date_header, start_mon_0, days_in_month, today_opt) =
                calendar_grid_info(state.overlays.cal_month_offset);
            canvas.draw_text_px(16, 14, &date_header, 14.0, fg_prim);

            let prev_rect = Rectangle::new(
                (output_geo.loc.x + cal_x + cal_w - 94, output_geo.loc.y + cal_y + 11).into(),
                (24, 22).into(),
            );
            let today_rect = Rectangle::new(
                (output_geo.loc.x + cal_x + cal_w - 66, output_geo.loc.y + cal_y + 11).into(),
                (26, 22).into(),
            );
            let next_rect = Rectangle::new(
                (output_geo.loc.x + cal_x + cal_w - 36, output_geo.loc.y + cal_y + 11).into(),
                (24, 22).into(),
            );

            for (r, x_off, lbl, act) in [
                (prev_rect, cal_w - 94, "<", OverlayClick::CalPrevMonth),
                (today_rect, cal_w - 66, "•", OverlayClick::CalToday),
                (next_rect, cal_w - 36, ">", OverlayClick::CalNextMonth),
            ] {
                let bg = if rect_contains(r, ptr_x, ptr_y) {
                    [accent[0], accent[1], accent[2], 78]
                } else {
                    pill_bg
                };
                canvas.fill_rounded_rect_aa(x_off, 11, r.size.w, 22, 6, bg);
                canvas.draw_text_px(x_off + (r.size.w - 6) / 2, 15, lbl, 11.5, fg_prim);
                state.overlays.hit_regions.push((r, act));
            }

            canvas.fill_rounded_rect_aa(12, 42, cal_w - 24, 24, 6, pill_bg);
            canvas.draw_text_px(
                20,
                47,
                "Mo   Tu   We   Th   Fr   Sa   Su",
                12.0,
                fg_sec,
            );

            for day in 1..=days_in_month {
                let slot = start_mon_0 + (day - 1);
                let col = slot % 7;
                let row = slot / 7;
                let dx = 18 + col * 36;
                let dy = 74 + row * 31;
                let is_today = today_opt == Some(day);
                if is_today {
                    canvas.fill_rounded_rect_aa(dx - 4, dy - 3, 28, 24, 7, [accent[0], accent[1], accent[2], 240]);
                    canvas.draw_text_px(dx + 2, dy, &format!("{:2}", day), 12.5, contrast_fg(accent));
                } else {
                    let col_fg = if col >= 5 { fg_sec } else { fg_prim };
                    canvas.draw_text_px(dx + 2, dy, &format!("{:2}", day), 12.5, col_fg);
                }
            }

            state.overlays.hit_regions.insert(
                0,
                (
                    Rectangle::new(
                        (output_geo.loc.x + cal_x, output_geo.loc.y + cal_y).into(),
                        (cal_w, cal_h).into(),
                    ),
                    OverlayClick::CloseCalendar,
                ),
            );

            let (anchor_x, anchor_y) = topbar_anchor(state, output_geo, state.panel.topbar_clock_rect.map(|r| r.loc.x + r.size.w / 2), cal_x + cal_w - 64);
            Some(crate::popover::PopoverFrame::new(
                std::mem::take(&mut canvas.pixels),
                cal_w,
                cal_h,
                (cal_x, cal_y),
                anchor_x,
                anchor_y,
                crate::ui::radius::PANEL as f32,
            ))
        } else {
            None
        };
        let anim_t = state.animations.calendar_open_anim;
        elements.extend(crate::popover::topbar_popover_elements(
            state,
            renderer,
            output,
            scale,
            "calendar",
            popover_frame,
            anim_t,
        ));
    }

    // 6. Notification Center Drawer
    {
        let popover_frame = if state.overlays.notif_drawer_open {
            use crate::ui::{space, text};
            let nw = 360;
            let card_w = nw - space::S * 2;
            let header_h = 48;
            let probe = Canvas::new(1, 1);
            let prepared: Vec<(Notification, NoteLayout)> = state
                .overlays
                .history
                .iter()
                .take(4)
                .map(|n| (n.clone(), layout_note(&probe, n, card_w, 3, NOTE_CLOSE_W)))
                .collect();
            let cards_h: i32 = prepared.iter().map(|(_, l)| l.h + space::XS).sum();
            let nh = if prepared.is_empty() {
                header_h + 56
            } else {
                (header_h + cards_h - space::XS + space::S).clamp(140, 460)
            };
            let nx = (output_geo.size.w - nw - space::S).max(8);
            let ny = if state.panel.dock_mode || state.panel.panel_top {
                state.panel.topbar_h() + space::XS
            } else {
                (output_geo.size.h - 36 - nh - space::XS).max(8)
            };
            let ptr_x = state.pointer_location.x.round() as i32;
            let ptr_y = state.pointer_location.y.round() as i32;
            let origin = (output_geo.loc.x + nx, output_geo.loc.y + ny);

            let mut canvas = Canvas::new(nw, nh);
            canvas.fill_frosted_backdrop_panel(0, 0, nw, nh, crate::ui::radius::PANEL);
            canvas.draw_text_bold_px(space::M, crate::ui::text_y(0, header_h, text::HEADER), "Notifications", text::HEADER, fg_prim);

            if !prepared.is_empty() {
                // "Clear" as a quiet text button on the title's center line.
                let lbl = "Clear All";
                let bw = canvas.measure_text_px(lbl, text::CAPTION) + space::S * 2;
                let bh = crate::ui::size::CONTROL;
                let (bx, by) = (nw - space::S - bw, (header_h - bh) / 2);
                let clear_rect = Rectangle::new((origin.0 + bx, origin.1 + by).into(), (bw, bh).into());
                let hovered = rect_contains(clear_rect, ptr_x, ptr_y);
                canvas.fill_rounded_rect_aa(bx, by, bw, bh, crate::ui::radius::CONTROL, if hovered { crate::ui::control_hover(pal) } else { crate::ui::control_fill(pal) });
                canvas.draw_text_px(bx + space::S, crate::ui::text_y(by, bh, text::CAPTION), lbl, text::CAPTION, fg_prim);
                state.overlays.hit_regions.push((clear_rect, OverlayClick::ClearNotifications));
            }

            if prepared.is_empty() {
                let msg = "No notifications";
                let mw = canvas.measure_text_px(msg, text::LABEL);
                canvas.draw_text_px((nw - mw) / 2, header_h + 14, msg, text::LABEL, fg_sec);
            } else {
                let mut iy = header_h;
                for (note, layout) in prepared {
                    if iy + layout.h > nh - space::S {
                        break;
                    }
                    draw_note_card(&mut canvas, space::S, iy, card_w, &note, &layout, pal, true);

                    // Close (×) aligned with the title line.
                    let (cx_btn, cy_btn) = (space::S + card_w - space::XS - 20, iy + space::S - 2);
                    let close_rect = Rectangle::new((origin.0 + cx_btn, origin.1 + cy_btn).into(), (20, 20).into());
                    if rect_contains(close_rect, ptr_x, ptr_y) {
                        canvas.fill_rounded_rect_aa(cx_btn, cy_btn, 20, 20, 10, pill_hov);
                    }
                    let (gx, gy) = ((cx_btn + 10) as f32, (cy_btn + 10) as f32);
                    crate::icons::draw_thick_line(&mut canvas, gx - 3.5, gy - 3.5, gx + 3.5, gy + 3.5, 0.6, fg_sec);
                    crate::icons::draw_thick_line(&mut canvas, gx + 3.5, gy - 3.5, gx - 3.5, gy + 3.5, 0.6, fg_sec);
                    state.overlays.hit_regions.push((close_rect, OverlayClick::DismissNotification(note.id)));

                    if layout.has_buttons {
                        let tx = space::S + layout.text_x;
                        draw_action_buttons(
                            &mut canvas,
                            &note,
                            (tx, iy + layout.h - space::S - crate::ui::size::CONTROL),
                            card_w - layout.text_x - space::S,
                            origin,
                            &mut state.overlays.hit_regions,
                            crate::ui::control_fill(pal),
                            fg_prim,
                        );
                    }
                    iy += layout.h + space::XS;
                }
            }

            let (anchor_x, anchor_y) = topbar_anchor(state, output_geo, state.panel.topbar_notif_anchor_x, nx + nw - 110);
            Some(crate::popover::PopoverFrame::new(
                std::mem::take(&mut canvas.pixels),
                nw,
                nh,
                (nx, ny),
                anchor_x,
                anchor_y,
                crate::ui::radius::PANEL as f32,
            ))
        } else {
            None
        };
        let anim_t = state.animations.notif_open_anim;
        elements.extend(crate::popover::topbar_popover_elements(
            state,
            renderer,
            output,
            scale,
            "notif_drawer",
            popover_frame,
            anim_t,
        ));
    }

    // 6b. macOS-style Control Center: modular tile grid.
    //   ┌ Connectivity (Wi-Fi / Bluetooth / AdShield) ┐┌ Dark Mode (wide)        ┐
    //   │                                             │├ Layout ┐┌ Minimize Effect ┐
    //   └─────────────────────────────────────────────┘└────────┘└─────────────────┘
    //   [ expanded Wi-Fi / Bluetooth list (optional, full width) ]
    //   [ Display: brightness slider (full width)                ]
    //   [ Sound: volume slider (full width)                      ]
    //   [ System Settings…                                       ]
    {
        let popover_frame = if state.overlays.control_center_open {
            let wifi_expanded = state.overlays.cc_wifi_expanded;
            let bt_expanded = state.overlays.cc_bt_expanded;
            let list_rows = if wifi_expanded {
                state.settings.wifi_networks.len().clamp(1, 5) as i32
            } else if bt_expanded {
                state.settings.bt_devices.len().clamp(1, 5) as i32
            } else {
                0
            };
            let extra_h = if wifi_expanded || bt_expanded {
                36 + list_rows * 32 + space::S
            } else {
                0
            };

            use crate::ui::{radius, space, text};
            const PAD: i32 = space::S;
            const GAP: i32 = space::S;
            const GRID_H: i32 = 144;
            const SLIDER_H: i32 = 64;
            const SETTINGS_ROW_H: i32 = 40;
            let cc_w = 360;
            let cc_h = PAD + GRID_H + GAP + extra_h + SLIDER_H + GAP + SLIDER_H + GAP + SETTINGS_ROW_H + PAD;
            let cc_x = (output_geo.size.w - cc_w - 12).max(8);
            let cc_y = if state.panel.dock_mode || state.panel.panel_top {
                state.panel.topbar_h() + space::XS
            } else {
                (output_geo.size.h - 36 - cc_h - space::XS).max(8)
            };
            let ptr_x = state.pointer_location.x.round() as i32;
            let ptr_y = state.pointer_location.y.round() as i32;
            let to_global = |x: i32, y: i32, w: i32, h: i32| -> Rectangle<i32, Logical> {
                Rectangle::new(
                    (output_geo.loc.x + cc_x + x, output_geo.loc.y + cc_y + y).into(),
                    (w, h).into(),
                )
            };
            let accent_fill = [accent[0], accent[1], accent[2], 240];
            let on_accent = contrast_fg(accent);

            let mut canvas = Canvas::new(cc_w, cc_h);
            canvas.fill_frosted_backdrop_panel(0, 0, cc_w, cc_h, radius::PANEL);

            let col_w = (cc_w - PAD * 2 - GAP) / 2;
            let left_x = PAD;
            let right_x = PAD + col_w + GAP;
            let grid_y = PAD;

            // ---- Connectivity module (left) ----
            crate::ui::draw_card(&mut canvas, left_x, grid_y, col_w, GRID_H, radius::CARD);
            let wifi_on = !state.settings.wifi_status.to_lowercase().contains("off");
            let adshield_sub = if state.adshield.enabled {
                format!("{} blocked", state.adshield.blocked_count)
            } else {
                "Off".to_string()
            };
            let conn_rows: [(&str, String, bool, OverlayClick, Option<(bool, OverlayClick)>); 3] = [
                (
                    "Wi-Fi",
                    if wifi_on { "On".to_string() } else { "Off".to_string() },
                    wifi_on,
                    OverlayClick::ControlToggleWifi,
                    Some((wifi_expanded, OverlayClick::ControlExpandWifi)),
                ),
                (
                    "Bluetooth",
                    if state.settings.bt_powered { "On".to_string() } else { "Off".to_string() },
                    state.settings.bt_powered,
                    OverlayClick::ControlToggleBt,
                    Some((bt_expanded, OverlayClick::ControlExpandBt)),
                ),
                (
                    "AdShield",
                    adshield_sub,
                    state.adshield.enabled,
                    OverlayClick::ControlToggleAdShield,
                    None,
                ),
            ];
            let row_h = (GRID_H - space::XS * 2) / 3;
            for (i, (lbl, sub, active, act, expand_opt)) in conn_rows.into_iter().enumerate() {
                let ry = grid_y + space::XS + i as i32 * row_h;
                let chev_w = if expand_opt.is_some() { 24 } else { 0 };
                let main_w = col_w - 12 - chev_w;
                let row_rect = to_global(left_x + 6, ry, main_w, row_h);
                if rect_contains(row_rect, ptr_x, ptr_y) {
                    canvas.fill_rounded_rect_aa(left_x + 6, ry + 2, main_w, row_h - 4, radius::CONTROL, pill_hov);
                }
                let icx = (left_x + 22) as f32;
                let icy = (ry + row_h / 2) as f32;
                canvas.fill_circle_aa(icx, icy, 13.0, if active { accent_fill } else { pill_hov });
                let ifg = if active { on_accent } else { fg_prim };
                match i {
                    0 => crate::icons::draw_wifi_glyph(&mut canvas, icx, icy + 5.0, 0.9, ifg),
                    1 => crate::icons::draw_bluetooth_glyph(&mut canvas, icx, icy, 0.95, ifg),
                    _ => crate::icons::draw_shield_glyph(&mut canvas, icx, icy, active, 0.95, ifg),
                }
                let text_x = left_x + 22 + 13 + space::S - 2;
                let text_w = main_w - (text_x - left_x);
                let (ty1, ty2) = cc_two_line_y(ry + row_h / 2);
                canvas.draw_text_bold_px(text_x, ty1, &canvas.ellipsize_bold(lbl, CC_TITLE, text_w), CC_TITLE, fg_prim);
                canvas.draw_text_px(text_x, ty2, &canvas.ellipsize(&sub, CC_SUB, text_w), CC_SUB, fg_sec);
                state.overlays.hit_regions.push((row_rect, act));

                if let Some((is_exp, exp_act)) = expand_opt {
                    let ex = left_x + col_w - 6 - chev_w;
                    let exp_rect = to_global(ex, ry + (row_h - 26) / 2, chev_w, 26);
                    if is_exp || rect_contains(exp_rect, ptr_x, ptr_y) {
                        canvas.fill_rounded_rect_aa(ex, ry + (row_h - 26) / 2, chev_w, 26, radius::CONTROL, pill_hov);
                    }
                    let gx = (ex + chev_w / 2) as f32;
                    if is_exp {
                        crate::icons::draw_thick_line(&mut canvas, gx - 4.0, icy - 2.0, gx, icy + 2.0, 0.9, fg_prim);
                        crate::icons::draw_thick_line(&mut canvas, gx, icy + 2.0, gx + 4.0, icy - 2.0, 0.9, fg_prim);
                    } else {
                        crate::icons::draw_thick_line(&mut canvas, gx - 2.0, icy - 4.0, gx + 2.0, icy, 0.9, fg_prim);
                        crate::icons::draw_thick_line(&mut canvas, gx + 2.0, icy, gx - 2.0, icy + 4.0, 0.9, fg_prim);
                    }
                    state.overlays.hit_regions.push((exp_rect, exp_act));
                }
            }

            // ---- Right column: Dark Mode (wide), then Layout + Minimize Effect ----
            let tile_h = (GRID_H - GAP) / 2;
            let dark = !state.panel.light_mode;
            let dm_rect = to_global(right_x, grid_y, col_w, tile_h);
            crate::ui::draw_card(&mut canvas, right_x, grid_y, col_w, tile_h, radius::CARD);
            if rect_contains(dm_rect, ptr_x, ptr_y) {
                canvas.fill_rounded_rect_aa(right_x, grid_y, col_w, tile_h, radius::CARD, pill_bg);
            }
            let dcx = (right_x + space::S + 13) as f32;
            let dcy = (grid_y + tile_h / 2) as f32;
            canvas.fill_circle_aa(dcx, dcy, 13.0, if dark { accent_fill } else { pill_hov });
            if dark {
                crate::icons::draw_moon_glyph(&mut canvas, dcx, dcy, 0.95, on_accent);
            } else {
                crate::icons::draw_sun_glyph(&mut canvas, dcx, dcy, 0.95, fg_prim);
            }
            let (ty1, ty2) = cc_two_line_y(grid_y + tile_h / 2);
            let dm_tx = right_x + space::S + 26 + space::S - 2;
            canvas.draw_text_bold_px(dm_tx, ty1, "Dark Mode", CC_TITLE, fg_prim);
            canvas.draw_text_px(dm_tx, ty2, if dark { "On" } else { "Off" }, CC_SUB, fg_sec);
            state.overlays.hit_regions.push((dm_rect, OverlayClick::ControlToggleLightMode));

            let small_w = (col_w - GAP) / 2;
            let small_y = grid_y + tile_h + GAP;
            let layout = state.workspaces.active_layout();
            let layout_lbl = match layout {
                crate::state::LayoutMode::Floating => "Floating",
                crate::state::LayoutMode::MasterStack => "Stack",
                crate::state::LayoutMode::Dwindle => "Dwindle",
            };
            let fx_lbl = match state.animations.minimize_effect {
                crate::animation::MinimizeEffect::MagicLamp => "Genie",
                crate::animation::MinimizeEffect::ScaleGlide => "Scale",
                crate::animation::MinimizeEffect::Off => "Off",
            };
            let small_tiles = [
                ("Layout", layout_lbl, state.workspaces.tiling_enabled(), OverlayClick::ControlToggleTiling),
                (
                    "Minimize",
                    fx_lbl,
                    state.animations.minimize_effect != crate::animation::MinimizeEffect::Off,
                    OverlayClick::ControlCycleMinimize,
                ),
            ];
            for (ti, (title, sub, active, act)) in small_tiles.into_iter().enumerate() {
                let tx = right_x + ti as i32 * (small_w + GAP);
                let t_rect = to_global(tx, small_y, small_w, tile_h);
                crate::ui::draw_card(&mut canvas, tx, small_y, small_w, tile_h, radius::CARD);
                if rect_contains(t_rect, ptr_x, ptr_y) {
                    canvas.fill_rounded_rect_aa(tx, small_y, small_w, tile_h, radius::CARD, pill_bg);
                }
                let gcx = (tx + small_w / 2) as f32;
                let gcy = (small_y + space::S + 10) as f32;
                canvas.fill_circle_aa(gcx, gcy, 12.0, if active { accent_fill } else { pill_hov });
                let gfg = if active { on_accent } else { fg_prim };
                if ti == 0 {
                    crate::icons::draw_tiling_glyph(&mut canvas, gcx, gcy, 0.85, gfg);
                } else {
                    crate::icons::draw_sparkle_glyph(&mut canvas, gcx, gcy, 0.9, gfg);
                }
                let tw = canvas.measure_text_bold_px(title, CC_SUB + 0.5);
                canvas.draw_text_bold_px(tx + (small_w - tw) / 2, small_y + 37, title, CC_SUB + 0.5, fg_prim);
                let sw = canvas.measure_text_px(sub, CC_SUB - 0.5);
                canvas.draw_text_px(tx + (small_w - sw) / 2, small_y + 51, sub, CC_SUB - 0.5, fg_sec);
                state.overlays.hit_regions.push((t_rect, act));
            }

            // ---- Expanded Wi-Fi networks / Bluetooth devices (full width) ----
            let mut y = grid_y + GRID_H + GAP;
            if wifi_expanded || bt_expanded {
                let sub_y = y;
                let sub_h = extra_h - GAP;
                let list_w = cc_w - PAD * 2;
                crate::ui::draw_card(&mut canvas, PAD, sub_y, list_w, sub_h, radius::CARD);
                let header_txt = if wifi_expanded {
                    &state.settings.wifi_status
                } else {
                    &state.settings.bt_status
                };
                let short_hdr = canvas.ellipsize(header_txt, 11.5, list_w - 24);
                canvas.draw_text_bold_px(PAD + space::S, sub_y + space::S - 2, &short_hdr, text::CAPTION, fg_sec);

                let rows: Vec<(String, String, bool, OverlayClick)> = if wifi_expanded {
                    state
                        .settings
                        .wifi_networks
                        .iter()
                        .take(5)
                        .enumerate()
                        .map(|(idx, net)| {
                            let sig = if net.in_use { format!("{}% · Connected", net.signal) } else { format!("{}%", net.signal) };
                            (net.ssid.clone(), sig, net.in_use, OverlayClick::ControlConnectWifi(idx))
                        })
                        .collect()
                } else {
                    state
                        .settings
                        .bt_devices
                        .iter()
                        .take(5)
                        .enumerate()
                        .map(|(idx, dev)| {
                            let st = if dev.connected { "Connected" } else { "Connect" };
                            (dev.name.clone(), st.to_string(), dev.connected, OverlayClick::ControlConnectBt(idx))
                        })
                        .collect()
                };
                if rows.is_empty() {
                    let msg = if wifi_expanded { "Scanning for networks…" } else { "No paired devices" };
                    canvas.draw_text_px(PAD + 12, sub_y + 36, msg, 11.5, fg_sec);
                }
                for (idx, (name, status, on, act)) in rows.into_iter().enumerate() {
                    let iy = sub_y + 30 + idx as i32 * 32;
                    let item_rect = to_global(PAD + 6, iy, list_w - 12, 28);
                    let row_bg = if on {
                        Some(crate::ui::accent_soft(pal))
                    } else if rect_contains(item_rect, ptr_x, ptr_y) {
                        Some(pill_hov)
                    } else {
                        None
                    };
                    if let Some(bg) = row_bg {
                        canvas.fill_rounded_rect_aa(PAD + 6, iy, list_w - 12, 28, radius::CONTROL, bg);
                    }
                    let sw = canvas.measure_text_px(&status, 11.0);
                    let name = canvas.ellipsize(&name, 12.0, list_w - 40 - sw);
                    canvas.draw_text_px(PAD + 16, iy + 7, &name, 12.0, fg_prim);
                    canvas.draw_text_px(PAD + list_w - 16 - sw, iy + 8, &status, 11.0, fg_sec);
                    state.overlays.hit_regions.push((item_rect, act));
                }
                y += extra_h;
            }

            // ---- Full-width sliders: Display (brightness) and Sound (volume) ----
            let slider_card = |canvas: &mut Canvas, y: i32, title: &str, value: &str| {
                crate::ui::draw_card(canvas, PAD, y, cc_w - PAD * 2, SLIDER_H, radius::CARD);
                canvas.draw_text_bold_px(PAD + space::S, y + space::S, title, CC_TITLE, fg_prim);
                let vw = canvas.measure_text_px(value, CC_SUB);
                // Value on the title's baseline.
                canvas.draw_text_px(cc_w - PAD - space::S - vw, y + space::S + ((CC_TITLE - CC_SUB) * 0.85).round() as i32, value, CC_SUB, fg_sec);
            };
            // Track geometry shared by both sliders: thick macOS track with the glyph inside its left end.
            // Thick track with the glyph inside its left end; filled part uses the accent.
            let track_x = PAD + space::S;
            let track_w = cc_w - PAD * 2 - space::S * 2;
            let track_h = 22;
            let draw_track = |canvas: &mut Canvas, ty: i32, frac: f32| {
                canvas.fill_rounded_rect_aa(track_x, ty, track_w, track_h, track_h / 2, pill_hov);
                let fill_w = ((track_w as f32 * frac.clamp(0.0, 1.0)).round() as i32).max(track_h);
                canvas.fill_rounded_rect_aa(track_x, ty, fill_w, track_h, track_h / 2, accent_fill);
            };
            let glyph_on_track = on_accent;

            slider_card(&mut canvas, y, "Display", &format!("{}%", state.panel.brightness_percent));
            let b_ty = y + SLIDER_H - space::S - track_h;
            draw_track(&mut canvas, b_ty, state.panel.brightness_percent as f32 / 100.0);
            crate::icons::draw_sun_glyph(&mut canvas, (track_x + 12) as f32, (b_ty + track_h / 2) as f32, 0.72, glyph_on_track);
            state.overlays.cc_brightness_track = Some(to_global(track_x, b_ty - 6, track_w, track_h + 12));
            y += SLIDER_H + GAP;

            let vol_val = if state.panel.volume_muted {
                "Muted".to_string()
            } else {
                format!("{}%", state.panel.volume_percent)
            };
            slider_card(&mut canvas, y, "Sound", &vol_val);
            let v_ty = y + SLIDER_H - space::S - track_h;
            let vol_frac = if state.panel.volume_muted { 0.0 } else { state.panel.volume_percent as f32 / 100.0 };
            draw_track(&mut canvas, v_ty, vol_frac);
            crate::icons::draw_speaker_glyph(
                &mut canvas,
                (track_x + 6) as f32,
                (v_ty + track_h / 2) as f32,
                state.panel.volume_muted,
                0.72,
                glyph_on_track,
            );
            state.overlays.cc_volume_track = Some(to_global(track_x, v_ty - 6, track_w, track_h + 12));
            y += SLIDER_H + GAP;

            // ---- System Settings shortcut ----
            let set_rect = to_global(PAD, y, cc_w - PAD * 2, SETTINGS_ROW_H);
            crate::ui::draw_card(&mut canvas, PAD, y, cc_w - PAD * 2, SETTINGS_ROW_H, radius::CARD);
            if rect_contains(set_rect, ptr_x, ptr_y) {
                canvas.fill_rounded_rect_aa(PAD, y, cc_w - PAD * 2, SETTINGS_ROW_H, radius::CARD, pill_bg);
            }
            crate::icons::draw_gear_glyph(&mut canvas, (PAD + space::S + 10) as f32, (y + SETTINGS_ROW_H / 2) as f32, 0.9, fg_prim);
            canvas.draw_text_px(PAD + space::S + 20 + space::S - 2, crate::ui::text_y(y, SETTINGS_ROW_H, text::LABEL), "System Settings…", text::LABEL, fg_prim);
            let chx = (cc_w - PAD - space::S - 4) as f32;
            let chy = (y + SETTINGS_ROW_H / 2) as f32;
            crate::icons::draw_thick_line(&mut canvas, chx - 2.0, chy - 4.0, chx + 2.0, chy, 0.9, fg_sec);
            crate::icons::draw_thick_line(&mut canvas, chx + 2.0, chy, chx - 2.0, chy + 4.0, 0.9, fg_sec);
            state.overlays.hit_regions.push((set_rect, OverlayClick::ControlOpenSettings));

            let (anchor_x, anchor_y) = topbar_anchor(state, output_geo, state.panel.topbar_cc_anchor_x, cc_x + cc_w - 150);
            Some(crate::popover::PopoverFrame::new(
                std::mem::take(&mut canvas.pixels),
                cc_w,
                cc_h,
                (cc_x, cc_y),
                anchor_x,
                anchor_y,
                crate::ui::radius::PANEL as f32,
            ))
        } else {
            None
        };
        let anim_t = state.animations.control_center_open_anim;
        elements.extend(crate::popover::topbar_popover_elements(
            state,
            renderer,
            output,
            scale,
            "control_center",
            popover_frame,
            anim_t,
        ));
    }

    // 7. Active Toast Notifications in Top-Right Corner (same card layout as the drawer)
    {
        use crate::ui::space;
        let tw = 360;
        let tx = (output_geo.size.w - tw - space::S).max(8);
        let mut ty = if state.panel.dock_mode || state.panel.panel_top {
            state.panel.topbar_h() + space::S
        } else {
            space::S
        };
        let visible: Vec<Notification> = state
            .overlays
            .notifications
            .iter()
            .rev()
            .take(3)
            .map(|t| t.note.clone())
            .collect();
        let probe = Canvas::new(1, 1);
        for note in visible {
            let layout = layout_note(&probe, &note, tw, 2, 0);
            let th = layout.h;
            let mut canvas = Canvas::new(tw, th);
            canvas.fill_frosted_backdrop_panel(0, 0, tw, th, crate::ui::radius::CARD);
            draw_note_card(&mut canvas, 0, 0, tw, &note, &layout, pal, false);

            let origin = (output_geo.loc.x + tx, output_geo.loc.y + ty);
            // Body first: hit regions are matched last-pushed-first, so buttons win over the body.
            state.overlays.hit_regions.push((
                Rectangle::new(origin.into(), (tw, th).into()),
                OverlayClick::ToastClick(note.id),
            ));
            if layout.has_buttons {
                draw_action_buttons(
                    &mut canvas,
                    &note,
                    (layout.text_x, th - space::S - crate::ui::size::CONTROL),
                    tw - layout.text_x - space::S,
                    origin,
                    &mut state.overlays.hit_regions,
                    crate::ui::control_fill(pal),
                    fg_prim,
                );
            }

            if let Some(elem) = upload_canvas(&canvas, (tx, ty), renderer, scale) {
                elements.push(elem);
                if let Some(sh) = crate::render::panel_backdrop_element(
                    state,
                    renderer,
                    output,
                    scale,
                    "toast",
                    Rectangle::new((tx, ty).into(), (tw, th).into()),
                    crate::ui::radius::CARD as f32,
                    1.0,
                ) {
                    elements.push(sh);
                }
            }
            ty += th + space::XS;
        }
    }

    // 8. Centered On-Screen Display (OSD) Pill above Dock
    if let Some(ref osd) = state.overlays.osd {
        let ow = 240;
        let oh = if osd.progress.is_some() { 58 } else { 44 };
        let ox = (output_geo.size.w - ow) / 2;
        let oy = (output_geo.size.h - 140).max(state.panel.topbar_h() + 24);
        let mut canvas = Canvas::new(ow, oh);
        canvas.fill_frosted_backdrop_panel(0, 0, ow, oh, crate::ui::radius::CARD);
        canvas.draw_text_px(16, 12, &osd.title, 12.5, fg_sec);
        let vw = canvas.measure_text_px(&osd.value, 13.0);
        canvas.draw_text_px(ow - 16 - vw, 12, &osd.value, 13.0, fg_prim);
        if let Some(pct) = osd.progress {
            let tw = ow - 32;
            canvas.fill_rounded_rect_aa(16, 38, tw, 8, 4, pill_hov);
            let fw = ((tw * pct) / 100).max(6);
            canvas.fill_rounded_rect_aa(16, 38, fw, 8, 4, [accent[0], accent[1], accent[2], 240]);
        }
        if let Some(elem) = upload_canvas(&canvas, (ox, oy), renderer, scale) {
            elements.push(elem);
            if let Some(sh) = crate::render::panel_backdrop_element(
                state,
                renderer,
                output,
                scale,
                "osd",
                Rectangle::new((ox, oy).into(), (ow, oh).into()),
                crate::ui::radius::CARD as f32,
                1.0,
            ) {
                elements.push(sh);
            }
        }
    }

    elements
}

/// Renders the Desktop Shortcut/File Icons Grid directly above the desktop wallpaper.
/// Renders the desktop rubber-band selection box underneath windows.
pub fn render_desktop_rubberband(
    state: &OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> Option<OkayRenderElements> {
    let is_primary = state
        .space
        .outputs()
        .next()
        .map(|o| o == output)
        .unwrap_or(false);
    if !is_primary {
        return None;
    }
    let output_geo = state.space.output_geometry(output)?;
    let (start, cur) = (
        state.overlays.rubberband_start?,
        state.overlays.rubberband_current?,
    );
    let sx = start.x.round() as i32;
    let sy = start.y.round() as i32;
    let cx = cur.x.round() as i32;
    let cy = cur.y.round() as i32;
    let rx = (sx.min(cx) - output_geo.loc.x).max(0);
    let ry = (sy.min(cy) - output_geo.loc.y).max(0);
    let rw = (sx - cx).abs().max(2);
    let rh = (sy - cy).abs().max(2);
    if rw < 4 || rh < 4 {
        return None;
    }
    let mut canvas = Canvas::new(rw, rh);
    let acc = crate::ui::accent_solid(crate::panel::active_m3_palette());
    canvas.fill_rounded_rect_aa(0, 0, rw, rh, crate::ui::radius::CONTROL, crate::ui::with_alpha(acc, 48));
    canvas.stroke_rounded_rect_aa(0, 0, rw, rh, crate::ui::radius::CONTROL, crate::ui::with_alpha(acc, 210));
    upload_canvas(&canvas, (rx, ry), renderer, scale)
}

pub fn render_desktop_icons(
    state: &mut OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<OkayRenderElements> {
    if !state.overlays.show_desktop_icons {
        return Vec::new();
    }
    let is_primary = state
        .space
        .outputs()
        .next()
        .map(|o| o == output)
        .unwrap_or(false);
    if !is_primary {
        return Vec::new();
    }
    let Some(output_geo) = state.space.output_geometry(output) else {
        return Vec::new();
    };

    let mut elements = Vec::new();
    let top_margin = if state.panel.dock_mode || state.panel.panel_top {
        state.panel.topbar_h() + 18
    } else {
        20
    };

    for (idx, icon) in state.overlays.desktop_icons.iter().enumerate() {
        let is_selected = state.overlays.selected_icons.contains(&idx);
        let is_dragged = state.overlays.dragging_icon.is_some()
            && (state.overlays.dragging_icon == Some(idx) || is_selected);
        let drag_dx = if is_dragged { state.overlays.drag_offset.x } else { 0 };
        let drag_dy = if is_dragged { state.overlays.drag_offset.y } else { 0 };
        let ix = 20 + icon.grid_col * 98 + drag_dx;
        let iy = top_margin + icon.grid_row * 94 + drag_dy;
        let iw = 90;
        let ih = 86;

        let mut canvas = Canvas::new(iw, ih);
        if is_selected {
            let acc = crate::ui::accent_solid(crate::panel::active_m3_palette());
            canvas.fill_rounded_rect_aa(2, 0, iw - 4, ih - 2, crate::ui::radius::CARD, crate::ui::with_alpha(acc, 56));
            canvas.stroke_rounded_rect_aa(2, 0, iw - 4, ih - 2, crate::ui::radius::CARD, crate::ui::with_alpha(acc, 190));
        }

        if is_dragged {
            // Lifted icon: wider, softer layered shadow
            draw_soft_icon_shadow(&mut canvas, 18, 2, 54, 4, 1.4);
            crate::icons::draw_app_icon(
                &mut canvas,
                18,
                2,
                54,
                icon.icon_name.as_deref(),
                icon.kind,
            );
        } else {
            draw_soft_icon_shadow(&mut canvas, 21, 5, 48, 2, 1.0);
            crate::icons::draw_app_icon(
                &mut canvas,
                21,
                5,
                48,
                icon.icon_name.as_deref(),
                icon.kind,
            );
        }

        let short = canvas.ellipsize(&icon.label, 11.5, iw - 10);
        let is_renaming = state
            .overlays
            .renaming_icon
            .as_ref()
            .map(|(ri, _)| *ri == idx)
            .unwrap_or(false);

        if let Some((_, ref edit_name)) = state.overlays.renaming_icon.as_ref().filter(|(ri, _)| *ri == idx) {
            let accent = state.panel.accent_rgb();
            canvas.fill_rounded_rect_aa(4, 57, iw - 8, 22, 7, [18, 20, 32, 242]);
            canvas.stroke_rounded_rect_aa(4, 57, iw - 8, 22, 7, [accent[0], accent[1], accent[2], 235]);
            let tail: String = if edit_name.chars().count() > 10 {
                edit_name.chars().rev().take(10).collect::<String>().chars().rev().collect()
            } else {
                edit_name.clone()
            };
            let with_caret = format!("{}|", tail);
            let tw = canvas.measure_text_px(&with_caret, 11.5);
            canvas.draw_text_px(((iw - tw) / 2).max(6), 61, &with_caret, 11.5, [246, 248, 255, 255]);
        } else {
            let lw = canvas.measure_text_px(&short, 11.5);
            if is_selected {
                let pill_w = (lw + 12).min(iw - 4);
                let pill_x = ((iw - pill_w) / 2).max(2);
                let acc = crate::ui::accent_solid(crate::panel::active_m3_palette());
                canvas.fill_rounded_rect_aa(pill_x, 58, pill_w, 19, 6, acc);
                canvas.draw_text_px(((iw - lw) / 2).max(5), 60, &short, 11.5, crate::ui::on_color(acc));
            } else {
                canvas.draw_text_shadowed(((iw - lw) / 2).max(5), 60, &short, 11.5, [246, 248, 255, 255]);
            }
        }
        let _ = is_renaming;

        state.overlays.hit_regions.push((
            Rectangle::new(
                (output_geo.loc.x + ix, output_geo.loc.y + iy).into(),
                (iw, ih).into(),
            ),
            OverlayClick::DesktopIconClick(idx),
        ));

        if let Some(elem) = upload_canvas(&canvas, (ix, iy), renderer, scale) {
            elements.push(elem);
        }
    }

    // Inline "New Folder" icon + editable name input field
    if let Some(ref cf) = state.overlays.creating_folder {
        let ix = 20 + cf.grid_col * 98 - 7;
        let iy = top_margin + cf.grid_row * 94;
        let iw = 104;
        let ih = 88;
        let accent = state.panel.accent_rgb();

        let mut canvas = Canvas::new(iw, ih);
        canvas.fill_rounded_rect_aa(2, 0, iw - 4, ih - 2, 12, [accent[0], accent[1], accent[2], 44]);
        canvas.stroke_rounded_rect_aa(2, 0, iw - 4, ih - 2, 12, [accent[0], accent[1], accent[2], 210]);

        draw_soft_icon_shadow(&mut canvas, 28, 5, 48, 2, 1.0);
        crate::icons::draw_app_icon(
            &mut canvas,
            28,
            5,
            48,
            Some("folder"),
            crate::icons::VectorIconKind::Folder,
        );

        // Crisp inline text input box for folder name
        canvas.fill_rounded_rect_aa(4, 57, iw - 8, 22, 7, [18, 20, 32, 242]);
        canvas.stroke_rounded_rect_aa(4, 57, iw - 8, 22, 7, [accent[0], accent[1], accent[2], 235]);

        let max_chars = 11;
        let display_name: String = if cf.name.chars().count() > max_chars {
            cf.name
                .chars()
                .rev()
                .take(max_chars)
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        } else {
            cf.name.clone()
        };
        let label_with_caret = format!("{}|", display_name);
        let lw = canvas.measure_text_px(&label_with_caret, 11.5);
        let tx = ((iw - lw) / 2).max(8);
        canvas.draw_text_px(tx, 61, &label_with_caret, 11.5, [246, 248, 255, 255]);

        if let Some(elem) = upload_canvas(&canvas, (ix, iy), renderer, scale) {
            elements.push(elem);
        }
    }

    elements
}

/// Soft, layered drop shadow for a desktop icon squircle at `(x, y, size)`: several expanding,
/// increasingly transparent rounded layers offset downward approximate a Gaussian blur.
fn draw_soft_icon_shadow(canvas: &mut Canvas, x: i32, y: i32, size: i32, lift: i32, strength: f32) {
    let r = (size as f32 * 0.24).round() as i32;
    for (grow, dy, a) in [(7, 4 + lift, 5.0f32), (5, 3 + lift, 8.0), (3, 2 + lift, 12.0), (1, 1 + lift / 2, 18.0)] {
        let alpha = (a * strength).round().clamp(0.0, 255.0) as u8;
        canvas.fill_rounded_rect_aa(
            x - grow,
            y - grow + dy,
            size + grow * 2,
            size + grow * 2,
            r + grow,
            [0, 0, 0, alpha],
        );
    }
}

/// Output-local anchor point of a menu bar button for a popover's Magic Lamp: the button center x
/// (`global_x`, falling back to `fallback_local_x`) and the bar edge facing the popover.
fn topbar_anchor(
    state: &OkayState,
    output_geo: Rectangle<i32, Logical>,
    global_x: Option<i32>,
    fallback_local_x: i32,
) -> (i32, i32) {
    let x = global_x.map(|gx| gx - output_geo.loc.x).unwrap_or(fallback_local_x);
    let y = if state.panel.dock_mode || state.panel.panel_top {
        state.panel.topbar_h() - 3
    } else {
        output_geo.size.h - 33
    };
    (x, y)
}

fn upload_canvas(
    canvas: &Canvas,
    local_pos: (i32, i32),
    renderer: &mut GlesRenderer,
    scale: Scale<f64>,
) -> Option<OkayRenderElements> {
    let buf = MemoryRenderBuffer::from_slice(
        &canvas.pixels,
        Fourcc::Abgr8888,
        (canvas.width, canvas.height),
        1,
        Transform::Normal,
        None,
    );
    let phys_loc: Point<f64, Physical> = Point::<i32, Logical>::from(local_pos)
        .to_f64()
        .to_physical(scale);
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        phys_loc,
        &buf,
        None,
        None,
        Some((canvas.width, canvas.height).into()),
        Kind::Unspecified,
    )
    .ok()
    .map(OkayRenderElements::Memory)
}

fn find_window_by_id(state: &OkayState, id: &ObjectId) -> Option<smithay::desktop::Window> {
    state
        .space
        .elements()
        .find(|w| w.surface_id().is_some_and(|sid| sid == *id))
        .cloned()
}

fn current_lock_clock() -> (String, String) {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        const DAYS: [&str; 7] = [
            "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
        ];
        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June",
            "July", "August", "September", "October", "November", "December",
        ];
        let d = DAYS[(tm.tm_wday as usize).min(6)];
        let m = MONTHS[(tm.tm_mon as usize).min(11)];
        (
            format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
            format!("{}, {} {} {}", d, tm.tm_mday, m, 1900 + tm.tm_year),
        )
    }
}

fn calendar_grid_info(month_offset: i32) -> (String, i32, i32, Option<i32>) {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        let cur_year = 1900 + tm.tm_year;
        let cur_mon0 = tm.tm_mon;
        let cur_day = tm.tm_mday;

        let total_months = cur_year * 12 + cur_mon0 + month_offset;
        let year = total_months.div_euclid(12);
        let mon0 = total_months.rem_euclid(12);

        let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
        let days_in_month = match mon0 {
            0 | 2 | 4 | 6 | 7 | 9 | 11 => 31,
            3 | 5 | 8 | 10 => 30,
            1 => if is_leap { 29 } else { 28 },
            _ => 30,
        };

        // Sakamoto's weekday algorithm (0 = Sun .. 6 = Sat -> convert to 0 = Mon .. 6 = Sun)
        let y = if mon0 + 1 < 3 { year - 1 } else { year };
        const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let sun0 = (y + y / 4 - y / 100 + y / 400 + T[mon0 as usize] + 1).rem_euclid(7);
        let mon_start = (sun0 + 6) % 7;

        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June",
            "July", "August", "September", "October", "November", "December",
        ];
        let m_name = MONTHS[(mon0 as usize).min(11)];
        let today = if month_offset == 0 { Some(cur_day) } else { None };
        (format!("{} {}", m_name, year), mon_start, days_in_month, today)
    }
}

/// Draws the notification's app icon / image at `(x, y)`; returns `false` when there is none (yet).
fn draw_notification_icon(canvas: &mut Canvas, x: i32, y: i32, size: i32, note: &Notification) -> bool {
    match &note.icon {
        NotifyIcon::Image(img) => {
            crate::icons::blit_icon_to_canvas(canvas, x, y, size, size, img);
            true
        }
        NotifyIcon::Named(name) => match crate::icons::load_system_icon(name, size) {
            Some(decoded) => {
                crate::icons::blit_icon_to_canvas(canvas, x, y, size, size, &decoded);
                true
            }
            None => false,
        },
        NotifyIcon::None => false,
    }
}

/// Control Center type: tile title / secondary line.
const CC_TITLE: f32 = 12.5;
const CC_SUB: f32 = 11.0;

/// Top y of a title + subtitle pair centered on `cy`.
fn cc_two_line_y(cy: i32) -> (i32, i32) {
    (cy - 15, cy + 2)
}

/// Icon column width of a notification card.
const NOTE_ICON: i32 = 32;
/// Space reserved on the right of the title for the drawer's close button.
const NOTE_CLOSE_W: i32 = 26;
const NOTE_LINE_H: i32 = 16;

/// Pre-computed layout of a notification card (shared by toasts and the drawer).
struct NoteLayout {
    lines: Vec<String>,
    /// Text column x, relative to the card.
    text_x: i32,
    title_w: i32,
    has_buttons: bool,
    h: i32,
}

fn layout_note(probe: &Canvas, note: &Notification, card_w: i32, max_lines: usize, reserve_right: i32) -> NoteLayout {
    use crate::ui::{size, space, text};
    let text_x = space::S + NOTE_ICON + space::S;
    let text_w = card_w - text_x - space::S;
    let lines = wrap_words(probe, &note.body, text::CAPTION, text_w, max_lines);
    let has_buttons = note.button_actions().next().is_some();
    let title_h = 18;
    let body_h = lines.len() as i32 * NOTE_LINE_H;
    let buttons_h = if has_buttons { space::S + size::CONTROL } else { 0 };
    let content_h = (title_h + 2 + body_h + buttons_h).max(NOTE_ICON);
    NoteLayout {
        lines,
        text_x,
        title_w: text_w - reserve_right,
        has_buttons,
        h: space::S + content_h + space::S,
    }
}

/// Draws a notification card: icon (or app initial), bold title, wrapped body.
/// `in_list` draws the neutral card surface (the drawer); toasts already have their own panel.
#[allow(clippy::too_many_arguments)]
fn draw_note_card(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    note: &Notification,
    layout: &NoteLayout,
    pal: crate::panel::MaterialPalette,
    in_list: bool,
) {
    use crate::ui::{radius, space, text};
    let critical = note.urgency == notifications::urgency::CRITICAL;
    if in_list {
        crate::ui::draw_card(canvas, x, y, w, layout.h, radius::CARD);
    }
    if critical {
        canvas.stroke_rounded_rect_aa(x, y, w, layout.h, radius::CARD, crate::ui::with_alpha(crate::ui::danger(pal), 200));
    }
    let (ix, iy) = (x + space::S, y + space::S);
    if !draw_notification_icon(canvas, ix, iy, NOTE_ICON, note) {
        // Neutral monogram keeps the text column aligned for apps without an icon.
        canvas.fill_rounded_rect_aa(ix, iy, NOTE_ICON, NOTE_ICON, radius::CONTROL, crate::ui::control_fill(pal));
        let initial: String = note.app_name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "•".into());
        let gw = canvas.measure_text_bold_px(&initial, text::LABEL);
        canvas.draw_text_bold_px(ix + (NOTE_ICON - gw) / 2, crate::ui::text_y(iy, NOTE_ICON, text::LABEL), &initial, text::LABEL, pal.fg_secondary());
    }
    let tx = x + layout.text_x;
    let title = if note.title.is_empty() { &note.app_name } else { &note.title };
    let title = fit_text(canvas, title, text::LABEL, layout.title_w, true);
    canvas.draw_text_bold_px(tx, iy, &title, text::LABEL, pal.fg_primary());
    for (li, line) in layout.lines.iter().enumerate() {
        canvas.draw_text_px(tx, iy + 20 + li as i32 * NOTE_LINE_H, line, text::CAPTION, pal.fg_secondary());
    }
}

/// Word-wraps `text` into at most `max_lines` lines of `max_w` px; the last line is ellipsized.
fn wrap_words(canvas: &Canvas, text: &str, px: f32, max_w: i32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let words: Vec<&str> = text.split_whitespace().collect();
    for (wi, word) in words.iter().enumerate() {
        let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if canvas.measure_text_px(&cand, px) <= max_w || cur.is_empty() {
            cur = cand;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_string();
            if lines.len() + 1 == max_lines {
                cur = words[wi..].join(" ");
                break;
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines.truncate(max_lines);
    if let Some(last) = lines.last_mut() {
        *last = fit_text(canvas, last, px, max_w, false);
    }
    lines
}

/// Truncates `text` with an ellipsis so it fits in `max_w` pixels.
fn fit_text(canvas: &Canvas, text: &str, px: f32, max_w: i32, bold: bool) -> String {
    let measure = |t: &str| {
        if bold {
            canvas.measure_text_bold_px(t, px)
        } else {
            canvas.measure_text_px(t, px)
        }
    };
    if measure(text) <= max_w {
        return text.to_string();
    }
    let mut out: String = String::new();
    for ch in text.chars() {
        out.push(ch);
        if measure(&format!("{out}…")) > max_w {
            out.pop();
            break;
        }
    }
    format!("{}…", out.trim_end())
}

/// Draws up to three action buttons in a row starting at `pos` (canvas coordinates) and registers
/// their hit regions (`origin` = canvas position in global logical coordinates).
#[allow(clippy::too_many_arguments)]
fn draw_action_buttons(
    canvas: &mut Canvas,
    note: &Notification,
    pos: (i32, i32),
    max_w: i32,
    origin: (i32, i32),
    hit_regions: &mut Vec<(Rectangle<i32, Logical>, OverlayClick)>,
    bg: [u8; 4],
    fg: [u8; 4],
) {
    let (mut bx, by) = pos;
    let end = pos.0 + max_w;
    use crate::ui::{radius, size, space, text};
    let bh = size::CONTROL;
    for (key, label) in note.button_actions().take(3) {
        let label = fit_text(canvas, label, text::CAPTION, 120, false);
        let bw = canvas.measure_text_px(&label, text::CAPTION) + space::S * 2;
        if bx + bw > end {
            break;
        }
        canvas.fill_rounded_rect_aa(bx, by, bw, bh, radius::CONTROL, bg);
        canvas.draw_text_px(bx + space::S, crate::ui::text_y(by, bh, text::CAPTION), &label, text::CAPTION, fg);
        hit_regions.push((
            Rectangle::new((origin.0 + bx, origin.1 + by).into(), (bw, bh).into()),
            OverlayClick::NotificationAction(note.id, key.clone()),
        ));
        bx += bw + space::XS;
    }
}
