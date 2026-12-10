//! okay-files — the native OKay DE file manager.
//!
//! A lightweight Wayland client (xdg-shell + ARGB `wl_shm` software rendering) with a
//! Finder-style layout drawn in OKay DE's dark-glass look. The compositor provides the
//! server-side titlebar and the backdrop blur behind the translucent window.

mod app;
mod canvas;
mod fsops;
mod icons;
// Shared with the compositor's desktop menus; okay-files draws generic app glyphs, so the
// icon name is unused here.
#[allow(dead_code)]
#[path = "../../mimeapps.rs"]
mod mimeapps;
mod thumbs;
mod watch;

use std::time::Duration;

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            channel::{self, Event as ChannelEvent},
            generic::Generic,
            timer::{TimeoutAction, Timer},
            EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken,
        },
        calloop_wayland_source::WaylandSource,
        client::{
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
            Connection, Dispatch, QueueHandle, WEnum,
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{
            CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
        },
        Capability, SeatHandler, SeatState,
    },
    shell::{
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{
        slot::{Buffer, SlotPool},
        Shm, ShmHandler,
    },
};
use xkbcommon::xkb;

use app::{App, CursorKind, Mods, OpMsg};
use canvas::{Canvas, Fonts};

const APP_ID: &str = "okay-files";
/// Fallback polling when inotify is unavailable.
const POLL_INTERVAL: Duration = Duration::from_millis(1500);
/// With inotify, only mounts are polled (mount tables can't be watched with inotify).
const MOUNT_POLL_INTERVAL: Duration = Duration::from_secs(4);
/// Coalesces bursts of filesystem events (e.g. a large copy) into one refresh.
const FS_DEBOUNCE: Duration = Duration::from_millis(90);

struct Keyboard {
    context: xkb::Context,
    keymap: Option<xkb::Keymap>,
    state: Option<xkb::State>,
    repeat_rate: i32,
    repeat_delay: i32,
    repeat: Option<(u32, RegistrationToken)>,
}

struct FilesWindow {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    shm: Shm,
    conn: Connection,
    qh: QueueHandle<FilesWindow>,
    loop_handle: LoopHandle<'static, FilesWindow>,

    window: Window,
    pool: SlotPool,
    buffer: Option<(Buffer, i32, i32)>,
    width: u32,
    height: u32,
    scale: i32,
    configured: bool,
    frame_pending: bool,
    title: String,

    app: App,
    fonts: Fonts,
    pixels: Vec<u32>,

    pointer: Option<ThemedPointer>,
    cursor_icon: Option<CursorIcon>,
    wl_keyboard: Option<wl_keyboard::WlKeyboard>,
    kbd: Keyboard,

    watcher: Option<watch::Watcher>,
    fs_pending: watch::Changes,
    fs_timer: Option<RegistrationToken>,
}

fn main() {
    let start = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .map(|a| fsops::parse_location(&a))
        .unwrap_or_else(fsops::home_dir);

    if let Err(e) = run(start) {
        eprintln!("okay-files: {e}");
        std::process::exit(1);
    }
}

