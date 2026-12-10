use crate::window::WindowExt;
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

use fontdue::{Font, FontSettings, Metrics};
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
    desktop::Window,
    output::Output,
    reexports::wayland_server::backend::ObjectId,
    utils::{Logical, Physical, Point, Rectangle, Scale, Transform},
    wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData},
};

use crate::{animation::MinimizeEffect, render::OkayRenderElements, state::OkayState};

pub const PANEL_HEIGHT: i32 = 28;
pub const DOCK_HEIGHT: i32 = 62;
pub const DOCK_MARGIN: i32 = 10;
/// Semantic window-control colors (same in every theme, like the system close button).
pub const CLOSE_BUTTON_RED: [u8; 4] = [255, 95, 87, 255];
const MENU_WIDTH: i32 = 700;
const MENU_HEADER_HEIGHT: i32 = 88;
const MENU_FOOTER_HEIGHT: i32 = 58;
const MENU_PADDING: i32 = 16;

/// OKsavi brand green: the default `accent_color`.
pub const DEFAULT_ACCENT: [u8; 3] = [0x3d, 0xdc, 0x84];

/// Quick-pick accent swatches shown in Settings → Appearance (`(Name, [R, G, B])`).
/// Picking one stores its color in `accent_color`; any `#rrggbb` works in the config.
pub const ACCENT_PRESETS: [(&str, [u8; 3]); 7] = [
    ("Green", DEFAULT_ACCENT),
    ("Blue", [0x4a, 0x90, 0xe8]),
    ("Purple", [0x9b, 0x7b, 0xe8]),
    ("Pink", [0xe8, 0x6b, 0xa8]),
    ("Orange", [0xf0, 0x8c, 0x3c]),
    ("Red", [0xe5, 0x53, 0x5f]),
    ("Graphite", [0x8e, 0x8e, 0x96]),
];

/// Colors of the retired `accent_preset = N` config key (kept so old configs keep their look).
const LEGACY_ACCENT_PRESETS: [[u8; 3]; 6] = [
    [201, 160, 220],
    [137, 180, 250],
    [166, 227, 161],
    [243, 139, 168],
    [249, 226, 175],
    [235, 111, 146],
];

/// Surface material for OKay DE chrome (live-switchable in System Settings → Appearance).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppearanceMode {
    /// Glass / Blur: translucent surfaces with Dual-Kawase blur, anti-banding noise grain,
    /// and a subtle 1px bright edge on Dock, Top Bar, and system windows.
    GlassBlur,
    /// Reduce Transparency: the same macOS look on opaque surfaces with a hairline edge and
    /// soft SDF drop shadows instead of the blurred backdrop.
    Solid,
}

