//! XWayland integration: X11 apps, Steam, Proton/Wine games.
//!
//! - XWayland is started on demand-free startup (smithay pre-binds the X11 sockets, so `DISPLAY` is
//!   valid immediately and early X clients simply wait until the server is ready).
//! - Managed X11 windows become regular `Window`s in `OkayState::space` once XWayland has
//!   associated their `wl_surface` (window identity = wl_surface id, like xdg windows).
//! - Override-redirect windows (menus, tooltips, Steam popups, drag icons) are not managed: they
//!   live in `OkayState::x11_override_redirect`, are drawn above all windows at the position the
//!   client chose, never get decorations, tiling or keyboard focus.
//! - Clipboard is bridged both ways between X11 (`CLIPBOARD`) and Wayland (`wl_data_device`).
//!
//! `OKAY_DE_XWAYLAND=0` disables XWayland.

use std::{borrow::Cow, os::fd::OwnedFd, process::Stdio};

use calloop::LoopHandle;
use smithay::{
    desktop::Window,
    input::{
        keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
        Seat,
    },
    reexports::wayland_server::{
        backend::ObjectId, protocol::wl_surface::WlSurface, Resource,
    },
    utils::{IsAlive, Logical, Point, Rectangle, Serial, Size},
    wayland::{
        seat::WaylandFocus,
        selection::{
            data_device::{
                clear_data_device_selection, current_data_device_selection_userdata,
                request_data_device_client_selection, set_data_device_selection,
            },
            SelectionTarget,
        },
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        xwm::{Reorder, ResizeEdge as X11ResizeEdge, WmWindowProperty, XwmId},
        X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler,
    },
};

use crate::{state::OkayState, window::WindowExt};

// ============================================================================
// Keyboard focus target (Wayland surface or X11 window)
// ============================================================================

/// Keyboard focus. X11 windows must be focused through their `X11Surface`, so the X server also
/// gets `SetInputFocus` / `WM_TAKE_FOCUS` (smithay does that in the X11Surface keyboard target).
#[derive(Debug, Clone, PartialEq)]
pub enum KeyboardFocusTarget {
    Wayland(WlSurface),
    X11(X11Surface),
}

impl KeyboardFocusTarget {
    pub fn wl_surface_owned(&self) -> Option<WlSurface> {
        match self {
            Self::Wayland(s) => Some(s.clone()),
            Self::X11(x) => x.wl_surface(),
        }
    }

    /// `ObjectId` of the underlying wl_surface (compat with code comparing surface ids).
    pub fn id(&self) -> Option<ObjectId> {
        self.wl_surface_owned().map(|s| s.id())
    }
}

impl From<WlSurface> for KeyboardFocusTarget {
    fn from(s: WlSurface) -> Self {
        Self::Wayland(s)
    }
}

impl IsAlive for KeyboardFocusTarget {
    fn alive(&self) -> bool {
        match self {
            Self::Wayland(s) => s.alive(),
            Self::X11(x) => x.alive(),
        }
    }
}

impl WaylandFocus for KeyboardFocusTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            Self::Wayland(s) => Some(Cow::Borrowed(s)),
            Self::X11(x) => x.wl_surface().map(Cow::Owned),
        }
    }
}