fn run(start: std::path::PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let fonts = Fonts::load()?;
    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();
    let mut event_loop: EventLoop<FilesWindow> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();
    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|e| format!("failed to insert Wayland source: {e}"))?;

    let compositor = CompositorState::bind(&globals, &qh)?;
    let xdg_shell = XdgShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;

    let surface = compositor.create_surface(&qh);
    let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title("Files");
    window.set_app_id(APP_ID);
    window.set_min_size(Some((560, 360)));
    window.commit();

    let pool = SlotPool::new(980 * 620 * 4, &shm)?;

    // File operations report back from worker threads through this channel.
    let (ops_tx, ops_rx) = channel::channel::<OpMsg>();
    loop_handle
        .insert_source(ops_rx, |event, _, state: &mut FilesWindow| {
            if let ChannelEvent::Msg(msg) = event {
                state.app.on_op(msg);
                state.maybe_draw();
            }
        })
        .map_err(|e| format!("failed to insert ops channel: {e}"))?;

    // Live updates: inotify for the shown folder, the Trash and mount roots.
    let watcher = match watch::Watcher::new() {
        Ok(mut w) => {
            for place in fsops::watched_places() {
                w.watch_place(&place);
            }
            match w.poll_fd().map(|fd| {
                loop_handle.insert_source(
                    Generic::new(fd, Interest::READ, Mode::Level),
                    |_, _, state: &mut FilesWindow| {
                        state.on_fs_events();
                        Ok(PostAction::Continue)
                    },
                )
            }) {
                Ok(Ok(_)) => Some(w),
                Ok(Err(e)) => {
                    eprintln!("okay-files: inotify source failed ({e}); polling instead");
                    None
                }
                Err(e) => {
                    eprintln!("okay-files: inotify fd failed ({e}); polling instead");
                    None
                }
            }
        }
        Err(e) => {
            eprintln!("okay-files: inotify unavailable ({e}); polling instead");
            None
        }
    };
    let live = watcher.is_some();
    let interval = if live { MOUNT_POLL_INTERVAL } else { POLL_INTERVAL };
    loop_handle
        .insert_source(
            Timer::from_duration(interval),
            move |_, _, state: &mut FilesWindow| {
                if live {
                    state.app.refresh_places();
                } else {
                    state.app.poll();
                }
                state.maybe_draw();
                TimeoutAction::ToDuration(interval)
            },
        )
        .map_err(|e| format!("failed to insert poll timer: {e}"))?;

    let mut files = FilesWindow {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        shm,
        conn,
        qh,
        loop_handle,
        window,
        pool,
        buffer: None,
        width: 980,
        height: 620,
        scale: 1,
        configured: false,
        frame_pending: false,
        title: String::new(),
        app: App::new(start, ops_tx),
        fonts,
        pixels: Vec::new(),
        pointer: None,
        cursor_icon: None,
        wl_keyboard: None,
        kbd: Keyboard {
            context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            keymap: None,
            state: None,
            repeat_rate: 25,
            repeat_delay: 400,
            repeat: None,
        },
        watcher,
        fs_pending: watch::Changes::default(),
        fs_timer: None,
    };

    while !files.app.exit {
        event_loop.dispatch(None, &mut files)?;
    }
    Ok(())
}

impl FilesWindow {
    fn mods(&self) -> Mods {
        let Some(st) = self.kbd.state.as_ref() else {
            return Mods::default();
        };
        let on = |name: &str| st.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        Mods {
            ctrl: on(xkb::MOD_NAME_CTRL),
            shift: on(xkb::MOD_NAME_SHIFT),
            alt: on(xkb::MOD_NAME_ALT),
        }
    }

    fn maybe_draw(&mut self) {
        if self.app.exit {
            return;
        }
        if let Some(w) = self.watcher.as_mut() {
            w.follow(self.app.cwd());
        }
        self.app.flush_stale();
        self.sync_cursor();
        if self.app.dirty && self.configured && !self.frame_pending {
            self.draw();
        }
    }

    /// Collects inotify events and schedules one debounced refresh.
    fn on_fs_events(&mut self) {
        let Some(w) = self.watcher.as_mut() else {
            return;
        };
        let changes = w.drain();
        self.fs_pending.dir |= changes.dir;
        self.fs_pending.places |= changes.places;
        if (self.fs_pending.dir || self.fs_pending.places) && self.fs_timer.is_none() {
            let token = self.loop_handle.insert_source(
                Timer::from_duration(FS_DEBOUNCE),
                |_, _, state: &mut FilesWindow| {
                    state.fs_timer = None;
                    let pending = std::mem::take(&mut state.fs_pending);
                    if pending.places {
                        state.app.refresh_places();
                    }
                    if pending.dir {
                        state.app.on_dir_changed();
                    }
                    state.maybe_draw();
                    TimeoutAction::Drop
                },
            );
            self.fs_timer = token.ok();
        }
    }

    fn sync_cursor(&mut self) {
        let want = match self.app.cursor {
            CursorKind::Default => CursorIcon::Default,
            CursorKind::Text => CursorIcon::Text,
            CursorKind::Grabbing => CursorIcon::Grabbing,
            CursorKind::Copy => CursorIcon::Copy,
        };
        if self.cursor_icon != Some(want) {
            if let Some(p) = self.pointer.as_ref() {
                if p.set_cursor(&self.conn, want).is_ok() {
                    self.cursor_icon = Some(want);
                }
            }
        }
    }

