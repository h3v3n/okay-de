use crate::window::WindowExt;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::PathBuf,
    time::Instant,
};

use calloop::LoopSignal;
use smithay::{
    desktop::{layer_map_for_output, PopupManager, Space, Window, WindowSurfaceType},
    input::{
        keyboard::XkbConfig,
        pointer::CursorImageStatus,
        Seat, SeatState,
    },
    output::Output,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason, ObjectId},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle, Resource,
        },
    },
    utils::{Logical, Point, Rectangle, Size, SERIAL_COUNTER},
    wayland::{
        compositor::{with_states, CompositorClientState, CompositorState},
        dmabuf::{DmabufGlobal, DmabufState},
        pointer_constraints::PointerConstraintsState,
        relative_pointer::RelativePointerManagerState,
        xdg_activation::XdgActivationState,
        xwayland_shell::XWaylandShellState,
        fractional_scale::{self, FractionalScaleManagerState},
        output::OutputManagerState,
        selection::{
            data_device::{set_data_device_selection, DataDeviceState},
            wlr_data_control::DataControlState,
        },
        session_lock::{LockSurface, SessionLockManagerState},
        shell::{
            wlr_layer::{Layer, WlrLayerShellState},
            xdg::{decoration::XdgDecorationState, XdgShellState},
        },
        shm::ShmState,
    },
};

pub const TITLEBAR_HEIGHT: i32 = 28;

/// Height of the OKay server-side titlebar drawn above `window`: 0 for self-decorated X11
/// windows (Steam, Discord, borderless games), so they fill their maximized / tiled / snapped
/// area completely instead of leaving an empty strip above them.
pub fn titlebar_height(window: &Window) -> i32 {
    if window.client_decorated() {
        0
    } else {
        TITLEBAR_HEIGHT
    }
}

/// Backend callback validating a client dmabuf against the renderer (returns `true` if importable).
pub type DmabufImportHook = Box<dyn FnMut(&smithay::backend::allocator::dmabuf::Dmabuf) -> bool>;

/// Visual theme and rendering configuration for OKay DE.
/// Decoupled from the renderer so custom GLSL shaders, animations, and
/// user settings can mutate this state at runtime.
#[derive(Debug, Clone)]
pub struct CompositorTheme {
    /// Background clear color `[r, g, b, a]` (linear RGBA).
    pub background_color: [f32; 4],
    /// Border color for the currently focused window.
    pub active_border_color: [f32; 4],
    /// Border color for unfocused windows.
    pub inactive_border_color: [f32; 4],
    /// Border thickness in logical pixels.
    pub border_width: i32,
}

impl Default for CompositorTheme {
    fn default() -> Self {
        Self {
            // Deep obsidian slate (#0d0d14)
            background_color: [0.051, 0.051, 0.078, 1.0],
            // Soft lavender accent (#c9a0dc)
            active_border_color: [0.788, 0.627, 0.863, 1.0],
            // Muted slate (#2a2a3a)
            inactive_border_color: [0.165, 0.165, 0.227, 1.0],
            border_width: 2,
        }
    }
}

/// Per-workspace or global window layout mode (`Super + T` cycles through these).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    Floating,
    MasterStack,
    Dwindle,
}

impl LayoutMode {
    pub fn next(self) -> Self {
        match self {
            Self::Floating => Self::MasterStack,
            Self::MasterStack => Self::Dwindle,
            Self::Dwindle => Self::Floating,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Floating => "FLT",
            Self::MasterStack => "TILE",
            Self::Dwindle => "DWND",
        }
    }
}

/// Edge / corner snap target when dragging windows to screen edges or pressing `Super + Arrows`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapZone {
    LeftHalf,
    RightHalf,
    BottomHalf,
    TopLeftQuarter,
    TopRightQuarter,
    BottomLeftQuarter,
    BottomRightQuarter,
    Maximize,
}

/// A tabbed container of stacked windows sharing the same screen geometry.
#[derive(Debug, Clone)]
pub struct WindowStack {
    pub tabs: Vec<ObjectId>,
    pub active: usize,
}

/// Manages virtual workspaces (1..=9), per-window states, window stacks, and tiling/floating layout.
#[derive(Debug)]
pub struct WorkspaceManager {
    pub active: usize,
    pub count: usize,
    pub window_map: HashMap<ObjectId, usize>,
    pub minimized: HashSet<ObjectId>,
    pub fullscreen: HashSet<ObjectId>,
    pub maximized: HashSet<ObjectId>,
    pub shaded: HashSet<ObjectId>,
    pub always_on_top: HashSet<ObjectId>,
    pub saved_geometries: HashMap<ObjectId, Rectangle<i32, Logical>>,
    pub layout_mode: LayoutMode,
    pub per_workspace_layouts: HashMap<usize, LayoutMode>,
    pub master_ratio: f32,
    pub tile_order: Vec<ObjectId>,
    pub window_stacks: Vec<WindowStack>,
}

impl Default for WorkspaceManager {
    fn default() -> Self {
        Self {
            active: 1,
            count: 9,
            window_map: HashMap::new(),
            minimized: HashSet::new(),
            fullscreen: HashSet::new(),
            maximized: HashSet::new(),
            shaded: HashSet::new(),
            always_on_top: HashSet::new(),
            saved_geometries: HashMap::new(),
            layout_mode: LayoutMode::Floating,
            per_workspace_layouts: HashMap::new(),
            master_ratio: 0.50,
            tile_order: Vec::new(),
            window_stacks: Vec::new(),
        }
    }
}

impl WorkspaceManager {
    pub fn active_layout(&self) -> LayoutMode {
        self.per_workspace_layouts
            .get(&self.active)
            .copied()
            .unwrap_or(self.layout_mode)
    }

    pub fn set_active_layout(&mut self, mode: LayoutMode) {
        self.layout_mode = mode;
        self.per_workspace_layouts.insert(self.active, mode);
    }

    pub fn tiling_enabled(&self) -> bool {
        self.active_layout() != LayoutMode::Floating
    }

    pub fn assign_window(&mut self, surface_id: ObjectId, workspace: usize) {
        let ws = workspace.clamp(1, self.count);
        self.window_map.insert(surface_id.clone(), ws);
        if !self.tile_order.contains(&surface_id) {
            self.tile_order.push(surface_id);
        }
    }

    pub fn remove_window(&mut self, surface_id: &ObjectId) {
        self.window_map.remove(surface_id);
        self.minimized.remove(surface_id);
        self.fullscreen.remove(surface_id);
        self.maximized.remove(surface_id);
        self.shaded.remove(surface_id);
        self.always_on_top.remove(surface_id);
        self.saved_geometries.remove(surface_id);
        self.tile_order.retain(|x| x != surface_id);
    }

    pub fn window_workspace(&self, surface_id: &ObjectId) -> usize {
        self.window_map.get(surface_id).copied().unwrap_or(self.active)
    }

    pub fn is_on_active_workspace(&self, window: &Window) -> bool {
        if let Some(id) = window.surface_id() {
            return self.window_workspace(&id) == self.active;
        }
        true
    }

    pub fn is_minimized(&self, window: &Window) -> bool {
        window
            .surface_id().map(|id| self.minimized.contains(&id))
            .unwrap_or(false)
    }

    pub fn is_fullscreen(&self, window: &Window) -> bool {
        window
            .surface_id().map(|id| self.fullscreen.contains(&id))
            .unwrap_or(false)
    }

    pub fn is_maximized(&self, window: &Window) -> bool {
        window
            .surface_id().map(|id| self.maximized.contains(&id))
            .unwrap_or(false)
    }

    pub fn is_shaded(&self, window: &Window) -> bool {
        window
            .surface_id().map(|id| self.shaded.contains(&id))
            .unwrap_or(false)
    }

    pub fn is_pinned(&self, window: &Window) -> bool {
        window
            .surface_id().map(|id| self.always_on_top.contains(&id))
            .unwrap_or(false)
    }

    pub fn is_hidden_in_stack(&self, window: &Window) -> bool {
        let Some(id) = window.surface_id() else {
            return false;
        };
        for stack in &self.window_stacks {
            if stack.tabs.contains(&id) {
                return stack.tabs.get(stack.active) != Some(&id);
            }
        }
        false
    }