impl KeyboardTarget<OkayState> for KeyboardFocusTarget {
    fn enter(&self, seat: &Seat<OkayState>, data: &mut OkayState, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        match self {
            Self::Wayland(s) => KeyboardTarget::enter(s, seat, data, keys, serial),
            Self::X11(x) => KeyboardTarget::enter(x, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<OkayState>, data: &mut OkayState, serial: Serial) {
        match self {
            Self::Wayland(s) => KeyboardTarget::leave(s, seat, data, serial),
            Self::X11(x) => KeyboardTarget::leave(x, seat, data, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<OkayState>,
        data: &mut OkayState,
        key: KeysymHandle<'_>,
        state: smithay::backend::input::KeyState,
        serial: Serial,
        time: u32,
    ) {
        match self {
            Self::Wayland(s) => KeyboardTarget::key(s, seat, data, key, state, serial, time),
            Self::X11(x) => KeyboardTarget::key(x, seat, data, key, state, serial, time),
        }
    }

    fn modifiers(&self, seat: &Seat<OkayState>, data: &mut OkayState, modifiers: ModifiersState, serial: Serial) {
        match self {
            Self::Wayland(s) => KeyboardTarget::modifiers(s, seat, data, modifiers, serial),
            Self::X11(x) => KeyboardTarget::modifiers(x, seat, data, modifiers, serial),
        }
    }
}

// ============================================================================
// Startup
// ============================================================================

/// Spawns XWayland and sets `DISPLAY` for OKay DE's children. Returns `false` when disabled or
/// when the `Xwayland` binary is unavailable.
pub fn start(loop_handle: &LoopHandle<'static, OkayState>, state: &mut OkayState) -> bool {
    if std::env::var("OKAY_DE_XWAYLAND").is_ok_and(|v| v == "0") {
        tracing::info!("XWayland disabled (OKAY_DE_XWAYLAND=0)");
        return false;
    }
    let (xwayland, client) = match XWayland::spawn(
        &state.display_handle,
        None,
        std::iter::empty::<(String, String)>(),
        true,
        Stdio::null(),
        Stdio::null(),
        |_| (),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            tracing::warn!(?err, "XWayland not started (is xorg-xwayland installed?) - X11 apps unavailable");
            return false;
        }
    };
    let display_number = xwayland.display_number();
    // Sockets are already bound: X clients started from now on connect and wait for the server.
    std::env::set_var("DISPLAY", format!(":{display_number}"));
    state.xdisplay = Some(display_number);
    tracing::info!(display = display_number, "XWayland starting");

    let handle = loop_handle.clone();
    let inserted = loop_handle.insert_source(xwayland, move |event, _, state| match event {
        XWaylandEvent::Ready { x11_socket, display_number } => {
            match X11Wm::start_wm(handle.clone(), x11_socket, client.clone()) {
                Ok(wm) => {
                    tracing::info!(display = display_number, "XWayland ready, X11 window manager running");
                    state.xwm = Some(wm);
                }
                Err(err) => tracing::error!(?err, "Failed to start the X11 window manager"),
            }
        }
        XWaylandEvent::Error => {
            tracing::error!("XWayland exited unexpectedly; X11 apps will not work this session");
            state.xwm = None;
        }
    });
    if let Err(err) = inserted {
        tracing::error!(?err, "Failed to attach XWayland to the event loop");
        return false;
    }
    state.loop_handle = Some(loop_handle.clone());
    true
}

// ============================================================================
// Window bookkeeping
// ============================================================================

fn managed_window(state: &OkayState, x11: &X11Surface) -> Option<Window> {
    state
        .space
        .elements()
        .find(|w| w.x11_surface() == Some(x11))
        .cloned()
}

/// True if `surface` belongs to an X11 override-redirect window (menu, tooltip, popup).
pub fn is_override_redirect_surface(state: &OkayState, surface: &WlSurface) -> bool {
    state
        .x11_override_redirect
        .iter()
        .any(|x| x.wl_surface().as_ref() == Some(surface))
}

/// Topmost override-redirect window under `pos` (they are above every managed window).
pub fn override_redirect_under(state: &OkayState, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
    state.x11_override_redirect.iter().rev().find_map(|x| {
        let geo = x.geometry();
        if !x.is_mapped() || !geo.to_f64().contains(pos) {
            return None;
        }
        x.wl_surface().map(|s| (s, geo.loc.to_f64()))
    })
}

/// Called after every `wl_surface` commit: promotes pending X11 windows whose surface has just
/// been associated by XWayland into managed windows.
pub fn on_commit(state: &mut OkayState, surface: &WlSurface) {
    let Some(idx) = state
        .x11_pending
        .iter()
        .position(|x| x.wl_surface().as_ref() == Some(surface))
    else {
        return;
    };
    let x11 = state.x11_pending.remove(idx);
    register_managed(state, x11);
}

fn register_managed(state: &mut OkayState, x11: X11Surface) {
    let Some(surface) = x11.wl_surface() else {
        state.x11_pending.push(x11);
        return;
    };
    if managed_window(state, &x11).is_some() {
        return;
    }
    let id = surface.id();
    let window = Window::new_x11_window(x11.clone());
    let geo = x11.geometry();
    let size = if geo.size.w > 0 && geo.size.h > 0 { geo.size } else { Size::from((800, 600)) };

    // Keep the position the client asked for if it is on screen (games, splash screens),
    // otherwise use the compositor's cascade placement.
    let on_screen = state
        .space
        .outputs()
        .filter_map(|o| state.space.output_geometry(o))
        .any(|o| o.contains(geo.loc));
    let loc = if on_screen && geo.loc != Point::from((0, 0)) {
        geo.loc
    } else {
        state.next_window_position(size)
    };

    state.animations.on_window_opened(id.clone(), state.panel.accent_rgb());
    state.workspaces.assign_window(id, state.workspaces.active);
    state.space.map_element(window.clone(), loc, true);
    window.request_x11_size(Some(size));
    if x11.is_fullscreen() {
        state.toggle_fullscreen_window(&window);
    }
    sync_x11_geometry(state);
    state.focus_window(&window);
    state.retile_workspace();
    tracing::info!(title = %x11.title(), class = %x11.class(), "Mapped X11 window");
}

fn forget_window(state: &mut OkayState, x11: &X11Surface) {
    state.x11_pending.retain(|x| x != x11);
    state.x11_override_redirect.retain(|x| x != x11);
    let Some(window) = managed_window(state, x11) else {
        return;
    };
    let id = window.surface_id();
    state.space.unmap_elem(&window);
    if let Some(id) = id {
        state.forget_window_id(&id);
    }
    state.retile_workspace();
    state.refocus_topmost_visible();
}

/// Pushes the compositor's view of every managed X11 window (position in the space + requested
/// size) to the X server. X11 clients need their absolute position for popups and menus.
pub fn sync_x11_geometry(state: &mut OkayState) {
    let updates: Vec<(X11Surface, Rectangle<i32, Logical>)> = state
        .space
        .elements()
        .filter_map(|w| {
            let x11 = w.x11_surface()?;
            let loc = state.space.element_location(w)?;
            let size = w.requested_x11_size().unwrap_or_else(|| x11.geometry().size);
            let rect = Rectangle::new(loc, size);
            (x11.geometry() != rect).then(|| (x11.clone(), rect))
        })
        .collect();
    for (x11, rect) in updates {
        if let Err(err) = x11.configure(rect) {
            tracing::debug!(?err, "X11 configure failed");
        }
    }
}

// ============================================================================
// XwmHandler
// ============================================================================

impl XWaylandShellHandler for OkayState {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    /// Called from both association paths (xwayland_shell commit hook and the legacy
    /// `WL_SURFACE_SERIAL` / `WL_SURFACE_ID` atom handler, which runs outside any commit).
    fn surface_associated(&mut self, _xwm: XwmId, _wl_surface: WlSurface, surface: X11Surface) {
        if let Some(idx) = self.x11_pending.iter().position(|x| x == &surface) {
            let x11 = self.x11_pending.remove(idx);
            register_managed(self, x11);
        }
    }
}

impl XwmHandler for OkayState {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().expect("XwmHandler called without a running X11Wm")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}
    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Err(err) = window.set_mapped(true) {
            tracing::warn!(?err, "Failed to map X11 window");
            return;
        }
        // The wl_surface arrives on a later commit; register then (see `on_commit`).
        if window.wl_surface().is_some() {
            register_managed(self, window);
        } else if !self.x11_pending.contains(&window) {
            self.x11_pending.push(window);
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        if !self.x11_override_redirect.contains(&window) {
            self.x11_override_redirect.push(window);
        }
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        forget_window(self, &window);
        if !window.is_override_redirect() {
            let _ = window.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        forget_window(self, &window);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let mut geo = window.geometry();
        let Some(managed) = managed_window(self, &window) else {
            // Not managed yet (or override-redirect): grant the request as-is.
            if let Some(x) = x {
                geo.loc.x = x;
            }
            if let Some(y) = y {
                geo.loc.y = y;
            }
            if let Some(w) = w {
                geo.size.w = w as i32;
            }
            if let Some(h) = h {
                geo.size.h = h as i32;
            }
            let _ = window.configure(geo);
            return;
        };
        // Managed: the compositor owns layout of fullscreen / maximized / tiled windows.
        let locked = self.workspaces.is_fullscreen(&managed)
            || self.workspaces.is_maximized(&managed)
            || self.workspaces.tiling_enabled();
        if !locked {
            let mut size = managed.requested_x11_size().unwrap_or(geo.size);
            if let Some(w) = w {
                size.w = (w as i32).max(1);
            }
            if let Some(h) = h {
                size.h = (h as i32).max(1);
            }
            managed.request_x11_size(Some(size));
            if let (Some(x), Some(y)) = (x, y) {
                self.space.map_element(managed.clone(), (x, y), false);
            }
        }
        // Always answer with a ConfigureNotify (X clients wait for it), even if denied.
        let loc = self.space.element_location(&managed).unwrap_or(geo.loc);
        let size = managed.requested_x11_size().unwrap_or(geo.size);
        let _ = window.configure(Rectangle::new(loc, size));
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        _window: X11Surface,
        _geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        // Override-redirect windows are drawn at `X11Surface::geometry()`; nothing to do.
    }

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        // Steam/Discord set `_MOTIF_WM_HINTS` (no decorations) after mapping; drop the titlebar
        // space reserved for them.
        if property == WmWindowProperty::MotifHints {
            if let Some(w) = managed_window(self, &window) {
                tracing::debug!(title = %window.title(), csd = window.is_decorated(), "X11 decoration mode changed");
                self.refit_window_layout(&w);
                sync_x11_geometry(self);
            }
        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(w) = managed_window(self, &window) {
            if !self.workspaces.is_maximized(&w) {
                self.toggle_maximize_window(&w);
            }
        }
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(w) = managed_window(self, &window) {
            if self.workspaces.is_maximized(&w) {
                self.toggle_maximize_window(&w);
            }
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(w) = managed_window(self, &window) {
            if !self.workspaces.is_fullscreen(&w) {
                self.toggle_fullscreen_window(&w);
            }
        } else {
            // Request before the wl_surface association: applied in `register_managed`.
            let _ = window.set_fullscreen(true);
        }
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(w) = managed_window(self, &window) {
            if self.workspaces.is_fullscreen(&w) {
                self.toggle_fullscreen_window(&w);
            }
        }
    }

    fn minimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(w) = managed_window(self, &window) {
            if !self.workspaces.is_minimized(&w) {
                self.toggle_minimize_window(&w);
            }
        }
    }

    fn unminimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(w) = managed_window(self, &window) {
            if self.workspaces.is_minimized(&w) {
                self.toggle_minimize_window(&w);
            }
        }
    }

    fn resize_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32, edge: X11ResizeEdge) {
        if let Some(w) = managed_window(self, &window) {
            let edges = crate::state::ResizeEdges {
                top: matches!(edge, X11ResizeEdge::Top | X11ResizeEdge::TopLeft | X11ResizeEdge::TopRight),
                bottom: matches!(edge, X11ResizeEdge::Bottom | X11ResizeEdge::BottomLeft | X11ResizeEdge::BottomRight),
                left: matches!(edge, X11ResizeEdge::Left | X11ResizeEdge::TopLeft | X11ResizeEdge::BottomLeft),
                right: matches!(edge, X11ResizeEdge::Right | X11ResizeEdge::TopRight | X11ResizeEdge::BottomRight),
            };
            self.begin_interactive_resize(&w, edges);
        }
    }

    /// Client-side titlebar drag (Steam, Discord, ...).
    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        if let Some(w) = managed_window(self, &window) {
            self.begin_interactive_move(&w);
        }
    }