    fn draw(&mut self) {
        let s = self.scale.max(1);
        let pw = self.width as i32 * s;
        let ph = self.height as i32 * s;
        self.app.w = self.width as f32;
        self.app.h = self.height as f32;

        self.pixels.resize((pw * ph) as usize, 0);
        {
            let mut canvas = Canvas::new(&mut self.pixels, pw, ph, s as f32, &mut self.fonts);
            self.app.draw(&mut canvas);
        }

        if let Some(path) = std::env::var_os("OKAY_FILES_SNAPSHOT") {
            if let Err(e) = write_snapshot(
                std::path::Path::new(&path),
                &self.pixels,
                pw as u32,
                ph as u32,
            ) {
                eprintln!("okay-files: snapshot failed: {e}");
            }
        }

        let stride = pw * 4;
        if self
            .buffer
            .as_ref()
            .is_some_and(|(_, w, h)| *w != pw || *h != ph)
        {
            self.buffer = None;
        }
        if self.buffer.is_none() {
            match self
                .pool
                .create_buffer(pw, ph, stride, wl_shm::Format::Argb8888)
            {
                Ok((b, _)) => self.buffer = Some((b, pw, ph)),
                Err(e) => {
                    eprintln!("okay-files: failed to create buffer: {e}");
                    return;
                }
            }
        }
        let Some((buffer, _, _)) = self.buffer.as_mut() else {
            return;
        };
        let bytes = match self.pool.canvas(buffer) {
            Some(bytes) => bytes,
            None => {
                // The compositor still holds the previous buffer: allocate a fresh one.
                match self
                    .pool
                    .create_buffer(pw, ph, stride, wl_shm::Format::Argb8888)
                {
                    Ok((b, bytes)) => {
                        *buffer = b;
                        bytes
                    }
                    Err(e) => {
                        eprintln!("okay-files: failed to create buffer: {e}");
                        return;
                    }
                }
            }
        };
        for (dst, src) in bytes.chunks_exact_mut(4).zip(self.pixels.iter()) {
            dst.copy_from_slice(&src.to_le_bytes());
        }

        let surface = self.window.wl_surface();
        surface.damage_buffer(0, 0, pw, ph);
        surface.frame(&self.qh, surface.clone());
        if let Err(e) = buffer.attach_to(surface) {
            eprintln!("okay-files: failed to attach buffer: {e}");
            return;
        }
        let title = self.app.title();
        if title != self.title {
            self.window.set_title(title.clone());
            self.title = title;
        }
        self.window.commit();
        self.frame_pending = true;
        // Keep drawing on frame callbacks while a transition runs.
        self.app.dirty = self.app.is_animating();
    }

    fn handle_key(&mut self, key: u32) {
        let Some(st) = self.kbd.state.as_ref() else {
            return;
        };
        let code = xkb::Keycode::new(key + 8);
        let sym = st.key_get_one_sym(code).raw();
        let text = st.key_get_utf8(code);
        let mods = self.mods();
        self.app.key(sym, &text, mods);
        self.maybe_draw();
    }

    fn stop_repeat(&mut self) {
        if let Some((_, token)) = self.kbd.repeat.take() {
            self.loop_handle.remove(token);
        }
    }

    fn start_repeat(&mut self, key: u32) {
        self.stop_repeat();
        let repeats = self
            .kbd
            .keymap
            .as_ref()
            .is_some_and(|km| km.key_repeats(xkb::Keycode::new(key + 8)));
        if !repeats || self.kbd.repeat_rate <= 0 {
            return;
        }
        let delay = Duration::from_millis(self.kbd.repeat_delay.max(1) as u64);
        let interval = Duration::from_micros(1_000_000 / self.kbd.repeat_rate as u64);
        let token = self.loop_handle.insert_source(
            Timer::from_duration(delay),
            move |_, _, state: &mut FilesWindow| match state.kbd.repeat {
                Some((k, _)) if k == key => {
                    state.handle_key(key);
                    TimeoutAction::ToDuration(interval)
                }
                _ => TimeoutAction::Drop,
            },
        );
        if let Ok(token) = token {
            self.kbd.repeat = Some((key, token));
        }
    }
}

/// Debug aid (`OKAY_FILES_SNAPSHOT=/path.png`): dumps each rendered frame, un-premultiplied.
fn write_snapshot(
    path: &std::path::Path,
    px: &[u32],
    w: u32,
    h: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut rgba = Vec::with_capacity(px.len() * 4);
    for &p in px {
        let a = (p >> 24) & 0xFF;
        let un = |c: u32| {
            if a == 0 {
                0
            } else {
                ((c * 255 + a / 2) / a).min(255) as u8
            }
        };
        rgba.extend_from_slice(&[
            un((p >> 16) & 0xFF),
            un((p >> 8) & 0xFF),
            un(p & 0xFF),
            a as u8,
        ]);
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgba)?;
    Ok(())
}