impl AppearanceMode {
    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::GlassBlur => "glass_blur",
            Self::Solid => "solid",
        }
    }

    /// Parses `appearance_mode`; retired styles (e.g. Material 3 Expressive) fall back to Glass.
    pub fn from_str(val: &str) -> Self {
        match val.trim().to_ascii_lowercase().as_str() {
            "solid" | "opaque" | "reduce_transparency" => Self::Solid,
            _ => Self::GlassBlur,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MaterialPalette {
    pub accent: [u8; 3],
    pub surface: [u8; 3],
    pub surface_container: [u8; 3],
    pub outline: [u8; 3],
    pub outline_variant: [u8; 3],
    pub appearance_mode: AppearanceMode,
    pub light_mode: bool,
}

impl Default for MaterialPalette {
    fn default() -> Self {
        Self {
            accent: [137, 180, 250],
            surface: [24, 26, 36],
            surface_container: [32, 35, 48],
            outline: [76, 86, 112],
            outline_variant: [88, 98, 128],
            appearance_mode: AppearanceMode::GlassBlur,
            light_mode: false,
        }
    }
}

impl MaterialPalette {
    pub fn fg_primary(self) -> [u8; 4] {
        if self.light_mode {
            [22, 26, 38, 255]
        } else {
            [244, 246, 255, 255]
        }
    }

    pub fn fg_secondary(self) -> [u8; 4] {
        if self.light_mode {
            [78, 88, 116, 240]
        } else {
            [168, 176, 204, 235]
        }
    }

    pub fn card_bg(self) -> [u8; 4] {
        if self.light_mode {
            [255, 255, 255, 210]
        } else {
            [30, 33, 46, 235]
        }
    }

    pub fn control_bg(self) -> [u8; 4] {
        if self.light_mode {
            [218, 224, 238, 235]
        } else {
            [44, 46, 68, 255]
        }
    }

    pub fn pill_bg(self) -> [u8; 4] {
        if self.light_mode {
            [16, 22, 38, 18]
        } else {
            [255, 255, 255, 16]
        }
    }

    pub fn pill_hover(self) -> [u8; 4] {
        if self.light_mode {
            [16, 22, 38, 34]
        } else {
            [255, 255, 255, 34]
        }
    }

    pub fn divider(self) -> [u8; 4] {
        if self.light_mode {
            [16, 22, 38, 26]
        } else {
            [255, 255, 255, 24]
        }
    }

    pub fn border_edge(self) -> [u8; 4] {
        if self.light_mode {
            [255, 255, 255, 190]
        } else {
            [255, 255, 255, 48]
        }
    }
}

thread_local! {
    static ACTIVE_M3_PALETTE: std::cell::Cell<MaterialPalette> =
        std::cell::Cell::new(MaterialPalette::default());
}

pub fn set_active_m3_palette(pal: MaterialPalette) {
    ACTIVE_M3_PALETTE.with(|c| c.set(pal));
}

pub fn active_m3_palette() -> MaterialPalette {
    ACTIVE_M3_PALETTE.with(|c| c.get())
}

/// Window corner radius for this frame (`window_corner_radius`), shared by the window clip and
/// the server-side titlebar so their corners always match.
static ACTIVE_WINDOW_RADIUS: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(crate::ui::radius::WINDOW_DEFAULT);

pub fn set_active_window_radius(r: i32) {
    ACTIVE_WINDOW_RADIUS.store(r.clamp(0, 24), std::sync::atomic::Ordering::Relaxed);
}

pub fn active_window_radius() -> i32 {
    ACTIVE_WINDOW_RADIUS.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub struct DesktopAppEntry {
    pub name: String,
    pub exec: String,
    pub category: String,
    pub icon_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherItem {
    Terminal,
    FileManager,
    Browser,
    SystemMonitor,
    Screenshot,
    OkaySettings,
    ReloadConfig,
    /// Dock "Applications" (Launchpad) entry; opens the same launcher as the `OKay` menu button.
    Applications,
}

impl LauncherItem {
    const BUILTIN: [Self; 7] = [
        Self::Terminal,
        Self::FileManager,
        Self::Browser,
        Self::SystemMonitor,
        Self::Screenshot,
        Self::OkaySettings,
        Self::ReloadConfig,
    ];

    /// Built-ins that can be removed from / kept in the Dock (persisted as `hidden_pin`).
    const DOCK_PINNABLE: [Self; 8] = [
        Self::Terminal,
        Self::FileManager,
        Self::Browser,
        Self::SystemMonitor,
        Self::Screenshot,
        Self::OkaySettings,
        Self::ReloadConfig,
        Self::Applications,
    ];

    fn badge(self) -> &'static str {
        match self {
            Self::Terminal => ">_",
            Self::FileManager => "FM",
            Self::Browser => "WB",
            Self::SystemMonitor => "SM",
            Self::Screenshot => "SC",
            Self::OkaySettings => "OS",
            Self::ReloadConfig => "RC",
            Self::Applications => "AP",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::FileManager => "Files",
            Self::Browser => "Web Browser",
            Self::SystemMonitor => "Activity Monitor",
            Self::Screenshot => "Screenshot",
            Self::OkaySettings => "System Settings",
            Self::ReloadConfig => "Reload Configuration",
            Self::Applications => "Applications",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Terminal => "Super+Return",
            Self::FileManager => "Files",
            Self::Browser => "Internet",
            Self::SystemMonitor => "Resources",
            Self::Screenshot => "Super+S",
            Self::OkaySettings => "Super+I",
            Self::ReloadConfig => "Config",
            Self::Applications => "Super+D",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopBarMenu {
    File,
    View,
    Window,
    Help,
}

#[derive(Debug, Clone)]
pub enum PinContextAction {
    PinApp(DesktopAppEntry),
    PinBuiltin(LauncherItem),
    UnpinBuiltin(LauncherItem),
    UnpinCustom(String),
}

#[derive(Debug, Clone)]
pub enum ClickTarget {
    ToggleLauncher,
    ToggleSettings,
    OpenSettingsTab(crate::settings::SettingsTab),
    ToggleCalendar,
    ToggleNotifDrawer,
    ToggleControlCenter,
    ToggleTrayDrawer,
    CloseWindowId(ObjectId),
    ToggleMute,
    ToggleTiling,
    ToggleOverview,
    AreaScreenshot,
    ToggleDesktopIcons,
    ReloadWallpaper,
    /// Menu, left x and width of the clicked menu bar title (output-local).
    OpenTopMenu(TopBarMenu, i32, i32),
    WinCenter,
    WinMinimize,
    WinMaximize,
    WinPin,
    WinNextWs,
    WinClose,
    PinnedApp(LauncherItem),
    Workspace(usize),
    FocusWindow(ObjectId),
    LaunchItem(LauncherItem),
    LaunchDesktopApp(String),
    ApplyPinAction(PinContextAction),
    PowerLock,
    PowerSuspend,
    PowerReboot,
    PowerShutdown,
    PowerExit,
    OpenAdShieldSettings,
    ToggleCaffeine,
    StartColorPicker,
    /// Menu bar Screenshot button: interactive region capture.
    StartScreenshot,
    ToggleSysMonPopup,
    ToggleStatusExtras,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitlebarDblClick {
    Maximize,
    Shade,
    Minimize,
}

impl TitlebarDblClick {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Maximize => "maximize",
            Self::Shade => "shade",
            Self::Minimize => "minimize",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "shade" => Self::Shade,
            "minimize" => Self::Minimize,
            _ => Self::Maximize,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Maximize => "Zoom",
            Self::Shade => "Shade",
            Self::Minimize => "Minimize",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Maximize => Self::Shade,
            Self::Shade => Self::Minimize,
            Self::Minimize => Self::Maximize,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotCornerAction {
    None,
    Overview,
    Launcher,
    LockScreen,
    ColorPicker,
}

impl HotCornerAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Overview => "overview",
            Self::Launcher => "launcher",
            Self::LockScreen => "lock",
            Self::ColorPicker => "picker",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "overview" => Self::Overview,
            "launcher" => Self::Launcher,
            "lock" => Self::LockScreen,
            "picker" => Self::ColorPicker,
            _ => Self::None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::Overview => "All Windows",
            Self::Launcher => "Applications",
            Self::LockScreen => "Lock Screen",
            Self::ColorPicker => "Color Picker",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::Overview,
            Self::Overview => Self::Launcher,
            Self::Launcher => Self::LockScreen,
            Self::LockScreen => Self::ColorPicker,
            Self::ColorPicker => Self::None,
        }
    }
}

#[derive(Debug)]
pub struct PanelState {
    pub launcher_open: bool,
    pub show_workspaces: bool,
    pub dock_mode: bool,
    pub panel_top: bool,
    pub topbar_height: i32,
    pub dock_icon_size: i32,
    pub dock_padding: i32,
    pub dock_autohide: bool,
    pub target_refresh_hz: u32,
    pub window_corner_radius: i32,
    pub window_opacity: f32,
    pub scroll_speed: f64,
    pub kb_repeat_delay: i32,
    pub kb_repeat_rate: i32,
    pub focus_follows_mouse: bool,
    pub titlebar_dblclick_action: TitlebarDblClick,
    pub night_light_enabled: bool,
    pub night_light_temp: i32,
    pub game_mode: bool,
    /// Global shortcut for a full-screen screenshot (`keychord` text form).
    pub screenshot_full_keys: String,
    /// Global shortcut for the interactive region screenshot.
    pub screenshot_area_keys: String,
    /// Show a Screenshot button in the top bar status area.
    pub topbar_screenshot_button: bool,
    /// Active cursor pack directory name (see `cursors.rs`).
    pub cursor_pack: String,
    /// Active cursor color variant: `default`, `green`, `blue`, `purple`, `red`, `pink`, `custom`.
    pub cursor_variant: String,
    /// Primary fill of the `custom` cursor variant.
    pub cursor_custom_rgb: [u8; 3],
    /// Logical cursor size (24 = standard).
    pub cursor_size: i32,
    pub hot_corners: [HotCornerAction; 4],
    pub hot_corner_delay_ms: u32,
    pub audio_overamp: bool,
    /// User accent color (`accent_color = "#rrggbb"`); defaults to OKsavi green.
    pub accent_color: [u8; 3],
    /// Take the accent from the wallpaper instead of `accent_color`.
    pub dynamic_accent: bool,
    pub appearance_mode: AppearanceMode,
    pub light_mode: bool,
    /// Desktop wallpaper: a built-in key (`aurora`, `dune`, ...), `custom` or empty (auto).
    pub wallpaper: String,
    pub wallpaper_accent: Option<[u8; 3]>,
    pub window_gaps: i32,
    pub search_query: String,
    pub desktop_apps: Vec<DesktopAppEntry>,
    pub custom_pinned: Vec<DesktopAppEntry>,
    pub hidden_builtins: Vec<LauncherItem>,
    pub pin_context_menu: Option<(Point<i32, Logical>, PinContextAction)>,
    pub top_bar_menu: Option<(TopBarMenu, i32)>,
    /// Width of the menu bar title that opened `top_bar_menu` (its Magic Lamp anchor is the center).
    pub top_menu_anchor_w: i32,
    /// Global rect of the menu bar Screenshot button (when shown).
    pub topbar_screenshot_rect: Option<Rectangle<i32, Logical>>,
    pub tray_open: bool,
    /// Menu bar "more" chevron: shows Brightness, Caffeine, Color Picker and Running Apps.
    pub status_extras_open: bool,
    /// Workspace indicator area in the menu bar (scroll cycles desktops).
    pub topbar_workspaces_rect: Option<Rectangle<i32, Logical>>,
    /// Accumulated scroll over the workspace indicator (one desktop per 15 px / wheel notch).
    pub ws_scroll_accum: f64,
    /// Global x of the menu bar Control Center icon centre (Control Center open animation origin).
    pub topbar_cc_anchor_x: Option<i32>,
    /// Global x of the menu bar Notification Center (bell) icon centre.
    pub topbar_notif_anchor_x: Option<i32>,
    pub dock_auto_revealed: bool,
    pub default_terminal: String,
    pub default_browser: String,
    pub default_file_manager: String,
    pub volume_percent: i32,
    pub volume_muted: bool,
    pub brightness_percent: i32,
    pub caffeine_enabled: bool,
    pub cpu_usage_pct: u32,
    pub ram_usage_pct: u32,
    pub battery_percent: Option<i32>,
    pub autostart_cmds: Vec<String>,
    pub lock_pin: String,
    pub adshield_enabled: bool,
    pub pointer_accel_disabled: bool,
    pub adshield_whitelist: Vec<String>,
    pub adshield_blacklist: Vec<String>,
    pub topbar_volume_rect: Option<Rectangle<i32, Logical>>,
    pub topbar_brightness_rect: Option<Rectangle<i32, Logical>>,
    pub topbar_clock_rect: Option<Rectangle<i32, Logical>>,
    pub topbar_sysmon_rect: Option<Rectangle<i32, Logical>>,
    pub dock_area_rect: Option<Rectangle<i32, Logical>>,
    hit_regions: Vec<(Rectangle<i32, Logical>, ClickTarget)>,
    right_hit_regions: Vec<(Rectangle<i32, Logical>, PinContextAction)>,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            launcher_open: false,
            show_workspaces: true,
            dock_mode: true,
            panel_top: true,
            topbar_height: 32,
            dock_icon_size: 44,
            dock_padding: 8,
            dock_autohide: false,
            target_refresh_hz: 0,
            window_corner_radius: crate::ui::radius::WINDOW_DEFAULT,
            window_opacity: 1.0,
            scroll_speed: 1.0,
            kb_repeat_delay: 250,
            kb_repeat_rate: 35,
            focus_follows_mouse: false,
            titlebar_dblclick_action: TitlebarDblClick::Maximize,
            night_light_enabled: false,
            night_light_temp: 4200,
            game_mode: false,
            screenshot_full_keys: "Print".to_string(),
            screenshot_area_keys: "Super+Shift+S".to_string(),
            topbar_screenshot_button: false,
            cursor_pack: "macOS".to_string(),
            cursor_variant: "default".to_string(),
            cursor_custom_rgb: [255, 149, 0],
            cursor_size: 24,
            hot_corners: [
                HotCornerAction::Overview,
                HotCornerAction::None,
                HotCornerAction::None,
                HotCornerAction::None,
            ],
            hot_corner_delay_ms: 150,
            audio_overamp: false,
            accent_color: DEFAULT_ACCENT,
            dynamic_accent: false,
            appearance_mode: AppearanceMode::GlassBlur,
            light_mode: false,
            wallpaper: String::new(),
            wallpaper_accent: None,
            window_gaps: 10,
            search_query: String::new(),
            desktop_apps: Vec::new(),
            custom_pinned: Vec::new(),
            hidden_builtins: Vec::new(),
            pin_context_menu: None,
            top_bar_menu: None,
            top_menu_anchor_w: 40,
            topbar_screenshot_rect: None,
            tray_open: false,
            status_extras_open: false,
            topbar_workspaces_rect: None,
            ws_scroll_accum: 0.0,
            topbar_cc_anchor_x: None,
            topbar_notif_anchor_x: None,
            dock_auto_revealed: false,
            default_terminal: OKAY_TERM.to_string(),
            default_browser: "firefox".to_string(),
            default_file_manager: OKAY_FILES.to_string(),
            volume_percent: 75,
            volume_muted: false,
            brightness_percent: 80,
            caffeine_enabled: false,
            cpu_usage_pct: 0,
            ram_usage_pct: 0,
            battery_percent: None,
            autostart_cmds: Vec::new(),
            lock_pin: String::new(),
            adshield_enabled: true,
            pointer_accel_disabled: false,
            adshield_whitelist: Vec::new(),
            adshield_blacklist: Vec::new(),
            topbar_volume_rect: None,
            topbar_brightness_rect: None,
            topbar_clock_rect: None,
            topbar_sysmon_rect: None,
            dock_area_rect: None,
            hit_regions: Vec::new(),
            right_hit_regions: Vec::new(),
        }
    }
}

/// Extra initial settings loaded from `~/.config/okay-de/config.toml`.
pub struct LoadedUserConfig {
    pub pointer_speed: f64,
    pub natural_scroll: bool,
    pub anim_enabled: bool,
    pub anim_speed: f32,
    pub minimize_effect: MinimizeEffect,
    pub xkb_layout: String,
    pub lock_pin: String,
}

impl PanelState {
    pub fn topbar_h(&self) -> i32 {
        self.topbar_height.clamp(24, 48)
    }

    pub fn dock_icon_sz(&self) -> i32 {
        self.dock_icon_size.clamp(28, 64)
    }

    pub fn dock_pad(&self) -> i32 {
        self.dock_padding.clamp(4, 16)
    }

    pub fn dock_h(&self) -> i32 {
        self.dock_icon_sz() + self.dock_pad() * 2
    }

    /// Sets screen brightness (5..=100 %); only talks to the backend when the value changes.
    pub fn set_brightness(&mut self, percent: i32) {
        let pct = percent.clamp(5, 100);
        if pct != self.brightness_percent {
            self.brightness_percent = pct;
            crate::worker::dispatch(crate::worker::WorkerRequest::SetBrightness { percent: pct });
        }
    }

    pub fn adjust_brightness(&mut self, delta: i32) {
        self.brightness_percent = (self.brightness_percent + delta).clamp(5, 100);
        crate::worker::dispatch(crate::worker::WorkerRequest::SetBrightness {
            percent: self.brightness_percent,
        });
    }
    pub fn new() -> Self {
        let mut s = Self::default();
        let _ = s.load_config_file();
        s
    }

    pub fn accent_rgb(&self) -> [u8; 3] {
        if self.dynamic_accent {
            if let Some(wp_rgb) = self.wallpaper_accent {
                return wp_rgb;
            }
        }
        self.accent_color
    }

    pub fn accent_f32(&self) -> [f32; 4] {
        let rgb = self.accent_rgb();
        [
            rgb[0] as f32 / 255.0,
            rgb[1] as f32 / 255.0,
            rgb[2] as f32 / 255.0,
            1.0,
        ]
    }

    /// Computes the cohesive, subtly accent-tinted surface palette from the active accent.
    pub fn material_palette(&self) -> MaterialPalette {
        let accent = self.accent_rgb();
        let mix = |base: u8, tint: u8, t: f32| -> u8 {
            ((base as f32 * (1.0 - t) + tint as f32 * t).round().clamp(0.0, 255.0)) as u8
        };
        // Surfaces stay (almost) neutral; the accent is reserved for state, not backgrounds.
        let t_surf = 0.02;
        let t_cont = 0.03;
        let t_out = 0.06;
        let t_out_var = 0.05;

        let (base_surf, base_cont, base_out, base_out_var) = if self.light_mode {
            ([242, 245, 252], [232, 237, 248], [130, 140, 166], [176, 186, 210])
        } else {
            ([22, 24, 32], [32, 34, 46], [72, 78, 98], [88, 94, 118])
        };

        MaterialPalette {
            accent,
            surface: [
                mix(base_surf[0], accent[0], t_surf),
                mix(base_surf[1], accent[1], t_surf),
                mix(base_surf[2], accent[2], t_surf),
            ],
            surface_container: [
                mix(base_cont[0], accent[0], t_cont),
                mix(base_cont[1], accent[1], t_cont),
                mix(base_cont[2], accent[2], t_cont),
            ],
            outline: [
                mix(base_out[0], accent[0], t_out),
                mix(base_out[1], accent[1], t_out),
                mix(base_out[2], accent[2], t_out),
            ],
            outline_variant: [
                mix(base_out_var[0], accent[0], t_out_var),
                mix(base_out_var[1], accent[1], t_out_var),
                mix(base_out_var[2], accent[2], t_out_var),
            ],
            appearance_mode: self.appearance_mode,
            light_mode: self.light_mode,
        }
    }

    /// Reads `~/.config/okay-de/config.toml` and returns user input & animation settings.
    pub fn load_config_file(&mut self) -> LoadedUserConfig {
        let mut cfg = LoadedUserConfig {
            pointer_speed: 1.0,
            natural_scroll: false,
            anim_enabled: true,
            anim_speed: 1.0,
            minimize_effect: MinimizeEffect::MagicLamp,
            xkb_layout: "us".to_string(),
            lock_pin: String::new(),
        };
        let Some(path) = config_file_path() else {
            return cfg;
        };
        let Ok(raw_bytes) = fs::read(path) else {
            return cfg;
        };
        let content = String::from_utf8_lossy(&raw_bytes);
        let mut in_autostart_section = false;
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_autostart_section = line.eq_ignore_ascii_case("[autostart]");
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"');
                if in_autostart_section && (key == "exec" || key == "cmd" || key == "autostart") {
                    if !val.is_empty() && !self.autostart_cmds.iter().any(|c| c == val) {
                        self.autostart_cmds.push(val.to_string());
                    }
                    continue;
                }
                match key {
                    "dock_mode" => self.dock_mode = true,
                    "panel_top" => self.panel_top = val == "true",
                    "topbar_height" => {
                        if let Ok(h) = val.parse::<i32>() {
                            self.topbar_height = h.clamp(24, 48);
                        }
                    }
                    "dock_icon_size" => {
                        if let Ok(s) = val.parse::<i32>() {
                            self.dock_icon_size = s.clamp(28, 64);
                        }
                    }
                    "dock_padding" => {
                        if let Ok(p) = val.parse::<i32>() {
                            self.dock_padding = p.clamp(4, 16);
                        }
                    }
                    "dock_autohide" => self.dock_autohide = val == "true",
                    "target_refresh_hz" => {
                        if let Ok(hz) = val.parse::<u32>() {
                            self.target_refresh_hz = hz;
                        }
                    }
                    "window_corner_radius" => {
                        if let Ok(r) = val.parse::<i32>() {
                            self.window_corner_radius = r.clamp(0, 24);
                        }
                    }
                    "window_opacity" => {
                        if let Ok(o) = val.parse::<f32>() {
                            self.window_opacity = o.clamp(0.5, 1.0);
                        }
                    }
                    "scroll_speed" => {
                        if let Ok(s) = val.parse::<f64>() {
                            self.scroll_speed = s.clamp(0.25, 3.0);
                        }
                    }
                    "kb_repeat_delay" => {
                        if let Ok(d) = val.parse::<i32>() {
                            self.kb_repeat_delay = d.clamp(150, 600);
                        }
                    }
                    "kb_repeat_rate" => {
                        if let Ok(r) = val.parse::<i32>() {
                            self.kb_repeat_rate = r.clamp(15, 60);
                        }
                    }
                    "focus_follows_mouse" => self.focus_follows_mouse = val == "true",
                    "titlebar_dblclick_action" => {
                        self.titlebar_dblclick_action = TitlebarDblClick::from_str(val);
                    }
                    "night_light_enabled" => self.night_light_enabled = val == "true",
                    "night_light_temp" => {
                        if let Ok(t) = val.parse::<i32>() {
                            self.night_light_temp = t.clamp(2700, 6500);
                        }
                    }
                    "game_mode" => self.game_mode = val == "true",
                    "screenshot_full_keys" => {
                        if crate::keychord::KeyChord::parse(val).is_some() {
                            self.screenshot_full_keys = val.to_string();
                        }
                    }
                    "screenshot_area_keys" => {
                        if crate::keychord::KeyChord::parse(val).is_some() {
                            self.screenshot_area_keys = val.to_string();
                        }
                    }
                    "topbar_screenshot_button" => self.topbar_screenshot_button = val == "true",
                    // Retired (frosted tiles behind desktop icons were removed); still accepted so
                    // older config.toml files load unchanged. Dropped on the next save.
                    "desktop_icon_glass" => {}
                    "cursor_pack" => {
                        if !val.is_empty() {
                            self.cursor_pack = val.to_string();
                        }
                    }
                    "cursor_variant" => {
                        if !val.is_empty() {
                            self.cursor_variant = val.to_ascii_lowercase();
                        }
                    }
                    "cursor_custom_color" => {
                        if let Some(rgb) = parse_hex_rgb(val) {
                            self.cursor_custom_rgb = rgb;
                        }
                    }
                    "cursor_size" => {
                        if let Ok(v) = val.parse::<i32>() {
                            self.cursor_size = v.clamp(16, 96);
                        }
                    }
                    "hot_corner_tl" => self.hot_corners[0] = HotCornerAction::from_str(val),
                    "hot_corner_tr" => self.hot_corners[1] = HotCornerAction::from_str(val),
                    "hot_corner_bl" => self.hot_corners[2] = HotCornerAction::from_str(val),
                    "hot_corner_br" => self.hot_corners[3] = HotCornerAction::from_str(val),
                    "hot_corner_delay_ms" => {
                        if let Ok(ms) = val.parse::<u32>() {
                            self.hot_corner_delay_ms = ms.clamp(0, 600);
                        }
                    }
                    "audio_overamp" => self.audio_overamp = val == "true",
                    "show_workspaces" => self.show_workspaces = val != "false",
                    "accent_color" => match crate::ui::parse_hex_rgb(val) {
                        Some(rgb) => self.accent_color = rgb,
                        None => tracing::warn!(value = val, "Invalid accent_color (expected #rrggbb)"),
                    },
                    // Retired key; only used when the config has no `accent_color` yet.
                    "accent_preset" if !content.contains("accent_color") => {
                        if let Ok(idx) = val.parse::<usize>() {
                            self.accent_color = LEGACY_ACCENT_PRESETS[idx % LEGACY_ACCENT_PRESETS.len()];
                        }
                    }
                    "dynamic_accent" => self.dynamic_accent = val == "true",
                    "appearance_mode" => self.appearance_mode = AppearanceMode::from_str(val),
                    "light_mode" => self.light_mode = val == "true",
                    "wallpaper" => self.wallpaper = val.to_string(),
                    "window_gaps" => {
                        if let Ok(g) = val.parse::<i32>() {
                            self.window_gaps = g.clamp(0, 32);
                        }
                    }
                    "pointer_speed" => {
                        if let Ok(spd) = val.parse::<f64>() {
                            cfg.pointer_speed = spd.clamp(0.25, 2.5);
                        }
                    }
                    "natural_scroll" => cfg.natural_scroll = val == "true",
                    "animations_enabled" => cfg.anim_enabled = val != "false",
                    "animation_speed" => {
                        if let Ok(s) = val.parse::<f32>() {
                            cfg.anim_speed = s.clamp(0.4, 2.5);
                        }
                    }
                    "minimize_effect" => cfg.minimize_effect = MinimizeEffect::from_str(val),
                    "adshield_enabled" => self.adshield_enabled = val != "false",
                    "pointer_accel_disabled" => self.pointer_accel_disabled = val == "true",
                    "adshield_whitelist" => {
                        if !val.is_empty() && !self.adshield_whitelist.iter().any(|d| d == val) {
                            self.adshield_whitelist.push(val.to_string());
                        }
                    }
                    "adshield_blacklist" => {
                        if !val.is_empty() && !self.adshield_blacklist.iter().any(|d| d == val) {
                            self.adshield_blacklist.push(val.to_string());
                        }
                    }
                    "default_terminal" => {
                        // okay-term replaces the previously implied default (foot).
                        if val == "foot" {
                            self.default_terminal = OKAY_TERM.to_string();
                        } else if !val.is_empty() {
                            self.default_terminal = val.to_string();
                        }
                    }
                    "default_browser" => {
                        if !val.is_empty() {
                            self.default_browser = val.to_string();
                        }
                    }
                    "default_file_manager" => {
                        // okay-files replaces the previously implied defaults (Thunar/Dolphin).
                        if matches!(val, "thunar" | "dolphin") {
                            self.default_file_manager = OKAY_FILES.to_string();
                        } else if !val.is_empty() {
                            self.default_file_manager = val.to_string();
                        }
                    }
                    "xkb_layout" => {
                        if !val.is_empty() {
                            cfg.xkb_layout = val.to_string();
                        }
                    }
                    "pinned_app" => {
                        let parts: Vec<&str> = val.split('|').collect();
                        if parts.len() >= 2 && !parts[0].is_empty() && !parts[1].is_empty() {
                            let icon_name = parts.get(2).filter(|s| !s.is_empty()).map(|s| (*s).to_string());
                            if !self.custom_pinned.iter().any(|p| p.exec == parts[1]) {
                                self.custom_pinned.push(DesktopAppEntry {
                                    name: parts[0].to_string(),
                                    exec: parts[1].to_string(),
                                    category: "Pinned".to_string(),
                                    icon_name,
                                });
                            }
                        }
                    }
                    "autostart" => {
                        if !val.is_empty() && !self.autostart_cmds.iter().any(|c| c == val) {
                            self.autostart_cmds.push(val.to_string());
                        }
                    }
                    "lock_pin" => {
                        cfg.lock_pin = val.to_string();
                        self.lock_pin = val.to_string();
                    }
                    "hidden_pin" => {
                        let legacy = match val {
                            "File Manager" => "Files",
                            "System Monitor" => "Activity Monitor",
                            "Take Screenshot" => "Screenshot",
                            "OKay Settings" => "System Settings",
                            "Reload Config" => "Reload Configuration",
                            other => other,
                        };
                        if let Some(item) = LauncherItem::DOCK_PINNABLE.iter().find(|i| i.label() == legacy).copied() {
                            if !self.hidden_builtins.contains(&item) {
                                self.hidden_builtins.push(item);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        cfg
    }

    /// Saves all user preferences to `~/.config/okay-de/config.toml`.
    pub fn save_full_config(
        &self,
        pointer_speed: f64,
        natural_scroll: bool,
        anim_enabled: bool,
        anim_speed: f32,
        minimize_effect: MinimizeEffect,
        xkb_layout: &str,
    ) {
        let Some(path) = config_file_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut body = format!(
            "# OKay DE Configuration\ndock_mode = {}\npanel_top = {}\nshow_workspaces = {}\naccent_color = \"{}\"\ndynamic_accent = {}\nwindow_gaps = {}\npointer_speed = {:.2}\nnatural_scroll = {}\nanimations_enabled = {}\nanimation_speed = {:.2}\nminimize_effect = \"{}\"\ndefault_terminal = \"{}\"\ndefault_browser = \"{}\"\ndefault_file_manager = \"{}\"\nxkb_layout = \"{}\"\n",
            self.dock_mode,
            self.panel_top,
            self.show_workspaces,
            crate::ui::to_hex_rgb(self.accent_color),
            self.dynamic_accent,
            self.window_gaps,
            pointer_speed,
            natural_scroll,
            anim_enabled,
            anim_speed,
            minimize_effect.as_config_str(),
            self.default_terminal,
            self.default_browser,
            self.default_file_manager,
            xkb_layout,
        );
        body.push_str(&format!("appearance_mode = \"{}\"\n", self.appearance_mode.as_config_str()));
        body.push_str(&format!("light_mode = {}\n", self.light_mode));
        if !self.wallpaper.is_empty() {
            body.push_str(&format!("wallpaper = \"{}\"\n", self.wallpaper));
        }
        body.push_str(&format!("topbar_height = {}\n", self.topbar_h()));
        body.push_str(&format!("dock_icon_size = {}\n", self.dock_icon_sz()));
        body.push_str(&format!("dock_padding = {}\n", self.dock_pad()));
        body.push_str(&format!("dock_autohide = {}\n", self.dock_autohide));
        body.push_str(&format!("target_refresh_hz = {}\n", self.target_refresh_hz));
        body.push_str(&format!("window_corner_radius = {}\n", self.window_corner_radius));
        body.push_str(&format!("window_opacity = {:.2}\n", self.window_opacity));
        body.push_str(&format!("scroll_speed = {:.2}\n", self.scroll_speed));
        body.push_str(&format!("kb_repeat_delay = {}\n", self.kb_repeat_delay));
        body.push_str(&format!("kb_repeat_rate = {}\n", self.kb_repeat_rate));
        body.push_str(&format!("focus_follows_mouse = {}\n", self.focus_follows_mouse));
        body.push_str(&format!("titlebar_dblclick_action = \"{}\"\n", self.titlebar_dblclick_action.as_str()));
        body.push_str(&format!("night_light_enabled = {}\n", self.night_light_enabled));
        body.push_str(&format!("night_light_temp = {}\n", self.night_light_temp));
        body.push_str(&format!("game_mode = {}\n", self.game_mode));
        body.push_str(&format!("screenshot_full_keys = \"{}\"\n", self.screenshot_full_keys));
        body.push_str(&format!("screenshot_area_keys = \"{}\"\n", self.screenshot_area_keys));
        body.push_str(&format!("topbar_screenshot_button = {}\n", self.topbar_screenshot_button));
        body.push_str(&format!("cursor_pack = \"{}\"\n", self.cursor_pack));
        body.push_str(&format!("cursor_variant = \"{}\"\n", self.cursor_variant));
        let c = self.cursor_custom_rgb;
        body.push_str(&format!("cursor_custom_color = \"#{:02x}{:02x}{:02x}\"\n", c[0], c[1], c[2]));
        body.push_str(&format!("cursor_size = {}\n", self.cursor_size));
        body.push_str(&format!("hot_corner_tl = \"{}\"\n", self.hot_corners[0].as_str()));
        body.push_str(&format!("hot_corner_tr = \"{}\"\n", self.hot_corners[1].as_str()));
        body.push_str(&format!("hot_corner_bl = \"{}\"\n", self.hot_corners[2].as_str()));
        body.push_str(&format!("hot_corner_br = \"{}\"\n", self.hot_corners[3].as_str()));
        body.push_str(&format!("hot_corner_delay_ms = {}\n", self.hot_corner_delay_ms));
        body.push_str(&format!("audio_overamp = {}\n", self.audio_overamp));
        body.push_str(&format!("adshield_enabled = {}\n", self.adshield_enabled));
        body.push_str(&format!("pointer_accel_disabled = {}\n", self.pointer_accel_disabled));
        for d in &self.adshield_whitelist {
            body.push_str(&format!("adshield_whitelist = \"{}\"\n", d));
        }
        for d in &self.adshield_blacklist {
            body.push_str(&format!("adshield_blacklist = \"{}\"\n", d));
        }
        for p in &self.custom_pinned {
            body.push_str(&format!(
                "pinned_app = \"{}|{}|{}\"\n",
                p.name,
                p.exec,
                p.icon_name.as_deref().unwrap_or("")
            ));
        }
        for cmd in &self.autostart_cmds {
            body.push_str(&format!("autostart = \"{}\"\n", cmd));
        }
        if !self.lock_pin.is_empty() {
            body.push_str(&format!("lock_pin = \"{}\"\n", self.lock_pin));
        }
        for h in &self.hidden_builtins {
            body.push_str(&format!("hidden_pin = \"{}\"\n", h.label()));
        }
        let _ = fs::write(path, body);
    }

    pub fn set_volume(&mut self, new_vol: i32) {
        let clamped = new_vol.clamp(0, 100);
        if clamped == self.volume_percent {
            return;
        }
        self.volume_percent = clamped;
        let pct_arg = format!("{}%", self.volume_percent);
        if Command::new("wpctl")
            .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &pct_arg])
            .spawn()
            .is_err()
        {
            let _ = Command::new("pactl")
                .args(["set-sink-volume", "@DEFAULT_SINK@", &pct_arg])
                .spawn();
        }
    }

    pub fn toggle_mute(&mut self) {
        self.volume_muted = !self.volume_muted;
        if Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
            .spawn()
            .is_err()
        {
            let _ = Command::new("pactl")
                .args(["set-sink-mute", "@DEFAULT_SINK@", "toggle"])
                .spawn();
        }
    }
}

/// Parses `#rrggbb` / `rrggbb` into RGB.
pub fn parse_hex_rgb(text: &str) -> Option<[u8; 3]> {
    let h = text.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn config_file_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("okay-de/config.toml"));
        }
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/okay-de/config.toml"))
}

/// Scans `/usr/share/applications` and `~/.local/share/applications` for `.desktop` files.
pub fn scan_desktop_applications() -> Vec<DesktopAppEntry> {
    let mut dirs = vec![
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        dirs.insert(0, h.join(".local/share/flatpak/exports/share/applications"));
        dirs.insert(0, h.join(".local/share/applications"));
    }

    let mut apps = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(raw_bytes) = fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&raw_bytes);
            let mut in_main_section = false;
            let mut name = None;
            let mut exec = None;
            let mut icon_name = None;
            let mut categories = String::new();
            let mut no_display = false;
            let mut non_app_type = false;

            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if line.starts_with('[') {
                    if line == "[Desktop Entry]" {
                        in_main_section = true;
                        continue;
                    } else if in_main_section {
                        break;
                    } else {
                        continue;
                    }
                }
                if !in_main_section {
                    continue;
                }
                if line == "NoDisplay=true" || line == "Hidden=true" {
                    no_display = true;
                } else if let Some(t) = line.strip_prefix("Type=") {
                    if t.trim() != "Application" {
                        non_app_type = true;
                    }
                } else if name.is_none() && line.starts_with("Name=") {
                    name = line.strip_prefix("Name=").map(|s| s.trim().to_string());
                } else if icon_name.is_none() && line.starts_with("Icon=") {
                    icon_name = line
                        .strip_prefix("Icon=")
                        .map(|s| s.trim().trim_matches('"').to_string())
                        .filter(|s| !s.is_empty());
                } else if exec.is_none() && line.starts_with("Exec=") {
                    if let Some(raw_exec) = line.strip_prefix("Exec=") {
                        // Strip `%u`, `%F`, etc. field codes
                        let cleaned: Vec<&str> = raw_exec
                            .split_whitespace()
                            .filter(|tok| !tok.starts_with('%'))
                            .collect();
                        if !cleaned.is_empty() {
                            exec = Some(cleaned.join(" "));
                        }
                    }
                } else if line.starts_with("Categories=") {
                    categories = line.strip_prefix("Categories=").unwrap_or("").to_string();
                }
            }

            if no_display || non_app_type {
                continue;
            }
            if let (Some(n), Some(e)) = (name, exec) {
                if apps.iter().any(|a: &DesktopAppEntry| a.name == n) {
                    continue;
                }
                let category = if categories.contains("Development") {
                    "Dev".to_string()
                } else if categories.contains("Network") {
                    "Web".to_string()
                } else if categories.contains("AudioVideo") {
                    "Media".to_string()
                } else if categories.contains("System") {
                    "System".to_string()
                } else {
                    "App".to_string()
                };
                apps.push(DesktopAppEntry {
                    name: n,
                    exec: e,
                    category,
                    icon_name,
                });
            }
        }
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

/// Spawns the user's preferred terminal or the first available terminal emulator installed on the system.
pub fn spawn_terminal(preferred: &str, socket_name: &OsStr) {
    let preferred = terminal_program(preferred);
    let okay_term = terminal_program(OKAY_TERM);
    let candidates = [
        preferred.as_str(),
        okay_term.as_str(),
        "foot",
        "kitty",
        "alacritty",
        "wezterm",
        "konsole",
        "gnome-terminal",
        "xterm",
    ];
    spawn_first_available(&candidates, socket_name, "terminal");
}

pub fn spawn_first_available(candidates: &[&str], socket_name: &OsStr, kind: &str) {
    for bin in candidates {
        match Command::new(bin).env("WAYLAND_DISPLAY", socket_name).spawn() {
            Ok(_) => {
                tracing::info!(app = bin, kind, "Spawned application");
                return;
            }
            Err(_) => continue,
        }
    }
    tracing::warn!(?candidates, kind, "No matching application found in PATH");
}

/// OKay DE's native file manager binary name.
pub const OKAY_FILES: &str = "okay-files";
/// The bundled terminal emulator (crates/okay-term), preferred when installed.
pub const OKAY_TERM: &str = "okay-term";

/// Fallback chain after the user's preferred file manager.
const FILE_MANAGER_FALLBACKS: [&str; 6] = [OKAY_FILES, "thunar", "pcmanfm", "nemo", "dolphin", "nautilus"];

/// Resolves a file manager program: `okay-files` prefers the binary shipped next to the
/// running compositor (dev/build trees), then falls back to `$PATH`.
pub fn file_manager_program(name: &str) -> String {
    bundled_program(name)
}

/// Resolves a terminal name to a program path (`okay-term` → the sibling binary when present).
pub fn terminal_program(name: &str) -> String {
    bundled_program(name)
}

/// OKay DE's own tools (`okay-files`, `okay-term`) are run from next to the compositor
/// binary when present (development builds), otherwise from `$PATH`.
fn bundled_program(name: &str) -> String {
    if name == OKAY_FILES || name == OKAY_TERM {
        if let Some(sibling) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(OKAY_FILES)))
            .filter(|p| p.is_file())
        {
            return sibling.to_string_lossy().into_owned();
        }
    }
    name.to_string()
}

