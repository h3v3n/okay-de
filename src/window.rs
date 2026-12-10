//! Helpers that work for both kinds of managed windows in `Space<Window>`:
//! Wayland xdg-toplevels and XWayland (X11) windows.
//!
//! Windows are identified by the `ObjectId` of their `wl_surface` everywhere in OKay DE
//! (workspaces, focus stack, animations, taskbar). X11 windows only get a `wl_surface` once
//! XWayland associates it, which is why they are mapped into the space only after that
//! (see `xwayland.rs`).

use smithay::{
    desktop::Window,
    reexports::wayland_server::{backend::ObjectId, protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Size},
    wayland::seat::WaylandFocus,
};

/// Size the compositor wants an X11 window to have (stored in the window's user data).
/// X11 windows are configured with absolute geometry, so the requested size is combined with the
/// window's position in the space by [`crate::xwayland::sync_x11_geometry`].
#[derive(Default)]
struct X11RequestedSize(std::sync::Mutex<Option<Size<i32, Logical>>>);

/// Last seen `geometry().loc` (client-side shadow/CSD offset), see `take_geometry_offset_change`.
#[derive(Default)]
struct LastGeometryOffset(std::sync::Mutex<Option<smithay::utils::Point<i32, Logical>>>);

pub trait WindowExt {
    /// `ObjectId` of the window's root `wl_surface` (stable window identity).
    fn surface_id(&self) -> Option<ObjectId>;
    /// The window's root `wl_surface`, if it has one yet.
    fn root_surface(&self) -> Option<WlSurface>;
    /// X11 window that draws its own decorations (`_MOTIF_WM_HINTS`: Steam, Discord, borderless
    /// games). OKay DE then draws no titlebar, border or shadow for it.
    fn client_decorated(&self) -> bool;
    fn title_string(&self) -> String;
    fn app_id_string(&self) -> String;
    /// Politely asks the client to close (xdg `close` / X11 `WM_DELETE_WINDOW`).
    fn close(&self);
    /// Requests a new size. xdg-toplevels get it in the next configure (callers already send
    /// it); X11 windows are reconfigured by `sync_x11_geometry`.
    fn request_x11_size(&self, size: Option<Size<i32, Logical>>);
    fn requested_x11_size(&self) -> Option<Size<i32, Logical>>;
    /// Sets the X11 `_NET_WM_STATE` bits the compositor controls.
    fn set_x11_state(&self, maximized: Option<bool>, fullscreen: Option<bool>);
    /// True once each time the client's geometry offset (`geometry().loc`, e.g. GTK shadows)
    /// differs from the last call. Layout code places the *visible* window, so a new offset means
    /// tiled / maximized windows must be laid out again.
    fn take_geometry_offset_change(&self) -> bool;
}

impl WindowExt for Window {
    fn surface_id(&self) -> Option<ObjectId> {
        self.wl_surface().map(|s| s.id())
    }

    fn root_surface(&self) -> Option<WlSurface> {
        self.wl_surface().map(|s| s.into_owned())
    }

    fn client_decorated(&self) -> bool {
        self.x11_surface().is_some_and(|x| x.is_decorated())
    }

    fn title_string(&self) -> String {
        if let Some(x11) = self.x11_surface() {
            return x11.title();
        }
        self.toplevel()
            .and_then(|t| {
                smithay::wayland::compositor::with_states(t.wl_surface(), |states| {
                    states
                        .data_map
                        .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok().and_then(|d| d.title.clone()))
                })
            })
            .unwrap_or_default()
    }

    fn app_id_string(&self) -> String {
        if let Some(x11) = self.x11_surface() {
            let class = x11.class();
            return if class.is_empty() { x11.instance() } else { class };
        }
        self.toplevel()
            .and_then(|t| {
                smithay::wayland::compositor::with_states(t.wl_surface(), |states| {
                    states
                        .data_map
                        .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok().and_then(|d| d.app_id.clone()))
                })
            })
            .unwrap_or_default()
    }

    fn close(&self) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.send_close();
        } else if let Some(x11) = self.x11_surface() {
            if let Err(err) = x11.close() {
                tracing::warn!(?err, "Failed to close X11 window");
            }
        }
    }

    fn request_x11_size(&self, size: Option<Size<i32, Logical>>) {
        if self.x11_surface().is_none() {
            return;
        }
        let data = self.user_data();
        data.insert_if_missing_threadsafe(X11RequestedSize::default);
        if let Some(slot) = data.get::<X11RequestedSize>() {
            *slot.0.lock().unwrap() = size.filter(|s| s.w > 0 && s.h > 0);
        }
    }

    fn requested_x11_size(&self) -> Option<Size<i32, Logical>> {
        self.user_data()
            .get::<X11RequestedSize>()
            .and_then(|slot| *slot.0.lock().unwrap())
    }

    fn take_geometry_offset_change(&self) -> bool {
        let loc = self.geometry().loc;
        let data = self.user_data();
        data.insert_if_missing_threadsafe(LastGeometryOffset::default);
        let Some(slot) = data.get::<LastGeometryOffset>() else {
            return false;
        };
        let mut last = slot.0.lock().unwrap();
        let changed = last.is_some_and(|l| l != loc);
        *last = Some(loc);
        changed
    }

    fn set_x11_state(&self, maximized: Option<bool>, fullscreen: Option<bool>) {
        let Some(x11) = self.x11_surface() else {
            return;
        };
        if let Some(m) = maximized {
            let _ = x11.set_maximized(m);
        }
        if let Some(f) = fullscreen {
            let _ = x11.set_fullscreen(f);
        }
    }
}


/// Applies a size and/or state change to any window kind.
/// - xdg-toplevel: pending state + `send_configure`.
/// - X11: requested size (applied by `sync_x11_geometry`) + `_NET_WM_STATE` maximized/fullscreen.
///
/// `size = None` leaves the size unchanged.
pub fn configure_window(
    window: &Window,
    size: Option<Size<i32, Logical>>,
    set: &[smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State],
    unset: &[smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State],
) {
    use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
    if let Some(toplevel) = window.toplevel() {
        toplevel.with_pending_state(|s| {
            for st in unset {
                s.states.unset(*st);
            }
            for st in set {
                s.states.set(*st);
            }
            if size.is_some() {
                s.size = size;
            }
        });
        toplevel.send_configure();
    } else if window.is_x11() {
        if size.is_some() {
            window.request_x11_size(size);
        }
        let flag = |st: State| {
            if set.contains(&st) {
                Some(true)
            } else if unset.contains(&st) {
                Some(false)
            } else {
                None
            }
        };
        window.set_x11_state(flag(State::Maximized), flag(State::Fullscreen));
    }
}