impl CompositorHandler for FilesWindow {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if factor != self.scale && factor > 0 {
            self.scale = factor;
            surface.set_buffer_scale(factor);
            self.app.dirty = true;
            self.maybe_draw();
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        self.maybe_draw();
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for FilesWindow {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for FilesWindow {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.app.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        if let Some(w) = configure.new_size.0 {
            self.width = w.get();
        }
        if let Some(h) = configure.new_size.1 {
            self.height = h.get();
        }
        self.app.set_focused(configure.is_activated());
        self.configured = true;
        self.app.dirty = true;
        // A configure must be answered with a commit even while a frame is pending.
        self.frame_pending = false;
        self.maybe_draw();
    }
}

impl SeatHandler for FilesWindow {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.wl_keyboard.is_none() {
            self.wl_keyboard = Some(seat.get_keyboard(qh, ()));
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            let cursor_surface = self.compositor.create_surface(qh);
            match self.seat_state.get_pointer_with_theme(
                qh,
                &seat,
                self.shm.wl_shm(),
                cursor_surface,
                ThemeSpec::default(),
            ) {
                Ok(p) => self.pointer = Some(p),
                Err(e) => eprintln!("okay-files: no pointer: {e}"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            self.stop_repeat();
            if let Some(k) = self.wl_keyboard.take() {
                k.release();
            }
        }
        if capability == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.pointer().release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for FilesWindow {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if &event.surface != self.window.wl_surface() {
                continue;
            }
            let (x, y) = (event.position.0 as f32, event.position.1 as f32);
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.cursor_icon = None;
                    self.app.pointer_motion(x, y);
                }
                PointerEventKind::Leave { .. } => self.app.pointer_leave(),
                PointerEventKind::Motion { .. } => self.app.pointer_motion(x, y),
                PointerEventKind::Press { button, .. } => {
                    let mods = self.mods();
                    self.app.button(x, y, button, true, mods);
                }
                PointerEventKind::Release { button, .. } => {
                    let mods = self.mods();
                    self.app.button(x, y, button, false, mods);
                }
                PointerEventKind::Axis { vertical, .. } => {
                    let dy = if vertical.discrete != 0 {
                        vertical.discrete as f32 * 48.0
                    } else {
                        vertical.absolute as f32 * 1.6
                    };
                    if dy != 0.0 {
                        self.app.scroll_by(dy);
                    }
                }
            }
        }
        self.maybe_draw();
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for FilesWindow {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    return;
                }
                // SAFETY: the compositor hands us a read-only keymap fd of `size` bytes.
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &state.kbd.context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                };
                match keymap {
                    Ok(Some(km)) => {
                        state.kbd.state = Some(xkb::State::new(&km));
                        state.kbd.keymap = Some(km);
                    }
                    Ok(None) => eprintln!("okay-files: compositor keymap could not be compiled"),
                    Err(e) => eprintln!("okay-files: failed to read keymap: {e}"),
                }
            }
            wl_keyboard::Event::Enter { .. } => {
                state.app.set_focused(true);
                state.maybe_draw();
            }
            wl_keyboard::Event::Leave { .. } => {
                state.stop_repeat();
                state.app.set_focused(false);
                state.maybe_draw();
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => match key_state {
                WEnum::Value(wl_keyboard::KeyState::Pressed) => {
                    state.handle_key(key);
                    state.start_repeat(key);
                }
                WEnum::Value(wl_keyboard::KeyState::Released) => {
                    if state.kbd.repeat.is_some_and(|(k, _)| k == key) {
                        state.stop_repeat();
                    }
                }
                _ => {}
            },
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(st) = state.kbd.state.as_mut() {
                    st.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
                let mods = state.mods();
                state.app.set_mods(mods);
                state.maybe_draw();
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.kbd.repeat_rate = rate;
                state.kbd.repeat_delay = delay;
            }
            _ => {}
        }
    }
}

impl ShmHandler for FilesWindow {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for FilesWindow {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(FilesWindow);
delegate_output!(FilesWindow);
delegate_shm!(FilesWindow);
delegate_seat!(FilesWindow);
delegate_pointer!(FilesWindow);
delegate_xdg_shell!(FilesWindow);
delegate_xdg_window!(FilesWindow);
delegate_registry!(FilesWindow);