/// Opens the default file manager (okay-files unless configured otherwise), optionally at `dir`.
pub fn spawn_file_manager(preferred: &str, socket_name: &OsStr, dir: Option<&std::path::Path>) {
    let mut tried: Vec<&str> = Vec::new();
    for name in std::iter::once(preferred).chain(FILE_MANAGER_FALLBACKS) {
        if name.is_empty() || tried.contains(&name) {
            continue;
        }
        tried.push(name);
        let program = file_manager_program(name);
        let mut cmd = Command::new(&program);
        if let Some(dir) = dir {
            cmd.arg(dir);
        }
        if cmd.env("WAYLAND_DISPLAY", socket_name).spawn().is_ok() {
            tracing::info!(app = %program, "Spawned file manager");
            return;
        }
    }
    tracing::warn!(?tried, "No file manager found in PATH");
}

fn spawn_system_monitor(socket_name: &OsStr) {
    let gui_monitors = ["gnome-system-monitor", "plasma-systemmonitor", "ksysguard", "missioncenter"];
    for bin in gui_monitors {
        if Command::new(bin).env("WAYLAND_DISPLAY", socket_name).spawn().is_ok() {
            return;
        }
    }
    let okay_term = terminal_program(OKAY_TERM);
    for term in [okay_term.as_str(), "foot", "kitty", "alacritty", "xterm"] {
        for tui in ["btop", "htop", "top"] {
            if Command::new(term)
                .arg("-e")
                .arg(tui)
                .env("WAYLAND_DISPLAY", socket_name)
                .spawn()
                .is_ok()
            {
                return;
            }
        }
    }
}

pub fn execute_launcher_item(state: &mut OkayState, item: LauncherItem) {
    let launcher_was_open = state.panel.launcher_open;
    state.panel.launcher_open = false;
    state.panel.search_query.clear();
    match item {
        LauncherItem::Applications => {
            state.panel.launcher_open = !launcher_was_open;
        }
        LauncherItem::Terminal => {
            let preferred = terminal_program(&state.panel.default_terminal);
            let okay_term = terminal_program(OKAY_TERM);
            let list = [
                preferred.as_str(),
                okay_term.as_str(),
                "foot",
                "kitty",
                "alacritty",
                "wezterm",
                "konsole",
                "gnome-terminal",
                "xterm",
            ];
            spawn_first_available(&list, &state.socket_name, "terminal");
        }
        LauncherItem::FileManager => {
            spawn_file_manager(&state.panel.default_file_manager, &state.socket_name, None);
        }
        LauncherItem::Browser => {
            let preferred = state.panel.default_browser.clone();
            let list = [
                preferred.as_str(),
                "firefox",
                "chromium",
                "brave",
                "floorp",
                "xdg-open",
            ];
            spawn_first_available(&list, &state.socket_name, "browser");
        }
        LauncherItem::SystemMonitor => spawn_system_monitor(&state.socket_name),
        LauncherItem::Screenshot => {
            crate::overlays::take_screenshot(state);
        }
        LauncherItem::OkaySettings => {
            state.settings.open = true;
            state.settings.refresh_system_info();
        }
        LauncherItem::ReloadConfig => {
            let cfg = state.panel.load_config_file();
            state.pointer_sensitivity = cfg.pointer_speed;
            state.natural_scroll = cfg.natural_scroll;
            state.animations.enabled = cfg.anim_enabled;
            state.animations.speed = cfg.anim_speed;
            state.animations.minimize_effect = cfg.minimize_effect;
            state.theme.active_border_color = state.panel.accent_f32();
            state.desktop.reload();
            state.retile_workspace();
            state
                .overlays
                .push_notification("Configuration Reloaded", "Applied ~/.config/okay-de/config.toml");
        }
    }
}

/// Pin / Unpin action for the Applications (App Launcher) Dock icon, offered on the OKay logo.
fn applications_pin_action(panel: &PanelState) -> PinContextAction {
    if panel.hidden_builtins.contains(&LauncherItem::Applications) {
        PinContextAction::PinBuiltin(LauncherItem::Applications)
    } else {
        PinContextAction::UnpinBuiltin(LauncherItem::Applications)
    }
}

/// Handles a right-click at global logical coordinates on Dock icons or Launcher apps.
pub fn handle_panel_right_click(state: &mut OkayState, global_pos: Point<f64, Logical>) -> bool {
    let px = global_pos.x.round() as i32;
    let py = global_pos.y.round() as i32;

    for (rect, action) in state.panel.right_hit_regions.iter().rev() {
        if rect_contains(*rect, px, py) {
            state.panel.pin_context_menu = Some((Point::from((px, py)), action.clone()));
            return true;
        }
    }
    if state.panel.pin_context_menu.is_some() {
        state.panel.pin_context_menu = None;
        return true;
    }
    false
}

/// Executes a menu bar / Dock / launcher click target (also used by context menu actions).
pub fn run_click_target(state: &mut OkayState, target: ClickTarget) {
    if !matches!(target, ClickTarget::ApplyPinAction(_)) {
        state.panel.pin_context_menu = None;
    }
    if !matches!(target, ClickTarget::OpenTopMenu(..)) {
        state.panel.top_bar_menu = None;
    }
    match target {
        ClickTarget::ToggleLauncher => {
            state.panel.launcher_open = !state.panel.launcher_open;
            if state.panel.launcher_open {
                state.panel.search_query.clear();
            }
        }
        ClickTarget::ToggleSettings => {
            state.panel.launcher_open = false;
            state.settings.open = !state.settings.open;
            if state.settings.open {
                state.settings.refresh_system_info();
            }
        }
        ClickTarget::OpenSettingsTab(tab) => {
            state.panel.launcher_open = false;
            state.settings.open = true;
            state.settings.active_tab = tab;
            state.settings.refresh_system_info();
        }
        ClickTarget::ToggleCalendar => {
            state.panel.launcher_open = false;
            state.panel.tray_open = false;
            state.overlays.calendar_open = !state.overlays.calendar_open;
            state.overlays.notif_drawer_open = false;
        }
        ClickTarget::ToggleNotifDrawer => {
            state.panel.launcher_open = false;
            state.panel.tray_open = false;
            state.overlays.notif_drawer_open = !state.overlays.notif_drawer_open;
            state.overlays.calendar_open = false;
            state.overlays.control_center_open = false;
        }
        ClickTarget::ToggleControlCenter => {
            state.panel.launcher_open = false;
            state.panel.tray_open = false;
            state.overlays.control_center_open = !state.overlays.control_center_open;
            state.overlays.calendar_open = false;
            state.overlays.notif_drawer_open = false;
        }
        ClickTarget::ToggleStatusExtras => {
            state.panel.status_extras_open = !state.panel.status_extras_open;
        }
        ClickTarget::ToggleTrayDrawer => {
            state.panel.launcher_open = false;
            state.panel.tray_open = !state.panel.tray_open;
            state.overlays.calendar_open = false;
            state.overlays.notif_drawer_open = false;
            state.overlays.control_center_open = false;
        }
        ClickTarget::CloseWindowId(id) => {
            if let Some(win) = state
                .space
                .elements()
                .find(|w| w.surface_id().is_some_and(|sid| sid == id))
                .cloned()
            {
                win.close();
            }
        }
        ClickTarget::OpenTopMenu(menu, anchor_x, anchor_w) => {
            state.panel.launcher_open = false;
            if state.panel.top_bar_menu.map(|(m, _)| m) == Some(menu) {
                state.panel.top_bar_menu = None;
            } else {
                state.panel.top_bar_menu = Some((menu, anchor_x));
                state.panel.top_menu_anchor_w = anchor_w;
                state.animations.top_menu_open_anim = 0.0;
            }
        }
        ClickTarget::ToggleMute => {
            state.panel.toggle_mute();
            let val = if state.panel.volume_muted {
                "Muted".to_string()
            } else {
                format!("{}%", state.panel.volume_percent)
            };
            state.overlays.show_osd(
                "Volume",
                &val,
                if state.panel.volume_muted { Some(0) } else { Some(state.panel.volume_percent) },
            );
        }
        ClickTarget::ToggleCaffeine => {
            state.toggle_caffeine();
        }
        ClickTarget::StartScreenshot => {
            state.panel.launcher_open = false;
            state.panel.top_bar_menu = None;
            state.panel.tray_open = false;
            crate::overlays::begin_area_screenshot(state);
        }
        ClickTarget::StartColorPicker => {
            state.panel.launcher_open = false;
            state.panel.top_bar_menu = None;
            state.panel.tray_open = false;
            state.overlays.color_picker_active = true;
            state.overlays.show_osd("Color Picker", "Click a pixel", None);
        }
        ClickTarget::ToggleSysMonPopup => {
            state.overlays.sysmon_popup_open = !state.overlays.sysmon_popup_open;
            if state.overlays.sysmon_popup_open {
                crate::worker::dispatch(crate::worker::WorkerRequest::RefreshTopProcesses);
            }
        }
        ClickTarget::ToggleTiling => {
            state.panel.launcher_open = false;
            state.toggle_tiling();
        }
        ClickTarget::ToggleOverview => {
            state.panel.launcher_open = false;
            state.overlays.overview_open = !state.overlays.overview_open;
        }
        ClickTarget::AreaScreenshot => {
            state.panel.launcher_open = false;
            crate::overlays::begin_area_screenshot(state);
        }
        ClickTarget::ToggleDesktopIcons => {
            state.overlays.show_desktop_icons = !state.overlays.show_desktop_icons;
        }
        ClickTarget::ReloadWallpaper => {
            state.desktop.reload();
            state.overlays.push_notification("Wallpaper", "Reloaded desktop wallpaper");
        }
        ClickTarget::WinCenter => state.center_focused_window(),
        ClickTarget::WinMinimize => state.minimize_focused_window(),
        ClickTarget::WinMaximize => {
            if let Some(win) = state.focused_window() {
                state.toggle_maximize_window(&win);
            }
        }
        ClickTarget::WinPin => state.toggle_always_on_top_focused(),
        ClickTarget::WinNextWs => {
            if let Some(win) = state.focused_window() {
                if let Some(id) = win.surface_id() {
                    let cur = state.workspaces.window_workspace(&id);
                    let next_ws = if cur >= state.workspaces.count { 1 } else { cur + 1 };
                    state.move_focused_to_workspace(next_ws);
                    state.overlays.show_osd("Moved Window", &format!("Workspace {}", next_ws), None);
                }
            }
        }
        ClickTarget::WinClose => state.close_focused_window(),
        ClickTarget::PinnedApp(item) => {
            // Launch feedback bounce (the Applications grid opens instantly, like Launchpad)
            if item != LauncherItem::Applications {
                let bounce_key = format!("pin_{}", item.badge());
                state.animations.trigger_dock_bounce(&bounce_key);
            }
            execute_launcher_item(state, item);
        }
        ClickTarget::Workspace(ws) => {
            state.panel.launcher_open = false;
            state.switch_workspace(ws);
        }
        ClickTarget::FocusWindow(win_id) => {
            state.panel.launcher_open = false;
            let found = state
                .space
                .elements()
                .find(|w| {
                    w.surface_id().is_some_and(|sid| sid == win_id)
                })
                .cloned();
            if let Some(win) = found {
                let win_ws = state
                    .workspaces
                    .window_map
                    .get(&win_id)
                    .copied()
                    .unwrap_or(state.workspaces.active);
                if win_ws != state.workspaces.active {
                    state.switch_workspace(win_ws);
                }
                let is_focused = state.focused_window().as_ref() == Some(&win);
                let is_min = state.workspaces.is_minimized(&win);
                if is_min || is_focused {
                    state.toggle_minimize_window(&win);
                } else {
                    state.focus_window(&win);
                }
            }
        }
        ClickTarget::LaunchItem(item) => {
            execute_launcher_item(state, item);
        }
        ClickTarget::LaunchDesktopApp(cmd) => {
            state.panel.launcher_open = false;
            state.panel.search_query.clear();
            let _ = Command::new("sh")
                .arg("-c")
                .arg(&cmd)
                .env("WAYLAND_DISPLAY", &state.socket_name)
                .spawn();
        }
        ClickTarget::ApplyPinAction(pin_act) => {
            state.panel.pin_context_menu = None;
            match pin_act {
                PinContextAction::PinApp(app) => {
                    if !state.panel.custom_pinned.iter().any(|p| p.exec == app.exec) {
                        let app_name = app.name.clone();
                        state.panel.custom_pinned.push(app);
                        state.panel.save_full_config(
                            state.pointer_sensitivity,
                            state.natural_scroll,
                            state.animations.enabled,
                            state.animations.speed,
                            state.animations.minimize_effect,
                            &state.settings.xkb_layout,
                        );
                        state.overlays.push_notification("Dock", format!("Added {} to the Dock", app_name));
                    }
                }
                PinContextAction::PinBuiltin(item) => {
                    if state.panel.hidden_builtins.contains(&item) {
                        state.panel.hidden_builtins.retain(|h| *h != item);
                        state.panel.save_full_config(
                            state.pointer_sensitivity,
                            state.natural_scroll,
                            state.animations.enabled,
                            state.animations.speed,
                            state.animations.minimize_effect,
                            &state.settings.xkb_layout,
                        );
                        state.overlays.push_notification("Dock", format!("Added {} to the Dock", item.label()));
                    }
                }
                PinContextAction::UnpinBuiltin(item) => {
                    if !state.panel.hidden_builtins.contains(&item) {
                        state.panel.hidden_builtins.push(item);
                        state.panel.save_full_config(
                            state.pointer_sensitivity,
                            state.natural_scroll,
                            state.animations.enabled,
                            state.animations.speed,
                            state.animations.minimize_effect,
                            &state.settings.xkb_layout,
                        );
                        state.overlays.push_notification("Dock", format!("Removed {} from the Dock", item.label()));
                    }
                }
                PinContextAction::UnpinCustom(exec) => {
                    state.panel.custom_pinned.retain(|p| p.exec != exec);
                    state.panel.save_full_config(
                        state.pointer_sensitivity,
                        state.natural_scroll,
                        state.animations.enabled,
                        state.animations.speed,
                        state.animations.minimize_effect,
                        &state.settings.xkb_layout,
                    );
                    state.overlays.push_notification("Dock", "Removed app from the Dock");
                }
            }
        }
        ClickTarget::PowerLock => {
            state.panel.launcher_open = false;
            state.overlays.lock();
        }
        ClickTarget::PowerSuspend => {
            state.panel.launcher_open = false;
            let _ = Command::new("systemctl").arg("suspend").spawn();
        }
        ClickTarget::PowerReboot => {
            state.panel.launcher_open = false;
            let _ = Command::new("systemctl").arg("reboot").spawn();
        }
        ClickTarget::PowerShutdown => {
            state.panel.launcher_open = false;
            let _ = Command::new("systemctl").arg("poweroff").spawn();
        }
        ClickTarget::PowerExit => {
            state.running = false;
            state.loop_signal.stop();
        }
        ClickTarget::OpenAdShieldSettings => {
            state.panel.launcher_open = false;
            state.panel.tray_open = false;
            state.overlays.calendar_open = false;
            state.overlays.notif_drawer_open = false;
            state.overlays.control_center_open = false;
            state.settings.open = true;
            state.settings.active_tab = crate::settings::SettingsTab::AdShield;
        }
    }
}

/// Menu bar / Dock click target under `pos` (topmost first), if any.
pub fn click_target_at(state: &OkayState, pos: Point<i32, Logical>) -> Option<ClickTarget> {
    state.panel.hit_regions.iter().rev().find(|(r, _)| rect_contains(*r, pos.x, pos.y)).map(|(_, t)| t.clone())
}

/// Handles a left-click at global logical coordinates. Returns `true` if the panel or
/// launcher menu consumed the click.
pub fn handle_panel_click(state: &mut OkayState, global_pos: Point<f64, Logical>) -> bool {
    let px = global_pos.x.round() as i32;
    let py = global_pos.y.round() as i32;

    let mut matched: Option<ClickTarget> = None;
    for (rect, target) in state.panel.hit_regions.iter().rev() {
        if rect_contains(*rect, px, py) {
            matched = Some(target.clone());
            break;
        }
    }

    if let Some(target) = matched {
        run_click_target(state, target);
        return true;
    }

    if state.panel.top_bar_menu.take().is_some() {
        return true;
    }

    if state.panel.pin_context_menu.take().is_some() {
        return true;
    }

    if state.panel.launcher_open {
        state.panel.launcher_open = false;
        state.panel.search_query.clear();
    }

    false
}

/// A pinned Dock entry: a built-in item or a user-pinned desktop application.
enum DockPin {
    Builtin(LauncherItem, crate::icons::VectorIconKind),
    Custom(DesktopAppEntry),
}

/// Lower-cased Wayland `app_id` of a window (empty if the client never set one).
pub(crate) fn window_app_id(window: &Window) -> String {
    // X11 windows report WM_CLASS (e.g. `steam`, `discord`).
    window.app_id_string().to_lowercase()
}

/// Normalizes a command line or `app_id` to a comparable program key
/// (`/usr/bin/firefox %u` -> `firefox`, `org.mozilla.firefox` -> `firefox`).
fn program_key(raw: &str) -> String {
    let first = raw.split_whitespace().next().unwrap_or("");
    let base = first.rsplit('/').next().unwrap_or(first);
    let base = base.trim_end_matches(".desktop");
    let last = base.rsplit('.').next().unwrap_or(base);
    last.to_lowercase()
}

fn program_keys_match(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a == b || (a.len() >= 4 && b.len() >= 4 && (a.contains(b) || b.contains(a))))
}

