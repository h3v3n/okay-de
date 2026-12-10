//! Idle handling.
//!
//! OKay DE has no built-in idle timer; screen blanking / auto-lock is done by an idle daemon
//! (swayidle, hypridle, ...) through `ext-idle-notify-v1`, and auto-suspend by logind.
//!
//! - `ext_idle_notifier_v1`: idle daemons get idle/resumed events (input = activity).
//! - `zwp_idle_inhibit_manager_v1`: a *visible* surface (video player, game) can inhibit idle.
//!   While any inhibitor (or the Caffeine toggle) is active, the idle notifier is paused and a
//!   logind `idle` inhibitor lock is held, so neither the idle daemon nor logind's `IdleAction`
//!   blank, lock or suspend the session.

use std::{
    collections::HashSet,
    process::{Child, Command, Stdio},
};

use smithay::{
    desktop::layer_map_for_output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::IsAlive,
    wayland::{
        compositor::get_parent,
        idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState},
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
    },
};

use crate::{state::OkayState, window::WindowExt};

/// Idle-related state kept in `OkayState::idle`.
pub struct IdleState {
    /// Keeps the `zwp_idle_inhibit_manager_v1` global alive.
    #[allow(dead_code)]
    pub inhibit_manager: IdleInhibitManagerState,
    /// Created once the event loop exists (`init`), before any client connects.
    pub notifier: Option<IdleNotifierState<OkayState>>,
    /// Surfaces that requested an inhibitor (only visible ones count).
    pub inhibitors: HashSet<WlSurface>,
    /// Whether idle is currently inhibited.
    pub inhibited: bool,
    /// `systemd-inhibit --what=idle` holding a logind idle lock while inhibited.
    logind_lock: Option<Child>,
}

impl std::fmt::Debug for IdleState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdleState")
            .field("inhibitors", &self.inhibitors.len())
            .field("inhibited", &self.inhibited)
            .finish()
    }
}

impl IdleState {
    pub fn new(display: &smithay::reexports::wayland_server::DisplayHandle) -> Self {
        Self {
            inhibit_manager: IdleInhibitManagerState::new::<OkayState>(display),
            notifier: None,
            inhibitors: HashSet::new(),
            inhibited: false,
            logind_lock: None,
        }
    }
}

/// Creates the `ext-idle-notify` global (needs the event loop for its timers).
pub fn init(state: &mut OkayState, loop_handle: calloop::LoopHandle<'static, OkayState>) {
    state.idle.notifier = Some(IdleNotifierState::new(&state.display_handle, loop_handle));
}

/// Any user input resets idle timers of idle daemons.
pub fn notify_activity(state: &mut OkayState) {
    let seat = state.seat.clone();
    if let Some(notifier) = state.idle.notifier.as_mut() {
        notifier.notify_activity(&seat);
    }
}

fn root(surface: &WlSurface) -> WlSurface {
    let mut cur = surface.clone();
    while let Some(parent) = get_parent(&cur) {
        cur = parent;
    }
    cur
}

/// Per protocol, an inhibitor only applies while its surface is visible.
fn surface_visible(state: &OkayState, surface: &WlSurface) -> bool {
    let root = root(surface);
    let in_window = state.space.elements().any(|w| {
        w.root_surface().as_ref() == Some(&root)
            && state.workspaces.is_visible(w)
            && !state.workspaces.is_minimized(w)
    });
    in_window
        || state.space.outputs().any(|o| {
            layer_map_for_output(o)
                .layers()
                .any(|l| l.wl_surface() == &root)
        })
}

/// Recomputes the inhibited state; called once per event-loop iteration.
pub fn update(state: &mut OkayState) {
    state.idle.inhibitors.retain(|s| s.alive());
    let by_surface = state
        .idle
        .inhibitors
        .iter()
        .any(|s| surface_visible(state, s));
    let inhibited = by_surface || state.caffeine_child.is_some();
    if inhibited == state.idle.inhibited {
        return;
    }
    state.idle.inhibited = inhibited;
    if let Some(notifier) = state.idle.notifier.as_mut() {
        notifier.set_is_inhibited(inhibited);
    }
    tracing::info!(inhibited, "Idle inhibition changed");

    if inhibited && state.caffeine_child.is_none() {
        // Caffeine already holds its own idle:sleep lock.
        state.idle.logind_lock = Command::new("systemd-inhibit")
            .args([
                "--what=idle",
                "--who=OKay DE",
                "--why=An application is playing video or a game",
                "--mode=block",
                "sleep",
                "infinity",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| tracing::debug!(?err, "systemd-inhibit unavailable"))
            .ok();
    } else if !inhibited {
        release_logind_lock(state);
    }
}

fn release_logind_lock(state: &mut OkayState) {
    if let Some(mut child) = state.idle.logind_lock.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for IdleState {
    fn drop(&mut self) {
        if let Some(mut child) = self.logind_lock.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl IdleInhibitHandler for OkayState {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle.inhibitors.insert(surface);
        update(self);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle.inhibitors.remove(&surface);
        update(self);
    }
}

impl IdleNotifierHandler for OkayState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        self.idle
            .notifier
            .as_mut()
            .expect("ext-idle-notify used before idle::init")
    }
}

smithay::delegate_idle_inhibit!(OkayState);
smithay::delegate_idle_notify!(OkayState);