    pub fn is_visible(&self, window: &Window) -> bool {
        self.is_on_active_workspace(window)
            && !self.is_minimized(window)
            && !self.is_hidden_in_stack(window)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResizeEdges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

/// Interactive window move / resize grab state.
#[derive(Debug, Clone)]
pub enum PointerGrabMode {
    Move {
        window: Window,
        initial_pointer: Point<f64, Logical>,
        initial_window_loc: Point<i32, Logical>,
    },
    Resize {
        window: Window,
        initial_pointer: Point<f64, Logical>,
        initial_window_loc: Point<i32, Logical>,
        initial_size: Size<i32, Logical>,
        edges: ResizeEdges,
    },
}

/// Per-client Wayland state required by Smithay's `CompositorHandler`.
#[derive(Debug, Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// Central compositor state for OKay DE.
pub struct OkayState {
    pub display_handle: DisplayHandle,
    pub loop_signal: LoopSignal,
    pub running: bool,
    pub start_time: Instant,
    pub socket_name: OsString,

    // Wayland protocol states
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    #[allow(dead_code)]
    pub xdg_decoration_state: XdgDecorationState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    #[allow(dead_code)]
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Self>,
    pub data_device_state: DataDeviceState,
    #[allow(dead_code)]
    pub data_control_state: DataControlState,
    #[allow(dead_code)]
    pub fractional_scale_manager_state: FractionalScaleManagerState,
    pub session_lock_state: SessionLockManagerState,
    /// linux-dmabuf (zero-copy GPU buffers from clients). The global is created by the backend
    /// once a renderer exists (see `main.rs`), so it advertises the renderer's real formats.
    pub dmabuf_state: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    /// Test-imports a client dmabuf into the active renderer; `None` = accept (winit backend).
    pub dmabuf_import_hook: Option<DmabufImportHook>,
    /// zwp_relative_pointer_manager_v1 + zwp_pointer_constraints_v1 (games / 3D camera control).
    #[allow(dead_code)]
    pub relative_pointer_state: RelativePointerManagerState,
    #[allow(dead_code)]
    pub pointer_constraints_state: PointerConstraintsState,

    /// idle-inhibit + ext-idle-notify (see `idle.rs`).
    pub idle: crate::idle::IdleState,
    /// xdg_activation_v1 (see `activation.rs`).
    pub xdg_activation_state: XdgActivationState,

    // XWayland (X11 apps, Steam, Proton) - see `xwayland.rs`
    pub xwayland_shell_state: XWaylandShellState,
    pub xwm: Option<smithay::xwayland::X11Wm>,
    /// X11 display number (`DISPLAY=:N`) once XWayland is spawned.
    pub xdisplay: Option<u32>,
    /// Mapped X11 windows waiting for XWayland to associate their wl_surface.
    pub x11_pending: Vec<smithay::xwayland::X11Surface>,
    /// Unmanaged X11 windows (menus, tooltips) drawn above everything at their own position.
    pub x11_override_redirect: Vec<smithay::xwayland::X11Surface>,
    /// The clipboard currently offered to Wayland clients belongs to an X11 client.
    pub clipboard_from_x11: bool,
    pub loop_handle: Option<calloop::LoopHandle<'static, OkayState>>,
    pub ext_lock_surfaces: Vec<(Output, LockSurface)>,
    pub ext_locked: bool,

    // Seat & input tracking
    pub seat: Seat<Self>,
    pub pointer_location: Point<f64, Logical>,
    pub cursor_status: CursorImageStatus,
    pub pointer_grab: Option<PointerGrabMode>,
    pub super_pressed: bool,
    pub pointer_sensitivity: f64,
    pub natural_scroll: bool,
    pub pointer_accel_disabled: bool,
    pub libinput_devices: Vec<smithay::reexports::input::Device>,
    pub active_clipboard_text: String,
    pub pending_screencopies: Vec<crate::screencopy::PendingScreencopy>,
    pub pending_native_screenshot: Option<(PathBuf, Option<Rectangle<i32, Logical>>)>,
    /// Floating flash → thumbnail feedback of the last screenshot.
    pub screenshot_preview: Option<crate::screenshot::ScreenshotPreview>,
    /// True while a screenshot is being rendered offscreen (hides cursor and preview).
    pub capturing_screenshot: bool,
    /// Open right-click menu (desktop, icon, window, menu bar widgets).
    pub context_menu: Option<crate::context_menu::ContextMenu>,
    pub pending_color_pick: Option<Point<i32, Logical>>,
    /// Button whose press was consumed by the color picker; its release must not reach clients.
    pub color_pick_swallowed_button: Option<u32>,
    pub caffeine_child: Option<std::process::Child>,
    pub last_titlebar_click: Option<(ObjectId, Instant)>,
    pub last_status_poll: Instant,
    pub last_config_poll: Instant,
    pub config_last_mtime: Option<std::time::SystemTime>,
    pub hot_corner_hover: Option<(usize, Instant)>,
    pub hot_corner_fired: bool,

    // Desktop, window registry & workspaces
    pub space: Space<Window>,
    pub popups: PopupManager,
    pub workspaces: WorkspaceManager,
    pub focus_stack: Vec<ObjectId>,
    pub next_spawn_offset: i32,

    // Visual theme & future shader/animation hooks
    pub theme: CompositorTheme,
    pub blur_dirty: bool,

    // Native desktop wallpaper, taskbar/launcher panel, settings window, animations & overlays
    pub desktop: crate::desktop::DesktopState,
    pub panel: crate::panel::PanelState,
    pub settings: crate::settings::SettingsState,
    pub animations: crate::animation::AnimationManager,
    pub overlays: crate::overlays::OverlaysState,
    pub adshield: crate::adshield::AdShieldManager,
}

impl OkayState {
    pub fn apply_pointer_accel_profile(&mut self) {
        let profile = if self.pointer_accel_disabled {
            smithay::reexports::input::AccelProfile::Flat
        } else {
            smithay::reexports::input::AccelProfile::Adaptive
        };
        for dev in &mut self.libinput_devices {
            if dev.has_capability(smithay::reexports::input::DeviceCapability::Pointer) {
                let _ = dev.config_send_events_set_mode(
                    smithay::reexports::input::SendEventsMode::ENABLED,
                );
                let _ = dev.config_accel_set_speed(0.0);
                let supported = dev.config_accel_profiles();
                if supported.contains(&profile) {
                    let _ = dev.config_accel_set_profile(profile);
                }
            }
        }
    }

    pub fn new(
        display: &Display<Self>,
        loop_signal: LoopSignal,
        socket_name: OsString,
    ) -> Self {
        let display_handle = display.handle();

        let compositor_state = CompositorState::new::<Self>(&display_handle);
        let xdg_shell_state = XdgShellState::new::<Self>(&display_handle);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&display_handle);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&display_handle);
        let shm_state = ShmState::new::<Self>(&display_handle, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&display_handle);
        let mut seat_state = SeatState::new();
        let data_device_state = DataDeviceState::new::<Self>(&display_handle);
        let data_control_state = DataControlState::new::<Self, _>(&display_handle, None, |_| true);
        let fractional_scale_manager_state =
            FractionalScaleManagerState::new::<Self>(&display_handle);
        let relative_pointer_state = RelativePointerManagerState::new::<Self>(&display_handle);
        let pointer_constraints_state = PointerConstraintsState::new::<Self>(&display_handle);
        let xwayland_shell_state = XWaylandShellState::new::<Self>(&display_handle);
        let idle = crate::idle::IdleState::new(&display_handle);
        let xdg_activation_state = XdgActivationState::new::<Self>(&display_handle);
        let session_lock_state =
            SessionLockManagerState::new::<Self, _>(&display_handle, |_| true);
        crate::screencopy::init_screencopy_global(&display_handle);

        let mut seat = seat_state.new_wl_seat(&display_handle, "seat-0");
        if let Err(err) = seat.add_keyboard(XkbConfig::default(), 250, 35) {
            tracing::warn!(?err, "Failed to initialize XKB keyboard on seat-0");
        }
        seat.add_pointer();

        let mut panel = crate::panel::PanelState::new();
        let cfg = panel.load_config_file();
        let mut theme = CompositorTheme::default();
        theme.active_border_color = panel.accent_f32();

        let mut animations = crate::animation::AnimationManager::new();
        animations.enabled = cfg.anim_enabled;
        animations.speed = cfg.anim_speed;
        animations.minimize_effect = cfg.minimize_effect;

        let mut settings = crate::settings::SettingsState::new();
        settings.xkb_layout = cfg.xkb_layout;

        let mut overlays = crate::overlays::OverlaysState::new();
        overlays.lock_pin = cfg.lock_pin;

        let adshield = crate::adshield::AdShieldManager::new(
            panel.adshield_enabled,
            panel.adshield_whitelist.clone(),
            panel.adshield_blacklist.clone(),
        );

        Self {
            display_handle,
            loop_signal,
            running: true,
            start_time: Instant::now(),
            socket_name,
            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            data_control_state,
            fractional_scale_manager_state,
            session_lock_state,
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            dmabuf_import_hook: None,
            relative_pointer_state,
            pointer_constraints_state,
            xwayland_shell_state,
            idle,
            xdg_activation_state,
            xwm: None,
            xdisplay: None,
            x11_pending: Vec::new(),
            x11_override_redirect: Vec::new(),
            clipboard_from_x11: false,
            loop_handle: None,
            ext_lock_surfaces: Vec::new(),
            ext_locked: false,
            seat,
            pointer_location: Point::from((0.0, 0.0)),
            cursor_status: CursorImageStatus::default_named(),
            pointer_grab: None,
            super_pressed: false,
            pointer_sensitivity: cfg.pointer_speed,
            natural_scroll: cfg.natural_scroll,
            pointer_accel_disabled: panel.pointer_accel_disabled,
            libinput_devices: Vec::new(),
            active_clipboard_text: String::new(),
            pending_screencopies: Vec::new(),
            pending_native_screenshot: None,
            screenshot_preview: None,
            capturing_screenshot: false,
            context_menu: None,
            pending_color_pick: None,
            color_pick_swallowed_button: None,
            caffeine_child: None,
            last_titlebar_click: None,
            last_status_poll: Instant::now(),
            last_config_poll: Instant::now(),
            config_last_mtime: None,
            hot_corner_hover: None,
            hot_corner_fired: false,
            space: Space::default(),
            popups: PopupManager::default(),
            workspaces: WorkspaceManager::default(),
            focus_stack: Vec::new(),
            next_spawn_offset: 0,
            theme,
            blur_dirty: true,
            desktop: crate::desktop::DesktopState::new(),
            panel,
            settings,
            animations,
            overlays,
            adshield,
        }
    }