/// Returns `true` if a window with `app_id` belongs to the pinned Dock entry `pin`.
fn dock_pin_matches(pin: &DockPin, app_id: &str, panel: &PanelState) -> bool {
    let app = program_key(app_id);
    if app.is_empty() {
        return false;
    }
    let candidates: Vec<String> = match pin {
        DockPin::Builtin(LauncherItem::Terminal, _) => [
            panel.default_terminal.as_str(),
            "foot",
            "kitty",
            "alacritty",
            "wezterm",
            "konsole",
            "gnome-terminal",
            "xterm",
        ]
        .iter()
        .map(|c| program_key(c))
        .collect(),
        DockPin::Builtin(LauncherItem::FileManager, _) => std::iter::once(&panel.default_file_manager.as_str())
            .chain(FILE_MANAGER_FALLBACKS.iter())
        .map(|c| program_key(c))
        .collect(),
        DockPin::Builtin(LauncherItem::Browser, _) => [
            panel.default_browser.as_str(),
            "firefox",
            "chromium",
            "brave",
            "floorp",
        ]
        .iter()
        .map(|c| program_key(c))
        .collect(),
        DockPin::Builtin(_, _) => Vec::new(),
        DockPin::Custom(entry) => vec![program_key(&entry.exec)],
    };
    candidates.iter().any(|c| program_keys_match(c, &app))
}

