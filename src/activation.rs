//! `xdg_activation_v1`: lets an app hand focus to another app's window, e.g. clicking a link in
//! Discord or a terminal raises the already-open browser window.
//!
//! Focus-stealing prevention: only tokens created in response to a real input event of the
//! currently focused client (the serial is not older than the last keyboard focus change) and
//! used within 10 seconds may activate a window. Other requests are ignored (logged).

use std::time::Duration;

use smithay::{
    input::Seat,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::{
        compositor::get_parent,
        xdg_activation::{XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData},
    },
};

use crate::{state::OkayState, window::WindowExt};

const TOKEN_MAX_AGE: Duration = Duration::from_secs(10);

impl XdgActivationHandler for OkayState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let Some((serial, wl_seat)) = data.serial.as_ref() else {
            tracing::debug!(app_id = ?data.app_id, "xdg-activation token without input serial rejected");
            return false;
        };
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        let same_seat = Seat::<OkayState>::from_resource(wl_seat).is_some_and(|s| s == self.seat);
        let fresh = keyboard
            .last_enter()
            .is_some_and(|last_enter| serial.is_no_older_than(&last_enter));
        same_seat && fresh
    }

    fn request_activation(&mut self, token: XdgActivationToken, token_data: XdgActivationTokenData, surface: WlSurface) {
        if token_data.timestamp.elapsed() < TOKEN_MAX_AGE {
            activate_surface(self, &surface);
        } else {
            tracing::debug!("Ignoring expired xdg-activation token");
        }
        self.xdg_activation_state.remove_token(&token);
    }
}

/// Brings the window owning `surface` to the user: switches workspace, restores it if
/// minimized, raises and focuses it.
pub fn activate_surface(state: &mut OkayState, surface: &WlSurface) {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    let Some(window) = state
        .space
        .elements()
        .find(|w| w.root_surface().as_ref() == Some(&root))
        .cloned()
    else {
        return;
    };
    if let Some(id) = window.surface_id() {
        let ws = state.workspaces.window_workspace(&id);
        if ws != state.workspaces.active {
            state.switch_workspace(ws);
        }
    }
    if state.workspaces.is_minimized(&window) {
        state.toggle_minimize_window(&window);
    }
    state.focus_window(&window);
    tracing::info!(title = %window.title_string(), "Window activated via xdg-activation");
}

smithay::delegate_xdg_activation!(OkayState);