    /// Sets the compositor-owned Wayland clipboard selection so any Wayland app can paste it.
    pub fn set_compositor_clipboard(&mut self, text: String) {
        self.active_clipboard_text = text;
        self.clipboard_from_x11 = false;
        crate::xwayland::wayland_selection_changed(
            self,
            Some(vec!["text/plain;charset=utf-8".into(), "text/plain".into(), "UTF8_STRING".into()]),
        );
        set_data_device_selection(
            &self.display_handle,
            &self.seat,
            vec![
                "text/plain;charset=utf-8".to_string(),
                "text/plain".to_string(),
                "UTF8_STRING".to_string(),
            ],
            (),
        );
    }

    /// Spawns user-configured `autostart` commands and `~/.config/okay-de/autostart.sh`
    /// in the background after `WAYLAND_DISPLAY` is set.
    pub fn spawn_autostart(&self) {
        for cmd in &self.panel.autostart_cmds {
            let trimmed = cmd.trim();
            if trimmed.is_empty() {
                continue;
            }
            tracing::info!(cmd = %trimmed, "Launching autostart command");
            let _ = std::process::Command::new("sh")
                .arg("-c")
                .arg(trimmed)
                .env("WAYLAND_DISPLAY", &self.socket_name)
                .spawn();
        }
        if let Ok(home) = std::env::var("HOME") {
            let script = PathBuf::from(home).join(".config/okay-de/autostart.sh");
            if script.is_file() {
                tracing::info!(?script, "Launching autostart.sh");
                let _ = std::process::Command::new("sh")
                    .arg(&script)
                    .env("WAYLAND_DISPLAY", &self.socket_name)
                    .spawn();
            }
        }
    }

    /// Returns the currently focused `Window`, if any is visible on the active workspace.
    pub fn focused_window(&self) -> Option<Window> {
        let keyboard = self.seat.get_keyboard()?;
        let focused_surface = keyboard.current_focus()?;
        self.space
            .elements()
            .find(|w| {
                self.workspaces.is_visible(w)
                    && w.surface_id() == focused_surface.wl_surface_owned().map(|s| s.id())
            })
            .cloned()
    }