/// Rebuilds interactive hit-regions and renders the native taskbar/dock (+ launcher popup if open)
/// for the given `output`.
pub fn render_panel_elements(
    state: &mut OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<OkayRenderElements> {
    let Some(output_geo) = state.space.output_geometry(output) else {
        return Vec::new();
    };
    let topbar_h = state.panel.topbar_h();
    if output_geo.size.w <= 0 || output_geo.size.h <= topbar_h + 12 {
        return Vec::new();
    }

    let is_primary = state
        .space
        .outputs()
        .next()
        .map(|o| o == output)
        .unwrap_or(false);
    if is_primary {
        state.panel.hit_regions.clear();
        state.panel.right_hit_regions.clear();
        state.panel.topbar_volume_rect = None;
        state.panel.topbar_brightness_rect = None;
        state.panel.topbar_clock_rect = None;
        state.panel.topbar_sysmon_rect = None;
        state.panel.topbar_screenshot_rect = None;
        state.panel.topbar_workspaces_rect = None;
        state.panel.dock_area_rect = None;
    }

    let accent = state.panel.accent_rgb();
    let pointer_x = state.pointer_location.x.round() as i32;
    let pointer_y = state.pointer_location.y.round() as i32;

    let focused_id = state
        .seat
        .get_keyboard()
        .and_then(|k| k.current_focus())
        .and_then(|s| s.id());

    let mut ws_windows: Vec<(Option<ObjectId>, String, bool, bool)> = state
        .space
        .elements()
        .filter(|w| state.workspaces.is_on_active_workspace(w))
        .map(|w| {
            let id = w.surface_id();
            let is_min = state.workspaces.is_minimized(w);
            let is_focused = !is_min && id.as_ref() == focused_id.as_ref();
            let title = window_title_str(w);
            (id, title, is_focused, is_min)
        })
        .collect();
    ws_windows.sort_by_key(|(id, _, _, _)| id.as_ref().map(|i| i.protocol_id()).unwrap_or(0));

    let occupied_workspaces: Vec<bool> = (1..=9)
        .map(|ws| {
            state.space.elements().any(|w| {
                w.surface_id()
                    .is_some_and(|id| state.workspaces.window_workspace(&id) == ws)
            })
        })
        .collect();

    let mut elements = Vec::new();
    let focused_app_name = ws_windows
        .iter()
        .find(|(_, _, f, _)| *f)
        .map(|(_, t, _, _)| {
            let short: String = t.chars().take(20).collect();
            short
        })
        .unwrap_or_else(|| "OKay Desktop".to_string());

    let pal = active_m3_palette();
    let fg_prim = pal.fg_primary();
    let fg_sec = pal.fg_secondary();
    let pill_bg = pal.pill_bg();
    let pill_hov = pal.pill_hover();

    if state.panel.dock_mode {
        // ====================================================================
        // 1:1 macOS Sequoia / Sonoma Layout:
        //   A. Top Menu Bar (28px height, full width, translucent dark glass)
        //   B. Bottom Floating Dock (18px rounded glass pill + squircles + parabolic zoom)
        // ====================================================================
        let mb_w = output_geo.size.w;
        let mb_h = topbar_h;
        let font_sz = (mb_h as f32 * 0.39).clamp(10.5, 14.5);
        let text_y = (mb_h - 14) / 2;
        let mut mb = Canvas::new(mb_w, mb_h);

        match pal.appearance_mode {
            AppearanceMode::GlassBlur => {
                // Transparent canvas over Dual-Kawase blur (which provides tint + 1px edge)
                mb.fill_rect(0, 0, mb_w, mb_h, [0, 0, 0, 0]);
                mb.fill_rect_blend(0, mb_h - 1, mb_w, 1, pal.border_edge());
            }
            AppearanceMode::Solid => {
                // Reduce Transparency: opaque surfaceContainer + hairline outlineVariant bottom edge
                mb.fill_rect(
                    0,
                    0,
                    mb_w,
                    mb_h,
                    [pal.surface_container[0], pal.surface_container[1], pal.surface_container[2], 250],
                );
                mb.fill_rect_blend(
                    0,
                    mb_h - 1,
                    mb_w,
                    1,
                    [pal.outline_variant[0], pal.outline_variant[1], pal.outline_variant[2], 205],
                );
            }
        }

        let mut mx = 12;

        // Crisp `OKay` pill button (toggles Spotlight / Launcher)
        let logo_w = 56;
        let logo_h = mb_h - 6;
        let logo_r = logo_h / 2;
        let logo_global = Rectangle::new(
            (output_geo.loc.x + mx, output_geo.loc.y + 3).into(),
            (logo_w, logo_h).into(),
        );
        if state.panel.launcher_open {
            mb.fill_rounded_rect_aa(mx, 3, logo_w, logo_h, logo_r, [accent[0], accent[1], accent[2], 72]);
        } else if rect_contains(logo_global, pointer_x, pointer_y) {
            mb.fill_rounded_rect_aa(mx, 3, logo_w, logo_h, logo_r, pill_hov);
        }
        let logo_rad = (mb_h as f32 * 0.31).clamp(7.0, 11.0);
        crate::icons::draw_okay_logo(&mut mb, (mx + logo_w / 2) as f32, mb_h as f32 * 0.5, logo_rad, accent);
        state
            .panel
            .hit_regions
            .push((logo_global, ClickTarget::ToggleLauncher));
        state.panel.right_hit_regions.push((logo_global, applications_pin_action(&state.panel)));
        mx += logo_w + 10;

        // Focused App Name
        let app_w = (mb.measure_text_bold_px(&focused_app_name, 13.0) + 12).clamp(64, 180);
        mb.draw_text_bold_px(mx, text_y, &focused_app_name, 13.0, fg_prim);
        mx += app_w + 8;

        // ---- Right-side status area: layout first, so the left side knows its budget ----
        // Right -> left: Clock | Control Center, Notifications, Sound | System Monitor, AdShield |
        // "more" chevron (+ Brightness, Caffeine, Color Picker, Running Apps when expanded).
        // Icon-only items share one width and one gap so spacing is even; groups get a wider gap.
        // Active extras (Caffeine on, Color Picker running) stay visible while collapsed.
        #[derive(Clone, Copy, PartialEq)]
        enum StatusItem {
            ControlCenter,
            Notifications,
            Sound,
            SysMon,
            AdShield,
            Extras,
            Brightness,
            Caffeine,
            ColorPicker,
            RunningApps,
            Screenshot,
        }
        const ICON_W: i32 = 34;
        const ITEM_GAP: i32 = 2;
        const GROUP_GAP: i32 = 12;
        let item_h = mb_h - 6;
        let item_r = 6;
        let cy_f = mb_h as f32 * 0.5;
        let glyph_sc = (mb_h as f32 / 28.0).clamp(0.85, 1.45);
        let val_sz = (font_sz * 0.9).max(10.5);
        // Top y that vertically centres digits/caps of a `px`-sized line on the bar.
        let center_text_y = |px: f32| (cy_f - px * 0.49).round() as i32;
        let active_bg = [accent[0], accent[1], accent[2], 64];
        let status_bg = |rect: Rectangle<i32, Logical>, active: bool| -> Option<[u8; 4]> {
            if active {
                Some(active_bg)
            } else if rect_contains(rect, pointer_x, pointer_y) {
                Some(pill_hov)
            } else {
                None
            }
        };
        let item_rect = |x: i32, w: i32| -> Rectangle<i32, Logical> {
            Rectangle::new(
                (output_geo.loc.x + x, output_geo.loc.y + 3).into(),
                (w, item_h).into(),
            )
        };

        let clock_str = if state.overlays.dnd_enabled {
            format!("{} · DND", current_macos_clock())
        } else {
            current_macos_clock()
        };
        let clock_w = (mb.measure_text_px(&clock_str, font_sz) + 20).max(120);
        // Right margin so the clock never hugs the screen edge
        let clock_right_margin = 14;

        let bat_txt = state.panel.battery_percent.map(|b| format!("{}%", b));
        let bat_extra_w = bat_txt
            .as_ref()
            .map(|t| 26 + mb.measure_text_px(t, val_sz))
            .unwrap_or(0);
        // The Sound item only draws the speaker glyph (+ optional battery), so its pill — and
        // therefore its click/hover/scroll hitbox — is exactly that content plus symmetric padding.
        let vol_w = ICON_W + bat_extra_w;

        let cpu_txt = format!("{}%", state.panel.cpu_usage_pct);
        let ram_txt = format!("{}%", state.panel.ram_usage_pct);
        let cpu_tw = mb.measure_text_px(&cpu_txt, val_sz);
        let ram_tw = mb.measure_text_px(&ram_txt, val_sz);
        let sys_content_w = 16 + 4 + cpu_tw + 10 + 16 + 4 + ram_tw;
        let sys_w = (sys_content_w + 16).max(76).max(mb.measure_text_px("C:100% R:100%", font_sz) + 14);

        let shield_txt = if state.adshield.enabled {
            format!("{}", state.adshield.blocked_count)
        } else {
            "Off".to_string()
        };
        let shield_txt_w = mb.measure_text_px(&shield_txt, val_sz);
        let shield_w = (24 + shield_txt_w + 10).max(ICON_W);

        let bri_txt = format!("{}%", state.panel.brightness_percent);
        let bri_w = (20 + mb.measure_text_px(&bri_txt, val_sz) + 14).max(48);

        let extras_open = state.panel.status_extras_open;
        let mut extras_group = vec![(StatusItem::Extras, ICON_W)];
        if extras_open {
            extras_group.push((StatusItem::Brightness, bri_w));
        }
        if extras_open || state.panel.caffeine_enabled {
            extras_group.push((StatusItem::Caffeine, ICON_W));
        }
        if extras_open || state.overlays.color_picker_active {
            extras_group.push((StatusItem::ColorPicker, ICON_W));
        }
        if extras_open || state.panel.tray_open {
            extras_group.push((StatusItem::RunningApps, ICON_W));
        }
        let mut primary_group = vec![
            (StatusItem::ControlCenter, ICON_W),
            (StatusItem::Notifications, ICON_W),
            (StatusItem::Sound, vol_w),
        ];
        if state.panel.topbar_screenshot_button {
            primary_group.push((StatusItem::Screenshot, ICON_W));
        }
        let groups: [Vec<(StatusItem, i32)>; 3] = [
            primary_group,
            vec![(StatusItem::SysMon, sys_w), (StatusItem::AdShield, shield_w)],
            extras_group,
        ];
        let status_w: i32 = groups
            .iter()
            .map(|g| GROUP_GAP + g.iter().map(|(_, w)| *w).sum::<i32>() + ITEM_GAP * (g.len() as i32 - 1))
            .sum();
        let right_budget = clock_w + clock_right_margin + status_w + 12;

        // Clean macOS Menu Items: File, View, Window, Help (real interactive dropdown menus)
        let menu_items: [(&str, TopBarMenu); 4] = [
            ("File", TopBarMenu::File),
            ("View", TopBarMenu::View),
            ("Window", TopBarMenu::Window),
            ("Help", TopBarMenu::Help),
        ];
        for (label, menu_kind) in menu_items {
            let iw = mb.measure_text_px(label, 12.5) + 14;
            if mx + iw > mb_w - right_budget - 40 {
                break;
            }
            let item_rect = Rectangle::new(
                (output_geo.loc.x + mx, output_geo.loc.y + 2).into(),
                (iw, mb_h - 4).into(),
            );
            let is_open = state.panel.top_bar_menu.map(|(m, _)| m) == Some(menu_kind);
            if is_open {
                mb.fill_rounded_rect_aa(mx, 3, iw, mb_h - 6, 6, [accent[0], accent[1], accent[2], 68]);
            } else if rect_contains(item_rect, pointer_x, pointer_y) {
                mb.fill_rounded_rect_aa(mx, 3, iw, mb_h - 6, 6, pill_hov);
            }
            mb.draw_text_px(mx + 7, text_y, label, 12.5, fg_prim);
            state
                .panel
                .hit_regions
                .push((item_rect, ClickTarget::OpenTopMenu(menu_kind, mx, iw)));
            mx += iw + 2;
        }

        // Workspace indicator: the active desktop is an accent pill with its number, the others are dots
        // (larger when occupied). Click switches, scrolling over it cycles. When space is tight it
        // collapses to the active pill alone so the current desktop is always visible.
        if state.panel.show_workspaces {
            let count = state.workspaces.count.clamp(1, 9);
            let (act_w, dot_w, ws_gap) = (26, 14, 2);
            let full_w = act_w + (count as i32 - 1) * (dot_w + ws_gap);
            let avail = mb_w - right_budget - (mx + 10);
            let compact = full_w > avail;
            if avail >= act_w {
                mx += 10;
                let pill_h = mb_h - 10;
                let ws_x0 = mx;
                for ws in 1..=count {
                    let is_active = state.workspaces.active == ws;
                    if compact && !is_active {
                        continue;
                    }
                    let is_occ = occupied_workspaces[ws - 1];
                    let ww = if is_active { act_w } else { dot_w };
                    let ws_rect = Rectangle::new(
                        (output_geo.loc.x + mx, output_geo.loc.y + 3).into(),
                        (ww, mb_h - 6).into(),
                    );
                    let hovered = rect_contains(ws_rect, pointer_x, pointer_y);
                    if is_active {
                        mb.fill_rounded_rect_aa(mx, 5, ww, pill_h, pill_h / 2, [accent[0], accent[1], accent[2], 220]);
                        let lbl = ws.to_string();
                        let tw = mb.measure_text_bold_px(&lbl, 11.5);
                        mb.draw_text_bold_px(mx + (ww - tw) / 2, center_text_y(11.5), &lbl, 11.5, contrast_fg(accent));
                    } else {
                        if hovered {
                            mb.fill_rounded_rect_aa(mx, 5, ww, pill_h, pill_h / 2, pill_hov);
                        }
                        let dot_r = if hovered {
                            4.0
                        } else if is_occ {
                            3.4
                        } else {
                            2.3
                        };
                        let dot_col = if hovered || is_occ {
                            fg_prim
                        } else {
                            crate::ui::with_alpha(fg_sec, 150)
                        };
                        mb.fill_circle_aa(mx as f32 + ww as f32 * 0.5, cy_f, dot_r, dot_col);
                    }
                    state.panel.hit_regions.push((ws_rect, ClickTarget::Workspace(ws)));
                    mx += ww + ws_gap;
                }
                if is_primary {
                    state.panel.topbar_workspaces_rect = Some(Rectangle::new(
                        (output_geo.loc.x + ws_x0, output_geo.loc.y).into(),
                        (mx - ws_x0, mb_h).into(),
                    ));
                }
            }
        }

        // Clock
        let clock_x = (mb_w - clock_w - clock_right_margin).max(mx + 8);
        let clock_global = item_rect(clock_x, clock_w);
        if is_primary {
            state.panel.topbar_clock_rect = Some(clock_global);
        }
        if let Some(bg) = status_bg(clock_global, state.overlays.calendar_open) {
            mb.fill_rounded_rect_aa(clock_x, 3, clock_w, item_h, item_r, bg);
        }
        let clock_fg = if state.overlays.dnd_enabled {
            crate::ui::accent_text(pal)
        } else {
            fg_prim
        };
        let clock_tw = mb.measure_text_px(&clock_str, font_sz);
        mb.draw_text_px(clock_x + clock_w - 10 - clock_tw, center_text_y(font_sz), &clock_str, font_sz, clock_fg);
        state
            .panel
            .hit_regions
            .push((clock_global, ClickTarget::ToggleCalendar));

        // Status groups, laid out right -> left from the clock.
        let mut rx = clock_x;
        let mut tray_anchor_x = clock_x;
        for group in groups.iter() {
            rx -= GROUP_GAP - ITEM_GAP;
            for &(item, w) in group {
                let x = rx - ITEM_GAP - w;
                rx = x;
                let rect = item_rect(x, w);
                let gcx = (x + w / 2) as f32;
                let active = match item {
                    StatusItem::ControlCenter => state.overlays.control_center_open,
                    StatusItem::Notifications => state.overlays.notif_drawer_open,
                    StatusItem::SysMon => state.overlays.sysmon_popup_open,
                    StatusItem::Extras => extras_open,
                    StatusItem::ColorPicker => state.overlays.color_picker_active,
                    StatusItem::RunningApps => state.panel.tray_open,
                    StatusItem::Screenshot => state.overlays.screenshot_selecting,
                    StatusItem::Sound | StatusItem::AdShield | StatusItem::Brightness | StatusItem::Caffeine => false,
                };
                if let Some(bg) = status_bg(rect, active) {
                    mb.fill_rounded_rect_aa(x, 3, w, item_h, item_r, bg);
                }
                let target = match item {
                    StatusItem::ControlCenter => {
                        if is_primary {
                            state.panel.topbar_cc_anchor_x = Some(output_geo.loc.x + x + w / 2);
                        }
                        // Two stacked switches
                        let cc_cy = mb_h / 2;
                        let kx = x + (w - 16) / 2;
                        let knob_hole = if pal.light_mode { [236, 240, 248, 255] } else { [36, 40, 54, 255] };
                        mb.fill_rounded_rect_aa(kx, cc_cy - 6, 16, 5, 3, fg_prim);
                        mb.fill_circle_aa((kx + 12) as f32, (cc_cy - 3) as f32 - 0.5, 1.6, knob_hole);
                        mb.fill_rounded_rect_aa(kx, cc_cy + 1, 16, 5, 3, fg_prim);
                        mb.fill_circle_aa((kx + 4) as f32, (cc_cy + 4) as f32 - 0.5, 1.6, knob_hole);
                        Some(ClickTarget::ToggleControlCenter)
                    }
                    StatusItem::Notifications => {
                        if is_primary {
                            state.panel.topbar_notif_anchor_x = Some(output_geo.loc.x + x + w / 2);
                        }
                        crate::icons::draw_bell_glyph(&mut mb, gcx, cy_f, glyph_sc, fg_prim);
                        if !state.overlays.notifications.is_empty() || !state.overlays.history.is_empty() {
                            mb.fill_circle_aa(gcx + 7.0, cy_f - 6.0, 2.5, [accent[0], accent[1], accent[2], 255]);
                        }
                        Some(ClickTarget::ToggleNotifDrawer)
                    }
                    StatusItem::Sound => {
                        // Scroll = +/-5%, click = mute.
                        if is_primary {
                            state.panel.topbar_volume_rect = Some(rect);
                        }
                        let content_w = 18 + bat_extra_w;
                        let cx0 = x + (w - content_w) / 2;
                        crate::icons::draw_speaker_glyph(
                            &mut mb,
                            cx0 as f32,
                            cy_f,
                            state.panel.volume_muted,
                            glyph_sc * 0.95,
                            fg_prim,
                        );
                        if let (Some(bat_pct), Some(b_str)) = (state.panel.battery_percent, bat_txt.as_ref()) {
                            let bx = cx0 + 24;
                            crate::icons::draw_battery_glyph(&mut mb, bx, mb_h / 2, bat_pct, fg_prim);
                            mb.draw_text_px(bx + 21, center_text_y(val_sz), b_str, val_sz, fg_prim);
                        }
                        Some(ClickTarget::ToggleMute)
                    }
                    StatusItem::SysMon => {
                        if is_primary {
                            state.panel.topbar_sysmon_rect = Some(rect);
                        }
                        let ty = center_text_y(val_sz);
                        let mut sx = x + (w - sys_content_w) / 2;
                        crate::icons::draw_cpu_glyph(&mut mb, (sx + 8) as f32, cy_f, glyph_sc * 0.8, fg_prim);
                        sx += 20;
                        mb.draw_text_px(sx, ty, &cpu_txt, val_sz, fg_sec);
                        sx += cpu_tw + 10;
                        crate::icons::draw_memory_glyph(&mut mb, (sx + 8) as f32, cy_f, glyph_sc * 0.85, fg_prim);
                        sx += 20;
                        mb.draw_text_px(sx, ty, &ram_txt, val_sz, fg_sec);
                        Some(ClickTarget::ToggleSysMonPopup)
                    }
                    StatusItem::AdShield => {
                        let shield_col = if state.adshield.enabled {
                            crate::ui::success(pal)
                        } else {
                            fg_sec
                        };
                        let content_w = 18 + 4 + shield_txt_w;
                        let sx = x + (w - content_w) / 2;
                        crate::icons::draw_shield_glyph(
                            &mut mb,
                            (sx + 9) as f32,
                            cy_f,
                            state.adshield.enabled,
                            glyph_sc * 0.9,
                            shield_col,
                        );
                        mb.draw_text_px(sx + 22, center_text_y(val_sz), &shield_txt, val_sz, fg_sec);
                        Some(ClickTarget::OpenAdShieldSettings)
                    }
                    StatusItem::Extras => {
                        // Chevron points toward where the extra items appear (left) / collapse back.
                        let d = if extras_open { -2.5 } else { 2.5 };
                        crate::icons::draw_thick_line(&mut mb, gcx + d, cy_f - 4.5, gcx - d, cy_f, 1.0, fg_prim);
                        crate::icons::draw_thick_line(&mut mb, gcx - d, cy_f, gcx + d, cy_f + 4.5, 1.0, fg_prim);
                        Some(ClickTarget::ToggleStatusExtras)
                    }
                    StatusItem::Brightness => {
                        // Scroll adjusts screen brightness +/-5% (no click action).
                        if is_primary {
                            state.panel.topbar_brightness_rect = Some(rect);
                        }
                        let content_w = 16 + 5 + mb.measure_text_px(&bri_txt, val_sz);
                        let sx = x + (w - content_w) / 2;
                        crate::icons::draw_sun_glyph(&mut mb, (sx + 8) as f32, cy_f, glyph_sc * 0.9, fg_prim);
                        mb.draw_text_px(sx + 21, center_text_y(val_sz), &bri_txt, val_sz, fg_sec);
                        None
                    }
                    StatusItem::Caffeine => {
                        let caf_fg = if state.panel.caffeine_enabled {
                            crate::ui::accent_text(pal)
                        } else {
                            fg_prim
                        };
                        crate::icons::draw_cup_glyph(
                            &mut mb,
                            gcx,
                            cy_f + 1.0,
                            glyph_sc,
                            state.panel.caffeine_enabled,
                            caf_fg,
                        );
                        Some(ClickTarget::ToggleCaffeine)
                    }
                    StatusItem::ColorPicker => {
                        crate::icons::draw_pipette_glyph(&mut mb, gcx, cy_f, glyph_sc * 0.95, fg_prim);
                        Some(ClickTarget::StartColorPicker)
                    }
                    StatusItem::Screenshot => {
                        crate::icons::draw_screenshot_glyph(&mut mb, gcx, cy_f, glyph_sc, fg_prim);
                        if is_primary {
                            state.panel.topbar_screenshot_rect = Some(rect);
                        }
                        Some(ClickTarget::StartScreenshot)
                    }
                    StatusItem::RunningApps => {
                        // Stacked "layers" glyph: the running-apps list.
                        let gx = gcx.round() as i32;
                        let gy = cy_f.round() as i32;
                        mb.fill_rounded_rect_aa(gx - 6, gy - 1, 12, 7, 2, fg_prim);
                        mb.fill_rounded_rect_aa(gx - 5, gy - 4, 10, 2, 1, fg_prim);
                        mb.fill_rounded_rect_aa(gx - 4, gy - 7, 8, 2, 1, fg_prim);
                        tray_anchor_x = x + w / 2;
                        Some(ClickTarget::ToggleTrayDrawer)
                    }
                };
                if item == StatusItem::Extras && tray_anchor_x == clock_x {
                    tray_anchor_x = x + w / 2;
                }
                if let Some(t) = target {
                    state.panel.hit_regions.push((rect, t));
                }
            }
        }

        let mb_buf = MemoryRenderBuffer::from_slice(
            &mb.pixels,
            Fourcc::Abgr8888,
            (mb_w, mb_h),
            1,
            Transform::Normal,
            None,
        );
        if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((0.0, 0.0)),
            &mb_buf,
            None,
            None,
            Some((mb_w, mb_h).into()),
            Kind::Unspecified,
        ) {
            elements.push(OkayRenderElements::Memory(elem));
            if state.panel.appearance_mode == AppearanceMode::GlassBlur {
                if let Some(blur_el) = crate::render::panel_backdrop_element(
                    state,
                    renderer,
                    output,
                    scale,
                    "top_bar",
                    Rectangle::new((0, 0).into(), (mb_w, mb_h).into()),
                    0.0,
                    1.0,
                ) {
                    elements.push(blur_el);
                }
            }
        }

        // Background Apps / Tray Drawer Popover (from Top Bar Chevron Arrow)
        if is_primary {
            let tray_frame = if state.panel.tray_open {
                let mut bg_rows: Vec<(String, String, Option<ObjectId>)> = Vec::new();
                for win in state.space.elements() {
                    if let Some(id) = win.surface_id() {
                        let title = window_title_str(win);
                        let status = if state.workspaces.is_minimized(win) {
                            "Minimized".to_string()
                        } else if state.workspaces.is_on_active_workspace(win) {
                            "Active".to_string()
                        } else {
                            format!("Desktop {}", state.workspaces.window_workspace(&id))
                        };
                        bg_rows.push((title, status, Some(id)));
                    }
                }
                for cmd in &state.panel.autostart_cmds {
                    let short_cmd = cmd.split_whitespace().next().unwrap_or(cmd).to_string();
                    bg_rows.push((short_cmd, "Autostart".to_string(), None));
                }

                let tw = 288;
                let visible_rows = bg_rows.len().clamp(1, 7);
                let th = 50 + visible_rows as i32 * 36;
                let tx = (tray_anchor_x - tw / 2).clamp(8, (output_geo.size.w - tw - 8).max(8));
                let ty = topbar_h + 6;
                let mut tcan = Canvas::new(tw, th);
                tcan.fill_frosted_backdrop_panel(0, 0, tw, th, 16);
                tcan.draw_text_px(14, 12, "Running Apps", 13.5, fg_prim);

                if bg_rows.is_empty() {
                    tcan.draw_text_px(14, 46, "No apps are running.", 12.0, fg_sec);
                } else {
                    for (ri, (name, status, id_opt)) in bg_rows.into_iter().take(7).enumerate() {
                        let ry = 42 + ri as i32 * 36;
                        let row_rect = Rectangle::new(
                            (output_geo.loc.x + tx + 10, output_geo.loc.y + ty + ry).into(),
                            (tw - 50, 30).into(),
                        );
                        let hov = rect_contains(row_rect, pointer_x, pointer_y);
                        tcan.fill_rounded_rect_aa(
                            10,
                            ry,
                            tw - 20,
                            30,
                            8,
                            if hov { pill_hov } else { pill_bg },
                        );
                        let short_name: String = name.chars().take(20).collect();
                        tcan.draw_text_px(18, ry + 8, &short_name, 12.0, fg_prim);
                        let sw = tcan.measure_text_px(&status, 10.5);
                        tcan.draw_text_px(
                            tw - 46 - sw,
                            ry + 9,
                            &status,
                            10.5,
                            [accent[0], accent[1], accent[2], 235],
                        );

                        if let Some(id) = id_opt {
                            state.panel.hit_regions.push((row_rect, ClickTarget::FocusWindow(id.clone())));
                            let close_rect = Rectangle::new(
                                (output_geo.loc.x + tx + tw - 38, output_geo.loc.y + ty + ry + 3).into(),
                                (24, 24).into(),
                            );
                            let chov = rect_contains(close_rect, pointer_x, pointer_y);
                            tcan.fill_rounded_rect_aa(
                                tw - 38,
                                ry + 3,
                                24,
                                24,
                                6,
                                if chov { crate::ui::danger(pal) } else { crate::ui::control_fill(pal) },
                            );
                            tcan.draw_text_px(tw - 30, ry + 7, "x", 11.5, if chov { crate::ui::on_color(crate::ui::danger(pal)) } else { fg_prim });
                            state.panel.hit_regions.push((close_rect, ClickTarget::CloseWindowId(id)));
                        }
                    }
                }
                Some(crate::popover::PopoverFrame::new(
                    std::mem::take(&mut tcan.pixels),
                    tw,
                    th,
                    (tx, ty),
                    tray_anchor_x,
                    topbar_h - 3,
                    16.0,
                ))
            } else {
                None
            };
            let anim_t = state.animations.tray_open_anim;
            let pe = crate::popover::topbar_popover_elements(state, renderer, output, scale, "tray_drawer", tray_frame, anim_t);
            for (i, e) in pe.into_iter().enumerate() {
                elements.insert(i, e);
            }
        }

        // ====================================================================
        // B. Bottom Floating Dock (Auto-hides when any window is maximized)
        // ====================================================================
        let mut pins: Vec<DockPin> = Vec::new();
        for (item, kind) in [
            (LauncherItem::FileManager, crate::icons::VectorIconKind::Files),
            (LauncherItem::Applications, crate::icons::VectorIconKind::GenericApp),
            (LauncherItem::Terminal, crate::icons::VectorIconKind::Terminal),
            (LauncherItem::Browser, crate::icons::VectorIconKind::Browser),
            (LauncherItem::OkaySettings, crate::icons::VectorIconKind::Settings),
            (LauncherItem::SystemMonitor, crate::icons::VectorIconKind::SystemMonitor),
        ] {
            if !state.panel.hidden_builtins.contains(&item) {
                pins.push(DockPin::Builtin(item, kind));
            }
        }
        for app in state.panel.custom_pinned.clone() {
            pins.push(DockPin::Custom(app));
        }

        // Group running windows under their pinned app icon (macOS style); everything else goes to
        // the window section on the right side of the Dock.
        let app_ids: HashMap<ObjectId, String> = state
            .space
            .elements()
            .filter_map(|w| {
                let id = w.surface_id()?;
                Some((id, window_app_id(w)))
            })
            .collect();
        let mut pin_windows: Vec<Vec<usize>> = vec![Vec::new(); pins.len()];
        let mut loose_windows: Vec<usize> = Vec::new();
        for (wi, (id_opt, _, _, _)) in ws_windows.iter().enumerate() {
            let pin_idx = id_opt
                .as_ref()
                .and_then(|id| app_ids.get(id))
                .and_then(|app| pins.iter().position(|p| dock_pin_matches(p, app, &state.panel)));
            match pin_idx {
                Some(pi) => pin_windows[pi].push(wi),
                None => loose_windows.push(wi),
            }
        }

        let base_icon = state.panel.dock_icon_sz();
        let dock_pad_y = state.panel.dock_pad();
        let dock_h = state.panel.dock_h();
        let dock_radius = crate::ui::radius::PANEL.min(dock_h / 2);
        let icon_gap = (base_icon / 5).clamp(6, 14);
        let divider_w = if loose_windows.is_empty() { 0 } else { 18 };
        let dock_pad_x = 16;
        let total_icons = pins.len() + loose_windows.len();

        let min_dock_w = 120.min((output_geo.size.w - 32).max(120));
        let max_dock_w = (output_geo.size.w - 32).max(min_dock_w);
        let base_pill_w = (dock_pad_x * 2
            + total_icons as i32 * base_icon
            + (total_icons as i32 - 1).max(0) * icon_gap
            + divider_w)
            .clamp(min_dock_w, max_dock_w);
        let dock_headroom = (base_icon / 2).clamp(20, 34);
        let base_canvas_x_local = (output_geo.size.w - (base_pill_w + 40)) / 2;
        let dock_pill_y_local = output_geo.size.h - dock_h - DOCK_MARGIN;
        let dock_canvas_y_local = dock_pill_y_local - dock_headroom;

        // Resting (un-magnified) icon slots are the Magic Lamp targets. They are recorded every frame,
        // even while the Dock is auto-hidden, so minimizing never falls back to the screen center.
        if is_primary {
            state.animations.taskbar_button_rects.clear();
            let rest_x0 = output_geo.loc.x + base_canvas_x_local + 20 + dock_pad_x;
            let rest_y = output_geo.loc.y + dock_pill_y_local + dock_pad_y;
            let slot = |idx: usize, extra: i32| -> Rectangle<i32, Logical> {
                Rectangle::new(
                    (rest_x0 + idx as i32 * (base_icon + icon_gap) + extra, rest_y).into(),
                    (base_icon, base_icon).into(),
                )
            };
            for (pi, wins) in pin_windows.iter().enumerate() {
                for &wi in wins {
                    if let Some(id) = &ws_windows[wi].0 {
                        state.animations.taskbar_button_rects.insert(id.clone(), slot(pi, 0));
                    }
                }
            }
            for (li, &wi) in loose_windows.iter().enumerate() {
                if let Some(id) = &ws_windows[wi].0 {
                    state
                        .animations
                        .taskbar_button_rects
                        .insert(id.clone(), slot(pins.len() + li, divider_w));
                }
            }
        }

        let dock_zone_y = output_geo.loc.y + dock_pill_y_local - 24;
        let pointer_near_dock = pointer_y >= dock_zone_y
            && pointer_x >= output_geo.loc.x + base_canvas_x_local - 32
            && pointer_x <= output_geo.loc.x + base_canvas_x_local + base_pill_w + 72;

        let has_maximized = state
            .space
            .elements()
            .any(|w| state.workspaces.is_visible(w) && state.workspaces.is_maximized(w));
        let should_autohide = has_maximized || state.panel.dock_autohide;
        if should_autohide {
            if pointer_y >= output_geo.loc.y + output_geo.size.h - 4 {
                state.panel.dock_auto_revealed = true;
            } else if !pointer_near_dock
                && !state.panel.launcher_open
                && state.panel.pin_context_menu.is_none()
            {
                state.panel.dock_auto_revealed = false;
            }
        } else {
            state.panel.dock_auto_revealed = false;
        }
        let dock_visible = !should_autohide || state.panel.dock_auto_revealed;

        if dock_visible {

        let compute_zoom = |rest_idx: usize, extra_x: i32| -> i32 {
            if !pointer_near_dock {
                return base_icon;
            }
            let rest_x = 20 + dock_pad_x + rest_idx as i32 * (base_icon + icon_gap) + extra_x;
            let center_global_x = output_geo.loc.x + base_canvas_x_local + rest_x + base_icon / 2;
            let dist = ((pointer_x - center_global_x) as f32).abs();
            let zoom = if dist < 96.0 {
                let norm = 1.0 - dist / 96.0;
                1.0 + 0.38 * norm * norm * (3.0 - 2.0 * norm)
            } else {
                1.0
            };
            (base_icon as f32 * zoom).round() as i32
        };

        let pin_sizes: Vec<i32> = (0..pins.len()).map(|i| compute_zoom(i, 0)).collect();
        let win_sizes: Vec<i32> = (0..loose_windows.len())
            .map(|i| compute_zoom(pins.len() + i, divider_w))
            .collect();

        let sum_sizes: i32 = pin_sizes.iter().sum::<i32>() + win_sizes.iter().sum::<i32>();
        let dock_pill_w = (dock_pad_x * 2
            + sum_sizes
            + (total_icons as i32 - 1).max(0) * icon_gap
            + divider_w)
            .clamp(min_dock_w, max_dock_w);

        // Extra canvas headroom above the pill so parabolic hover magnification & bounce never clip
        let dock_canvas_w = dock_pill_w + 40;
        let dock_canvas_h = dock_h + dock_headroom;
        let dock_pill_x_in_canvas = 20;
        let dock_pill_y_in_canvas = dock_headroom;
        let dock_canvas_x_local = (output_geo.size.w - dock_canvas_w) / 2;
        let dock_pill_global = Rectangle::new(
            (
                output_geo.loc.x + dock_canvas_x_local + dock_pill_x_in_canvas,
                output_geo.loc.y + dock_pill_y_local,
            )
                .into(),
            (dock_pill_w, dock_h).into(),
        );

        if is_primary {
            state.panel.dock_area_rect = Some(dock_pill_global);
            state.animations.dock_center_rect = Some(Rectangle::new(
                (
                    output_geo.loc.x + dock_canvas_x_local + dock_canvas_w / 2 - base_icon / 2,
                    output_geo.loc.y + dock_pill_y_local + dock_pad_y,
                )
                    .into(),
                (base_icon, base_icon).into(),
            ));
        }
        // Right-clicking empty Dock glass offers to bring back the Applications icon if it was removed.
        if state.panel.hidden_builtins.contains(&LauncherItem::Applications) {
            state.panel.right_hit_regions.push((
                dock_pill_global,
                PinContextAction::PinBuiltin(LauncherItem::Applications),
            ));
        }

        // One continuous glass slab: no per-icon tiles, outlines or focus bars.
        let mut dock = Canvas::new(dock_canvas_w, dock_canvas_h);
        dock.fill_frosted_backdrop_panel(
            dock_pill_x_in_canvas,
            dock_pill_y_in_canvas,
            dock_pill_w,
            dock_h,
            dock_radius,
        );

        let mut dx = dock_pill_x_in_canvas + dock_pad_x;
        let mut dock_tooltip: Option<(i32, i32, String)> = None;
        let dot_y = (dock_pill_y_in_canvas + dock_h - 5) as f32;
        let dot_col = crate::ui::with_alpha(pal.fg_primary(), 225);

        for (pi, pin) in pins.iter().enumerate() {
            let sz = pin_sizes[pi];
            let bounce_key = match pin {
                DockPin::Builtin(item, _) => format!("pin_{}", item.badge()),
                DockPin::Custom(app) => format!("pin_c_{}", app.exec),
            };
            let bounce_y = state.animations.dock_bounce_offset(&bounce_key);
            let draw_x = dx;
            let draw_y = dock_pill_y_in_canvas + dock_pad_y - (sz - base_icon) - bounce_y;

            match pin {
                DockPin::Builtin(LauncherItem::Applications, _) => {
                    crate::icons::draw_applications_icon(&mut dock, draw_x, draw_y, sz);
                }
                DockPin::Builtin(item, kind) => {
                    let sys_icon_hint = match item {
                        LauncherItem::FileManager => Some(state.panel.default_file_manager.as_str()),
                        LauncherItem::Terminal => Some(state.panel.default_terminal.as_str()),
                        LauncherItem::Browser => Some(state.panel.default_browser.as_str()),
                        _ => None,
                    };
                    crate::icons::draw_app_icon(&mut dock, draw_x, draw_y, sz, sys_icon_hint, *kind);
                }
                DockPin::Custom(app) => {
                    let kind = crate::icons::VectorIconKind::from_hint(&app.name, &app.exec, false);
                    crate::icons::draw_app_icon(&mut dock, draw_x, draw_y, sz, app.icon_name.as_deref(), kind);
                }
            }

            // Running indicator dot (grouped windows, open Settings, open Launcher)
            let wins = &pin_windows[pi];
            let running = !wins.is_empty()
                || matches!(pin, DockPin::Builtin(LauncherItem::OkaySettings, _)) && state.settings.open
                || matches!(pin, DockPin::Builtin(LauncherItem::Applications, _)) && state.panel.launcher_open;
            if running {
                dock.fill_circle_aa((dx + sz / 2) as f32, dot_y, 2.4, dot_col);
            }

            let hit_global = Rectangle::new(
                (
                    output_geo.loc.x + dock_canvas_x_local + draw_x,
                    output_geo.loc.y + dock_canvas_y_local + draw_y,
                )
                    .into(),
                (sz, sz + 10).into(),
            );
            if rect_contains(hit_global, pointer_x, pointer_y) {
                let label = match pin {
                    DockPin::Builtin(item, _) => item.label().to_string(),
                    DockPin::Custom(app) => app.name.clone(),
                };
                dock_tooltip = Some((
                    dock_canvas_x_local + draw_x + sz / 2,
                    dock_canvas_y_local + draw_y - 32,
                    label,
                ));
            }

            // Clicking a pinned app with open windows brings its window back (restores if minimized)
            let grouped_target = wins
                .iter()
                .find(|&&wi| ws_windows[wi].2)
                .or_else(|| wins.iter().find(|&&wi| !ws_windows[wi].3))
                .or_else(|| wins.first())
                .and_then(|&wi| ws_windows[wi].0.clone());
            let (click, right) = match pin {
                DockPin::Builtin(item, _) => (
                    grouped_target
                        .map(ClickTarget::FocusWindow)
                        .unwrap_or(ClickTarget::PinnedApp(*item)),
                    PinContextAction::UnpinBuiltin(*item),
                ),
                DockPin::Custom(app) => (
                    grouped_target
                        .map(ClickTarget::FocusWindow)
                        .unwrap_or_else(|| ClickTarget::LaunchDesktopApp(app.exec.clone())),
                    PinContextAction::UnpinCustom(app.exec.clone()),
                ),
            };
            state.panel.hit_regions.push((hit_global, click));
            state.panel.right_hit_regions.push((hit_global, right));

            dx += sz + icon_gap;
        }

        // Hairline divider + window section (unpinned apps and their minimized windows)
        if !loose_windows.is_empty() {
            dock.fill_rect_blend(
                dx + 2,
                dock_pill_y_in_canvas + 12,
                1,
                dock_h - 24,
                pal.divider(),
            );
            dx += divider_w;

            for (li, &wi) in loose_windows.iter().enumerate() {
                let (win_id, title, is_focused, is_min) = &ws_windows[wi];
                let sz = win_sizes[li];
                let draw_x = dx;
                let draw_y = dock_pill_y_in_canvas + dock_pad_y - (sz - base_icon);

                if dx + sz > dock_pill_x_in_canvas + dock_pill_w - 8 {
                    continue;
                }

                let win_global = Rectangle::new(
                    (
                        output_geo.loc.x + dock_canvas_x_local + draw_x,
                        output_geo.loc.y + dock_canvas_y_local + draw_y,
                    )
                        .into(),
                    (sz, sz + 10).into(),
                );
                if rect_contains(win_global, pointer_x, pointer_y) {
                    let tip = if *is_min {
                        format!("{} (Minimized)", title)
                    } else {
                        title.clone()
                    };
                    dock_tooltip = Some((
                        dock_canvas_x_local + draw_x + sz / 2,
                        dock_canvas_y_local + draw_y - 32,
                        tip,
                    ));
                }

                let app_hint = win_id
                    .as_ref()
                    .and_then(|id| app_ids.get(id))
                    .cloned()
                    .unwrap_or_default();
                let kind = crate::icons::VectorIconKind::from_hint(title, &app_hint, false);
                let icon_hint = if app_hint.is_empty() { title.as_str() } else { app_hint.as_str() };
                crate::icons::draw_app_icon(&mut dock, draw_x, draw_y, sz, Some(icon_hint), kind);

                let this_dot = if *is_min {
                    [dot_col[0], dot_col[1], dot_col[2], 120]
                } else {
                    dot_col
                };
                dock.fill_circle_aa(
                    (dx + sz / 2) as f32,
                    dot_y,
                    if *is_focused { 2.6 } else { 2.2 },
                    this_dot,
                );

                if let Some(id) = win_id {
                    state
                        .panel
                        .hit_regions
                        .push((win_global, ClickTarget::FocusWindow(id.clone())));
                }
                dx += sz + icon_gap;
            }
        }

        let dock_buf = MemoryRenderBuffer::from_slice(
            &dock.pixels,
            Fourcc::Abgr8888,
            (dock_canvas_w, dock_canvas_h),
            1,
            Transform::Normal,
            None,
        );
        let dock_phys: Point<f64, Physical> =
            Point::<i32, Logical>::from((dock_canvas_x_local, dock_canvas_y_local))
                .to_f64()
                .to_physical(scale);
        if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            dock_phys,
            &dock_buf,
            None,
            None,
            Some((dock_canvas_w, dock_canvas_h).into()),
            Kind::Unspecified,
        ) {
            elements.push(OkayRenderElements::Memory(elem));
            let dock_pill_x_local = dock_canvas_x_local + dock_pill_x_in_canvas;
            if let Some(bd_el) = crate::render::panel_backdrop_element(
                state,
                renderer,
                output,
                scale,
                "dock",
                Rectangle::new(
                    (dock_pill_x_local, dock_pill_y_local).into(),
                    (dock_pill_w, dock_h).into(),
                ),
                dock_radius as f32,
                1.0,
            ) {
                elements.push(bd_el);
            }
        }
        if let Some((tip_cx, tip_y, tip_label)) = dock_tooltip {
            let tmp = Canvas::new(1, 1);
            let short_tip = tmp.ellipsize(&tip_label, 11.5, 218);
            let tw = (tmp.measure_text_px(&short_tip, 11.5) + 22).clamp(56, 240);
            let th = 26;
            let tx = (tip_cx - tw / 2).clamp(8, (output_geo.size.w - tw - 8).max(8));
            let ty = tip_y.max(topbar_h + 8);
            let mut tip_canvas = Canvas::new(tw, th);
            tip_canvas.fill_glass_panel(0, 0, tw, th, 8);
            let lw = tip_canvas.measure_text_px(&short_tip, 11.5);
            tip_canvas.draw_text_px((tw - lw) / 2, 6, &short_tip, 11.5, fg_prim);
            let tip_buf = MemoryRenderBuffer::from_slice(
                &tip_canvas.pixels,
                Fourcc::Abgr8888,
                (tw, th),
                1,
                Transform::Normal,
                None,
            );
            let tip_phys: Point<f64, Physical> =
                Point::<i32, Logical>::from((tx, ty)).to_f64().to_physical(scale);
            if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                tip_phys,
                &tip_buf,
                None,
                None,
                Some((tw, th).into()),
                Kind::Unspecified,
            ) {
                elements.push(OkayRenderElements::Memory(elem));
            }
        }
        }

        // Top Bar Dropdown Menus (`File`, `View`, `Window`, `Help`)
        if is_primary {
            let menu_frame = if let Some((menu_kind, anchor_x)) = state.panel.top_bar_menu {
                let rows: Vec<(&str, &str, ClickTarget, bool)> = match menu_kind {
                    TopBarMenu::File => vec![
                        ("New Terminal Window", "Super+Return", ClickTarget::PinnedApp(LauncherItem::Terminal), false),
                        ("Open Files", "", ClickTarget::PinnedApp(LauncherItem::FileManager), true),
                        ("Take Screenshot", "Super+S", ClickTarget::PinnedApp(LauncherItem::Screenshot), false),
                        ("Screenshot Selection", "Super+Shift+S", ClickTarget::AreaScreenshot, true),
                        ("Reload Configuration", "", ClickTarget::PinnedApp(LauncherItem::ReloadConfig), false),
                        ("Lock Screen", "Super+L", ClickTarget::PowerLock, false),
                    ],
                    TopBarMenu::View => vec![
                        ("Show All Windows", "Super+O", ClickTarget::ToggleOverview, false),
                        ("Next Tiling Layout", "Super+T", ClickTarget::ToggleTiling, true),
                        ("Show Desktop Icons", "", ClickTarget::ToggleDesktopIcons, false),
                        ("Reload Wallpaper", "", ClickTarget::ReloadWallpaper, false),
                    ],
                    TopBarMenu::Window => vec![
                        ("Minimize", "Super+M", ClickTarget::WinMinimize, false),
                        ("Zoom", "", ClickTarget::WinMaximize, false),
                        ("Keep on Top", "Super+A", ClickTarget::WinPin, true),
                        ("Center", "Super+C", ClickTarget::WinCenter, false),
                        ("Move to Next Desktop", "", ClickTarget::WinNextWs, true),
                        ("Close Window", "Super+Q", ClickTarget::WinClose, false),
                    ],
                    TopBarMenu::Help => vec![
                        ("System Settings", "Super+I", ClickTarget::ToggleSettings, false),
                        ("Keyboard Shortcuts", "", ClickTarget::OpenSettingsTab(crate::settings::SettingsTab::Shortcuts), false),
                    ],
                };
                let mw = 286;
                let seps = rows.iter().filter(|(_, _, _, s)| *s).count() as i32;
                let mh = 20 + rows.len() as i32 * 35 + seps * 10;
                let mx = anchor_x.clamp(8, (output_geo.size.w - mw - 8).max(8));
                let my = topbar_h + 8;
                let mut mcan = Canvas::new(mw, mh);
                mcan.fill_frosted_backdrop_panel(0, 0, mw, mh, 16);

                let mut iy = 10;
                for (lbl, hint, act, sep_after) in rows {
                    let r_rect = Rectangle::new(
                        (output_geo.loc.x + mx + 10, output_geo.loc.y + my + iy).into(),
                        (mw - 20, 32).into(),
                    );
                    let hov = rect_contains(r_rect, pointer_x, pointer_y);
                    if hov {
                        mcan.fill_rounded_rect_aa(10, iy, mw - 20, 32, 9, [accent[0], accent[1], accent[2], 225]);
                    }
                    let fg = if hov { contrast_fg(accent) } else { fg_prim };
                    let hfg = if hov { fg } else { fg_sec };
                    mcan.draw_text_px(20, iy + 9, lbl, 12.5, fg);
                    if !hint.is_empty() {
                        let hw = mcan.measure_text_px(hint, 11.0);
                        mcan.draw_text_px(mw - 20 - hw, iy + 10, hint, 11.0, hfg);
                    }
                    state.panel.hit_regions.push((r_rect, act));
                    iy += 35;
                    if sep_after {
                        mcan.fill_rect_blend(16, iy + 4, mw - 32, 1, pal.divider());
                        iy += 10;
                    }
                }
                Some(crate::popover::PopoverFrame::new(
                    std::mem::take(&mut mcan.pixels),
                    mw,
                    mh,
                    (mx, my),
                    anchor_x + state.panel.top_menu_anchor_w / 2,
                    topbar_h - 3,
                    16.0,
                ))
            } else {
                None
            };
            let anim_t = state.animations.top_menu_open_anim;
            let pe = crate::popover::topbar_popover_elements(state, renderer, output, scale, "top_menu", menu_frame, anim_t);
            for (i, e) in pe.into_iter().enumerate() {
                elements.insert(i, e);
            }
        }
    } else {
        // ====================================================================
        // Classic Full-Width Taskbar (when Dock Mode is toggled OFF in Settings)
        // ====================================================================
        let bar_y_local = if state.panel.panel_top {
            0
        } else {
            output_geo.size.h - 36
        };
        let bar_w = output_geo.size.w;
        let bar_h = 36;
        let mut canvas = Canvas::new(bar_w, bar_h);
        let tb_pal = active_m3_palette();
        let surf = tb_pal.surface;
        canvas.fill_rect(0, 0, bar_w, bar_h, [surf[0], surf[1], surf[2], 222]);
        let line_y = if state.panel.panel_top { bar_h - 1 } else { 0 };
        canvas.fill_rect_blend(0, line_y, bar_w, 1, tb_pal.border_edge());
        let (tb_fg, tb_fill, tb_hover) = (tb_pal.fg_primary(), crate::ui::control_fill(tb_pal), crate::ui::control_hover(tb_pal));

        let mut cursor_x = 10;
        let start_w = 66;
        let start_global = Rectangle::new(
            (output_geo.loc.x + cursor_x, output_geo.loc.y + bar_y_local + 4).into(),
            (start_w, bar_h - 8).into(),
        );
        let start_bg = if state.panel.launcher_open {
            [accent[0], accent[1], accent[2], 255]
        } else if rect_contains(start_global, pointer_x, pointer_y) {
            tb_hover
        } else {
            tb_fill
        };
        canvas.fill_rounded_rect_aa(cursor_x, 4, start_w, bar_h - 8, crate::ui::radius::CONTROL, start_bg);
        crate::icons::draw_okay_logo(
            &mut canvas,
            (cursor_x + start_w / 2) as f32,
            bar_h as f32 * 0.5,
            (bar_h as f32 * 0.3).clamp(7.0, 11.0),
            if state.panel.launcher_open { let c = contrast_fg(accent); [c[0], c[1], c[2]] } else { accent },
        );
        state
            .panel
            .hit_regions
            .push((start_global, ClickTarget::ToggleLauncher));
        state.panel.right_hit_regions.push((start_global, applications_pin_action(&state.panel)));
        cursor_x += start_w + 10;

        if state.panel.show_workspaces {
            let ws_x0 = cursor_x;
            for ws in 1..=9 {
                let ws_w = 22;
                let is_active = state.workspaces.active == ws;
                let ws_global = Rectangle::new(
                    (output_geo.loc.x + cursor_x, output_geo.loc.y + bar_y_local + 5).into(),
                    (ws_w, bar_h - 10).into(),
                );
                let bg = if is_active {
                    [accent[0], accent[1], accent[2], 255]
                } else if occupied_workspaces[ws - 1] {
                    tb_hover
                } else {
                    tb_fill
                };
                let fg = if is_active { contrast_fg(accent) } else { tb_fg };
                canvas.fill_rounded_rect_aa(cursor_x, 5, ws_w, bar_h - 10, crate::ui::radius::CONTROL - 2, bg);
                canvas.draw_text_px(cursor_x + 7, 9, &ws.to_string(), 12.5, fg);
                state
                    .panel
                    .hit_regions
                    .push((ws_global, ClickTarget::Workspace(ws)));
                cursor_x += ws_w + 4;
            }
            if is_primary {
                state.panel.topbar_workspaces_rect = Some(Rectangle::new(
                    (output_geo.loc.x + ws_x0, output_geo.loc.y + bar_y_local).into(),
                    (cursor_x - ws_x0, bar_h).into(),
                ));
            }
            cursor_x += 8;
        }

        let clock_str = current_macos_clock();
        let clock_w = (canvas.measure_text_px(&clock_str, 12.5) + 16).max(118);
        let clock_x = (bar_w - clock_w - 10).max(cursor_x);
        let clock_global = Rectangle::new(
            (output_geo.loc.x + clock_x, output_geo.loc.y + bar_y_local + 4).into(),
            (clock_w, bar_h - 8).into(),
        );
        canvas.fill_rounded_rect_aa(clock_x, 4, clock_w, bar_h - 8, crate::ui::radius::CONTROL, tb_fill);
        canvas.draw_text_px(clock_x + 8, 9, &clock_str, 12.5, tb_fg);
        state
            .panel
            .hit_regions
            .push((clock_global, ClickTarget::ToggleCalendar));

        let avail_w = (clock_x - cursor_x - 10).max(0);
        if !ws_windows.is_empty() && avail_w > 56 {
            let btn_w = ((avail_w / ws_windows.len() as i32) - 6).clamp(52, 165);
            for (idx, (win_id, title, is_focused, _is_min)) in ws_windows.iter().enumerate() {
                let bx = cursor_x + idx as i32 * (btn_w + 6);
                if bx + btn_w > clock_x - 6 {
                    break;
                }
                let win_global = Rectangle::new(
                    (output_geo.loc.x + bx, output_geo.loc.y + bar_y_local + 4).into(),
                    (btn_w, bar_h - 8).into(),
                );
                if let Some(id) = win_id {
                    state
                        .animations
                        .taskbar_button_rects
                        .insert(id.clone(), win_global);
                }
                let bg = if *is_focused { tb_hover } else { tb_fill };
                canvas.fill_rounded_rect_aa(bx, 4, btn_w, bar_h - 8, crate::ui::radius::CONTROL, bg);
                let max_chars = ((btn_w - 16) / 8).max(2) as usize;
                let short: String = title.chars().take(max_chars).collect();
                canvas.draw_text_px(bx + 8, 9, &short, 12.5, tb_fg);
                if let Some(id) = win_id {
                    state
                        .panel
                        .hit_regions
                        .push((win_global, ClickTarget::FocusWindow(id.clone())));
                }
            }
        }

        let bar_buf = MemoryRenderBuffer::from_slice(
            &canvas.pixels,
            Fourcc::Abgr8888,
            (bar_w, bar_h),
            1,
            Transform::Normal,
            None,
        );
        let bar_phys: Point<f64, Physical> =
            Point::<i32, Logical>::from((0, bar_y_local))
                .to_f64()
                .to_physical(scale);
        if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            bar_phys,
            &bar_buf,
            None,
            None,
            Some((bar_w, bar_h).into()),
            Kind::Unspecified,
        ) {
            elements.push(OkayRenderElements::Memory(elem));
            if state.panel.appearance_mode == AppearanceMode::GlassBlur {
                if let Some(blur_el) = crate::render::panel_backdrop_element(
                    state,
                    renderer,
                    output,
                    scale,
                    "top_bar",
                    Rectangle::new((0, bar_y_local).into(), (bar_w, bar_h).into()),
                    0.0,
                    1.0,
                ) {
                    elements.push(blur_el);
                }
            }
        }
    }

    // 6. Render Expanded COSMIC / macOS Launchpad-style App Grid Menu
    let menu_anim = state.animations.launcher_open_anim;
    if (state.panel.launcher_open || menu_anim > 0.02) && is_primary {
        let query_lower = state.panel.search_query.to_lowercase();

        enum GridEntry {
            Builtin(LauncherItem),
            Desktop(DesktopAppEntry),
        }

        let mut grid_items: Vec<GridEntry> = Vec::new();
        for item in LauncherItem::BUILTIN {
            if query_lower.is_empty() || item.label().to_lowercase().contains(&query_lower) {
                grid_items.push(GridEntry::Builtin(item));
            }
        }
        for app in &state.panel.desktop_apps {
            if query_lower.is_empty() || app.name.to_lowercase().contains(&query_lower) {
                grid_items.push(GridEntry::Desktop(app.clone()));
            }
            if grid_items.len() >= 15 {
                break;
            }
        }
        grid_items.truncate(15);

        let cols = 5i32;
        let cell_w = 126i32;
        let cell_h = 94i32;
        let cell_gap = 10i32;
        let rows = ((grid_items.len() as i32 + cols - 1) / cols).max(1);
        let grid_h = rows * cell_h + (rows - 1).max(0) * cell_gap;

        let menu_w = MENU_WIDTH.min((output_geo.size.w - 32).max(360));
        let menu_h = MENU_HEADER_HEIGHT + MENU_PADDING + grid_h + MENU_PADDING + MENU_FOOTER_HEIGHT;
        let menu_x = ((output_geo.size.w - menu_w) / 2).max(12);
        let slide_px = ((1.0 - menu_anim) * 18.0).round() as i32;
        let base_y = ((output_geo.size.h - menu_h) / 2).max(topbar_h + 14);
        let menu_y = base_y - slide_px;

        let mut menu_canvas = Canvas::new(menu_w, menu_h);
        menu_canvas.fill_frosted_backdrop_panel(0, 0, menu_w, menu_h, crate::ui::radius::PANEL);

        // Header + Centered Search Bar
        menu_canvas.draw_text_px(20, 14, "Applications", 16.0, fg_prim);
        let hint_badge = "Right-click an app to keep it in the Dock";
        let hbw = menu_canvas.measure_text_px(hint_badge, 11.0);
        menu_canvas.fill_rounded_rect_aa(
            menu_w - hbw - 34,
            13,
            hbw + 16,
            22,
            7,
            pill_bg,
        );
        menu_canvas.draw_text_px(
            menu_w - hbw - 26,
            17,
            hint_badge,
            11.0,
            fg_sec,
        );

        let search_w = menu_w - 40;
        menu_canvas.fill_rounded_rect_aa(20, 44, search_w, 34, 10, pill_bg);
        if !state.panel.search_query.is_empty() {
            menu_canvas.stroke_rounded_rect_aa(
                20,
                44,
                search_w,
                34,
                10,
                [accent[0], accent[1], accent[2], 160],
            );
        }
        let search_txt = if state.panel.search_query.is_empty() {
            "Search".to_string()
        } else {
            format!("{}|", state.panel.search_query)
        };
        let search_fg = if state.panel.search_query.is_empty() {
            fg_sec
        } else {
            fg_prim
        };
        menu_canvas.draw_text_px(34, 53, &search_txt, 13.0, search_fg);

        // 5-Column App Grid
        let grid_total_w = cols * cell_w + (cols - 1) * cell_gap;
        let grid_x0 = ((menu_w - grid_total_w) / 2).max(MENU_PADDING);
        let grid_y0 = MENU_HEADER_HEIGHT + MENU_PADDING;

        for (idx, entry) in grid_items.into_iter().enumerate() {
            let c = idx as i32 % cols;
            let r = idx as i32 / cols;
            let cx = grid_x0 + c * (cell_w + cell_gap);
            let cy = grid_y0 + r * (cell_h + cell_gap);

            let cell_global = Rectangle::new(
                (output_geo.loc.x + menu_x + cx, output_geo.loc.y + menu_y + cy).into(),
                (cell_w, cell_h).into(),
            );
            let hovered = rect_contains(cell_global, pointer_x, pointer_y);
            let cell_bg = if hovered {
                [accent[0], accent[1], accent[2], 56]
            } else {
                crate::ui::card_fill(pal)
            };
            menu_canvas.fill_rounded_rect_aa(cx, cy, cell_w, cell_h, crate::ui::radius::CARD, cell_bg);
            if hovered {
                menu_canvas.stroke_rounded_rect_aa(
                    cx,
                    cy,
                    cell_w,
                    cell_h,
                    12,
                    [accent[0], accent[1], accent[2], 150],
                );
            }

            let icon_sz = 44;
            let ix = cx + (cell_w - icon_sz) / 2;
            let iy = cy + 12;

            match entry {
                GridEntry::Builtin(item) => {
                    let kind = match item {
                        LauncherItem::Terminal => crate::icons::VectorIconKind::Terminal,
                        LauncherItem::FileManager => crate::icons::VectorIconKind::Files,
                        LauncherItem::Browser => crate::icons::VectorIconKind::Browser,
                        LauncherItem::SystemMonitor => crate::icons::VectorIconKind::SystemMonitor,
                        LauncherItem::Screenshot => crate::icons::VectorIconKind::Screenshot,
                        LauncherItem::OkaySettings | LauncherItem::ReloadConfig => {
                            crate::icons::VectorIconKind::Settings
                        }
                        LauncherItem::Applications => crate::icons::VectorIconKind::GenericApp,
                    };
                    let sys_hint = match item {
                        LauncherItem::FileManager => Some(state.panel.default_file_manager.as_str()),
                        LauncherItem::Terminal => Some(state.panel.default_terminal.as_str()),
                        LauncherItem::Browser => Some(state.panel.default_browser.as_str()),
                        _ => None,
                    };
                    crate::icons::draw_app_icon(&mut menu_canvas, ix, iy, icon_sz, sys_hint, kind);
                    let lbl: String = item.label().chars().take(15).collect();
                    let lw = menu_canvas.measure_text_px(&lbl, 12.0);
                    menu_canvas.draw_text_px(
                        cx + (cell_w - lw) / 2,
                        cy + 64,
                        &lbl,
                        12.0,
                        fg_prim,
                    );
                    state
                        .panel
                        .hit_regions
                        .push((cell_global, ClickTarget::LaunchItem(item)));
                    let pin_act = if state.panel.hidden_builtins.contains(&item) {
                        PinContextAction::PinBuiltin(item)
                    } else {
                        PinContextAction::UnpinBuiltin(item)
                    };
                    state.panel.right_hit_regions.push((cell_global, pin_act));
                }
                GridEntry::Desktop(app) => {
                    let kind = crate::icons::VectorIconKind::from_hint(&app.name, &app.exec, false);
                    crate::icons::draw_app_icon(
                        &mut menu_canvas,
                        ix,
                        iy,
                        icon_sz,
                        app.icon_name.as_deref(),
                        kind,
                    );
                    let lbl: String = app.name.chars().take(15).collect();
                    let lw = menu_canvas.measure_text_px(&lbl, 12.0);
                    menu_canvas.draw_text_px(
                        cx + (cell_w - lw) / 2,
                        cy + 64,
                        &lbl,
                        12.0,
                        fg_prim,
                    );
                    state
                        .panel
                        .hit_regions
                        .push((cell_global, ClickTarget::LaunchDesktopApp(app.exec.clone())));
                    let is_pinned = state.panel.custom_pinned.iter().any(|p| p.exec == app.exec);
                    let pin_act = if is_pinned {
                        PinContextAction::UnpinCustom(app.exec.clone())
                    } else {
                        PinContextAction::PinApp(app)
                    };
                    state.panel.right_hit_regions.push((cell_global, pin_act));
                }
            }
        }

        // Bottom Power & Session Bar (`Lock`, `Sleep`, `Restart`, `Shut Down`, `Log Out`)
        let fy = menu_h - MENU_FOOTER_HEIGHT + 10;
        menu_canvas.fill_rect_blend(20, fy - 10, menu_w - 40, 1, pal.divider());
        let power_btns: [(&str, ClickTarget, [u8; 4]); 5] = [
            ("Lock", ClickTarget::PowerLock, pill_bg),
            ("Sleep", ClickTarget::PowerSuspend, pill_bg),
            ("Restart", ClickTarget::PowerReboot, pill_bg),
            ("Shut Down", ClickTarget::PowerShutdown, crate::ui::with_alpha(crate::ui::danger(pal), 190)),
            ("Log Out", ClickTarget::PowerExit, pill_bg),
        ];
        let btn_w = 114i32;
        let btn_gap = 12i32;
        let total_btns_w = 5 * btn_w + 4 * btn_gap;
        let btn_x0 = ((menu_w - total_btns_w) / 2).max(16);

        for (pi, (plabel, ptarget, pbg)) in power_btns.into_iter().enumerate() {
            let px = btn_x0 + pi as i32 * (btn_w + btn_gap);
            let p_global = Rectangle::new(
                (output_geo.loc.x + menu_x + px, output_geo.loc.y + menu_y + fy).into(),
                (btn_w, 34).into(),
            );
            let hovered = rect_contains(p_global, pointer_x, pointer_y);
            let bg = if hovered {
                if matches!(ptarget, ClickTarget::PowerShutdown) {
                    crate::ui::danger(pal)
                } else {
                    crate::ui::control_hover(pal)
                }
            } else {
                pbg
            };
            menu_canvas.fill_rounded_rect_aa(px, fy, btn_w, 34, crate::ui::radius::CONTROL, bg);
            let tw = menu_canvas.measure_text_px(plabel, 12.0);
            let p_fg = if matches!(ptarget, ClickTarget::PowerShutdown) {
                crate::ui::on_color(crate::ui::danger(pal))
            } else {
                fg_prim
            };
            menu_canvas.draw_text_px(
                px + (btn_w - tw) / 2,
                fy + 10,
                plabel,
                12.0,
                p_fg,
            );
            state.panel.hit_regions.push((p_global, ptarget));
        }

        let launcher_t = state.animations.launcher_open_anim;
        if state.animations.enabled && launcher_t < 0.995 {
            if let Some(elem) = crate::animation::render_launcher_genie_canvas(
                &menu_canvas.pixels,
                menu_w,
                menu_h,
                Point::from((menu_x, menu_y)),
                launcher_t,
                renderer,
                scale,
            ) {
                elements.insert(0, elem);
                let (bd_rect, bd_alpha) = crate::render::animated_launcher_backdrop_rect(
                    Rectangle::new((menu_x, menu_y).into(), (menu_w, menu_h).into()),
                    launcher_t,
                );
                if let Some(sh) = crate::render::panel_backdrop_element(
                    state,
                    renderer,
                    output,
                    scale,
                    "launcher",
                    bd_rect,
                    crate::ui::radius::PANEL as f32,
                    bd_alpha,
                ) {
                    elements.insert(1, sh);
                }
            }
        } else {
            let menu_buf = MemoryRenderBuffer::from_slice(
                &menu_canvas.pixels,
                Fourcc::Abgr8888,
                (menu_w, menu_h),
                1,
                Transform::Normal,
                None,
            );
            let menu_phys_loc: Point<f64, Physical> =
                Point::<i32, Logical>::from((menu_x, menu_y))
                    .to_f64()
                    .to_physical(scale);
            if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                menu_phys_loc,
                &menu_buf,
                None,
                None,
                Some((menu_w, menu_h).into()),
                Kind::Unspecified,
            ) {
                // Front-to-back rendering order: insert at index 0 so Launcher renders above Top Bar & Dock.
                elements.insert(0, OkayRenderElements::Memory(elem));
                if let Some(sh) = crate::render::panel_backdrop_element(
                    state,
                    renderer,
                    output,
                    scale,
                    "launcher",
                    Rectangle::new((menu_x, menu_y).into(), (menu_w, menu_h).into()),
                    crate::ui::radius::PANEL as f32,
                    1.0,
                ) {
                    elements.insert(1, sh);
                }
            }
        }
    }

    // 7. Render Pin / Unpin Context Menu for Dock & Launcher Apps (ALWAYS topmost above Launcher & Dock)
    if let Some((pos, ref pin_action)) = state.panel.pin_context_menu.clone() {
        if is_primary {
            let label = match pin_action {
                PinContextAction::PinBuiltin(LauncherItem::Applications) => "Pin to Dock".to_string(),
                PinContextAction::UnpinBuiltin(LauncherItem::Applications) => "Unpin from Dock".to_string(),
                PinContextAction::PinApp(_) => "Keep in Dock".to_string(),
                PinContextAction::PinBuiltin(item) => format!("Keep {} in Dock", item.label()),
                PinContextAction::UnpinBuiltin(_) | PinContextAction::UnpinCustom(_) => {
                    "Remove from Dock".to_string()
                }
            };
            let label = label.as_str();
            let cw = (Canvas::new(1, 1).measure_text_px(label, 12.5) + 40).max(168);
            let ch = 46;
            let cx = (pos.x - output_geo.loc.x).clamp(8, (output_geo.size.w - cw - 8).max(8));
            let cy = (pos.y - output_geo.loc.y - ch - 6)
                .clamp(topbar_h + 6, (output_geo.size.h - ch - 8).max(8));

            let mut ctx = Canvas::new(cw, ch);
            ctx.fill_frosted_backdrop_panel(0, 0, cw, ch, 16);
            let btn_rect = Rectangle::new(
                (output_geo.loc.x + cx + 6, output_geo.loc.y + cy + 6).into(),
                (cw - 12, ch - 12).into(),
            );
            let pal_ctx = active_m3_palette();
            let hovered = rect_contains(btn_rect, pointer_x, pointer_y);
            let bg = if hovered {
                [accent[0], accent[1], accent[2], 225]
            } else {
                pal_ctx.pill_bg()
            };
            let fg = if hovered {
                contrast_fg(accent)
            } else {
                pal_ctx.fg_primary()
            };
            ctx.fill_rounded_rect_aa(6, 6, cw - 12, ch - 12, 7, bg);
            let lw = ctx.measure_text_px(label, 12.5);
            ctx.draw_text_px((cw - lw) / 2, 15, label, 12.5, fg);
            state
                .panel
                .hit_regions
                .push((btn_rect, ClickTarget::ApplyPinAction(pin_action.clone())));

            let ctx_buf = MemoryRenderBuffer::from_slice(
                &ctx.pixels,
                Fourcc::Abgr8888,
                (cw, ch),
                1,
                Transform::Normal,
                None,
            );
            let ctx_phys: Point<f64, Physical> =
                Point::<i32, Logical>::from((cx, cy)).to_f64().to_physical(scale);
            if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                ctx_phys,
                &ctx_buf,
                None,
                None,
                Some((cw, ch).into()),
                Kind::Unspecified,
            ) {
                elements.insert(0, OkayRenderElements::Memory(elem));
                if let Some(sh) = crate::render::panel_backdrop_element(
                    state,
                    renderer,
                    output,
                    scale,
                    "pin_ctx",
                    Rectangle::new((cx, cy).into(), (cw, ch).into()),
                    16.0,
                    1.0,
                ) {
                    elements.insert(1, sh);
                }
            }
        }
    }

    elements
}