    // --- Clipboard bridge -------------------------------------------------------------------

    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        // Only the focused X11 client may read the Wayland clipboard.
        self.seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .is_some_and(|f| matches!(f, KeyboardFocusTarget::X11(_)))
    }

    /// An X11 client pastes data owned by a Wayland client (or the compositor).
    fn send_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        if selection != SelectionTarget::Clipboard {
            return;
        }
        if current_data_device_selection_userdata(&self.seat).is_some() {
            // Compositor-owned clipboard text.
            use std::io::Write;
            let mut file = std::fs::File::from(fd);
            let _ = file.write_all(self.active_clipboard_text.as_bytes());
        } else if let Err(err) = request_data_device_client_selection(&self.seat, mime_type, fd) {
            tracing::debug!(?err, "Failed to forward Wayland clipboard to X11");
        }
    }

    /// An X11 client copied something: offer it to Wayland clients.
    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        if selection == SelectionTarget::Clipboard {
            self.clipboard_from_x11 = true;
            set_data_device_selection(&self.display_handle, &self.seat, mime_types, ());
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        if selection == SelectionTarget::Clipboard
            && self.clipboard_from_x11
            && current_data_device_selection_userdata(&self.seat).is_some()
        {
            self.clipboard_from_x11 = false;
            clear_data_device_selection(&self.display_handle, &self.seat);
        }
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        tracing::warn!("X11 window manager disconnected");
        self.xwm = None;
        self.x11_pending.clear();
        self.x11_override_redirect.clear();
    }
}

/// Wayland -> X11: a Wayland client set the clipboard; announce it to X11 clients.
pub fn wayland_selection_changed(state: &mut OkayState, mime_types: Option<Vec<String>>) {
    if let Some(xwm) = state.xwm.as_mut() {
        if let Err(err) = xwm.new_selection(SelectionTarget::Clipboard, mime_types) {
            tracing::debug!(?err, "Failed to announce clipboard to X11");
        }
    }
}

/// Wayland paste of an X11-owned clipboard (`clipboard_from_x11`): stream it from the X client.
pub fn send_x11_selection(state: &mut OkayState, mime_type: String, fd: OwnedFd) -> bool {
    let (Some(xwm), Some(handle)) = (state.xwm.as_mut(), state.loop_handle.clone()) else {
        return false;
    };
    match xwm.send_selection(SelectionTarget::Clipboard, mime_type, fd, handle) {
        Ok(()) => true,
        Err(err) => {
            tracing::debug!(?err, "Failed to read X11 clipboard");
            false
        }
    }
}