    /// Focuses and raises a window, updating keyboard focus and the focus stack.
    pub fn focus_window(&mut self, window: &Window) {
        self.space.raise_element(window, true);
        let Some(surface) = window.root_surface() else {
            return;
        };
        let id = surface.id();
        self.focus_stack.retain(|x| x != &id);
        self.focus_stack.push(id);

        // X11 windows need X-side focus + stacking (handled by the X11Surface focus target).
        let target = match window.x11_surface() {
            Some(x11) => {
                if let Some(xwm) = self.xwm.as_mut() {
                    let _ = xwm.raise_window(x11);
                }
                crate::xwayland::KeyboardFocusTarget::X11(x11.clone())
            }
            None => crate::xwayland::KeyboardFocusTarget::Wayland(surface),
        };
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, Some(target), SERIAL_COUNTER.next_serial());
        }
    }

    /// Clears keyboard focus or focuses the topmost visible window on the active workspace.
    pub fn refocus_topmost_visible(&mut self) {
        let topmost = self
            .space
            .elements()
            .rev()
            .find(|w| self.workspaces.is_visible(w))
            .cloned();

        if let Some(win) = topmost {
            self.focus_window(&win);
        } else if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        }
    }

    /// Switches the active workspace (1..=9) with a smooth horizontal slide animation.
    pub fn switch_workspace(&mut self, index: usize) {
        let target = index.clamp(1, self.workspaces.count);
        let old = self.workspaces.active;
        if old == target {
            return;
        }
        let out_w = self
            .output_under_pointer()
            .and_then(|o| self.space.output_geometry(&o))
            .map(|g| g.size.w)
            .unwrap_or(1280);
        self.workspaces.active = target;
        self.animations.on_workspace_switched(old, target, out_w);
        self.overlays
            .show_osd("Workspace", &format!("Workspace {}", target), None);
        tracing::info!(workspace = target, "Switched workspace");
        self.retile_workspace();
        self.refocus_topmost_visible();
    }

    /// Moves the currently focused window to another workspace.
    pub fn move_focused_to_workspace(&mut self, index: usize) {
        let target = index.clamp(1, self.workspaces.count);
        if let Some(win) = self.focused_window() {
            if let Some(id) = win.surface_id() {
                self.workspaces.assign_window(id, target);
                tracing::info!(workspace = target, "Moved focused window to workspace");
                self.retile_workspace();
                self.refocus_topmost_visible();
            }
        }
    }

    /// Sends a close request to the currently focused window.
    pub fn close_focused_window(&mut self) {
        if let Some(win) = self.focused_window() {
            tracing::debug!("Sending close request to focused window");
            win.close();
        }
    }

    /// Toggles fullscreen state (`Super + F`) for the currently focused window.
    pub fn toggle_fullscreen_focused(&mut self) {
        if let Some(win) = self.focused_window() {
            self.toggle_fullscreen_window(&win);
        }
    }

    /// Starts an interactive move of `window` (client-initiated, e.g. X11 `_NET_WM_MOVERESIZE`).
    pub fn begin_interactive_move(&mut self, window: &Window) {
        if self.overlays.locked || self.workspaces.is_fullscreen(window) {
            return;
        }
        self.unmaximize_if_needed(window);
        if let Some(loc) = self.space.element_location(window) {
            self.pointer_grab = Some(PointerGrabMode::Move {
                window: window.clone(),
                initial_pointer: self.pointer_location,
                initial_window_loc: loc,
            });
        }
    }

    /// Starts an interactive resize of `window` along `edges`.
    pub fn begin_interactive_resize(&mut self, window: &Window, edges: ResizeEdges) {
        if self.overlays.locked || self.workspaces.is_fullscreen(window) {
            return;
        }
        self.unmaximize_if_needed(window);
        if let Some(loc) = self.space.element_location(window) {
            self.pointer_grab = Some(PointerGrabMode::Resize {
                window: window.clone(),
                initial_pointer: self.pointer_location,
                initial_window_loc: loc,
                initial_size: window.geometry().size,
                edges,
            });
        }
    }

    /// Drops every per-window record (workspace, focus stack, animations, grabs) for a window
    /// that is gone (xdg toplevel destroyed / X11 window unmapped).
    pub fn forget_window_id(&mut self, id: &ObjectId) {
        self.unstack_window(id);
        self.workspaces.remove_window(id);
        self.focus_stack.retain(|x| x != id);
        self.animations.windows.remove(id);
        self.animations.taskbar_button_rects.remove(id);
        crate::render::evict_window_cache(id);
        if let Some(ref grab) = self.pointer_grab {
            let grab_id = match grab {
                PointerGrabMode::Move { window, .. } | PointerGrabMode::Resize { window, .. } => window.surface_id(),
            };
            if grab_id.as_ref() == Some(id) {
                self.pointer_grab = None;
            }
        }
        if self.last_titlebar_click.as_ref().is_some_and(|(lid, _)| lid == id) {
            self.last_titlebar_click = None;
        }
    }

    /// Toggles fullscreen for `win` (Super+F, xdg and X11 `_NET_WM_STATE_FULLSCREEN` requests).
    pub fn toggle_fullscreen_window(&mut self, win: &Window) {
        let win = win.clone();
        let Some(id) = win.surface_id() else {
            return;
        };
        let output_geo = self
            .output_under_pointer()
            .and_then(|o| self.space.output_geometry(&o))
            .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));

        if self.workspaces.fullscreen.remove(&id) {
            let restore = self
                .workspaces
                .saved_geometries
                .remove(&id)
                .unwrap_or_else(|| Rectangle::new((output_geo.loc.x + 80, output_geo.loc.y + 60).into(), (800, 600).into()));
            self.space.map_element(win.clone(), restore.loc, true);
            crate::window::configure_window(&win, Some(restore.size), &[], &[xdg_toplevel::State::Fullscreen]);
            self.retile_workspace();
        } else {
            if let Some(loc) = self.space.element_location(&win) {
                self.workspaces
                    .saved_geometries
                    .insert(id.clone(), Rectangle::new(loc, win.geometry().size));
            }
            self.workspaces.fullscreen.insert(id);
            self.space.map_element(win.clone(), output_geo.loc, true);
            crate::window::configure_window(&win, Some(output_geo.size), &[xdg_toplevel::State::Fullscreen], &[]);
        }
    }

    /// Toggles maximized state for `window` (used by titlebar `[+]` button and XDG requests).
    pub fn toggle_maximize_window(&mut self, window: &Window) {
        let Some(id) = window.surface_id() else {
            return;
        };
        let tb = titlebar_height(window);
        let output_geo = self
            .output_under_pointer()
            .or_else(|| self.space.outputs().next().cloned())
            .map(|o| self.effective_work_area(&o))
            .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));

        if self.workspaces.maximized.remove(&id) {
            let mut restore = self
                .workspaces
                .saved_geometries
                .remove(&id)
                .unwrap_or_else(|| Rectangle::new((output_geo.loc.x + 80, output_geo.loc.y + 60).into(), (800, 600).into()));
            // `effective_work_area()` already starts below the top bar.
        let top_pad = 0;
            let win_geo = window.geometry();
            let min_y = output_geo.loc.y + top_pad + tb - win_geo.loc.y;
            if restore.loc.y < min_y {
                restore.loc.y = min_y;
            }
            self.space.map_element(window.clone(), restore.loc, true);
            crate::window::configure_window(window, Some(restore.size), &[], &[xdg_toplevel::State::Maximized]);
        } else {
            if let Some(loc) = self.space.element_location(window) {
                self.workspaces
                    .saved_geometries
                    .insert(id.clone(), Rectangle::new(loc, window.geometry().size));
            }
            self.workspaces.maximized.insert(id);
            self.apply_maximized_geometry(window, output_geo);
        }
    }

    /// Toggles minimized state for `window` with **Magic Lamp (Genie)** or ScaleGlide animation!
    /// Maps `window` over the work area (below its own titlebar, if it has one) as maximized.
    fn apply_maximized_geometry(&mut self, window: &Window, output_geo: Rectangle<i32, Logical>) {
        let tb = titlebar_height(window);
        // `effective_work_area()` already starts below the top bar.
        let top_pad = 0;
        let bot_pad = if self.panel.dock_mode {
            // Dock auto-hides whenever a window is maximized so the window uses full height
            0
        } else if !self.panel.panel_top {
            36
        } else {
            0
        };
        let win_geo = window.geometry();
        let target_loc = Point::from((
            output_geo.loc.x - win_geo.loc.x,
            output_geo.loc.y + top_pad + tb - win_geo.loc.y,
        ));
        let target_size = Size::from((
            output_geo.size.w,
            (output_geo.size.h - top_pad - bot_pad - tb).max(120),
        ));
        self.space.map_element(window.clone(), target_loc, true);
        crate::window::configure_window(window, Some(target_size), &[xdg_toplevel::State::Maximized], &[]);
    }

    /// Re-applies the compositor layout to `window` after its decoration mode changed
    /// (X11 `_MOTIF_WM_HINTS`): maximized windows get their full area again, tiled ones retile.
    pub fn refit_window_layout(&mut self, window: &Window) {
        if self.workspaces.is_fullscreen(window) {
            return;
        }
        if self.workspaces.is_maximized(window) {
            let output_geo = self
                .output_under_pointer()
                .or_else(|| self.space.outputs().next().cloned())
                .map(|o| self.effective_work_area(&o))
                .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));
            self.apply_maximized_geometry(window, output_geo);
        } else {
            self.retile_workspace();
        }
    }

    pub fn toggle_minimize_window(&mut self, window: &Window) {
        let Some(id) = window.surface_id() else {
            return;
        };
        let win_loc_opt = self.space.element_location(window);
        let output_geo = win_loc_opt
            .and_then(|loc| {
                self.space
                    .outputs()
                    .filter_map(|o| self.space.output_geometry(o))
                    .find(|g| g.contains(loc))
            })
            .or_else(|| {
                self.output_under_pointer()
                    .and_then(|o| self.space.output_geometry(&o))
            })
            .or_else(|| {
                self.space
                    .outputs()
                    .next()
                    .and_then(|o| self.space.output_geometry(o))
            })
            .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));
        let win_loc = win_loc_opt
            .unwrap_or_else(|| Point::from((output_geo.loc.x + 120, output_geo.loc.y + 80)));
        let win_geo = window.geometry();
        let local_rect = Rectangle::new(
            win_loc - output_geo.loc + win_geo.loc - Point::from((0, titlebar_height(window))),
            (win_geo.size.w.max(120), win_geo.size.h + titlebar_height(window)).into(),
        );
        let accent = self.panel.accent_rgb();

        if self.workspaces.minimized.remove(&id) {
            self.animations.start_unminimize(
                id,
                local_rect,
                output_geo.loc,
                output_geo.size,
                accent,
            );
            self.focus_window(window);
            self.retile_workspace();
        } else {
            self.animations.start_minimize(
                id.clone(),
                local_rect,
                output_geo.loc,
                output_geo.size,
                accent,
            );
            self.workspaces.minimized.insert(id);
            self.retile_workspace();
            self.refocus_topmost_visible();
        }
    }

    /// Toggles Always-on-Top (`Super + A`) for the currently focused window.
    pub fn toggle_always_on_top_focused(&mut self) {
        if let Some(win) = self.focused_window() {
            if let Some(id) = win.surface_id() {
                if !self.workspaces.always_on_top.remove(&id) {
                    self.workspaces.always_on_top.insert(id);
                    self.space.raise_element(&win, true);
                }
            }
        }
    }

    /// Computes the exact logical rectangle for `zone` inside `output_geo`, accounting
    /// for the Top Bar, Dock, titlebar height, and configured window gaps.
    pub fn compute_snap_rect(
        &self,
        output_geo: Rectangle<i32, Logical>,
        zone: SnapZone,
        tb: i32,
    ) -> Rectangle<i32, Logical> {
        let gap = self.panel.window_gaps;
        // `effective_work_area()` already starts below the top bar.
        let top_bar_pad = 0;
        let bot_bar_pad = if self.panel.dock_mode && !self.panel.dock_autohide {
            self.panel.dock_h() + crate::panel::DOCK_MARGIN + 4
        } else if !self.panel.dock_mode && !self.panel.panel_top {
            36
        } else {
            0
        };
        if zone == SnapZone::Maximize {
            return Rectangle::new(
                (output_geo.loc.x, output_geo.loc.y + top_bar_pad + tb).into(),
                (
                    output_geo.size.w,
                    (output_geo.size.h - top_bar_pad - tb).max(120),
                )
                    .into(),
            );
        }
        let ax = output_geo.loc.x + gap;
        let ay = output_geo.loc.y + top_bar_pad + gap + tb;
        let aw = (output_geo.size.w - gap * 2).max(200);
        let ah =
            (output_geo.size.h - top_bar_pad - bot_bar_pad - gap * 2 - tb).max(200);
        let half_w = (aw - gap) / 2;
        let half_h = (ah - gap - tb) / 2;

        let (nx, ny, nw, nh) = match zone {
            SnapZone::LeftHalf => (ax, ay, half_w, ah),
            SnapZone::RightHalf => (ax + half_w + gap, ay, half_w, ah),
            SnapZone::BottomHalf => (ax, ay + half_h + gap + tb, aw, half_h),
            SnapZone::TopLeftQuarter => (ax, ay, half_w, half_h),
            SnapZone::TopRightQuarter => (ax + half_w + gap, ay, half_w, half_h),
            SnapZone::BottomLeftQuarter => (ax, ay + half_h + gap + tb, half_w, half_h),
            SnapZone::BottomRightQuarter => {
                (ax + half_w + gap, ay + half_h + gap + tb, half_w, half_h)
            }
            SnapZone::Maximize => (output_geo.loc.x, output_geo.loc.y + top_bar_pad + tb, output_geo.size.w, (output_geo.size.h - top_bar_pad - tb).max(120)),
        };
        Rectangle::new((nx, ny).into(), (nw.max(120), nh.max(90)).into())
    }

    /// Detects if `pos` is near a screen edge or corner to trigger snap-to-zone + live preview.
    pub fn detect_snap_zone(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(SnapZone, Rectangle<i32, Logical>)> {
        let out = self.output_under_pointer()?;
        let geo = self.space.output_geometry(&out)?;
        let work = self.effective_work_area(&out);
        let px = pos.x.round() as i32;
        let py = pos.y.round() as i32;
        let top_thresh = geo.loc.y + self.panel.topbar_h() + 12;
        let left = px <= geo.loc.x + 14;
        let right = px >= geo.loc.x + geo.size.w - 16;
        let top = py <= top_thresh;
        let bot = py >= geo.loc.y + geo.size.h - 16;

        let zone = if left && top {
            Some(SnapZone::TopLeftQuarter)
        } else if right && top {
            Some(SnapZone::TopRightQuarter)
        } else if left && bot {
            Some(SnapZone::BottomLeftQuarter)
        } else if right && bot {
            Some(SnapZone::BottomRightQuarter)
        } else if left {
            Some(SnapZone::LeftHalf)
        } else if right {
            Some(SnapZone::RightHalf)
        } else if top {
            Some(SnapZone::Maximize)
        } else {
            None
        }?;

        // Preview shows the whole window frame (titlebar included).
        let rect = self.compute_snap_rect(work, zone, 0);
        Some((zone, rect))
    }

    /// Unmaximizes `window` cleanly if the user starts dragging or resizing it.
    pub fn unmaximize_if_needed(&mut self, window: &Window) {
        if let Some(id) = window.surface_id() {
            if self.workspaces.maximized.remove(&id) {
                self.workspaces.saved_geometries.remove(&id);
                crate::window::configure_window(window, None, &[], &[xdg_toplevel::State::Maximized]);
            }
        }
    }

    /// Returns visible window and resize edges if `pos` hovers within 6px of a window border/corner.
    pub fn window_resize_edges_at(&self, pos: Point<f64, Logical>) -> Option<(Window, ResizeEdges)> {
        let px = pos.x.round() as i32;
        let py = pos.y.round() as i32;
        let border = 6;

        for window in self.space.elements().rev() {
            if !self.workspaces.is_visible(window) || self.workspaces.is_fullscreen(window) {
                continue;
            }
            let Some(win_loc) = self.space.element_location(window) else {
                continue;
            };
            let geo = window.geometry();
            let tb = titlebar_height(window);
            let x0 = win_loc.x + geo.loc.x;
            let y0 = win_loc.y + geo.loc.y - tb;
            let w = geo.size.w.max(120);
            let h = geo.size.h + tb;
            let x1 = x0 + w;
            let y1 = y0 + h;

            if px < x0 - border || px > x1 + border || py < y0 - border || py > y1 + border {
                continue;
            }

            let left = (px - x0).abs() <= border;
            let right = (px - x1).abs() <= border;
            let bottom = (py - y1).abs() <= border;
            let top = (py - y0).abs() <= border;

            // Never steal clicks on the titlebar Traffic Lights (`[x]`, `[-]`, `[+]`)
            if tb > 0 && py >= y0 + 2 && py < y0 + tb && px >= x0 + 6 && px <= x0 + 66 {
                return None;
            }

            // Only match outer rim (not interior titlebar traffic lights or client surface)
            if left || right || bottom {
                return Some((
                    window.clone(),
                    ResizeEdges {
                        left,
                        right,
                        top: top && (left || right),
                        bottom,
                    },
                ));
            }

            // If point is inside a higher window's body, stop searching lower windows
            if px >= x0 && px < x1 && py >= y0 && py < y1 {
                return None;
            }
        }
        None
    }

    /// Snaps `window` to screen halves, quarters, or full maximized work area.
    pub fn snap_window(&mut self, window: &Window, zone: SnapZone) {
        if zone == SnapZone::Maximize {
            self.toggle_maximize_window(window);
            return;
        }
        let Some(id) = window.surface_id() else {
            return;
        };
        self.workspaces.maximized.remove(&id);
        let output_geo = self
            .output_under_pointer()
            .or_else(|| self.space.outputs().next().cloned())
            .map(|o| self.effective_work_area(&o))
            .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));

        let rect = self.compute_snap_rect(output_geo, zone, titlebar_height(window));
        let loc = rect.loc - window.geometry().loc;
        if let Some(old_loc) = self.space.element_location(window) {
            self.animations.on_window_moved(id, old_loc, loc);
        }
        self.space.map_element(window.clone(), loc, true);
        crate::window::configure_window(window, Some(rect.size), &[], &[xdg_toplevel::State::Maximized]);
    }

    /// Cycles layout mode (`Floating -> MasterStack -> Dwindle -> Floating`) (`Super + T`).
    pub fn toggle_tiling(&mut self) {
        let next = self.workspaces.active_layout().next();
        self.workspaces.set_active_layout(next);
        tracing::info!(mode = ?next, "Cycled workspace layout mode");
        self.overlays
            .show_osd("Layout", next.short_label(), None);
        self.retile_workspace();
    }

    /// Returns visible non-fullscreen windows on the active workspace in stable tiling order.
    pub fn ordered_visible_windows(&self) -> Vec<Window> {
        let mut wins: Vec<Window> = self
            .space
            .elements()
            .filter(|w| self.workspaces.is_visible(w) && !self.workspaces.is_fullscreen(w))
            .cloned()
            .collect();
        wins.sort_by_key(|w| {
            w.surface_id()
                .and_then(|id| self.workspaces.tile_order.iter().position(|x| x == &id))
                .unwrap_or(usize::MAX)
        });
        wins
    }

    /// Arranges visible non-fullscreen windows on the active workspace in Master-Stack or Dwindle
    /// spiral layout when tiling is active.
    pub fn retile_workspace(&mut self) {
        if !self.workspaces.tiling_enabled() {
            return;
        }
        let Some(output) = self
            .output_under_pointer()
            .or_else(|| self.space.outputs().next().cloned())
        else {
            return;
        };
        let output_geo = self.effective_work_area(&output);

        let windows = self.ordered_visible_windows();
        let n = windows.len();
        if n == 0 {
            return;
        }

        let gap = self.panel.window_gaps;
        // `effective_work_area()` already starts below the top bar.
        let top_bar_pad = 0;
        let bot_bar_pad = if self.panel.dock_mode && !self.panel.dock_autohide {
            self.panel.dock_h() + crate::panel::DOCK_MARGIN + 4
        } else if !self.panel.dock_mode && !self.panel.panel_top {
            36
        } else {
            0
        };
        // Cells are computed as outer frames (titlebar included); each window then gets its
        // content rect below its own titlebar, which is 0 px for self-decorated X11 windows.
        let area_x = output_geo.loc.x + gap;
        let area_y = output_geo.loc.y + top_bar_pad + gap;
        let area_w = (output_geo.size.w - gap * 2).max(200);
        let area_h = (output_geo.size.h - top_bar_pad - bot_bar_pad - gap * 2).max(200);

        let mut cells: Vec<(i32, i32, i32, i32)> = Vec::with_capacity(n);
        if n == 1 {
            cells.push((area_x, area_y, area_w, area_h));
        } else if self.workspaces.active_layout() == LayoutMode::Dwindle {
            let (mut rx, mut ry, mut rw, mut rh) = (area_x, area_y, area_w, area_h);
            for i in 0..n {
                if i + 1 == n {
                    cells.push((rx, ry, rw, rh));
                } else if i % 2 == 0 {
                    let ratio = if i == 0 { self.workspaces.master_ratio } else { 0.5 };
                    let w_half = ((rw - gap) as f32 * ratio).round() as i32;
                    cells.push((rx, ry, w_half.max(120), rh));
                    rx += w_half + gap;
                    rw = (rw - w_half - gap).max(120);
                } else {
                    let h_half = ((rh - gap).max(80 + TITLEBAR_HEIGHT)) / 2;
                    cells.push((rx, ry, rw, h_half));
                    ry += h_half + gap;
                    rh = (rh - h_half - gap).max(80 + TITLEBAR_HEIGHT);
                }
            }
        } else {
            // Master-Stack layout with adjustable master_ratio
            let master_w = (((area_w - gap) as f32) * self.workspaces.master_ratio)
                .round()
                .clamp(160.0, (area_w - gap - 160).max(160) as f32) as i32;
            let stack_w = (area_w - master_w - gap).max(120);
            let stack_count = (n - 1) as i32;
            let cell_h = (area_h + gap) / stack_count;
            cells.push((area_x, area_y, master_w, area_h));
            for idx in 0..stack_count {
                cells.push((area_x + master_w + gap, area_y + idx * cell_h, stack_w, cell_h - gap));
            }
        }

        for (win, (cx, cy, cw, ch)) in windows.iter().zip(cells) {
            let tb = titlebar_height(win);
            // The element location is the surface origin; subtract the client's geometry offset
            // (GTK shadows) so the *visible* window lands on the cell.
            let off = win.geometry().loc;
            let (wx, wy) = (cx - off.x, cy + tb - off.y);
            let (ww, wh) = (cw.max(100), (ch - tb).max(80));
            if let Some(old_loc) = self.space.element_location(win) {
                if let Some(t_id) = win.surface_id() {
                    self.animations.on_window_moved(t_id, old_loc, Point::from((wx, wy)));
                }
            }
            self.space.map_element(win.clone(), (wx, wy), false);
            crate::window::configure_window(win, Some((ww, wh).into()), &[], &[]);
        }
    }

    /// Focuses the next (`forward = true`) or previous (`forward = false`) visible window (`Super+J/K`).
    pub fn focus_next_prev(&mut self, forward: bool) {
        let windows = self.ordered_visible_windows();
        if windows.is_empty() {
            return;
        }
        let focused_id = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|s| s.id());
        let cur = focused_id
            .and_then(|fid| {
                windows.iter().position(|w| {
                    w.surface_id().is_some_and(|sid| sid == fid)
                })
            })
            .unwrap_or(0);
        let next_idx = if forward {
            (cur + 1) % windows.len()
        } else {
            (cur + windows.len() - 1) % windows.len()
        };
        self.focus_window(&windows[next_idx]);
    }

    /// Swaps the focused window in the workspace tiling order (`Super+Shift+J/K`).
    pub fn swap_tiled_window(&mut self, forward: bool) {
        let windows = self.ordered_visible_windows();
        if windows.len() < 2 {
            return;
        }
        let Some(focused) = self.focused_window() else {
            return;
        };
        let Some(fid) = focused.surface_id() else {
            return;
        };
        let Some(cur_vis) = windows.iter().position(|w| {
            w.surface_id().is_some_and(|sid| sid == fid)
        }) else {
            return;
        };
        let other_vis = if forward {
            (cur_vis + 1) % windows.len()
        } else {
            (cur_vis + windows.len() - 1) % windows.len()
        };
        let Some(oid) = windows[other_vis].surface_id() else {
            return;
        };
        if let (Some(a), Some(b)) = (
            self.workspaces.tile_order.iter().position(|x| x == &fid),
            self.workspaces.tile_order.iter().position(|x| x == &oid),
        ) {
            self.workspaces.tile_order.swap(a, b);
            self.retile_workspace();
        }
    }

    /// Adjusts the Master-Stack split ratio (`Super + [` / `Super + ]`) and retiles.
    pub fn adjust_master_ratio(&mut self, delta: f32) {
        self.workspaces.master_ratio = (self.workspaces.master_ratio + delta).clamp(0.25, 0.75);
        let pct = (self.workspaces.master_ratio * 100.0).round() as i32;
        self.overlays
            .show_osd("Master Ratio", &format!("{}%", pct), Some(pct));
        self.retile_workspace();
    }

    /// Minimizes the currently focused window (`Super + M`).
    pub fn minimize_focused_window(&mut self) {
        if let Some(win) = self.focused_window() {
            self.toggle_minimize_window(&win);
        }
    }

    /// Restores the most recently minimized window on the active workspace (`Super + Shift + M`).
    pub fn restore_last_minimized(&mut self) {
        let target = self
            .space
            .elements()
            .rev()
            .find(|w| {
                self.workspaces.is_on_active_workspace(w) && self.workspaces.is_minimized(w)
            })
            .cloned();
        if let Some(win) = target {
            self.toggle_minimize_window(&win);
        }
    }

    /// Centers the currently focused floating window inside the usable work area (`Super + C`).
    pub fn center_focused_window(&mut self) {
        let Some(win) = self.focused_window() else {
            return;
        };
        let Some(id) = win.surface_id() else {
            return;
        };
        let output_geo = self
            .output_under_pointer()
            .or_else(|| self.space.outputs().next().cloned())
            .map(|o| self.effective_work_area(&o))
            .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));
        // `effective_work_area()` already starts below the top bar.
        let top_pad = 0;
        let bot_pad = if self.panel.dock_mode && !self.panel.dock_autohide {
            self.panel.dock_h() + crate::panel::DOCK_MARGIN + 4
        } else {
            0
        };
        let win_geo = win.geometry();
        let tb = titlebar_height(&win);
        let usable_h = (output_geo.size.h - top_pad - bot_pad).max(160);
        let nx = output_geo.loc.x + (output_geo.size.w - win_geo.size.w) / 2 - win_geo.loc.x;
        let ny = (output_geo.loc.y + top_pad + tb + (usable_h - win_geo.size.h - tb) / 2)
            .max(output_geo.loc.y + top_pad + tb)
            - win_geo.loc.y;
        self.workspaces.maximized.remove(&id);
        if let Some(old_loc) = self.space.element_location(&win) {
            self.animations
                .on_window_moved(id, old_loc, Point::from((nx, ny)));
        }
        self.space.map_element(win, (nx, ny), true);
    }

    /// Returns the topmost visible `Window` under `pos` (including its server-side titlebar).
    pub fn window_under(&self, pos: Point<f64, Logical>) -> Option<Window> {
        let px = pos.x.round() as i32;
        let py = pos.y.round() as i32;

        for window in self.space.elements().rev() {
            if !self.workspaces.is_visible(window) {
                continue;
            }
            if let Some(win_loc) = self.space.element_location(window) {
                let geo = window.geometry();
                let tb = if window.client_decorated() { 0 } else { TITLEBAR_HEIGHT };
                let x0 = win_loc.x + geo.loc.x;
                let y0 = win_loc.y + geo.loc.y - tb;
                let w = if tb == 0 { geo.size.w } else { geo.size.w.max(120) };
                let h = if self.workspaces.is_shaded(window) {
                    tb
                } else {
                    geo.size.h + tb
                };
                if px >= x0 && px < x0 + w && py >= y0 && py < y0 + h {
                    return Some(window.clone());
                }
            }
        }
        None
    }

    /// Checks if `pos` clicked a window's server-side titlebar or its `[-]`, `[+]`, `[X]` buttons.
    /// Returns `true` if handled (either clicked a button or started a titlebar move drag).
    pub fn handle_titlebar_click(&mut self, pos: Point<f64, Logical>) -> bool {
        let px = pos.x.round() as i32;
        let py = pos.y.round() as i32;

        let mut hit: Option<(Window, Point<i32, Logical>, Rectangle<i32, Logical>)> = None;
        for window in self.space.elements().rev() {
            if !self.workspaces.is_visible(window) || self.workspaces.is_fullscreen(window) {
                continue;
            }
            let Some(win_loc) = self.space.element_location(window) else {
                continue;
            };
            let geo = window.geometry();
            let tb_x = win_loc.x + geo.loc.x;
            let tb_y = win_loc.y + geo.loc.y - TITLEBAR_HEIGHT;
            let tb_w = geo.size.w.max(120);

            // If point is inside the window surface below the titlebar, a higher window covers this point
            if px >= tb_x && px < tb_x + tb_w && py >= win_loc.y + geo.loc.y && py < win_loc.y + geo.loc.y + geo.size.h {
                return false;
            }
            // Self-decorated X11 windows have no OKay titlebar (they still occlude, see above).
            if window.client_decorated() {
                continue;
            }

            if px >= tb_x && px < tb_x + tb_w && py >= tb_y && py < tb_y + TITLEBAR_HEIGHT {
                hit = Some((window.clone(), win_loc, Rectangle::new((tb_x, tb_y).into(), (tb_w, TITLEBAR_HEIGHT).into())));
                break;
            }
        }

        let Some((window, win_loc, tb_rect)) = hit else {
            return false;
        };

        self.focus_window(&window);
        let rel_x = px - tb_rect.loc.x;

        // Top-left macOS Traffic Light buttons: Close (#ff5f57), Minimize (#febc2e), Maximize (#28c840)
        if (6..=25).contains(&rel_x) {
            window.close();
            return true;
        }
        if (28..=44).contains(&rel_x) {
            self.toggle_minimize_window(&window);
            return true;
        }
        if (48..=64).contains(&rel_x) {
            self.toggle_maximize_window(&window);
            return true;
        }

        // Stacked window tab pills & Unstack (`^`) button on titlebar
        if let Some(win_id) = window.surface_id() {
            if let Some((stack_idx, tabs, _active)) = self.stack_tabs_for(&win_id) {
                let unstack_x = tb_rect.size.w - 30;
                if rel_x >= unstack_x && rel_x <= tb_rect.size.w - 6 {
                    self.unstack_window(&win_id);
                    return true;
                }
                let avail_w = (unstack_x - 76).max(60);
                let tab_w = (avail_w / tabs.len().max(1) as i32).clamp(48, 130);
                if rel_x >= 74 && rel_x < 74 + tab_w * tabs.len() as i32 {
                    let tab_idx = ((rel_x - 74) / tab_w).clamp(0, tabs.len() as i32 - 1) as usize;
                    self.switch_stack_tab(stack_idx, tab_idx);
                    return true;
                }
            }
        }

        // Double-click titlebar -> Toggle Maximize / Restore
        if let Some(win_id) = window.surface_id() {
            let now = Instant::now();
            let is_double = self
                .last_titlebar_click
                .as_ref()
                .map(|(lid, lt)| *lid == win_id && now.duration_since(*lt).as_millis() <= 380)
                .unwrap_or(false);
            if is_double {
                self.last_titlebar_click = None;
                match self.panel.titlebar_dblclick_action {
                    crate::panel::TitlebarDblClick::Maximize => self.toggle_maximize_window(&window),
                    crate::panel::TitlebarDblClick::Shade => self.toggle_shade_window(&window),
                    crate::panel::TitlebarDblClick::Minimize => self.toggle_minimize_window(&window),
                }
                return true;
            }
            self.last_titlebar_click = Some((win_id, now));
        }

        self.unmaximize_if_needed(&window);

        // Dragging the titlebar initiates a window move grab
        self.pointer_grab = Some(PointerGrabMode::Move {
            window,
            initial_pointer: pos,
            initial_window_loc: win_loc,
        });
        true
    }

    /// Notifies all mapped XDG and Layer surfaces on `output` of its updated fractional scale (`wp_fractional_scale_v1`).
    pub fn update_output_fractional_scales(&self, output: &Output) {
        let scale = output.current_scale().fractional_scale();
        for window in self.space.elements() {
            if let Some(toplevel) = window.toplevel() {
                with_states(toplevel.wl_surface(), |states| {
                    fractional_scale::with_fractional_scale(states, |fs| {
                        fs.set_preferred_scale(scale);
                    });
                });
            }
        }
        let map = layer_map_for_output(output);
        for layer in map.layers() {
            with_states(layer.wl_surface(), |states| {
                fractional_scale::with_fractional_scale(states, |fs| {
                    fs.set_preferred_scale(scale);
                });
            });
        }
    }

    /// Computes the effective work area on `output`, respecting both `zwlr_layer_shell_v1` `exclusive_zone`
    /// and OKay DE's native Top Bar / Dock.
    pub fn effective_work_area(&self, output: &Output) -> Rectangle<i32, Logical> {
        let geo = self
            .space
            .output_geometry(output)
            .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));
        let non_excl = layer_map_for_output(output).non_exclusive_zone();
        let mut x0 = geo.loc.x + non_excl.loc.x;
        let mut y0 = geo.loc.y + non_excl.loc.y;
        let mut x1 = x0 + non_excl.size.w.max(120);
        let mut y1 = y0 + non_excl.size.h.max(120);

        let top_bar = if self.panel.dock_mode || self.panel.panel_top {
            self.panel.topbar_h()
        } else {
            0
        };
        y0 = y0.max(geo.loc.y + top_bar);
        x0 = x0.max(geo.loc.x);
        x1 = x1.min(geo.loc.x + geo.size.w);
        y1 = y1.min(geo.loc.y + geo.size.h);

        Rectangle::new((x0, y0).into(), ((x1 - x0).max(120), (y1 - y0).max(120)).into())
    }

    /// Returns `(stack_idx, Vec<(ObjectId, tab_title)>, active_idx)` if `id` belongs to a >=2-tab stack.
    pub fn stack_tabs_for(&self, id: &ObjectId) -> Option<(usize, Vec<(ObjectId, String)>, usize)> {
        for (s_idx, stack) in self.workspaces.window_stacks.iter().enumerate() {
            if stack.tabs.len() >= 2 && stack.tabs.contains(id) {
                let mut list = Vec::with_capacity(stack.tabs.len());
                for tid in &stack.tabs {
                    let title = self
                        .space
                        .elements()
                        .find(|w| w.surface_id().is_some_and(|sid| sid == *tid))
                        .map(crate::panel::window_title_str)
                        .unwrap_or_else(|| "Tab".to_string());
                    list.push((tid.clone(), title));
                }
                let active = stack.active.min(list.len().saturating_sub(1));
                return Some((s_idx, list, active));
            }
        }
        None
    }

    /// Returns another visible window whose server-side titlebar is under `pos` (for drag-to-stack).
    pub fn window_titlebar_under(
        &self,
        pos: Point<f64, Logical>,
        exclude: Option<&ObjectId>,
    ) -> Option<(Window, Rectangle<i32, Logical>)> {
        let px = pos.x.round() as i32;
        let py = pos.y.round() as i32;
        for window in self.space.elements().rev() {
            if !self.workspaces.is_visible(window) || self.workspaces.is_fullscreen(window) {
                continue;
            }
            let wid = window.surface_id();
            if (exclude.is_some() && wid.as_ref() == exclude) || window.client_decorated() {
                continue;
            }
            let Some(win_loc) = self.space.element_location(window) else {
                continue;
            };
            let geo = window.geometry();
            let tb_x = win_loc.x + geo.loc.x;
            let tb_y = win_loc.y + geo.loc.y - TITLEBAR_HEIGHT;
            let tb_w = geo.size.w.max(120);
            if px >= tb_x && px < tb_x + tb_w && py >= tb_y && py < tb_y + TITLEBAR_HEIGHT {
                let full_rect = Rectangle::new((tb_x, tb_y).into(), (tb_w, geo.size.h + TITLEBAR_HEIGHT).into());
                return Some((window.clone(), full_rect));
            }
        }
        None
    }

    /// Groups `dragged` into `target`'s tabbed Window Stack, matching `target`'s geometry.
    pub fn stack_window_onto(&mut self, dragged: &Window, target: &Window) {
        let (Some(d_id), Some(t_id)) = (dragged.surface_id(), target.surface_id()) else {
            return;
        };
        if d_id == t_id {
            return;
        }

        // Remove `dragged` from any previous stack first
        self.unstack_window(&d_id);

        if let Some(t_loc) = self.space.element_location(target) {
            let t_size = target.geometry().size;
            self.space.map_element(dragged.clone(), t_loc, true);
            crate::window::configure_window(dragged, Some(t_size), &[], &[]);
        }

        if let Some(stack) = self
            .workspaces
            .window_stacks
            .iter_mut()
            .find(|s| s.tabs.contains(&t_id))
        {
            if !stack.tabs.contains(&d_id) {
                stack.tabs.push(d_id.clone());
            }
            stack.active = stack.tabs.iter().position(|x| x == &d_id).unwrap_or(0);
        } else {
            self.workspaces.window_stacks.push(WindowStack {
                tabs: vec![t_id, d_id.clone()],
                active: 1,
            });
        }

        self.focus_window(dragged);
        self.overlays.show_osd("Window Stack", "Grouped into tabs", None);
        self.retile_workspace();
    }

    /// Switches the visible tab inside a `WindowStack`.
    pub fn switch_stack_tab(&mut self, stack_idx: usize, tab_idx: usize) {
        let Some(stack) = self.workspaces.window_stacks.get_mut(stack_idx) else {
            return;
        };
        if tab_idx >= stack.tabs.len() || tab_idx == stack.active {
            return;
        }
        let old_id = stack.tabs.get(stack.active).cloned();
        let new_id = stack.tabs.get(tab_idx).cloned();
        stack.active = tab_idx;

        if let (Some(oid), Some(nid)) = (old_id, new_id) {
            let old_win = self
                .space
                .elements()
                .find(|w| w.surface_id().is_some_and(|sid| sid == oid))
                .cloned();
            let new_win = self
                .space
                .elements()
                .find(|w| w.surface_id().is_some_and(|sid| sid == nid))
                .cloned();
            if let (Some(ow), Some(nw)) = (old_win, new_win) {
                if let Some(loc) = self.space.element_location(&ow) {
                    let sz = ow.geometry().size;
                    self.space.map_element(nw.clone(), loc, true);
                    crate::window::configure_window(&nw, Some(sz), &[], &[]);
                }
                self.focus_window(&nw);
            }
        }
    }

    /// Detaches `id` from any Window Stack, dissolving stacks with fewer than 2 tabs.
    pub fn unstack_window(&mut self, id: &ObjectId) {
        let mut dissolve = Vec::new();
        for (idx, stack) in self.workspaces.window_stacks.iter_mut().enumerate() {
            if let Some(pos) = stack.tabs.iter().position(|x| x == id) {
                stack.tabs.remove(pos);
                if stack.active >= stack.tabs.len() && !stack.tabs.is_empty() {
                    stack.active = stack.tabs.len() - 1;
                }
                if stack.tabs.len() < 2 {
                    dissolve.push(idx);
                }
            }
        }
        for idx in dissolve.into_iter().rev() {
            self.workspaces.window_stacks.remove(idx);
        }
    }

    /// Handles middle-click on a window titlebar (toggles Always-on-Top) or right-click (Window Menu).
    pub fn handle_titlebar_alt_click(&mut self, pos: Point<f64, Logical>, is_right_click: bool) -> bool {
        let px = pos.x.round() as i32;
        let py = pos.y.round() as i32;

        let mut hit: Option<Window> = None;
        for window in self.space.elements().rev() {
            if !self.workspaces.is_visible(window) || self.workspaces.is_fullscreen(window) {
                continue;
            }
            let Some(win_loc) = self.space.element_location(window) else {
                continue;
            };
            let geo = window.geometry();
            let tb_x = win_loc.x + geo.loc.x;
            let tb_y = win_loc.y + geo.loc.y - TITLEBAR_HEIGHT;
            let tb_w = geo.size.w.max(120);

            if px >= tb_x && px < tb_x + tb_w && py >= win_loc.y + geo.loc.y && py < win_loc.y + geo.loc.y + geo.size.h {
                return false;
            }
            if window.client_decorated() {
                continue;
            }

            if px >= tb_x && px < tb_x + tb_w && py >= tb_y && py < tb_y + TITLEBAR_HEIGHT {
                hit = Some(window.clone());
                break;
            }
        }

        if let Some(win_clone) = hit {
            self.focus_window(&win_clone);
            if let Some(id) = win_clone.surface_id() {
                if is_right_click {
                    crate::context_menu::open_window_menu(self, Point::from((px, py)), id);
                } else {
                    if !self.workspaces.always_on_top.remove(&id) {
                        self.workspaces.always_on_top.insert(id);
                        self.space.raise_element(&win_clone, true);
                    }
                    let pinned = self.workspaces.is_pinned(&win_clone);
                    self.overlays.show_osd(
                        "Always on Top",
                        if pinned { "Pinned" } else { "Unpinned" },
                        None,
                    );
                }
                return true;
            }
        }
        false
    }

    /// Cycles focus through visible windows on the active workspace in MRU / stack order.
    pub fn cycle_focus(&mut self) {
        self.cycle_focus_dir(true);
    }

    /// Cycles focus forward (`forward = true`) or backward (`forward = false`) cleanly across all visible windows.
    pub fn cycle_focus_dir(&mut self, forward: bool) {
        let mut visible: Vec<Window> = self.ordered_visible_windows();
        if visible.is_empty() {
            return;
        }
        if visible.len() == 1 {
            self.focus_window(&visible[0]);
            return;
        }
        visible.sort_by_key(|w| {
            w.surface_id().map(|id| id.protocol_id()).unwrap_or(0)
        });
        let focused_id = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|s| s.id());
        let cur = focused_id
            .and_then(|fid| {
                visible.iter().position(|w| {
                    w.surface_id().is_some_and(|sid| sid == fid)
                })
            })
            .unwrap_or(0);
        let target_idx = if forward {
            (cur + 1) % visible.len()
        } else {
            (cur + visible.len() - 1) % visible.len()
        };
        self.focus_window(&visible[target_idx]);
    }

    /// Finds the surface and its global origin under the given logical pointer coordinates.
    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        // 0. X11 override-redirect menus/popups are drawn above everything (not when locked).
        if !self.overlays.locked && !self.ext_locked {
            if let Some(hit) = crate::xwayland::override_redirect_under(self, pos) {
                return Some(hit);
            }
        }

        // 1. Check overlay / top layer-shell surfaces first
        for output in self.space.outputs() {
            let output_geo = self.space.output_geometry(output)?;
            if !output_geo.to_f64().contains(pos) {
                continue;
            }
            let local_pos = pos - output_geo.loc.to_f64();
            let layer_map = layer_map_for_output(output);

            for layer_type in [Layer::Overlay, Layer::Top] {
                for layer in layer_map.layers_on(layer_type).rev() {
                    if let Some(geo) = layer_map.layer_geometry(layer) {
                        if let Some((surf, surf_loc)) = layer
                            .surface_under(local_pos - geo.loc.to_f64(), WindowSurfaceType::ALL)
                        {
                            return Some((
                                surf,
                                output_geo.loc.to_f64() + geo.loc.to_f64() + surf_loc.to_f64(),
                            ));
                        }
                    }
                }
            }
        }

        // 2. Check visible XDG windows in top-to-bottom order
        for window in self.space.elements().rev() {
            if !self.workspaces.is_visible(window) {
                continue;
            }
            if let Some(win_loc) = self.space.element_location(window) {
                if let Some((surf, surf_loc)) =
                    window.surface_under(pos - win_loc.to_f64(), WindowSurfaceType::ALL)
                {
                    return Some((surf, (win_loc + surf_loc).to_f64()));
                }
            }
        }

        // 3. Check bottom / background layer-shell surfaces
        for output in self.space.outputs() {
            let output_geo = self.space.output_geometry(output)?;
            if !output_geo.to_f64().contains(pos) {
                continue;
            }
            let local_pos = pos - output_geo.loc.to_f64();
            let layer_map = layer_map_for_output(output);

            for layer_type in [Layer::Bottom, Layer::Background] {
                for layer in layer_map.layers_on(layer_type).rev() {
                    if let Some(geo) = layer_map.layer_geometry(layer) {
                        if let Some((surf, surf_loc)) = layer
                            .surface_under(local_pos - geo.loc.to_f64(), WindowSurfaceType::ALL)
                        {
                            return Some((
                                surf,
                                output_geo.loc.to_f64() + geo.loc.to_f64() + surf_loc.to_f64(),
                            ));
                        }
                    }
                }
            }
        }

        None
    }

    /// Returns the output currently containing the pointer, falling back to the primary output.
    pub fn output_under_pointer(&self) -> Option<smithay::output::Output> {
        let pos = self.pointer_location;
        self.space
            .outputs()
            .find(|o| {
                self.space
                    .output_geometry(o)
                    .map(|g| g.to_f64().contains(pos))
                    .unwrap_or(false)
            })
            .cloned()
            .or_else(|| self.space.outputs().next().cloned())
    }

    /// Computes a clean initial placement inside the active output for a new window,
    /// avoiding the native bottom taskbar.
    pub fn next_window_position(&mut self, win_size: smithay::utils::Size<i32, Logical>) -> Point<i32, Logical> {
        let output_geo = self
            .output_under_pointer()
            .or_else(|| self.space.outputs().next().cloned())
            .map(|o| self.effective_work_area(&o))
            .unwrap_or_else(|| Rectangle::from_size((1280, 720).into()));

        let top_bar_h = if self.panel.dock_mode || self.panel.panel_top {
            self.panel.topbar_h()
        } else {
            0
        };
        let usable_h = (output_geo.size.h - top_bar_h).max(200);
        let offset = self.next_spawn_offset;
        self.next_spawn_offset = (self.next_spawn_offset + 32) % 192;

        let x = output_geo.loc.x + ((output_geo.size.w - win_size.w) / 2).max(24) + offset - 64;
        let y = output_geo.loc.y + ((usable_h - win_size.h) / 2).max(24 + TITLEBAR_HEIGHT) + offset - 64;
        let min_y = output_geo.loc.y + top_bar_h + 8 + TITLEBAR_HEIGHT;
        let max_y = (output_geo.loc.y + usable_h - win_size.h - 8).max(min_y);

        Point::from((
            x.max(output_geo.loc.x + 16),
            y.clamp(min_y, max_y),
        ))
    }

    pub fn toggle_shade_window(&mut self, win: &Window) {
        let Some(id) = win.surface_id() else {
            return;
        };
        if self.workspaces.shaded.contains(&id) {
            self.workspaces.shaded.remove(&id);
        } else {
            self.workspaces.shaded.insert(id);
        }
    }

    pub fn poll_config_hot_reload(&mut self) {
        if self.last_config_poll.elapsed() < std::time::Duration::from_millis(500) {
            return;
        }
        self.last_config_poll = Instant::now();
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let path = PathBuf::from(home).join(".config/okay-de/config.toml");
        let Ok(meta) = std::fs::metadata(&path) else {
            return;
        };
        let Ok(mtime) = meta.modified() else {
            return;
        };
        if self.config_last_mtime.is_none() {
            self.config_last_mtime = Some(mtime);
            return;
        }
        if self.config_last_mtime != Some(mtime) {
            self.config_last_mtime = Some(mtime);
            let cfg = self.panel.load_config_file();
            self.pointer_sensitivity = cfg.pointer_speed;
            self.natural_scroll = cfg.natural_scroll;
            self.pointer_accel_disabled = self.panel.pointer_accel_disabled;
            self.apply_pointer_accel_profile();
            if let Some(kb) = self.seat.get_keyboard() {
                kb.change_repeat_info(self.panel.kb_repeat_rate, self.panel.kb_repeat_delay);
            }
            self.animations.enabled = if self.panel.game_mode { false } else { cfg.anim_enabled };
            self.animations.speed = cfg.anim_speed;
            self.animations.minimize_effect = cfg.minimize_effect;
            self.theme.active_border_color = self.panel.accent_f32();
            crate::cursors::apply_prefs(&self.panel, false);
            self.retile_workspace();
            self.blur_dirty = true;
            tracing::info!("Hot-reloaded ~/.config/okay-de/config.toml");
        }
    }

    pub fn process_hot_corners(&mut self) {
        let Some(out) = self.output_under_pointer() else {
            self.hot_corner_hover = None;
            self.hot_corner_fired = false;
            return;
        };
        let Some(geo) = self.space.output_geometry(&out) else {
            return;
        };
        let px = self.pointer_location.x.round() as i32;
        let py = self.pointer_location.y.round() as i32;
        let pad = 6;
        let corner = if px <= geo.loc.x + pad && py <= geo.loc.y + pad {
            Some(0)
        } else if px >= geo.loc.x + geo.size.w - pad && py <= geo.loc.y + pad {
            Some(1)
        } else if px <= geo.loc.x + pad && py >= geo.loc.y + geo.size.h - pad {
            Some(2)
        } else if px >= geo.loc.x + geo.size.w - pad && py >= geo.loc.y + geo.size.h - pad {
            Some(3)
        } else {
            None
        };

        let Some(c_idx) = corner else {
            self.hot_corner_hover = None;
            self.hot_corner_fired = false;
            return;
        };
        let action = self.panel.hot_corners[c_idx];
        if action == crate::panel::HotCornerAction::None {
            return;
        }
        let now = Instant::now();
        match self.hot_corner_hover {
            Some((idx, since)) if idx == c_idx => {
                if !self.hot_corner_fired
                    && now.duration_since(since).as_millis() >= self.panel.hot_corner_delay_ms as u128
                {
                    self.hot_corner_fired = true;
                    match action {
                        crate::panel::HotCornerAction::Overview => {
                            self.overlays.overview_open = !self.overlays.overview_open;
                        }
                        crate::panel::HotCornerAction::Launcher => {
                            self.panel.launcher_open = !self.panel.launcher_open;
                        }
                        crate::panel::HotCornerAction::LockScreen => {
                            self.overlays.lock();
                        }
                        crate::panel::HotCornerAction::ColorPicker => {
                            self.overlays.color_picker_active = true;
                            self.overlays.show_osd("Color Picker", "Click any pixel to copy #RRGGBB", None);
                        }
                        crate::panel::HotCornerAction::None => {}
                    }
                }
            }
            _ => {
                self.hot_corner_hover = Some((c_idx, now));
                self.hot_corner_fired = false;
            }
        }
    }

    pub fn toggle_caffeine(&mut self) {
        if let Some(mut child) = self.caffeine_child.take() {
            let _ = child.kill();
            let _ = child.wait();
            self.panel.caffeine_enabled = false;
            self.overlays.show_osd("Caffeine", "Off", None);
        } else {
            match std::process::Command::new("systemd-inhibit")
                .args([
                    "--what=idle:sleep",
                    "--who=okay-de",
                    "--why=Caffeine Presentation Mode",
                    "sleep",
                    "infinity",
                ])
                .spawn()
            {
                Ok(child) => {
                    self.caffeine_child = Some(child);
                    self.panel.caffeine_enabled = true;
                    self.overlays.show_osd("Caffeine", "Display stays awake", None);
                }
                Err(_) => {
                    self.panel.caffeine_enabled = !self.panel.caffeine_enabled;
                    self.overlays.show_osd(
                        "Caffeine",
                        if self.panel.caffeine_enabled { "Display stays awake" } else { "Off" },
                        None,
                    );
                }
            }
        }
    }
}

impl Drop for OkayState {
    fn drop(&mut self) {
        if let Some(mut child) = self.caffeine_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