/// Renders a 1:1 macOS-style server-side titlebar with SDF rounded top corners (`12px`),
/// top-left Traffic Light buttons (`#ff5f57`, `#febc2e`, `#28c840` with `x`, `-`, `+` on hover),
/// and centered Maple Mono window title.
pub fn render_titlebar_element(
    window: &Window,
    local_win_loc: Point<i32, Logical>,
    pointer_local: Point<f64, Logical>,
    is_focused: bool,
    is_pinned: bool,
    is_maximized: bool,
    accent: [u8; 3],
    stack_tabs: Option<(&[(smithay::reexports::wayland_server::backend::ObjectId, String)], usize)>,
    renderer: &mut GlesRenderer,
    scale: Scale<f64>,
) -> Option<OkayRenderElements> {
    let win_geo = window.geometry();
    let tb_w = win_geo.size.w.max(120);
    let tb_h = crate::state::TITLEBAR_HEIGHT;
    let tb_x = local_win_loc.x + win_geo.loc.x;
    let tb_y = local_win_loc.y + win_geo.loc.y - tb_h;

    let pal = active_m3_palette();
    let mut canvas = Canvas::new(tb_w, tb_h);
    // Titlebar = the palette surface (focused) or the slightly receded container (unfocused).
    let base = if is_focused { pal.surface } else { pal.surface_container };
    let bg = [base[0], base[1], base[2], if is_focused { 246 } else { 232 }];
    let radius = active_window_radius();
    if is_maximized || radius == 0 {
        canvas.fill_rect(0, 0, tb_w, tb_h, bg);
    } else {
        // Rounded top corners with the same radius as the window clip below.
        canvas.fill_rounded_rect_aa(0, 0, tb_w, tb_h + radius, radius, bg);
        if tb_w > radius * 2 {
            let top_hi = if pal.light_mode { 140 } else { 36 };
            canvas.fill_rect_blend(radius, 1, tb_w - radius * 2, 1, [255, 255, 255, top_hi]);
        }
    }
    // Subtle 1px separator line at bottom of titlebar
    canvas.fill_rect_blend(0, tb_h - 1, tb_w, 1, pal.divider());

    // Check if pointer is hovering over the Traffic Lights cluster on the top-left
    let rel_px = pointer_local.x.round() as i32 - tb_x;
    let rel_py = pointer_local.y.round() as i32 - tb_y;
    let lights_hovered = (6..=66).contains(&rel_px) && (4..=tb_h - 4).contains(&rel_py);

    // Top-left macOS Traffic Light buttons: Close (#ff5f57), Minimize (#febc2e), Maximize (#28c840)
    let cy = tb_h as f32 * 0.5;
    let lights = [
        (16.0f32, CLOSE_BUTTON_RED, "x"),
        (36.0f32, [254, 188, 46, 255], "-"),
        (56.0f32, [40, 200, 64, 255], "+"),
    ];
        for (cx, active_col, sym) in lights {
        let col = if is_focused || lights_hovered {
            active_col
        } else {
            crate::ui::control_hover(pal)
        };
        canvas.fill_circle_aa(cx, cy, 6.0, col);
        if lights_hovered {
            canvas.draw_text_px((cx - 3.5).round() as i32, (cy - 6.5).round() as i32, sym, 11.0, [24, 18, 18, 220]);
        }
    }

    if let Some((tabs, active_idx)) = stack_tabs.filter(|(t, _)| t.len() >= 2) {
        // Material 3 Expressive tabbed stack pills in titlebar
        let tabs_area_w = (tb_w - 110).max(40);
        let tab_w = (tabs_area_w / tabs.len() as i32).max(28);
        for (i, (_id, tab_title)) in tabs.iter().enumerate() {
            let tx = 74 + (i as i32) * tab_w;
            let tw = (tab_w - 4).max(24);
            let is_active_tab = i == active_idx;
            let pill_col = if is_active_tab {
                [accent[0], accent[1], accent[2], 235]
            } else {
                pal.pill_bg()
            };
            let fg = if is_active_tab {
                contrast_fg(accent)
            } else {
                pal.fg_secondary()
            };
            canvas.fill_rounded_rect_aa(tx, 4, tw, tb_h - 8, 9, pill_col);
            let max_chars = ((tw - 14) / 7).max(1) as usize;
            let label: String = tab_title.chars().take(max_chars).collect();
            let lw = canvas.measure_text_px(&label, 12.0);
            let lx = tx + ((tw - lw) / 2).max(6);
            canvas.draw_text_px(lx, 7, &label, 12.0, fg);
        }
        // Unstack button on the right
        if tb_w > 110 {
            canvas.fill_rounded_rect_aa(tb_w - 30, 5, 22, tb_h - 10, 8, pal.pill_bg());
            canvas.draw_text_px(tb_w - 22, 6, "^", 12.0, pal.fg_primary());
        }
    } else {
        // Centered window title
        let mut title = window_title_str(window);
        if is_pinned {
            title = format!("{} — On Top", title);
        }
        let avail_title_w = (tb_w - 160).max(32);
        let short_title = canvas.ellipsize_bold(&title, 13.0, avail_title_w);
        let title_w = canvas.measure_text_bold_px(&short_title, 13.0);
        let title_x = ((tb_w - title_w) / 2).max(80);
        let title_fg = if is_focused {
            pal.fg_primary()
        } else {
            pal.fg_secondary()
        };
        canvas.draw_text_bold_px(title_x, (tb_h - 14) / 2, &short_title, 13.0, title_fg);
    }

    let buf = MemoryRenderBuffer::from_slice(
        &canvas.pixels,
        Fourcc::Abgr8888,
        (tb_w, tb_h),
        1,
        Transform::Normal,
        None,
    );
    let phys_loc: Point<f64, Physical> = Point::<i32, Logical>::from((tb_x, tb_y))
        .to_f64()
        .to_physical(scale);

    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        phys_loc,
        &buf,
        None,
        None,
        Some((tb_w, tb_h).into()),
        Kind::Unspecified,
    )
    .ok()
    .map(OkayRenderElements::Memory)
}

pub fn rect_contains(rect: Rectangle<i32, Logical>, px: i32, py: i32) -> bool {
    px >= rect.loc.x
        && px < rect.loc.x + rect.size.w
        && py >= rect.loc.y
        && py < rect.loc.y + rect.size.h
}

pub fn window_title_str(window: &Window) -> String {
    if window.is_x11() {
        let title = window.title_string();
        if !title.is_empty() {
            return title;
        }
        let class = window.app_id_string();
        return if class.is_empty() { "Window".to_string() } else { class };
    }
    if let Some(toplevel) = window.toplevel() {
        let title = with_states(toplevel.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| {
                    d.lock()
                        .ok()
                        .and_then(|guard| guard.title.clone().or_else(|| guard.app_id.clone()))
                })
        });
        if let Some(t) = title {
            if !t.is_empty() {
                return t;
            }
        }
    }
    "Window".to_string()
}

// ============================================================================
// TrueType Font Engine (`fontdue`: Maple Mono -> JetBrainsMono -> NotoSans)
// ============================================================================

struct FontEngine {
    font_regular: Option<Font>,
    font_bold: Option<Font>,
    font_name: String,
    cache: HashMap<(char, u16, bool), (Metrics, Vec<u8>)>,
}

static FONT_ENGINE: OnceLock<Mutex<FontEngine>> = OnceLock::new();

fn with_font_engine<R>(f: impl FnOnce(&mut FontEngine) -> R) -> R {
    let lock = FONT_ENGINE.get_or_init(|| Mutex::new(FontEngine::load()));
    match lock.lock() {
        Ok(mut guard) => f(&mut guard),
        Err(poisoned) => f(&mut poisoned.into_inner()),
    }
}

pub fn active_font_name() -> String {
    with_font_engine(|eng| eng.font_name.clone())
}

impl FontEngine {
    fn load() -> Self {
        let mut dirs = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
            dirs.push(PathBuf::from(&home).join(".fonts"));
        }
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        dirs.push(PathBuf::from("/usr/share/fonts"));

        let mut all_fonts = Vec::new();
        for dir in &dirs {
            collect_font_files(dir, 0, &mut all_fonts);
        }

        let tiers: [(&str, fn(&str) -> bool); 4] = [
            ("Liberation Sans", |name| name.contains("liberationsans")),
            ("Noto Sans", |name| {
                name.contains("notosans-")
                    || name.contains("notosansregular")
                    || name.contains("notosansbold")
                    || name.contains("dejavusans")
            }),
            ("JetBrains / Maple", |name| {
                name.contains("jetbrainsmono") || name.contains("maplemono")
            }),
            ("System TrueType", |name| name.ends_with(".ttf")),
        ];

        let mut font_regular: Option<Font> = None;
        let mut font_bold: Option<Font> = None;
        let mut font_name = "Built-in Sans".to_string();

        for (label, matcher) in tiers {
            let mut candidates: Vec<&PathBuf> = all_fonts
                .iter()
                .filter(|p| {
                    p.file_name()
                        .and_then(|s| s.to_str())
                        .map(|s| matcher(&s.to_lowercase()))
                        .unwrap_or(false)
                })
                .collect();
            if candidates.is_empty() {
                continue;
            }

            // Pick Regular first
            candidates.sort_by_key(|p| {
                let s = p.file_name().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
                if s.contains("regular") {
                    0
                } else if !s.contains("italic") && !s.contains("bold") && !s.contains("light") {
                    1
                } else {
                    2
                }
            });

            if font_regular.is_none() {
                for path in &candidates {
                    if let Ok(bytes) = fs::read(path) {
                        if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                            font_name = path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or(label)
                                .to_string();
                            tracing::info!(?path, font = %font_name, "Loaded Regular UI font");
                            font_regular = Some(font);
                            break;
                        }
                    }
                }
            }

            // Pick matching Bold weight
            if font_bold.is_none() {
                for path in &candidates {
                    let s = path
                        .file_name()
                        .and_then(|x| x.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    if s.contains("bold") && !s.contains("italic") {
                        if let Ok(bytes) = fs::read(path) {
                            if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                                tracing::info!(?path, "Loaded Bold UI font");
                                font_bold = Some(font);
                                break;
                            }
                        }
                    }
                }
            }

            if font_regular.is_some() {
                break;
            }
        }

        Self {
            font_regular,
            font_bold,
            font_name,
            cache: HashMap::new(),
        }
    }

    fn rasterize_cached(&mut self, ch: char, px_size: f32, bold: bool) -> Option<(Metrics, &[u8])> {
        let font = if bold {
            self.font_bold.as_ref().or(self.font_regular.as_ref())?
        } else {
            self.font_regular.as_ref()?
        };
        let key = (ch, (px_size * 10.0).round() as u16, bold);
        if !self.cache.contains_key(&key) {
            let (metrics, bitmap) = font.rasterize(ch, px_size);
            self.cache.insert(key, (metrics, bitmap));
        }
        self.cache.get(&key).map(|(m, b)| (*m, b.as_slice()))
    }
}

fn collect_font_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 5 || !dir.exists() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_font_files(&path, depth + 1, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            let ext_lower = ext.to_lowercase();
            if ext_lower == "ttf" || ext_lower == "otf" {
                out.push(path);
            }
        }
    }
}

// ============================================================================
// Software RGBA Canvas with Anti-Aliased Font & Rounded Rectangles
// ============================================================================

/// Formats local time as macOS-style `Day DD Mon HH:MM` (e.g. `Sat 14 Nov 22:14`).
pub fn current_macos_clock() -> String {
    unsafe {
        let mut t: libc::time_t = 0;
        libc::time(&mut t);
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let day = DAYS[(tm.tm_wday as usize).min(6)];
        let mon = MONTHS[(tm.tm_mon as usize).min(11)];
        format!(
            "{} {:02} {} {:02}:{:02}",
            day, tm.tm_mday, mon, tm.tm_hour, tm.tm_min
        )
    }
}

/// Returns high-contrast foreground text color (`dark` or `white`) for any background RGB.
pub fn contrast_fg(bg: [u8; 3]) -> [u8; 4] {
    let luma = 0.2126 * bg[0] as f32 + 0.7152 * bg[1] as f32 + 0.0722 * bg[2] as f32;
    if luma > 152.0 {
        [18, 20, 28, 255]
    } else {
        [244, 246, 252, 255]
    }
}

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let len = (w as usize) * (h as usize) * 4;
        Self {
            width: w,
            height: h,
            pixels: vec![0u8; len],
        }
    }

    #[inline]
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let alpha = color[3] as u32;
        if alpha == 0 {
            return;
        }
        let idx = ((y * self.width + x) as usize) * 4;
        // Canvas stores premultiplied RGBA so GLES (GL_ONE, GL_ONE_MINUS_SRC_ALPHA) never produces bright halos.
        let src_r = (color[0] as u32 * alpha + 127) / 255;
        let src_g = (color[1] as u32 * alpha + 127) / 255;
        let src_b = (color[2] as u32 * alpha + 127) / 255;
        if alpha == 255 || self.pixels[idx + 3] == 0 {
            self.pixels[idx] = src_r as u8;
            self.pixels[idx + 1] = src_g as u8;
            self.pixels[idx + 2] = src_b as u8;
            self.pixels[idx + 3] = alpha as u8;
        } else {
            let inv = 255 - alpha;
            self.pixels[idx] = (src_r + (self.pixels[idx] as u32 * inv + 127) / 255).min(255) as u8;
            self.pixels[idx + 1] = (src_g + (self.pixels[idx + 1] as u32 * inv + 127) / 255).min(255) as u8;
            self.pixels[idx + 2] = (src_b + (self.pixels[idx + 2] as u32 * inv + 127) / 255).min(255) as u8;
            self.pixels[idx + 3] = (alpha + (self.pixels[idx + 3] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.clamp(0, self.width);
        let y0 = y.clamp(0, self.height);
        let x1 = (x + w).clamp(0, self.width);
        let y1 = (y + h).clamp(0, self.height);
        let a = color[3] as u32;
        let pr = ((color[0] as u32 * a + 127) / 255) as u8;
        let pg = ((color[1] as u32 * a + 127) / 255) as u8;
        let pb = ((color[2] as u32 * a + 127) / 255) as u8;

        for py in y0..y1 {
            for px in x0..x1 {
                let idx = ((py * self.width + px) as usize) * 4;
                self.pixels[idx] = pr;
                self.pixels[idx + 1] = pg;
                self.pixels[idx + 2] = pb;
                self.pixels[idx + 3] = color[3];
            }
        }
    }

    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: [u8; 4]) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = radius.clamp(0, (w.min(h)) / 2);
        if r <= 1 {
            self.fill_rect(x, y, w, h, color);
            return;
        }
        let x0 = x.clamp(0, self.width);
        let y0 = y.clamp(0, self.height);
        let x1 = (x + w).clamp(0, self.width);
        let y1 = (y + h).clamp(0, self.height);
        let r_sq = r * r;
        let a = color[3] as u32;
        let pr = ((color[0] as u32 * a + 127) / 255) as u8;
        let pg = ((color[1] as u32 * a + 127) / 255) as u8;
        let pb = ((color[2] as u32 * a + 127) / 255) as u8;

        for py in y0..y1 {
            for px in x0..x1 {
                let lx = px - x;
                let ly = py - y;
                let cx = if lx < r {
                    r - 1 - lx
                } else if lx >= w - r {
                    lx - (w - r)
                } else {
                    0
                };
                let cy = if ly < r {
                    r - 1 - ly
                } else if ly >= h - r {
                    ly - (h - r)
                } else {
                    0
                };
                if cx > 0 && cy > 0 && (cx * cx + cy * cy) > r_sq {
                    continue;
                }
                let idx = ((py * self.width + px) as usize) * 4;
                self.pixels[idx] = pr;
                self.pixels[idx + 1] = pg;
                self.pixels[idx + 2] = pb;
                self.pixels[idx + 3] = color[3];
            }
        }
    }

    /// Smooth SDF anti-aliased rounded rectangle.
    pub fn fill_rounded_rect_aa(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: [u8; 4]) {
        if w <= 0 || h <= 0 || color[3] == 0 {
            return;
        }
        let r = (radius as f32).clamp(0.0, (w.min(h) as f32) * 0.5);
        let x0 = (x - 1).clamp(0, self.width);
        let y0 = (y - 1).clamp(0, self.height);
        let x1 = (x + w + 1).clamp(0, self.width);
        let y1 = (y + h + 1).clamp(0, self.height);
        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let hw = w as f32 * 0.5 - r;
        let hh = h as f32 * 0.5 - r;

        for py in y0..y1 {
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hw;
                let dy = (py as f32 + 0.5 - cy).abs() - hh;
                let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.01 {
                    let a = ((color[3] as f32 * cov).round() as u32).min(255) as u8;
                    self.blend_pixel(px, py, [color[0], color[1], color[2], a]);
                }
            }
        }
    }

    /// Smooth SDF anti-aliased filled circle.
    pub fn fill_circle_aa(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
        if radius <= 0.0 || color[3] == 0 {
            return;
        }
        let x0 = ((cx - radius - 1.5).floor() as i32).clamp(0, self.width);
        let y0 = ((cy - radius - 1.5).floor() as i32).clamp(0, self.height);
        let x1 = ((cx + radius + 1.5).ceil() as i32).clamp(0, self.width);
        let y1 = ((cy + radius + 1.5).ceil() as i32).clamp(0, self.height);

        for py in y0..y1 {
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let dy = py as f32 + 0.5 - cy;
                let dist = (dx * dx + dy * dy).sqrt() - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.01 {
                    let a = ((color[3] as f32 * cov).round() as u32).min(255) as u8;
                    self.blend_pixel(px, py, [color[0], color[1], color[2], a]);
                }
            }
        }
    }

    /// Draws a macOS-style gradient squircle icon with subtle top specular highlight.
    pub fn fill_squircle_gradient(
        &mut self,
        x: i32,
        y: i32,
        size: i32,
        top_rgb: [u8; 3],
        bot_rgb: [u8; 3],
    ) {
        if size <= 4 {
            return;
        }
        let r = (size as f32 * 0.24).max(4.0);
        let x0 = (x - 1).clamp(0, self.width);
        let y0 = (y - 1).clamp(0, self.height);
        let x1 = (x + size + 1).clamp(0, self.width);
        let y1 = (y + size + 1).clamp(0, self.height);
        let cx = x as f32 + size as f32 * 0.5;
        let cy = y as f32 + size as f32 * 0.5;
        let half = size as f32 * 0.5 - r;

        for py in y0..y1 {
            let t = ((py - y) as f32 / size as f32).clamp(0.0, 1.0);
            let cr = (top_rgb[0] as f32 * (1.0 - t) + bot_rgb[0] as f32 * t).round() as u8;
            let cg = (top_rgb[1] as f32 * (1.0 - t) + bot_rgb[1] as f32 * t).round() as u8;
            let cb = (top_rgb[2] as f32 * (1.0 - t) + bot_rgb[2] as f32 * t).round() as u8;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - half;
                let dy = (py as f32 + 0.5 - cy).abs() - half;
                let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.01 {
                    let a = (255.0 * cov).round() as u8;
                    self.blend_pixel(px, py, [cr, cg, cb, a]);
                    // Subtle 1px specular top rim
                    if py == y + 1 && dist < -0.5 {
                        self.blend_pixel(px, py, [255, 255, 255, (48.0 * cov) as u8]);
                    }
                }
            }
        }
    }

    pub fn stroke_rounded_rect_aa(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        color: [u8; 4],
    ) {
        if w <= 2 || h <= 2 || color[3] == 0 {
            return;
        }
        let r = (radius as f32).min((w.min(h) as f32) * 0.5).max(0.0);
        let x0 = (x - 1).clamp(0, self.width);
        let y0 = (y - 1).clamp(0, self.height);
        let x1 = (x + w + 1).clamp(0, self.width);
        let y1 = (y + h + 1).clamp(0, self.height);
        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let hx = (w as f32 * 0.5 - r).max(0.0);
        let hy = (h as f32 * 0.5 - r).max(0.0);
        for py in y0..y1 {
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dy = (py as f32 + 0.5 - cy).abs() - hy;
                let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - r;
                let ring = (1.0 - (dist + 0.5).abs()).clamp(0.0, 1.0);
                if ring > 0.01 {
                    let a = (color[3] as f32 * ring).round() as u8;
                    self.blend_pixel(px, py, [color[0], color[1], color[2], a]);
                }
            }
        }
    }

    /// Draws a surface panel styled according to the active `AppearanceMode`:
    /// - `Solid`: opaque `surfaceContainer` with a hairline `outlineVariant` border.
    /// - `GlassBlur`: translucent `surface` for standalone popups/tooltips without FBO backdrop.
    pub fn fill_glass_panel(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32) {
        self.fill_panel_impl(x, y, w, h, radius, false);
    }

    /// Draws a panel whose `GlassBlur` background is rendered by the GLSL FBO blur backdrop shader
    /// (transparent interior in `GlassBlur`, opaque `surfaceContainer` + `outlineVariant` in `Solid`).
    pub fn fill_frosted_backdrop_panel(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32) {
        self.fill_panel_impl(x, y, w, h, radius, true);
    }

    fn fill_panel_impl(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, has_fbo_blur: bool) {
        if w <= 0 || h <= 0 {
            return;
        }
        let pal = active_m3_palette();
        match pal.appearance_mode {
            AppearanceMode::Solid => {
                // Opaque surfaceContainer body
                if w > 2 && h > 2 {
                    self.fill_rounded_rect_aa(
                        x + 1,
                        y + 1,
                        w - 2,
                        h - 2,
                        (radius - 1).max(2),
                        [pal.surface_container[0], pal.surface_container[1], pal.surface_container[2], 250],
                    );
                }
                // Hairline outlineVariant perimeter border
                self.stroke_rounded_rect_aa(
                    x,
                    y,
                    w,
                    h,
                    radius,
                    [pal.outline_variant[0], pal.outline_variant[1], pal.outline_variant[2], 150],
                );
            }
            AppearanceMode::GlassBlur => {
                if !has_fbo_blur && w > 2 && h > 2 {
                    self.fill_rounded_rect_aa(
                        x + 1,
                        y + 1,
                        w - 2,
                        h - 2,
                        (radius - 1).max(2),
                        [pal.surface[0], pal.surface[1], pal.surface[2], 218],
                    );
                }
                // Subtle 1px bright edge on outline (FBO shader also renders edge when has_fbo_blur)
                if !has_fbo_blur {
                    self.stroke_rounded_rect_aa(x, y, w, h, radius, pal.border_edge());
                }
            }
        }
        // Subtle 1px inner top highlight
        let inset = (radius / 2).max(4);
        if w > inset * 2 {
            self.fill_rect_blend(x + inset, y + 1, w - inset * 2, 1, [255, 255, 255, 24]);
        }
    }

    pub fn fill_rect_blend(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
        let x0 = x.clamp(0, self.width);
        let y0 = y.clamp(0, self.height);
        let x1 = (x + w).clamp(0, self.width);
        let y1 = (y + h).clamp(0, self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_pixel(px, py, color);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
        self.fill_rect(x, y, w, 1, color);
        self.fill_rect(x, y + h - 1, w, 1, color);
        self.fill_rect(x, y, 1, h, color);
        self.fill_rect(x + w - 1, y, 1, h, color);
    }

    /// Soft drop shadow exclusively for desktop wallpaper icon labels.
    pub fn draw_text_shadowed(&mut self, start_x: i32, start_y: i32, text: &str, px_size: f32, color: [u8; 4]) {
        // Soft halo (approximated blur) + gentle 1px drop for legibility on any wallpaper
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 2)] {
            self.draw_text_px(start_x + dx, start_y + dy, text, px_size, [0, 0, 0, 46]);
        }
        self.draw_text_px(start_x, start_y + 1, text, px_size, [0, 0, 0, 120]);
        self.draw_text_px(start_x, start_y, text, px_size, color);
    }

    pub fn measure_text_px(&self, text: &str, px_size: f32) -> i32 {
        self.measure_text_weight(text, px_size, false)
    }

    /// Shortens `text` with a trailing `…` so it fits in `max_w` pixels (regular weight).
    pub fn ellipsize(&self, text: &str, px_size: f32, max_w: i32) -> String {
        self.ellipsize_weight(text, px_size, max_w, false)
    }

    /// Shortens `text` with a trailing `…` so it fits in `max_w` pixels (bold weight).
    pub fn ellipsize_bold(&self, text: &str, px_size: f32, max_w: i32) -> String {
        self.ellipsize_weight(text, px_size, max_w, true)
    }

    fn ellipsize_weight(&self, text: &str, px_size: f32, max_w: i32, bold: bool) -> String {
        if max_w <= 0 {
            return String::new();
        }
        if self.measure_text_weight(text, px_size, bold) <= max_w {
            return text.to_string();
        }
        // Fall back to three dots if the active font has no U+2026 glyph
        let ell = if self.measure_text_weight("…", px_size, bold) > 0 { "…" } else { "..." };
        let ell_w = self.measure_text_weight(ell, px_size, bold);
        let mut out = String::new();
        for ch in text.chars() {
            out.push(ch);
            if self.measure_text_weight(&out, px_size, bold) + ell_w > max_w {
                out.pop();
                break;
            }
        }
        let trimmed = out.trim_end().to_string();
        format!("{}{}", trimmed, ell)
    }

    pub fn measure_text_bold_px(&self, text: &str, px_size: f32) -> i32 {
        self.measure_text_weight(text, px_size, true)
    }

    fn measure_text_weight(&self, text: &str, px_size: f32, bold: bool) -> i32 {
        let mut width = 0.0f32;
        with_font_engine(|engine| {
            if engine.font_regular.is_some() {
                for ch in text.chars() {
                    if let Some((metrics, _)) = engine.rasterize_cached(ch, px_size, bold) {
                        width += metrics.advance_width;
                    }
                }
            }
        });
        width.ceil() as i32
    }

    pub fn draw_text_px(&mut self, start_x: i32, start_y: i32, text: &str, px_size: f32, color: [u8; 4]) {
        self.draw_text_weight(start_x, start_y, text, px_size, color, false);
    }

    pub fn draw_text_bold_px(&mut self, start_x: i32, start_y: i32, text: &str, px_size: f32, color: [u8; 4]) {
        self.draw_text_weight(start_x, start_y, text, px_size, color, true);
    }

    fn draw_text_weight(
        &mut self,
        start_x: i32,
        start_y: i32,
        text: &str,
        px_size: f32,
        color: [u8; 4],
        bold: bool,
    ) {
        let baseline_y = start_y + (px_size * 0.85).round() as i32;
        let mut cursor_x = start_x as f32;

        with_font_engine(|engine| {
            if engine.font_regular.is_some() {
                for ch in text.chars() {
                    if let Some((metrics, bitmap)) = engine.rasterize_cached(ch, px_size, bold) {
                        // Snap glyph origin to exact integer pixels to prevent subpixel blur
                        let gx = cursor_x.round() as i32 + metrics.xmin;
                        let gy = baseline_y - metrics.height as i32 - metrics.ymin;

                        for row in 0..metrics.height {
                            for col in 0..metrics.width {
                                let cov = bitmap[row * metrics.width + col];
                                if cov > 0 {
                                    let a = ((color[3] as u32 * cov as u32 + 127) / 255) as u8;
                                    self.blend_pixel(
                                        gx + col as i32,
                                        gy + row as i32,
                                        [color[0], color[1], color[2], a],
                                    );
                                }
                            }
                        }
                        cursor_x += metrics.advance_width;
                    }
                }
            }
        });
    }
}

/// Draws a pill-shaped toggle switch with smooth animated left-to-right knob & track transition.
pub fn draw_animated_toggle_pill(
    canvas: &mut Canvas,
    key: &str,
    pill_x: i32,
    pill_y: i32,
    pill_w: i32,
    pill_h: i32,
    active: bool,
    accent: [u8; 3],
) {
    thread_local! {
        static TOGGLE_PROGRESS: std::cell::RefCell<std::collections::HashMap<String, f32>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let target = if active { 1.0f32 } else { 0.0f32 };
    let t = TOGGLE_PROGRESS.with(|map| {
        let mut borrow = map.borrow_mut();
        let entry = borrow.entry(key.to_string()).or_insert(target);
        *entry += (target - *entry) * 0.28;
        if (target - *entry).abs() < 0.01 {
            *entry = target;
        }
        *entry
    });

    let pal = active_m3_palette();
    let r = (pill_h / 2).max(4);
    let (base_r, base_g, base_b) = if pal.light_mode {
        (16.0f32, 22.0f32, 38.0f32)
    } else {
        (255.0f32, 255.0f32, 255.0f32)
    };
    let track_r = (base_r * (1.0 - t) + accent[0] as f32 * t).round() as u8;
    let track_g = (base_g * (1.0 - t) + accent[1] as f32 * t).round() as u8;
    let track_b = (base_b * (1.0 - t) + accent[2] as f32 * t).round() as u8;
    let track_a = (46.0 * (1.0 - t) + 245.0 * t).round() as u8;
    canvas.fill_rounded_rect_aa(pill_x, pill_y, pill_w, pill_h, r, [track_r, track_g, track_b, track_a]);

    let pad = (pill_h as f32 * 0.5).max(6.0);
    let min_x = pill_x as f32 + pad;
    let max_x = (pill_x + pill_w) as f32 - pad;
    let knob_cx = min_x + (max_x - min_x) * t;
    let knob_r = (pill_h as f32 * 0.375).max(4.5);
    canvas.fill_circle_aa(knob_cx, (pill_y + pill_h / 2) as f32, knob_r, [250, 252, 255, 255]);
}
