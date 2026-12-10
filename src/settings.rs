use std::{
    fs,
    path::PathBuf,
    process::Command,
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
    input::keyboard::XkbConfig,
    output::Output,
    utils::{Logical, Physical, Point, Rectangle, Scale, Transform},
};

use crate::{
    panel::{active_font_name, contrast_fg, rect_contains, Canvas, ACCENT_PRESETS},
    render::OkayRenderElements,
    state::OkayState,
};

pub const SETTINGS_WIDTH: i32 = 740;
pub const SETTINGS_HEIGHT: i32 = 676;
const HEADER_HEIGHT: i32 = 38;
const SIDEBAR_WIDTH: i32 = 185;
/// Width of grouped content cards in the right pane.
const CARD_W: i32 = 506;
/// Height of a single row inside a grouped card.
const ROW_H: i32 = 34;
/// Sidebar row pitch and height.
const SIDEBAR_ROW_STEP: i32 = 34;
const SIDEBAR_ROW_H: i32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Personalization,
    Displays,
    Network,
    Bluetooth,
    Sound,
    MouseKeyboard,
    DefaultApps,
    SystemInfo,
    Shortcuts,
    AdShield,
    Tweaks,
}

impl SettingsTab {
    const ALL: [Self; 12] = [
        Self::Appearance,
        Self::Personalization,
        Self::Displays,
        Self::Network,
        Self::Bluetooth,
        Self::Sound,
        Self::MouseKeyboard,
        Self::DefaultApps,
        Self::SystemInfo,
        Self::Shortcuts,
        Self::AdShield,
        Self::Tweaks,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Personalization => "Personalization",
            Self::Displays => "Displays",
            Self::Network => "Wi-Fi",
            Self::Bluetooth => "Bluetooth",
            Self::Sound => "Sound",
            Self::MouseKeyboard => "Mouse & Keyboard",
            Self::DefaultApps => "Default Apps",
            Self::SystemInfo => "About",
            Self::Shortcuts => "Keyboard Shortcuts",
            Self::AdShield => "AdShield",
            Self::Tweaks => "Advanced",
        }
    }

    fn glyph(self) -> crate::icons::SettingsGlyph {
        use crate::icons::SettingsGlyph as G;
        match self {
            Self::Appearance => G::Appearance,
            Self::Personalization => G::Personalization,
            Self::Displays => G::Displays,
            Self::Network => G::Network,
            Self::Bluetooth => G::Bluetooth,
            Self::Sound => G::Sound,
            Self::MouseKeyboard => G::MouseKeyboard,
            Self::DefaultApps => G::Apps,
            Self::SystemInfo => G::About,
            Self::Shortcuts => G::Keyboard,
            Self::AdShield => G::Privacy,
            Self::Tweaks => G::Tweaks,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WifiNetwork {
    pub in_use: bool,
    pub ssid: String,
    pub signal: String,
    pub security: String,
}

#[derive(Debug, Clone)]
pub struct BluetoothDevice {
    pub mac: String,
    pub name: String,
    pub connected: bool,
}

#[derive(Debug, Clone)]
pub struct SystemInfoSnapshot {
    pub os_name: String,
    pub kernel_ver: String,
    pub cpu_model: String,
    pub cpu_load: String,
    pub ram_summary: String,
    pub disk_summary: String,
    pub gpu_renderer: String,
    pub input_devices: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SliderKind {
    CursorHue,
    CursorSat,
    CursorBright,
    OutputVol,
    MicVol,
    PointerSpeed,
    TopbarHeight,
    DockIconSize,
}

/// Rebindable global shortcuts (Settings -> Personalization -> Screenshots).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutSlot {
    ScreenshotFull,
    ScreenshotArea,
}

impl ShortcutSlot {
    fn default_chord(self) -> &'static str {
        match self {
            Self::ScreenshotFull => "Print",
            Self::ScreenshotArea => "Super+Shift+S",
        }
    }
}

#[derive(Debug, Clone)]
enum SettingsAction {
    CloseWindow,
    CycleCursorPack(i32),
    OpenCursorPacksFolder,
    SetCursorVariant(&'static str),
    AdjustCursorHsv(usize, f32),
    AdjustCursorSize(i32),
    RecordShortcut(ShortcutSlot),
    ResetShortcut(ShortcutSlot),
    ToggleTopbarScreenshot,
    ToggleIconGlass,
    SelectTab(SettingsTab),
    TogglePanelPosition,
    ToggleShowWorkspaces,
    ToggleDesktopIcons,
    SelectAccent(usize),
    ToggleDynamicAccent,
    ToggleDockApplications,
    SetAppearanceMode(crate::panel::AppearanceMode),
    SetMinimizeEffect(crate::animation::MinimizeEffect),
    SetLightMode(bool),
    AdjustTopbarHeight(i32),
    AdjustDockIconSize(i32),
    ToggleDockAutohide,
    ResetPanelDefaults,
    SetAnimPreset(bool, f32),
    SetTargetRefreshHz(u32),
    RebuildIconCacheAndReload,
    AdjustCornerRadius(i32),
    AdjustWindowOpacity(f32),
    ToggleNightLight,
    AdjustNightLightTemp(i32),
    AdjustScrollSpeed(f64),
    AdjustKbRepeatDelay(i32),
    AdjustKbRepeatRate(i32),
    ToggleFocusFollowsMouse,
    CycleTitlebarDblClick,
    CycleHotCorner(usize),
    AdjustHotCornerDelay(i32),
    ToggleGameMode,
    SetPowerProfile(&'static str),
    ToggleAudioOveramp,
    CopySystemInfo,
    ToggleAnimations,
    AdjustAnimSpeed(f32),
    CycleMinimizeEffect,
    ReloadWallpaper,
    SetWallpaper(&'static str),
    SetDisplayScale(usize, f64),
    CycleDisplayResolution(usize),
    CycleDisplayRefresh(usize),
    SwapMonitorsOrder,
    RefreshWifi,
    ToggleWifi(usize),
    SubmitWifiPassword,
    CancelWifiPassword,
    ToggleBluetoothPower,
    RefreshBluetooth,
    ToggleBluetoothDevice(usize),
    ToggleMuteOutput,
    ToggleMuteMic,
    SelectAudioSink(String),
    AdjustPointerSpeed(f64),
    ToggleNaturalScroll,
    TogglePointerAccel,
    CycleKeyboardLayout,
    CycleDefaultTerminal,
    CycleDefaultBrowser,
    CycleDefaultFileManager,
    OpenAutostartFile,
    CheckUpdates,
    InstallUpdates,
    ToggleAdShield,
    UpdateAdShieldList,
    FocusAdShieldInput,
    AddAdShieldWhitelist,
    AddAdShieldBlacklist,
    RemoveAdShieldWhitelist(String),
    RemoveAdShieldBlacklist(String),
}

#[derive(Debug)]
pub struct SettingsState {
    pub open: bool,
    pub active_tab: SettingsTab,
    anim_tab_y: f32,
    pub position: Point<i32, Logical>,
    pub dragging: Option<Point<f64, Logical>>,
    dragging_slider: Option<(SliderKind, Rectangle<i32, Logical>)>,
    slider_tracks: Vec<(Rectangle<i32, Logical>, SliderKind)>,
    pub wifi_networks: Vec<WifiNetwork>,
    pub wifi_status: String,
    pub wifi_password_prompt: Option<(String, String)>,
    pub bt_powered: bool,
    pub bt_status: String,
    pub bt_devices: Vec<BluetoothDevice>,
    pub mic_volume: i32,
    pub mic_muted: bool,
    pub audio_sink_name: String,
    pub audio_sinks: Vec<crate::system_backends::AudioSink>,
    pub xkb_layout: String,
    pub os_name: String,
    pub kernel_ver: String,
    pub cpu_model: String,
    pub cpu_load: String,
    pub gpu_renderer: String,
    pub ram_summary: String,
    pub disk_summary: String,
    pub input_devices: Vec<String>,
    pub update_status: String,
    pub adshield_domain_input: String,
    pub adshield_input_focused: bool,
    /// Shortcut slot waiting for the next key chord.
    pub recording_shortcut: Option<ShortcutSlot>,
    /// Cursor packs found on disk (refreshed when the Personalization tab opens).
    cursor_packs: Vec<crate::cursors::PackInfo>,
    /// HSV of the custom cursor color (kept separately so hue survives grey/black picks).
    cursor_hsv: Option<[f32; 3]>,
    /// Cached cursor preview images: (look key, shape) -> straight RGBA.
    cursor_previews: Vec<(String, Vec<u8>)>,
    cursor_previews_key: String,
    hit_regions: Vec<(Rectangle<i32, Logical>, SettingsAction)>,
}

impl Default for SettingsState {
    fn default() -> Self {
        let s = Self {
            open: false,
            active_tab: SettingsTab::Appearance,
            anim_tab_y: (HEADER_HEIGHT + 6) as f32,
            position: Point::from((120, 75)),
            dragging: None,
            dragging_slider: None,
            slider_tracks: Vec::new(),
            wifi_networks: Vec::new(),
            wifi_status: "Click Scan to look for networks".to_string(),
            wifi_password_prompt: None,
            bt_powered: true,
            bt_status: "Bluetooth is ready".to_string(),
            bt_devices: Vec::new(),
            mic_volume: 80,
            mic_muted: false,
            audio_sink_name: "PipeWire / PulseAudio Default Output".to_string(),
            audio_sinks: Vec::new(),
            xkb_layout: "us".to_string(),
            os_name: String::new(),
            kernel_ver: String::new(),
            cpu_model: String::new(),
            cpu_load: String::new(),
            gpu_renderer: "OpenGL ES (Smithay GlesRenderer / DRM-KMS)".to_string(),
            ram_summary: String::new(),
            disk_summary: String::new(),
            input_devices: Vec::new(),
            update_status: "Check GitHub (h3v3n/okay-de) for updates".to_string(),
            adshield_domain_input: String::new(),
            adshield_input_focused: false,
            recording_shortcut: None,
            cursor_packs: Vec::new(),
            cursor_hsv: None,
            cursor_previews: Vec::new(),
            cursor_previews_key: String::new(),
            hit_regions: Vec::new(),
        };
        s
    }
}

pub fn collect_system_info_snapshot() -> SystemInfoSnapshot {
    SystemInfoSnapshot {
        os_name: read_os_release(),
        kernel_ver: fs::read_to_string("/proc/sys/kernel/osrelease")
            .unwrap_or_else(|_| "Linux".to_string())
            .trim()
            .to_string(),
        cpu_model: read_cpu_model(),
        cpu_load: read_cpu_load(),
        ram_summary: read_ram_summary(),
        disk_summary: read_disk_summary(),
        gpu_renderer: read_gpu_name(),
        input_devices: read_input_devices(),
    }
}

impl SettingsState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_system_info_snapshot(&mut self, snap: SystemInfoSnapshot) {
        self.os_name = snap.os_name;
        self.kernel_ver = snap.kernel_ver;
        self.cpu_model = snap.cpu_model;
        self.cpu_load = snap.cpu_load;
        self.ram_summary = snap.ram_summary;
        self.disk_summary = snap.disk_summary;
        self.gpu_renderer = snap.gpu_renderer;
        self.input_devices = snap.input_devices;
    }

    pub fn refresh_system_info(&mut self) {
        crate::worker::dispatch(crate::worker::WorkerRequest::RefreshSystemInfo);
    }

    pub fn refresh_wifi(&mut self, force_rescan: bool) {
        self.wifi_status = "Scanning Wi-Fi networks...".to_string();
        crate::worker::dispatch(crate::worker::WorkerRequest::RefreshWifi { force_rescan });
    }

    pub fn refresh_bluetooth(&mut self) {
        self.bt_status = "Scanning Bluetooth devices...".to_string();
        crate::worker::dispatch(crate::worker::WorkerRequest::RefreshBluetooth);
    }

    pub fn confirm_wifi_password(&mut self) {
        if let Some((ssid, pw)) = self.wifi_password_prompt.take() {
            self.wifi_status = format!("Connecting to {}...", ssid);
            crate::worker::dispatch(crate::worker::WorkerRequest::ConnectWifi {
                ssid,
                password: if pw.is_empty() { None } else { Some(pw) },
            });
        }
    }

    pub fn cancel_wifi_password(&mut self) {
        self.wifi_password_prompt = None;
    }

    pub fn is_dragging_slider(&self) -> bool {
        self.dragging_slider.is_some()
    }
}

/// Current HSV of the custom cursor color.
fn cursor_hsv(state: &mut OkayState) -> [f32; 3] {
    *state.settings.cursor_hsv.get_or_insert_with(|| rgb_to_hsv(state.panel.cursor_custom_rgb))
}

/// Stores a new custom cursor color: the compositor pointer updates in real time; `commit`
/// also saves the config and regenerates the client theme (otherwise done on slider release).
fn set_cursor_hsv(state: &mut OkayState, hsv: [f32; 3], commit: bool) {
    state.settings.cursor_hsv = Some(hsv);
    state.panel.cursor_custom_rgb = hsv_to_rgb(hsv);
    state.panel.cursor_variant = "custom".to_string();
    if commit {
        crate::cursors::apply_prefs(&state.panel, false);
        save_all_prefs(state);
    } else {
        crate::cursors::preview_prefs(&state.panel);
    }
}

fn rgb_to_hsv(c: [u8; 3]) -> [f32; 3] {
    let (r, g, b) = (c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= f32::EPSILON {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    [h, if max <= 0.0 { 0.0 } else { d / max }, max]
}

fn hsv_to_rgb(hsv: [f32; 3]) -> [u8; 3] {
    let (h, s, v) = (hsv[0].rem_euclid(360.0), hsv[1].clamp(0.0, 1.0), hsv[2].clamp(0.0, 1.0));
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [((r + m) * 255.0).round() as u8, ((g + m) * 255.0).round() as u8, ((b + m) * 255.0).round() as u8]
}

/// Completes (or cancels with `None`) recording a shortcut for `slot`. A chord already used by
/// the other screenshot slot is swapped so both stay unique.
pub fn finish_shortcut_recording(state: &mut OkayState, slot: ShortcutSlot, chord: Option<String>) {
    state.settings.recording_shortcut = None;
    let Some(chord) = chord else {
        return;
    };
    if crate::keychord::KeyChord::parse(&chord).is_none() {
        return;
    }
    let (own, other) = match slot {
        ShortcutSlot::ScreenshotFull => (&mut state.panel.screenshot_full_keys, &mut state.panel.screenshot_area_keys),
        ShortcutSlot::ScreenshotArea => (&mut state.panel.screenshot_area_keys, &mut state.panel.screenshot_full_keys),
    };
    if other.eq_ignore_ascii_case(&chord) {
        *other = own.clone();
    }
    *own = chord;
    save_all_prefs(state);
}

fn save_all_prefs(state: &OkayState) {
    state.panel.save_full_config(
        state.pointer_sensitivity,
        state.natural_scroll,
        state.animations.enabled,
        state.animations.speed,
        state.animations.minimize_effect,
        &state.settings.xkb_layout,
    );
}

fn apply_slider_value(state: &mut OkayState, kind: SliderKind, track: Rectangle<i32, Logical>, px: i32) {
    let ratio = ((px - track.loc.x) as f64 / track.size.w.max(1) as f64).clamp(0.0, 1.0);
    match kind {
        SliderKind::CursorHue | SliderKind::CursorSat | SliderKind::CursorBright => {
            let idx = match kind {
                SliderKind::CursorHue => 0,
                SliderKind::CursorSat => 1,
                _ => 2,
            };
            let mut hsv = cursor_hsv(state);
            hsv[idx] = if idx == 0 { ratio as f32 * 360.0 } else { ratio as f32 };
            set_cursor_hsv(state, hsv, false);
        }
        SliderKind::OutputVol => {
            let pct = (ratio * 100.0).round() as i32;
            state.panel.set_volume(pct);
        }
        SliderKind::MicVol => {
            let pct = (ratio * 100.0).round() as i32;
            if pct != state.settings.mic_volume {
                state.settings.mic_volume = pct;
                let arg = format!("{}%", pct);
                let _ = Command::new("wpctl")
                    .args(["set-volume", "@DEFAULT_AUDIO_SOURCE@", &arg])
                    .spawn();
            }
        }
        SliderKind::PointerSpeed => {
            state.pointer_sensitivity = (0.25 + ratio * 2.25).clamp(0.25, 2.50);
        }
        SliderKind::TopbarHeight => {
            let h = (24.0 + ratio * 24.0).round() as i32;
            state.panel.topbar_height = h.clamp(24, 48);
            state.retile_workspace();
            state.blur_dirty = true;
        }
        SliderKind::DockIconSize => {
            let sz = (28.0 + ratio * 36.0).round() as i32;
            state.panel.dock_icon_size = sz.clamp(28, 64);
            state.retile_workspace();
            state.blur_dirty = true;
        }
    }
}

/// Handles pointer motion when the settings window header or a continuous slider is being dragged.
pub fn handle_settings_motion(state: &mut OkayState, pos: Point<f64, Logical>) -> bool {
    if let Some((kind, track)) = state.settings.dragging_slider {
        apply_slider_value(state, kind, track, pos.x.round() as i32);
        return true;
    }
    if let Some(offset) = state.settings.dragging {
        let nx = (pos.x - offset.x).round() as i32;
        let ny = (pos.y - offset.y).round() as i32;
        let min_y = state.panel.topbar_h() + 4;
        state.settings.position = Point::from((nx.max(8), ny.max(min_y)));
        return true;
    }
    false
}

/// Releases any active settings window or slider drag on mouse button release.
pub fn handle_settings_release(state: &mut OkayState) -> bool {
    if let Some((kind, _)) = state.settings.dragging_slider.take() {
        if matches!(kind, SliderKind::CursorHue | SliderKind::CursorSat | SliderKind::CursorBright) {
            save_all_prefs(state);
            crate::cursors::apply_prefs(&state.panel, true);
            return true;
        }
        if matches!(
            kind,
            SliderKind::PointerSpeed | SliderKind::TopbarHeight | SliderKind::DockIconSize
        ) {
            save_all_prefs(state);
        }
        return true;
    }
    if state.settings.dragging.is_some() {
        state.settings.dragging = None;
        return true;
    }
    false
}

/// Handles a left-click on the `OKay Settings` window. Returns `true` if consumed.
pub fn handle_settings_click(state: &mut OkayState, global_pos: Point<f64, Logical>) -> bool {
    if !state.settings.open {
        return false;
    }

    let px = global_pos.x.round() as i32;
    let py = global_pos.y.round() as i32;
    let win_rect = Rectangle::new(
        state.settings.position,
        (SETTINGS_WIDTH, SETTINGS_HEIGHT).into(),
    );

    if !rect_contains(win_rect, px, py) {
        return false;
    }

    if let Some((track, kind)) = state
        .settings
        .slider_tracks
        .iter()
        .find(|(r, _)| rect_contains(*r, px, py))
        .copied()
    {
        apply_slider_value(state, kind, track, px);
        state.settings.dragging_slider = Some((kind, track));
        return true;
    }

    let mut matched: Option<SettingsAction> = None;
    for (rect, action) in state.settings.hit_regions.iter().rev() {
        if rect_contains(*rect, px, py) {
            matched = Some(action.clone());
            break;
        }
    }

    if let Some(action) = matched {
        match action {
            SettingsAction::CloseWindow => {
                state.settings.open = false;
                state.settings.dragging = None;
                state.settings.recording_shortcut = None;
            }
            SettingsAction::CycleCursorPack(dir) => {
                let packs = &state.settings.cursor_packs;
                if !packs.is_empty() {
                    let cur = packs.iter().position(|p| p.name.eq_ignore_ascii_case(&state.panel.cursor_pack)).unwrap_or(0) as i32;
                    let next = (cur + dir).rem_euclid(packs.len() as i32) as usize;
                    state.panel.cursor_pack = packs[next].name.clone();
                    crate::cursors::apply_prefs(&state.panel, false);
                    save_all_prefs(state);
                }
            }
            SettingsAction::OpenCursorPacksFolder => {
                if let Some(dir) = crate::cursors::user_packs_dir() {
                    let _ = fs::create_dir_all(&dir);
                    crate::panel::spawn_file_manager(&state.panel.default_file_manager, &state.socket_name, Some(&dir));
                }
            }
            SettingsAction::SetCursorVariant(v) => {
                if v == "custom" && state.settings.cursor_hsv.is_none() {
                    state.settings.cursor_hsv = Some(rgb_to_hsv(state.panel.cursor_custom_rgb));
                }
                state.panel.cursor_variant = v.to_string();
                crate::cursors::apply_prefs(&state.panel, false);
                save_all_prefs(state);
            }
            SettingsAction::AdjustCursorHsv(idx, delta) => {
                let mut hsv = cursor_hsv(state);
                hsv[idx] = if idx == 0 { (hsv[0] + delta).rem_euclid(360.0) } else { (hsv[idx] + delta).clamp(0.0, 1.0) };
                set_cursor_hsv(state, hsv, true);
            }
            SettingsAction::AdjustCursorSize(delta) => {
                state.panel.cursor_size = (state.panel.cursor_size + delta).clamp(16, 64);
                crate::cursors::apply_prefs(&state.panel, false);
                save_all_prefs(state);
            }
            SettingsAction::RecordShortcut(slot) => {
                state.settings.recording_shortcut =
                    if state.settings.recording_shortcut == Some(slot) { None } else { Some(slot) };
            }
            SettingsAction::ResetShortcut(slot) => {
                state.settings.recording_shortcut = None;
                finish_shortcut_recording(state, slot, Some(slot.default_chord().to_string()));
            }
            SettingsAction::ToggleTopbarScreenshot => {
                state.panel.topbar_screenshot_button = !state.panel.topbar_screenshot_button;
                save_all_prefs(state);
            }
            SettingsAction::ToggleIconGlass => {
                state.panel.desktop_icon_glass = !state.panel.desktop_icon_glass;
                save_all_prefs(state);
            }
            SettingsAction::SelectTab(tab) => {
                state.settings.active_tab = tab;
                state.settings.wifi_password_prompt = None;
                match tab {
                    SettingsTab::Personalization => {
                        state.settings.cursor_packs = crate::cursors::discover_packs();
                    }
                    SettingsTab::Network => {
                        state.settings.refresh_wifi(false);
                    }
                    SettingsTab::Bluetooth => {
                        state.settings.refresh_bluetooth();
                    }
                    SettingsTab::Sound => {
                        crate::worker::dispatch(crate::worker::WorkerRequest::RefreshAudio);
                    }
                    SettingsTab::SystemInfo => {
                        state.settings.refresh_system_info();
                    }
                    _ => {}
                }
            }
            SettingsAction::TogglePanelPosition => {
                state.panel.panel_top = !state.panel.panel_top;
                state.retile_workspace();
                save_all_prefs(state);
            }
            SettingsAction::ToggleShowWorkspaces => {
                state.panel.show_workspaces = !state.panel.show_workspaces;
                save_all_prefs(state);
            }
            SettingsAction::ToggleDesktopIcons => {
                state.overlays.show_desktop_icons = !state.overlays.show_desktop_icons;
            }
            SettingsAction::SelectAccent(idx) => {
                state.panel.dynamic_accent = false;
                state.panel.accent_preset = idx % ACCENT_PRESETS.len();
                state.theme.active_border_color = state.panel.accent_f32();
                save_all_prefs(state);
            }
            SettingsAction::ToggleDynamicAccent => {
                state.panel.dynamic_accent = !state.panel.dynamic_accent;
                state.panel.wallpaper_accent = state.desktop.dominant_accent();
                state.theme.active_border_color = state.panel.accent_f32();
                save_all_prefs(state);
            }
            SettingsAction::ToggleDockApplications => {
                let item = crate::panel::LauncherItem::Applications;
                if state.panel.hidden_builtins.contains(&item) {
                    state.panel.hidden_builtins.retain(|h| *h != item);
                } else {
                    state.panel.hidden_builtins.push(item);
                }
                save_all_prefs(state);
            }
            SettingsAction::SetAppearanceMode(mode) => {
                state.panel.appearance_mode = mode;
                state.blur_dirty = true;
                save_all_prefs(state);
            }
            SettingsAction::SetLightMode(light) => {
                state.panel.light_mode = light;
                state.blur_dirty = true;
                save_all_prefs(state);
            }
            SettingsAction::AdjustTopbarHeight(delta) => {
                state.panel.topbar_height = (state.panel.topbar_height + delta).clamp(24, 48);
                state.retile_workspace();
                state.blur_dirty = true;
                save_all_prefs(state);
            }
            SettingsAction::AdjustDockIconSize(delta) => {
                state.panel.dock_icon_size = (state.panel.dock_icon_size + delta).clamp(28, 64);
                state.retile_workspace();
                state.blur_dirty = true;
                save_all_prefs(state);
            }
            SettingsAction::ToggleDockAutohide => {
                state.panel.dock_autohide = !state.panel.dock_autohide;
                state.retile_workspace();
                save_all_prefs(state);
            }
            SettingsAction::ResetPanelDefaults => {
                state.panel.topbar_height = 32;
                state.panel.dock_icon_size = 44;
                state.panel.dock_padding = 8;
                state.panel.dock_autohide = false;
                state.retile_workspace();
                state.blur_dirty = true;
                save_all_prefs(state);
                state.overlays.show_osd("Panels", "Reset to 32px / 44px defaults", None);
            }
            SettingsAction::SetAnimPreset(enabled, speed) => {
                state.animations.enabled = enabled;
                state.animations.speed = speed;
                save_all_prefs(state);
            }
            SettingsAction::SetTargetRefreshHz(hz) => {
                state.panel.target_refresh_hz = hz;
                save_all_prefs(state);
            }
            SettingsAction::RebuildIconCacheAndReload => {
                let cfg = state.panel.load_config_file();
                state.pointer_sensitivity = cfg.pointer_speed;
                state.natural_scroll = cfg.natural_scroll;
                state.animations.enabled = cfg.anim_enabled;
                state.animations.speed = cfg.anim_speed;
                state.animations.minimize_effect = cfg.minimize_effect;
                state.theme.active_border_color = state.panel.accent_f32();
                state.desktop.reload();
                state.retile_workspace();
                state.blur_dirty = true;
                crate::worker::dispatch(crate::worker::WorkerRequest::RebuildIconCache);
            }
            SettingsAction::AdjustCornerRadius(delta) => {
                state.panel.window_corner_radius = (state.panel.window_corner_radius + delta).clamp(0, 24);
                save_all_prefs(state);
            }
            SettingsAction::AdjustWindowOpacity(delta) => {
                state.panel.window_opacity = (state.panel.window_opacity + delta).clamp(0.5, 1.0);
                save_all_prefs(state);
            }
            SettingsAction::ToggleNightLight => {
                state.panel.night_light_enabled = !state.panel.night_light_enabled;
                save_all_prefs(state);
            }
            SettingsAction::AdjustNightLightTemp(delta) => {
                state.panel.night_light_temp = (state.panel.night_light_temp + delta).clamp(2700, 6500);
                save_all_prefs(state);
            }
            SettingsAction::AdjustScrollSpeed(delta) => {
                state.panel.scroll_speed = (state.panel.scroll_speed + delta).clamp(0.25, 3.0);
                save_all_prefs(state);
            }
            SettingsAction::AdjustKbRepeatDelay(delta) => {
                state.panel.kb_repeat_delay = (state.panel.kb_repeat_delay + delta).clamp(150, 600);
                if let Some(kb) = state.seat.get_keyboard() {
                    kb.change_repeat_info(state.panel.kb_repeat_rate, state.panel.kb_repeat_delay);
                }
                save_all_prefs(state);
            }
            SettingsAction::AdjustKbRepeatRate(delta) => {
                state.panel.kb_repeat_rate = (state.panel.kb_repeat_rate + delta).clamp(15, 60);
                if let Some(kb) = state.seat.get_keyboard() {
                    kb.change_repeat_info(state.panel.kb_repeat_rate, state.panel.kb_repeat_delay);
                }
                save_all_prefs(state);
            }
            SettingsAction::ToggleFocusFollowsMouse => {
                state.panel.focus_follows_mouse = !state.panel.focus_follows_mouse;
                save_all_prefs(state);
            }
            SettingsAction::CycleTitlebarDblClick => {
                state.panel.titlebar_dblclick_action = state.panel.titlebar_dblclick_action.next();
                save_all_prefs(state);
            }
            SettingsAction::CycleHotCorner(idx) => {
                if idx < 4 {
                    state.panel.hot_corners[idx] = state.panel.hot_corners[idx].next();
                    save_all_prefs(state);
                }
            }
            SettingsAction::AdjustHotCornerDelay(delta) => {
                state.panel.hot_corner_delay_ms = (state.panel.hot_corner_delay_ms as i32 + delta).clamp(0, 600) as u32;
                save_all_prefs(state);
            }
            SettingsAction::ToggleGameMode => {
                state.panel.game_mode = !state.panel.game_mode;
                state.animations.enabled = !state.panel.game_mode;
                state.overlays.dnd_enabled = state.panel.game_mode;
                save_all_prefs(state);
                state.overlays.show_osd(
                    "Game Mode",
                    if state.panel.game_mode { "Enabled (No Anim + DND)" } else { "Disabled" },
                    None,
                );
            }
            SettingsAction::SetPowerProfile(prof) => {
                crate::worker::dispatch(crate::worker::WorkerRequest::RunCommand {
                    program: "powerprofilesctl".to_string(),
                    args: vec!["set".to_string(), prof.to_string()],
                });
                state.overlays.show_osd("Power Profile", prof, None);
            }
            SettingsAction::ToggleAudioOveramp => {
                state.panel.audio_overamp = !state.panel.audio_overamp;
                save_all_prefs(state);
            }
            SettingsAction::CopySystemInfo => {
                let info = format!(
                    "OS: {}\nKernel: {}\nCPU: {}\nGPU: {}\nRAM: {}\nDisk: {}",
                    state.settings.os_name,
                    state.settings.kernel_ver,
                    state.settings.cpu_model,
                    state.settings.gpu_renderer,
                    state.settings.ram_summary,
                    state.settings.disk_summary,
                );
                state.overlays.push_clipboard_text(info.clone());
                state.set_compositor_clipboard(info);
                state.overlays.push_notification("System Info", "Copied hardware summary to clipboard");
            }
            SettingsAction::ToggleAnimations => {
                state.animations.enabled = !state.animations.enabled;
                save_all_prefs(state);
            }
            SettingsAction::AdjustAnimSpeed(delta) => {
                state.animations.speed = (state.animations.speed + delta).clamp(0.4, 2.5);
                save_all_prefs(state);
            }
            SettingsAction::CycleMinimizeEffect => {
                state.animations.minimize_effect = state.animations.minimize_effect.next();
                save_all_prefs(state);
            }
            SettingsAction::SetMinimizeEffect(effect) => {
                state.animations.minimize_effect = effect;
                save_all_prefs(state);
            }
            SettingsAction::SetWallpaper(key) => {
                state.panel.wallpaper = key.to_string();
                state.desktop.set_selection(key);
                if key == "custom" {
                    // Re-read wallpaper.png even when "custom" was already selected.
                    state.desktop.reload();
                }
                state.blur_dirty = true;
                state.panel.wallpaper_accent = state.desktop.dominant_accent();
                if state.panel.dynamic_accent {
                    state.theme.active_border_color = state.panel.accent_f32();
                }
                save_all_prefs(state);
            }
            SettingsAction::ReloadWallpaper => {
                state.desktop.reload();
                state.blur_dirty = true;
                state.panel.wallpaper_accent = state.desktop.dominant_accent();
                if state.panel.dynamic_accent {
                    state.theme.active_border_color = state.panel.accent_f32();
                }
                state
                    .overlays
                    .push_notification("Wallpaper", "Reloaded ~/.config/okay-de/wallpaper.png");
            }
            SettingsAction::SetDisplayScale(out_idx, new_scale) => {
                let outputs: Vec<Output> = state.space.outputs().cloned().collect();
                if let Some(out) = outputs.get(out_idx) {
                    out.change_current_state(
                        None,
                        None,
                        Some(smithay::output::Scale::Fractional(new_scale)),
                        None,
                    );
                    smithay::desktop::layer_map_for_output(out).arrange();
                    state.update_output_fractional_scales(out);
                    state.retile_workspace();
                }
            }
            SettingsAction::CycleDisplayResolution(out_idx) => {
                let outputs: Vec<Output> = state.space.outputs().cloned().collect();
                if let Some(out) = outputs.get(out_idx) {
                    let cur = out.current_mode();
                    let modes = out.modes();
                    let mut resolutions: Vec<(i32, i32)> = Vec::new();
                    for m in &modes {
                        let r = (m.size.w, m.size.h);
                        if !resolutions.contains(&r) {
                            resolutions.push(r);
                        }
                    }
                    resolutions.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)));
                    if resolutions.len() > 1 {
                        let cur_r = cur.map(|m| (m.size.w, m.size.h)).unwrap_or(resolutions[0]);
                        let pos = resolutions.iter().position(|r| *r == cur_r).unwrap_or(0);
                        let next_r = resolutions[(pos + 1) % resolutions.len()];
                        if let Some(target_mode) = modes
                            .iter()
                            .filter(|m| (m.size.w, m.size.h) == next_r)
                            .max_by_key(|m| m.refresh)
                            .copied()
                        {
                            out.change_current_state(Some(target_mode), None, None, None);
                            out.set_preferred(target_mode);
                            smithay::desktop::layer_map_for_output(out).arrange();
                            state.update_output_fractional_scales(out);
                            state.retile_workspace();
                        }
                    }
                }
            }
            SettingsAction::CycleDisplayRefresh(out_idx) => {
                let outputs: Vec<Output> = state.space.outputs().cloned().collect();
                if let Some(out) = outputs.get(out_idx) {
                    if let Some(cur) = out.current_mode() {
                        let modes = out.modes();
                        let mut matching: Vec<_> = modes
                            .iter()
                            .filter(|m| m.size == cur.size)
                            .copied()
                            .collect();
                        matching.sort_by(|a, b| b.refresh.cmp(&a.refresh));
                        matching.dedup_by_key(|m| m.refresh);
                        if matching.len() > 1 {
                            let pos = matching
                                .iter()
                                .position(|m| m.refresh == cur.refresh)
                                .unwrap_or(0);
                            let next_mode = matching[(pos + 1) % matching.len()];
                            out.change_current_state(Some(next_mode), None, None, None);
                            out.set_preferred(next_mode);
                            smithay::desktop::layer_map_for_output(out).arrange();
                            state.update_output_fractional_scales(out);
                        }
                    }
                }
            }
            SettingsAction::SwapMonitorsOrder => {
                let outputs: Vec<Output> = state.space.outputs().cloned().collect();
                if outputs.len() >= 2 {
                    let mut x_cursor = 0;
                    for out in outputs.iter().rev() {
                        let w = out
                            .current_mode()
                            .map(|m| m.size.w)
                            .unwrap_or(1920);
                        out.change_current_state(None, None, None, Some((x_cursor, 0).into()));
                        state.space.map_output(out, (x_cursor, 0));
                        x_cursor += w;
                    }
                    state.retile_workspace();
                }
            }
            SettingsAction::RefreshWifi => {
                state.settings.refresh_wifi(true);
            }
            SettingsAction::ToggleWifi(idx) => {
                if let Some(net) = state.settings.wifi_networks.get(idx).cloned() {
                    if net.in_use {
                        crate::worker::dispatch(crate::worker::WorkerRequest::DisconnectWifi {
                            ssid: net.ssid.clone(),
                        });
                        state.settings.wifi_status = format!("Disconnecting from {}...", net.ssid);
                    } else if net.security == "Open" {
                        crate::worker::dispatch(crate::worker::WorkerRequest::ConnectWifi {
                            ssid: net.ssid.clone(),
                            password: None,
                        });
                        state.settings.wifi_status = format!("Connecting to {}...", net.ssid);
                    } else {
                        state.settings.wifi_password_prompt =
                            Some((net.ssid.clone(), String::new()));
                    }
                }
            }
            SettingsAction::SubmitWifiPassword => {
                state.settings.confirm_wifi_password();
            }
            SettingsAction::CancelWifiPassword => {
                state.settings.cancel_wifi_password();
            }
            SettingsAction::ToggleBluetoothPower => {
                state.settings.bt_powered = !state.settings.bt_powered;
                let arg = if state.settings.bt_powered { "on" } else { "off" };
                crate::worker::dispatch(crate::worker::WorkerRequest::ToggleBluetoothPower {
                    enable: state.settings.bt_powered,
                });
                state.settings.bt_status = format!("Bluetooth power {}", arg);
            }
            SettingsAction::RefreshBluetooth => {
                state.settings.refresh_bluetooth();
            }
            SettingsAction::ToggleBluetoothDevice(idx) => {
                if let Some(dev) = state.settings.bt_devices.get_mut(idx) {
                    let connect = !dev.connected;
                    let sub = if connect { "connect" } else { "disconnect" };
                    crate::worker::dispatch(crate::worker::WorkerRequest::ToggleBluetoothDevice {
                        mac: dev.mac.clone(),
                        connect,
                    });
                    dev.connected = connect;
                    state.settings.bt_status = format!("{} {}...", sub, dev.name);
                }
            }
            SettingsAction::ToggleMuteOutput => {
                state.panel.toggle_mute();
                crate::worker::dispatch(crate::worker::WorkerRequest::ToggleAudioMute);
            }
            SettingsAction::ToggleMuteMic => {
                state.settings.mic_muted = !state.settings.mic_muted;
                if Command::new("wpctl")
                    .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
                    .spawn()
                    .is_err()
                {
                    let _ = Command::new("pactl")
                        .args(["set-source-mute", "@DEFAULT_SOURCE@", "toggle"])
                        .spawn();
                }
            }
            SettingsAction::SelectAudioSink(sink_id) => {
                crate::worker::dispatch(crate::worker::WorkerRequest::SetDefaultAudioSink {
                    sink_id,
                });
            }
            SettingsAction::AdjustPointerSpeed(delta) => {
                state.pointer_sensitivity = (state.pointer_sensitivity + delta).clamp(0.25, 2.50);
                save_all_prefs(state);
            }
            SettingsAction::ToggleNaturalScroll => {
                state.natural_scroll = !state.natural_scroll;
                save_all_prefs(state);
            }
            SettingsAction::TogglePointerAccel => {
                state.pointer_accel_disabled = !state.pointer_accel_disabled;
                state.panel.pointer_accel_disabled = state.pointer_accel_disabled;
                state.apply_pointer_accel_profile();
                save_all_prefs(state);
            }
            SettingsAction::CycleKeyboardLayout => {
                let layouts = ["us", "pl", "de", "fr"];
                let cur = layouts
                    .iter()
                    .position(|x| *x == state.settings.xkb_layout)
                    .unwrap_or(0);
                let next_layout = layouts[(cur + 1) % layouts.len()];
                state.settings.xkb_layout = next_layout.to_string();
                if let Some(kb) = state.seat.get_keyboard() {
                    let xkb = XkbConfig {
                        layout: next_layout,
                        ..XkbConfig::default()
                    };
                    let _ = kb.set_xkb_config(state, xkb);
                }
                save_all_prefs(state);
            }
            SettingsAction::CycleDefaultTerminal => {
                let terms = [crate::panel::OKAY_TERM, "foot", "kitty", "alacritty", "wezterm", "konsole", "xterm"];
                let cur = terms
                    .iter()
                    .position(|x| *x == state.panel.default_terminal)
                    .unwrap_or(0);
                state.panel.default_terminal = terms[(cur + 1) % terms.len()].to_string();
                save_all_prefs(state);
            }
            SettingsAction::CycleDefaultBrowser => {
                let browsers = ["firefox", "chromium", "brave", "floorp"];
                let cur = browsers
                    .iter()
                    .position(|x| *x == state.panel.default_browser)
                    .unwrap_or(0);
                state.panel.default_browser = browsers[(cur + 1) % browsers.len()].to_string();
                save_all_prefs(state);
            }
            SettingsAction::CycleDefaultFileManager => {
                let fms = [crate::panel::OKAY_FILES, "thunar", "pcmanfm", "dolphin", "nautilus", "nemo"];
                let cur = fms
                    .iter()
                    .position(|x| *x == state.panel.default_file_manager)
                    .unwrap_or(0);
                state.panel.default_file_manager = fms[(cur + 1) % fms.len()].to_string();
                save_all_prefs(state);
            }
            SettingsAction::OpenAutostartFile => {
                if let Ok(home) = std::env::var("HOME") {
                    let path = PathBuf::from(home).join(".config/okay-de/autostart.sh");
                    if let Some(p) = path.parent() {
                        let _ = fs::create_dir_all(p);
                    }
                    if !path.exists() {
                        let _ = fs::write(&path, "#!/bin/sh\n# OKay DE Autostart commands\n");
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if let Ok(meta) = fs::metadata(&path) {
                            let mut perms = meta.permissions();
                            perms.set_mode(0o755);
                            let _ = fs::set_permissions(&path, perms);
                        }
                    }
                    let _ = Command::new("xdg-open")
                        .arg(&path)
                        .env("WAYLAND_DISPLAY", &state.socket_name)
                        .spawn();
                    state
                        .overlays
                        .push_notification("Autostart Script", &format!("Opened {}", path.display()));
                }
            }
            SettingsAction::CheckUpdates => {
                state.settings.update_status = "Checking github.com/h3v3n/okay-de...".to_string();
                crate::worker::dispatch(crate::worker::WorkerRequest::CheckSystemUpdates);
            }
            SettingsAction::ToggleAdShield => {
                let next = state.adshield.toggle();
                state.panel.adshield_enabled = next;
                save_all_prefs(state);
            }
            SettingsAction::UpdateAdShieldList => {
                state.adshield.trigger_update_blocklist();
            }
            SettingsAction::FocusAdShieldInput => {
                state.settings.adshield_input_focused = true;
            }
            SettingsAction::AddAdShieldWhitelist => {
                let raw = state.settings.adshield_domain_input.trim().to_string();
                if state.adshield.add_whitelist_domain(&raw) {
                    state.settings.adshield_domain_input.clear();
                    state.panel.adshield_whitelist = state.adshield.whitelist.clone();
                    state.panel.adshield_blacklist = state.adshield.blacklist.clone();
                    save_all_prefs(state);
                }
            }
            SettingsAction::AddAdShieldBlacklist => {
                let raw = state.settings.adshield_domain_input.trim().to_string();
                if state.adshield.add_blacklist_domain(&raw) {
                    state.settings.adshield_domain_input.clear();
                    state.panel.adshield_whitelist = state.adshield.whitelist.clone();
                    state.panel.adshield_blacklist = state.adshield.blacklist.clone();
                    save_all_prefs(state);
                }
            }
            SettingsAction::RemoveAdShieldWhitelist(dom) => {
                state.adshield.remove_whitelist_domain(&dom);
                state.panel.adshield_whitelist = state.adshield.whitelist.clone();
                save_all_prefs(state);
            }
            SettingsAction::RemoveAdShieldBlacklist(dom) => {
                state.adshield.remove_blacklist_domain(&dom);
                state.panel.adshield_blacklist = state.adshield.blacklist.clone();
                save_all_prefs(state);
            }
            SettingsAction::InstallUpdates => {
                let cmd = crate::system_backends::install_system_updates_cmd();
                let preferred = crate::panel::terminal_program(&state.panel.default_terminal);
                let okay_term = crate::panel::terminal_program(crate::panel::OKAY_TERM);
                let terms = [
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
                let mut launched = false;
                for term in terms {
                    let ok = if term == "gnome-terminal" {
                        Command::new(term)
                            .args(["--", "sh", "-c", &cmd])
                            .env("WAYLAND_DISPLAY", &state.socket_name)
                            .spawn()
                            .is_ok()
                    } else {
                        Command::new(term)
                            .args(["-e", "sh", "-c", &cmd])
                            .env("WAYLAND_DISPLAY", &state.socket_name)
                            .spawn()
                            .is_ok()
                    };
                    if ok {
                        launched = true;
                        break;
                    }
                }
                state.settings.update_status = if launched {
                    "GitHub updater launched in terminal".to_string()
                } else {
                    "Could not open terminal for GitHub update".to_string()
                };
            }
        }
        return true;
    }

    let header_rect = Rectangle::new(
        state.settings.position,
        (SETTINGS_WIDTH - 40, HEADER_HEIGHT).into(),
    );
    if rect_contains(header_rect, px, py) {
        state.settings.dragging = Some(Point::from((
            global_pos.x - state.settings.position.x as f64,
            global_pos.y - state.settings.position.y as f64,
        )));
    }

    true
}

/// Renders the native 8-Tab `OKay Settings` Control Center window if open on the primary output.
pub fn render_settings_elements(
    state: &mut OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<OkayRenderElements> {
    if !state.settings.open {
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

    state.settings.hit_regions.clear();
    state.settings.slider_tracks.clear();
    let accent = state.panel.accent_rgb();
    let wx = state.settings.position.x;
    let wy = state.settings.position.y;
    let pointer_x = state.pointer_location.x.round() as i32;
    let pointer_y = state.pointer_location.y.round() as i32;

    let mut canvas = SettingsCanvas::new(SETTINGS_WIDTH, SETTINGS_HEIGHT);
    canvas.inner.fill_frosted_backdrop_panel(0, 0, SETTINGS_WIDTH, SETTINGS_HEIGHT, 18);

    let pal = canvas.pal;
    let fg_prim = pal.fg_primary();
    let fg_sec = pal.fg_secondary();

    // Translucent source-list sidebar slab + hairline divider
    let sidebar_bg = if pal.light_mode { [255, 255, 255, 110] } else { [255, 255, 255, 9] };
    canvas.inner.fill_rounded_rect_aa(6, 6, SIDEBAR_WIDTH - 4, SETTINGS_HEIGHT - 12, 13, sidebar_bg);
    canvas.fill_rect_blend(SIDEBAR_WIDTH + 2, 0, 1, SETTINGS_HEIGHT, pal.divider());

    // Top-left traffic light close button (#ff5f57)
    let close_rect = Rectangle::new((wx + 10, wy + 10).into(), (20, 20).into());
    let close_hovered = rect_contains(close_rect, pointer_x, pointer_y);
    canvas.fill_circle_aa(20.0, 20.0, 6.5, [255, 95, 87, 255]);
    if close_hovered {
        crate::icons::draw_thick_line(&mut canvas.inner, 17.6, 17.6, 22.4, 22.4, 0.7, [90, 20, 16, 230]);
        crate::icons::draw_thick_line(&mut canvas.inner, 22.4, 17.6, 17.6, 22.4, 0.7, [90, 20, 16, 230]);
    }
    state
        .settings
        .hit_regions
        .push((close_rect, SettingsAction::CloseWindow));

    // Pane title (macOS shows the selected category as the window title)
    canvas.inner.draw_text_bold_px(SIDEBAR_WIDTH + 20, 11, state.settings.active_tab.title(), 17.0, fg_prim);

    // Smoothly animated selection highlight
    let active_idx = SettingsTab::ALL
        .iter()
        .position(|t| *t == state.settings.active_tab)
        .unwrap_or(0);
    let rows_y0 = HEADER_HEIGHT + 6;
    let target_tab_y = (rows_y0 + active_idx as i32 * SIDEBAR_ROW_STEP) as f32;
    state.settings.anim_tab_y += (target_tab_y - state.settings.anim_tab_y) * 0.55;
    if (target_tab_y - state.settings.anim_tab_y).abs() < 0.5 {
        state.settings.anim_tab_y = target_tab_y;
    }
    canvas.inner.fill_rounded_rect_aa(
        10,
        state.settings.anim_tab_y.round() as i32,
        SIDEBAR_WIDTH - 12,
        SIDEBAR_ROW_H,
        7,
        [accent[0], accent[1], accent[2], 235],
    );

    for (i, tab) in SettingsTab::ALL.iter().enumerate() {
        let ty = rows_y0 + i as i32 * SIDEBAR_ROW_STEP;
        let tab_rect = Rectangle::new(
            (wx + 10, wy + ty).into(),
            (SIDEBAR_WIDTH - 12, SIDEBAR_ROW_H).into(),
        );
        let is_selected = state.settings.active_tab == *tab;
        let hovered = rect_contains(tab_rect, pointer_x, pointer_y);
        if !is_selected && hovered {
            canvas.inner.fill_rounded_rect_aa(10, ty, SIDEBAR_WIDTH - 12, SIDEBAR_ROW_H, 7, pal.pill_hover());
        }
        crate::icons::draw_settings_badge(&mut canvas.inner, 18, ty + 5, 20, tab.glyph());
        let label_fg = if is_selected { contrast_fg(accent) } else { fg_prim };
        let label = canvas.inner.ellipsize(tab.title(), 13.0, SIDEBAR_WIDTH - 62);
        canvas.inner.draw_text_px(46, ty + 8, &label, 13.0, label_fg);
        state
            .settings
            .hit_regions
            .push((tab_rect, SettingsAction::SelectTab(*tab)));
    }

    let content_x = SIDEBAR_WIDTH + 20;
    let mut cy = HEADER_HEIGHT + 14;

    match state.settings.active_tab {
        SettingsTab::Appearance => {
            let right = content_x + CARD_W - 12;
            cy -= 4;

            // ---------------- Appearance ----------------
            section_label(&mut canvas, content_x, cy, "Appearance");
            cy += 18;
            card_bg(&mut canvas, content_x, cy, CARD_W, ROW_H * 3);

            row_label(&mut canvas, content_x, cy, "Theme");
            let segs = segmented_control(
                &mut canvas,
                right,
                cy,
                84,
                &["Dark", "Light"],
                if state.panel.light_mode { 1 } else { 0 },
                pointer_local(pointer_x, pointer_y, wx, wy),
            );
            for (seg, light) in segs.into_iter().zip([false, true]) {
                state.settings.hit_regions.push((to_global(seg, wx, wy), SettingsAction::SetLightMode(light)));
            }
            card_separator(&mut canvas, content_x, cy + ROW_H, CARD_W);
            cy += ROW_H;

            // Single macOS look; "Reduce Transparency" swaps the blurred glass for opaque surfaces.
            row_label(&mut canvas, content_x, cy, "Reduce Transparency");
            let solid = state.panel.appearance_mode == crate::panel::AppearanceMode::Solid;
            toggle_right(&mut canvas, "Reduce Transparency", right, cy, solid, accent);
            let next_mode = if solid {
                crate::panel::AppearanceMode::GlassBlur
            } else {
                crate::panel::AppearanceMode::Solid
            };
            let hit = Rectangle::new((wx + content_x, wy + cy).into(), (CARD_W, ROW_H).into());
            state.settings.hit_regions.push((hit, SettingsAction::SetAppearanceMode(next_mode)));
            card_separator(&mut canvas, content_x, cy + ROW_H, CARD_W);
            cy += ROW_H;

            row_label(&mut canvas, content_x, cy, "Accent Color");
            let n = ACCENT_PRESETS.len() as i32;
            for (idx, (_, rgb, _)) in ACCENT_PRESETS.iter().enumerate() {
                let dot_cx = right - 9 - (n - 1 - idx as i32) * 26;
                let dot_cy = cy + ROW_H / 2;
                if !state.panel.dynamic_accent && state.panel.accent_preset == idx {
                    canvas.inner.fill_circle_aa(dot_cx as f32, dot_cy as f32, 10.5, [rgb[0], rgb[1], rgb[2], 150]);
                    canvas.inner.fill_circle_aa(dot_cx as f32, dot_cy as f32, 9.0, if pal.light_mode { [255, 255, 255, 255] } else { [28, 30, 42, 255] });
                }
                canvas.inner.fill_circle_aa(dot_cx as f32, dot_cy as f32, 7.0, [rgb[0], rgb[1], rgb[2], 255]);
                let hit = Rectangle::new((wx + dot_cx - 13, wy + cy).into(), (26, ROW_H).into());
                state.settings.hit_regions.push((hit, SettingsAction::SelectAccent(idx)));
            }
            cy += ROW_H + 14;

            // ---------------- Wallpaper ----------------
            section_label(&mut canvas, content_x, cy, "Wallpaper");
            cy += 18;
            let has_custom = crate::desktop::custom_wallpaper_path().is_some_and(|p| p.is_file());
            let mut choices: Vec<(&'static str, &'static str)> = crate::desktop::BuiltinWallpaper::ALL
                .iter()
                .map(|w| (w.key(), w.label()))
                .collect();
            if has_custom {
                choices.push(("custom", "Custom"));
            }
            // Empty selection = automatic (custom image if present, otherwise Aurora).
            let active_key = match state.panel.wallpaper.as_str() {
                "" if has_custom => "custom",
                "" => "aurora",
                k => k,
            };
            let (thumb_w, thumb_h, thumb_gap) = (60, 38, 8);
            let card_h = 14 + thumb_h + 22;
            card_bg(&mut canvas, content_x, cy, CARD_W, card_h);
            let n = choices.len() as i32;
            let row_w = n * thumb_w + (n - 1) * thumb_gap;
            let mut tx = content_x + (CARD_W - row_w) / 2;
            let ty = cy + 12;
            let ptr = pointer_local(pointer_x, pointer_y, wx, wy);
            for (key, label) in choices {
                let selected = key == active_key;
                let hovered = local_contains((tx - 3, ty - 3, thumb_w + 6, thumb_h + 20), ptr);
                if selected {
                    canvas.inner.fill_rounded_rect_aa(tx - 3, ty - 3, thumb_w + 6, thumb_h + 6, 9, [accent[0], accent[1], accent[2], 255]);
                } else if hovered {
                    canvas.inner.fill_rounded_rect_aa(tx - 3, ty - 3, thumb_w + 6, thumb_h + 6, 9, pal.pill_hover());
                }
                match crate::desktop::wallpaper_thumbnail(key, thumb_w, thumb_h) {
                    Some(px) => blit_rounded_rgba(&mut canvas.inner, tx, ty, thumb_w, thumb_h, 6, &px),
                    None => canvas.inner.fill_rounded_rect_aa(tx, ty, thumb_w, thumb_h, 6, pal.pill_hover()),
                }
                let lw = canvas.measure_text_px(label, 11.0);
                let lfg = if selected { fg_prim } else { fg_sec };
                canvas.inner.draw_text_px(tx + (thumb_w - lw) / 2, ty + thumb_h + 6, label, 11.0, lfg);
                let hit = Rectangle::new((wx + tx - 3, wy + ty - 3).into(), (thumb_w + 6, thumb_h + 22).into());
                state.settings.hit_regions.push((hit, SettingsAction::SetWallpaper(key)));
                tx += thumb_w + thumb_gap;
            }
            cy += card_h + 14;

            // ---------------- Desktop & Dock ----------------
            section_label(&mut canvas, content_x, cy, "Desktop & Dock");
            cy += 18;
            card_bg(&mut canvas, content_x, cy, CARD_W, ROW_H * 6);

            let tb_h = state.panel.topbar_h();
            let tb_norm = ((tb_h - 24) as f64 / 24.0).clamp(0.0, 1.0);
            slider_row(
                &mut canvas,
                &mut state.settings,
                (content_x, cy, wx, wy),
                "Menu Bar Height",
                &format!("{} px", tb_h),
                tb_norm,
                accent,
                SliderKind::TopbarHeight,
                SettingsAction::AdjustTopbarHeight(-2),
                SettingsAction::AdjustTopbarHeight(2),
            );
            card_separator(&mut canvas, content_x, cy + ROW_H, CARD_W);
            cy += ROW_H;

            let dk_sz = state.panel.dock_icon_sz();
            let dk_norm = ((dk_sz - 28) as f64 / 36.0).clamp(0.0, 1.0);
            slider_row(
                &mut canvas,
                &mut state.settings,
                (content_x, cy, wx, wy),
                "Dock Size",
                &format!("{} px", dk_sz),
                dk_norm,
                accent,
                SliderKind::DockIconSize,
                SettingsAction::AdjustDockIconSize(-2),
                SettingsAction::AdjustDockIconSize(2),
            );
            card_separator(&mut canvas, content_x, cy + ROW_H, CARD_W);
            cy += ROW_H;

            let toggles = [
                ("Automatically Hide the Dock", state.panel.dock_autohide, SettingsAction::ToggleDockAutohide),
                (
                    "Show Applications Icon in Dock",
                    !state.panel.hidden_builtins.contains(&crate::panel::LauncherItem::Applications),
                    SettingsAction::ToggleDockApplications,
                ),
                ("Show Desktop Icons", state.overlays.show_desktop_icons, SettingsAction::ToggleDesktopIcons),
                ("Show Desktops in Menu Bar", state.panel.show_workspaces, SettingsAction::ToggleShowWorkspaces),
            ];
            let toggle_count = toggles.len();
            for (ti, (label, on, action)) in toggles.into_iter().enumerate() {
                row_label(&mut canvas, content_x, cy, label);
                toggle_right(&mut canvas, label, right, cy, on, accent);
                let hit = Rectangle::new((wx + content_x, wy + cy).into(), (CARD_W, ROW_H).into());
                state.settings.hit_regions.push((hit, action));
                if ti + 1 < toggle_count {
                    card_separator(&mut canvas, content_x, cy + ROW_H, CARD_W);
                }
                cy += ROW_H;
            }
            cy += 14;

            // ---------------- Animations ----------------
            section_label(&mut canvas, content_x, cy, "Animations");
            cy += 18;
            card_bg(&mut canvas, content_x, cy, CARD_W, ROW_H * 2);

            row_label(&mut canvas, content_x, cy, "Minimize Effect");
            let effects = [
                crate::animation::MinimizeEffect::MagicLamp,
                crate::animation::MinimizeEffect::ScaleGlide,
                crate::animation::MinimizeEffect::Off,
            ];
            let sel = effects
                .iter()
                .position(|e| *e == state.animations.minimize_effect)
                .unwrap_or(0);
            let effect_labels = effects.map(|e| e.label());
            let segs = segmented_control(
                &mut canvas,
                right,
                cy,
                72,
                &effect_labels,
                sel,
                pointer_local(pointer_x, pointer_y, wx, wy),
            );
            for (seg, effect) in segs.into_iter().zip(effects) {
                state.settings.hit_regions.push((to_global(seg, wx, wy), SettingsAction::SetMinimizeEffect(effect)));
            }
            card_separator(&mut canvas, content_x, cy + ROW_H, CARD_W);
            cy += ROW_H;

            let max_refresh_mhz = state
                .space
                .outputs()
                .filter_map(|o| o.current_mode())
                .map(|m| m.refresh)
                .max()
                .unwrap_or(60_000);
            row_label(&mut canvas, content_x, cy, "Animation Speed");
            let sync_lbl = format!("Synced to {:.0} Hz", max_refresh_mhz as f64 / 1000.0);
            let lw = canvas.measure_text_px("Animation Speed", 13.0);
            canvas.inner.draw_text_px(content_x + 14 + lw + 10, cy + (ROW_H - 12) / 2, &sync_lbl, 11.5, fg_sec);
            let (minus, plus) = stepper(&mut canvas, right, cy);
            let spd_txt = format!("{:.2}×", state.animations.speed);
            let sw = canvas.measure_text_px(&spd_txt, 12.5);
            canvas.inner.draw_text_px(minus.0 - 10 - sw, cy + (ROW_H - 13) / 2, &spd_txt, 12.5, fg_prim);
            state.settings.hit_regions.push((to_global(minus, wx, wy), SettingsAction::AdjustAnimSpeed(-0.25)));
            state.settings.hit_regions.push((to_global(plus, wx, wy), SettingsAction::AdjustAnimSpeed(0.25)));
            cy += ROW_H + 14;

            // Footer actions (right-aligned)
            let b2_w = 132;
            let b1_w = 132;
            let b2_x = content_x + CARD_W - b2_w;
            let b1_x = b2_x - 8 - b1_w;
            let ptr = pointer_local(pointer_x, pointer_y, wx, wy);
            push_button(&mut canvas, &mut state.settings, (b1_x, cy, b1_w, 26), (wx, wy), ptr, "Reload Wallpaper", SettingsAction::ReloadWallpaper);
            push_button(&mut canvas, &mut state.settings, (b2_x, cy, b2_w, 26), (wx, wy), ptr, "Restore Defaults", SettingsAction::ResetPanelDefaults);
        }

        SettingsTab::Personalization => {
            draw_personalization_tab(state, &mut canvas, content_x, cy - 4, (wx, wy), (pointer_x, pointer_y), accent);
        }

        SettingsTab::Displays => {
            section_label(&mut canvas, content_x, cy, "Arrangement");
            cy += 24;

            let outputs: Vec<Output> = state.space.outputs().cloned().collect();
            let multi_lbl = if outputs.len() > 1 {
                format!("{} displays connected", outputs.len())
            } else {
                "1 display connected".to_string()
            };
            canvas.fill_rounded_rect_aa(
                content_x,
                cy,
                506,
                26,
                6,
                if outputs.len() > 1 {
                    [accent[0], accent[1], accent[2], 42]
                } else {
                    [255, 255, 255, 14]
                },
            );
            canvas.draw_text_px(content_x + 12, cy + 6, &multi_lbl, 12.0, [226, 232, 248, 255]);
            cy += 34;

            for (idx, out) in outputs.iter().take(2).enumerate() {
                let geo = state.space.output_geometry(out).unwrap_or_default();
                let cur_scale = out.current_scale().fractional_scale();
                let cur_mode = out.current_mode();
                let modes = out.modes();

                let mut resolutions: Vec<(i32, i32)> = Vec::new();
                let mut refreshes: Vec<i32> = Vec::new();
                for m in &modes {
                    let r = (m.size.w, m.size.h);
                    if !resolutions.contains(&r) {
                        resolutions.push(r);
                    }
                    if let Some(cm) = cur_mode {
                        if m.size == cm.size && !refreshes.contains(&m.refresh) {
                            refreshes.push(m.refresh);
                        }
                    }
                }

                let refresh_hz = cur_mode.map(|m| m.refresh as f64 / 1000.0).unwrap_or(60.0);
                let has_multi_res = resolutions.len() > 1;
                let has_multi_hz = refreshes.len() > 1;
                let card_h = if has_multi_res || has_multi_hz { 112 } else { 78 };

                canvas.fill_rounded_rect_aa(content_x, cy, 506, card_h, 8, [28, 28, 44, 245]);
                let title = format!(
                    "Display {}: {}  ·  {}×{} @ {:.0} Hz  ·  at {}, {}",
                    idx + 1,
                    out.name(),
                    geo.size.w,
                    geo.size.h,
                    refresh_hz,
                    geo.loc.x,
                    geo.loc.y
                );
                canvas.draw_text_px(content_x + 14, cy + 10, &title, 13.0, [238, 240, 252, 255]);

                canvas.draw_text_px(content_x + 14, cy + 44, "Scale", 12.0, [175, 180, 205, 255]);
                for (si, s_val) in [1.0, 1.25, 1.5, 2.0].into_iter().enumerate() {
                    let sx = content_x + 96 + si as i32 * 76;
                    let s_rect = Rectangle::new((wx + sx, wy + cy + 38).into(), (68, 28).into());
                    let is_cur = (cur_scale - s_val).abs() < 0.05;
                    let bg = if is_cur {
                        [accent[0], accent[1], accent[2], 255]
                    } else {
                        [44, 44, 66, 255]
                    };
                    let fg = if is_cur { [16, 16, 24, 255] } else { [230, 232, 246, 255] };
                    canvas.fill_rounded_rect_aa(sx, cy + 38, 68, 28, 5, bg);
                    canvas.draw_text_px(sx + 14, cy + 44, &format!("{:.2}x", s_val), 12.0, fg);
                    state
                        .settings
                        .hit_regions
                        .push((s_rect, SettingsAction::SetDisplayScale(idx, s_val)));
                }

                if has_multi_res || has_multi_hz {
                    let ry = cy + 74;
                    if has_multi_res {
                        let res_rect = Rectangle::new((wx + content_x + 14, wy + ry).into(), (228, 28).into());
                        canvas.fill_rounded_rect_aa(content_x + 14, ry, 228, 28, 6, [44, 44, 66, 255]);
                        let r_lbl = format!("Resolution: {}×{}", geo.size.w, geo.size.h);
                        canvas.draw_text_px(content_x + 24, ry + 7, &r_lbl, 11.5, [234, 238, 250, 255]);
                        state
                            .settings
                            .hit_regions
                            .push((res_rect, SettingsAction::CycleDisplayResolution(idx)));
                    }
                    if has_multi_hz {
                        let hx = if has_multi_res { content_x + 254 } else { content_x + 14 };
                        let hz_rect = Rectangle::new((wx + hx, wy + ry).into(), (238, 28).into());
                        canvas.fill_rounded_rect_aa(hx, ry, 238, 28, 6, [44, 44, 66, 255]);
                        let h_lbl = format!("Refresh Rate: {:.0} Hz", refresh_hz);
                        canvas.draw_text_px(hx + 12, ry + 7, &h_lbl, 11.5, [234, 238, 250, 255]);
                        state
                            .settings
                            .hit_regions
                            .push((hz_rect, SettingsAction::CycleDisplayRefresh(idx)));
                    }
                }
                cy += card_h + 10;
            }

            if outputs.len() >= 2 {
                let swap_rect = Rectangle::new((wx + content_x, wy + cy).into(), (280, 34).into());
                canvas.fill_rounded_rect_aa(content_x, cy, 280, 34, 6, [44, 44, 68, 255]);
                canvas.draw_text_px(
                    content_x + 16,
                    cy + 9,
                    "Swap Display Order",
                    13.0,
                    [238, 240, 252, 255],
                );
                state
                    .settings
                    .hit_regions
                    .push((swap_rect, SettingsAction::SwapMonitorsOrder));
                cy += 42;
            }

            // Night Light (Warm Color Temperature 2700K - 6500K)
            let nl_btn = Rectangle::new((wx + content_x, wy + cy).into(), (240, 32).into());
            let nl_lbl = if state.panel.night_light_enabled {
                format!("Night Light: On · {} K", state.panel.night_light_temp)
            } else {
                format!("Night Light: Off · {} K", state.panel.night_light_temp)
            };
            draw_setting_button(&mut canvas, content_x, cy, 240, 32, &nl_lbl, state.panel.night_light_enabled, accent);
            state.settings.hit_regions.push((nl_btn, SettingsAction::ToggleNightLight));

            let nl_dec = Rectangle::new((wx + content_x + 250, wy + cy).into(), (122, 32).into());
            canvas.fill_rounded_rect_aa(content_x + 250, cy, 122, 32, 6, [44, 46, 68, 255]);
            canvas.draw_text_px(content_x + 266, cy + 8, "Warmer", 11.5, [238, 240, 252, 255]);
            state.settings.hit_regions.push((nl_dec, SettingsAction::AdjustNightLightTemp(-300)));

            let nl_inc = Rectangle::new((wx + content_x + 380, wy + cy).into(), (126, 32).into());
            canvas.fill_rounded_rect_aa(content_x + 380, cy, 126, 32, 6, [44, 46, 68, 255]);
            canvas.draw_text_px(content_x + 398, cy + 8, "Cooler", 11.5, [238, 240, 252, 255]);
            state.settings.hit_regions.push((nl_inc, SettingsAction::AdjustNightLightTemp(300)));
        }

        SettingsTab::Network => {
            section_label(&mut canvas, content_x, cy, "Networks");
            cy += 28;

            canvas.draw_text_px(
                content_x,
                cy,
                &state.settings.wifi_status,
                13.0,
                [200, 205, 225, 255],
            );

            let scan_rect = Rectangle::new((wx + content_x + 380, wy + cy - 6).into(), (126, 28).into());
            canvas.fill_rounded_rect_aa(content_x + 380, cy - 6, 126, 28, 5, [48, 48, 72, 255]);
            canvas.draw_text_px(
                content_x + 394,
                cy,
                "Scan",
                12.5,
                [accent[0], accent[1], accent[2], 255],
            );
            state
                .settings
                .hit_regions
                .push((scan_rect, SettingsAction::RefreshWifi));
            cy += 34;

            if let Some((ref target_ssid, ref pw_buf)) = state.settings.wifi_password_prompt {
                canvas.fill_rounded_rect_aa(content_x, cy, 506, 46, 8, [accent[0], accent[1], accent[2], 36]);
                let title = format!("Password for {}:", target_ssid);
                canvas.draw_text_px(content_x + 12, cy + 6, &title, 11.5, [226, 232, 248, 255]);
                let masked = if pw_buf.is_empty() {
                    "Enter password".to_string()
                } else {
                    "*".repeat(pw_buf.chars().count().min(28))
                };
                canvas.draw_text_px(content_x + 12, cy + 23, &masked, 12.5, [246, 248, 255, 255]);

                let ok_rect = Rectangle::new((wx + content_x + 344, wy + cy + 9).into(), (74, 28).into());
                canvas.fill_rounded_rect_aa(content_x + 344, cy + 9, 74, 28, 6, [accent[0], accent[1], accent[2], 235]);
                canvas.draw_text_raw(content_x + 356, cy + 15, "Join", 12.0, contrast_fg(accent));
                state.settings.hit_regions.push((ok_rect, SettingsAction::SubmitWifiPassword));

                let can_rect = Rectangle::new((wx + content_x + 424, wy + cy + 9).into(), (72, 28).into());
                canvas.fill_rounded_rect_aa(content_x + 424, cy + 9, 72, 28, 6, [64, 68, 88, 245]);
                canvas.draw_text_px(content_x + 436, cy + 15, "Cancel", 12.0, [240, 242, 252, 255]);
                state.settings.hit_regions.push((can_rect, SettingsAction::CancelWifiPassword));
                cy += 54;
            }

            if state.settings.wifi_networks.is_empty() {
                canvas.fill_rounded_rect_aa(content_x, cy, 506, 64, 6, [28, 28, 42, 240]);
                canvas.draw_text_px(
                    content_x + 14,
                    cy + 22,
                    "No networks found. Click Scan to search again.",
                    13.0,
                    [165, 170, 195, 255],
                );
            } else {
                for (idx, net) in state.settings.wifi_networks.iter().take(6).enumerate() {
                    let row_y = cy + idx as i32 * 46;
                    let row_bg = if net.in_use {
                        [42, 52, 68, 250]
                    } else {
                        [30, 30, 46, 240]
                    };
                    canvas.fill_rounded_rect_aa(content_x, row_y, 506, 40, 6, row_bg);

                    let ssid_line = format!("{}  ({}%  /  {})", net.ssid, net.signal, net.security);
                    canvas.draw_text_px(
                        content_x + 14,
                        row_y + 11,
                        &ssid_line,
                        13.5,
                        [238, 240, 252, 255],
                    );

                    let btn_rect = Rectangle::new(
                        (wx + content_x + 396, wy + row_y + 6).into(),
                        (98, 28).into(),
                    );
                    let (btn_bg, btn_label) = if net.in_use {
                        ([175, 62, 86, 255], "Disconnect")
                    } else {
                        ([52, 86, 72, 255], "Connect")
                    };
                    canvas.fill_rounded_rect_aa(content_x + 396, row_y + 6, 98, 28, 5, btn_bg);
                    canvas.draw_text_px(
                        content_x + 410,
                        row_y + 11,
                        btn_label,
                        12.5,
                        [245, 246, 252, 255],
                    );
                    state
                        .settings
                        .hit_regions
                        .push((btn_rect, SettingsAction::ToggleWifi(idx)));
                }
            }
        }

        SettingsTab::Bluetooth => {
            section_label(&mut canvas, content_x, cy, "Devices");
            cy += 30;

            let pwr_rect = Rectangle::new((wx + content_x, wy + cy).into(), (340, 34).into());
            let pwr_lbl = if state.settings.bt_powered {
                "Bluetooth: On"
            } else {
                "Bluetooth: Off"
            };
            draw_setting_button(
                &mut canvas,
                content_x,
                cy,
                340,
                34,
                pwr_lbl,
                state.settings.bt_powered,
                accent,
            );
            state
                .settings
                .hit_regions
                .push((pwr_rect, SettingsAction::ToggleBluetoothPower));

            let scan_rect = Rectangle::new((wx + content_x + 356, wy + cy).into(), (150, 34).into());
            canvas.fill_rounded_rect_aa(content_x + 356, cy, 150, 34, 6, [48, 48, 72, 255]);
            canvas.draw_text_px(
                content_x + 376,
                cy + 9,
                "Scan",
                13.0,
                [accent[0], accent[1], accent[2], 255],
            );
            state
                .settings
                .hit_regions
                .push((scan_rect, SettingsAction::RefreshBluetooth));
            cy += 46;

            canvas.draw_text_px(content_x, cy, &state.settings.bt_status, 13.0, [195, 200, 222, 255]);
            cy += 28;

            if state.settings.bt_devices.is_empty() {
                canvas.fill_rounded_rect_aa(content_x, cy, 506, 60, 6, [28, 28, 42, 240]);
                canvas.draw_text_px(
                    content_x + 14,
                    cy + 20,
                    "No devices found. Click Scan to search again.",
                    13.0,
                    [165, 170, 195, 255],
                );
            } else {
                for (idx, dev) in state.settings.bt_devices.iter().take(5).enumerate() {
                    let ry = cy + idx as i32 * 44;
                    canvas.fill_rounded_rect_aa(content_x, ry, 506, 38, 6, [30, 30, 46, 240]);
                    let line = format!("{}  ({})", dev.name, dev.mac);
                    canvas.draw_text_px(content_x + 14, ry + 10, &line, 13.0, [238, 240, 252, 255]);

                    let b_rect = Rectangle::new((wx + content_x + 396, wy + ry + 5).into(), (98, 28).into());
                    let b_lbl = if dev.connected { "Disconnect" } else { "Connect" };
                    canvas.fill_rounded_rect_aa(content_x + 396, ry + 5, 98, 28, 5, [48, 72, 86, 255]);
                    canvas.draw_text_px(content_x + 412, ry + 10, b_lbl, 12.0, [242, 244, 252, 255]);
                    state
                        .settings
                        .hit_regions
                        .push((b_rect, SettingsAction::ToggleBluetoothDevice(idx)));
                }
            }
        }

        SettingsTab::Sound => {
            section_label(&mut canvas, content_x, cy, "Output & Input");
            cy += 32;

            canvas.draw_text_px(
                content_x,
                cy,
                &format!("Output Device: {}", state.settings.audio_sink_name),
                13.0,
                [195, 200, 222, 255],
            );
            cy += 30;

            // Master Output Volume Slider
            let out_lbl = format!(
                "Output Volume: {}% {}",
                state.panel.volume_percent,
                if state.panel.volume_muted { "(Muted)" } else { "" }
            );
            canvas.draw_text_px(content_x, cy, &out_lbl, 14.0, [238, 240, 252, 255]);
            cy += 24;

            let bar_w = 380;
            canvas.fill_rounded_rect_aa(content_x, cy + 8, bar_w, 12, 6, [28, 28, 42, 255]);
            let fill_w = ((state.panel.volume_percent as f32 / 100.0) * bar_w as f32).round() as i32;
            if fill_w > 2 {
                canvas.fill_rounded_rect_aa(
                    content_x,
                    cy + 8,
                    fill_w.max(6),
                    12,
                    6,
                    [accent[0], accent[1], accent[2], 255],
                );
            }
            let knob_x = (content_x + fill_w.clamp(6, bar_w - 6)) as f32;
            canvas.fill_circle_aa(knob_x, (cy + 14) as f32, 9.5, [accent[0], accent[1], accent[2], 235]);
            canvas.fill_circle_aa(knob_x, (cy + 14) as f32, 7.0, [248, 250, 255, 255]);
            let out_track = Rectangle::new((wx + content_x, wy + cy).into(), (bar_w, 28).into());
            state
                .settings
                .slider_tracks
                .push((out_track, SliderKind::OutputVol));

            let mute_rect = Rectangle::new((wx + content_x + 396, wy + cy).into(), (110, 28).into());
            let mute_lbl = if state.panel.volume_muted { "Unmute" } else { "Mute" };
            canvas.fill_rounded_rect_aa(content_x + 396, cy, 110, 28, 5, [48, 48, 72, 255]);
            canvas.draw_text_px(content_x + 414, cy + 6, mute_lbl, 12.5, [238, 240, 252, 255]);
            state
                .settings
                .hit_regions
                .push((mute_rect, SettingsAction::ToggleMuteOutput));
            cy += 50;

            // Microphone Input Volume Slider
            let mic_lbl = format!(
                "Input Level: {}% {}",
                state.settings.mic_volume,
                if state.settings.mic_muted { "(Muted)" } else { "" }
            );
            canvas.draw_text_px(content_x, cy, &mic_lbl, 14.0, [238, 240, 252, 255]);
            cy += 24;

            canvas.fill_rounded_rect_aa(content_x, cy + 8, bar_w, 12, 6, [28, 28, 42, 255]);
            let mfill_w = ((state.settings.mic_volume as f32 / 100.0) * bar_w as f32).round() as i32;
            if mfill_w > 2 {
                canvas.fill_rounded_rect_aa(
                    content_x,
                    cy + 8,
                    mfill_w.max(6),
                    12,
                    6,
                    [accent[0], accent[1], accent[2], 255],
                );
            }
            let mknob_x = (content_x + mfill_w.clamp(6, bar_w - 6)) as f32;
            canvas.fill_circle_aa(mknob_x, (cy + 14) as f32, 9.5, [accent[0], accent[1], accent[2], 235]);
            canvas.fill_circle_aa(mknob_x, (cy + 14) as f32, 7.0, [248, 250, 255, 255]);
            let mic_track = Rectangle::new((wx + content_x, wy + cy).into(), (bar_w, 28).into());
            state
                .settings
                .slider_tracks
                .push((mic_track, SliderKind::MicVol));

            let mmute_rect = Rectangle::new((wx + content_x + 396, wy + cy).into(), (110, 28).into());
            let mmute_lbl = if state.settings.mic_muted { "Unmute Mic" } else { "Mute Mic" };
            canvas.fill_rounded_rect_aa(content_x + 396, cy, 110, 28, 5, [48, 48, 72, 255]);
            canvas.draw_text_px(content_x + 412, cy + 6, mmute_lbl, 12.5, [238, 240, 252, 255]);
            state
                .settings
                .hit_regions
                .push((mmute_rect, SettingsAction::ToggleMuteMic));
            cy += 44;

            canvas.draw_text_px(content_x, cy, "Output Devices", 13.5, [222, 226, 244, 255]);
            cy += 22;
            if state.settings.audio_sinks.is_empty() {
                canvas.fill_rounded_rect_aa(content_x, cy, 506, 36, 7, [28, 28, 42, 240]);
                canvas.draw_text_px(
                    content_x + 12,
                    cy + 10,
                    "Default output device",
                    12.5,
                    [168, 174, 200, 240],
                );
            } else {
                for sink in state.settings.audio_sinks.iter().take(3) {
                    let s_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 32).into());
                    let bg = if sink.is_default {
                        [accent[0], accent[1], accent[2], 52]
                    } else if rect_contains(s_rect, pointer_x, pointer_y) {
                        [255, 255, 255, 24]
                    } else {
                        [28, 28, 42, 240]
                    };
                    canvas.fill_rounded_rect_aa(content_x, cy, 506, 32, 7, bg);
                    let lbl = truncate_with_ellipsis(&canvas, &sink.name, 12.5, 410);
                    canvas.draw_text_px(content_x + 12, cy + 8, &lbl, 12.5, [238, 240, 252, 255]);
                    if sink.is_default {
                        canvas.draw_text_px(content_x + 440, cy + 9, "Active", 11.5, [accent[0], accent[1], accent[2], 255]);
                    }
                    state
                        .settings
                        .hit_regions
                        .push((s_rect, SettingsAction::SelectAudioSink(sink.id.clone())));
                    cy += 36;
                }
            }
        }

        SettingsTab::MouseKeyboard => {
            section_label(&mut canvas, content_x, cy, "Pointer & Keyboard");
            cy += 30;

            let speed_label = format!(
                "Pointer Speed: {:.2}×",
                state.pointer_sensitivity
            );
            canvas.draw_text_px(content_x, cy, &speed_label, 14.0, [235, 238, 250, 255]);
            cy += 24;

            let dec_rect = Rectangle::new((wx + content_x, wy + cy).into(), (36, 30).into());
            canvas.fill_rounded_rect_aa(content_x, cy, 36, 30, 5, [44, 44, 66, 255]);
            canvas.draw_text_px(content_x + 14, cy + 6, "-", 15.0, [240, 242, 252, 255]);
            state
                .settings
                .hit_regions
                .push((dec_rect, SettingsAction::AdjustPointerSpeed(-0.15)));

            let bar_x = content_x + 46;
            let bar_w = 360;
            canvas.fill_rounded_rect_aa(bar_x, cy + 9, bar_w, 12, 6, [28, 28, 42, 255]);
            let norm = ((state.pointer_sensitivity - 0.25) / (2.50 - 0.25)).clamp(0.0, 1.0);
            let fill_w = (norm * bar_w as f64).round() as i32;
            if fill_w > 2 {
                canvas.fill_rounded_rect_aa(
                    bar_x,
                    cy + 9,
                    fill_w.max(6),
                    12,
                    6,
                    [accent[0], accent[1], accent[2], 255],
                );
            }
            let pknob_x = (bar_x + fill_w.clamp(6, bar_w - 6)) as f32;
            canvas.fill_circle_aa(pknob_x, (cy + 15) as f32, 9.5, [accent[0], accent[1], accent[2], 235]);
            canvas.fill_circle_aa(pknob_x, (cy + 15) as f32, 7.0, [248, 250, 255, 255]);
            let speed_track = Rectangle::new((wx + bar_x, wy + cy).into(), (bar_w, 30).into());
            state
                .settings
                .slider_tracks
                .push((speed_track, SliderKind::PointerSpeed));

            let inc_rect = Rectangle::new((wx + bar_x + bar_w + 10, wy + cy).into(), (36, 30).into());
            canvas.fill_rounded_rect_aa(bar_x + bar_w + 10, cy, 36, 30, 5, [44, 44, 66, 255]);
            canvas.draw_text_px(bar_x + bar_w + 22, cy + 6, "+", 15.0, [240, 242, 252, 255]);
            state
                .settings
                .hit_regions
                .push((inc_rect, SettingsAction::AdjustPointerSpeed(0.15)));
            cy += 42;

            let nat_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 34).into());
            let nat_label = if state.natural_scroll {
                "Natural Scrolling: On"
            } else {
                "Natural Scrolling: Off"
            };
            draw_setting_button(
                &mut canvas,
                content_x,
                cy,
                506,
                34,
                nat_label,
                state.natural_scroll,
                accent,
            );
            state
                .settings
                .hit_regions
                .push((nat_rect, SettingsAction::ToggleNaturalScroll));
            cy += 42;

            let accel_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 34).into());
            let accel_label = if state.pointer_accel_disabled {
                "Pointer Acceleration: Off"
            } else {
                "Pointer Acceleration: On"
            };
            draw_setting_button(
                &mut canvas,
                content_x,
                cy,
                506,
                34,
                accel_label,
                state.pointer_accel_disabled,
                accent,
            );
            state
                .settings
                .hit_regions
                .push((accel_rect, SettingsAction::TogglePointerAccel));
            cy += 42;

            let kb_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 34).into());
            let kb_label = format!(
                "Keyboard Layout: {}",
                state.settings.xkb_layout.to_uppercase()
            );
            draw_setting_button(&mut canvas, content_x, cy, 506, 34, &kb_label, true, accent);
            state
                .settings
                .hit_regions
                .push((kb_rect, SettingsAction::CycleKeyboardLayout));
            cy += 40;

            // Scroll Speed + Keyboard Repeat Delay / Rate (applied live to Smithay)
            let ss_lbl = format!("Scroll Speed: {:.2}x", state.panel.scroll_speed);
            canvas.draw_text_px(content_x, cy + 4, &ss_lbl, 12.0, [225, 228, 245, 255]);
            let ss_dec = Rectangle::new((wx + content_x + 170, wy + cy).into(), (32, 24).into());
            canvas.fill_rounded_rect_aa(content_x + 170, cy, 32, 24, 5, [44, 46, 68, 255]);
            canvas.draw_text_px(content_x + 182, cy + 4, "-", 13.0, [240, 242, 252, 255]);
            state.settings.hit_regions.push((ss_dec, SettingsAction::AdjustScrollSpeed(-0.25)));
            let ss_inc = Rectangle::new((wx + content_x + 208, wy + cy).into(), (32, 24).into());
            canvas.fill_rounded_rect_aa(content_x + 208, cy, 32, 24, 5, [44, 46, 68, 255]);
            canvas.draw_text_px(content_x + 219, cy + 4, "+", 13.0, [240, 242, 252, 255]);
            state.settings.hit_regions.push((ss_inc, SettingsAction::AdjustScrollSpeed(0.25)));

            let rp_lbl = format!("Repeat: {}ms / {}/s", state.panel.kb_repeat_delay, state.panel.kb_repeat_rate);
            canvas.draw_text_px(content_x + 252, cy + 4, &rp_lbl, 12.0, [225, 228, 245, 255]);
            let dl_dec = Rectangle::new((wx + content_x + 420, wy + cy).into(), (38, 24).into());
            canvas.fill_rounded_rect_aa(content_x + 420, cy, 38, 24, 5, [44, 46, 68, 255]);
            canvas.draw_text_px(content_x + 426, cy + 4, "-ms", 11.0, [240, 242, 252, 255]);
            state.settings.hit_regions.push((dl_dec, SettingsAction::AdjustKbRepeatDelay(-25)));
            let rt_inc = Rectangle::new((wx + content_x + 464, wy + cy).into(), (42, 24).into());
            canvas.fill_rounded_rect_aa(content_x + 464, cy, 42, 24, 5, [44, 46, 68, 255]);
            canvas.draw_text_px(content_x + 469, cy + 4, "+rate", 11.0, [240, 242, 252, 255]);
            state.settings.hit_regions.push((rt_inc, SettingsAction::AdjustKbRepeatRate(5)));
            cy += 34;

            canvas.draw_text_px(
                content_x,
                cy,
                "Input Devices",
                13.0,
                [accent[0], accent[1], accent[2], 255],
            );
            cy += 22;
            for dev in state.settings.input_devices.iter().take(4) {
                canvas.fill_rounded_rect_aa(content_x, cy, 506, 25, 4, [28, 28, 42, 235]);
                canvas.draw_text_px(content_x + 10, cy + 5, dev, 12.0, [215, 218, 236, 255]);
                cy += 28;
            }
        }

        SettingsTab::DefaultApps => {
            section_label(&mut canvas, content_x, cy, "Default Applications");
            cy += 32;

            let term_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 36).into());
            let term_lbl = format!(
                "Terminal: {}",
                state.panel.default_terminal
            );
            draw_setting_button(&mut canvas, content_x, cy, 506, 36, &term_lbl, true, accent);
            state
                .settings
                .hit_regions
                .push((term_rect, SettingsAction::CycleDefaultTerminal));
            cy += 46;

            let br_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 36).into());
            let br_lbl = format!(
                "Web Browser: {}",
                state.panel.default_browser
            );
            draw_setting_button(&mut canvas, content_x, cy, 506, 36, &br_lbl, true, accent);
            state
                .settings
                .hit_regions
                .push((br_rect, SettingsAction::CycleDefaultBrowser));
            cy += 46;

            let fm_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 36).into());
            let fm_lbl = format!(
                "File Manager: {}",
                state.panel.default_file_manager
            );
            draw_setting_button(&mut canvas, content_x, cy, 506, 36, &fm_lbl, true, accent);
            state
                .settings
                .hit_regions
                .push((fm_rect, SettingsAction::CycleDefaultFileManager));
            cy += 52;

            let auto_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 36).into());
            canvas.fill_rounded_rect_aa(content_x, cy, 506, 36, 6, [40, 40, 62, 255]);
            canvas.draw_text_px(
                content_x + 14,
                cy + 10,
                "Edit Login Items Script",
                13.0,
                [238, 240, 252, 255],
            );
            state
                .settings
                .hit_regions
                .push((auto_rect, SettingsAction::OpenAutostartFile));
            cy += 50;

            canvas.draw_text_px(
                content_x,
                cy,
                "Shortcuts: Super+Ret Terminal | Super+D Launcher | Super+I Settings | Super+L Lock",
                12.0,
                [160, 165, 190, 255],
            );
            cy += 22;
            canvas.draw_text_px(
                content_x,
                cy,
                "           Super+T Layout | Super+F Fullscreen | Super+A Pin | Super+V Clipboard",
                12.0,
                [160, 165, 190, 255],
            );
        }

        SettingsTab::SystemInfo => {
            // "About This Mac"-style hero: brand mark, product name and version.
            let hero_cx = content_x + CARD_W / 2;
            crate::icons::draw_okay_logo(&mut canvas.inner, hero_cx as f32, (cy + 34) as f32, 32.0, accent);
            let name_w = canvas.inner.measure_text_bold_px("OKay DE", 20.0);
            canvas.inner.draw_text_bold_px(hero_cx - name_w / 2, cy + 74, "OKay DE", 20.0, fg_prim);
            let ver = "Version 0.2.0";
            let ver_w = canvas.measure_text_px(ver, 12.0);
            canvas.inner.draw_text_px(hero_cx - ver_w / 2, cy + 100, ver, 12.0, fg_sec);
            cy += 124;

            section_label(&mut canvas, content_x, cy, "This Computer");
            cy += 26;

            let outputs_summary: String = state
                .space
                .outputs()
                .map(|o| {
                    let geo = state.space.output_geometry(o).unwrap_or_default();
                    format!("{} ({}x{})", o.name(), geo.size.w, geo.size.h)
                })
                .collect::<Vec<_>>()
                .join(", ");

            let rows = [
                ("Desktop", "OKay DE 0.2.0 (Smithay 0.7.0 / Wayland)"),
                ("Operating System", &state.settings.os_name),
                ("Kernel", &state.settings.kernel_ver),
                ("Processor", &state.settings.cpu_model),
                ("System Load", &state.settings.cpu_load),
                ("Graphics", &state.settings.gpu_renderer),
                ("Memory", &state.settings.ram_summary),
                ("Startup Disk", &state.settings.disk_summary),
                ("Displays", &outputs_summary),
            ];

            for (label, val) in rows {
                let lines = wrap_text_two_lines(&canvas, val, 12.0, 336);
                let row_h = if lines.len() > 1 { 38 } else { 29 };
                canvas.fill_rounded_rect_aa(content_x, cy, 506, row_h, 6, [28, 28, 42, 240]);
                canvas.draw_text_px(
                    content_x + 12,
                    cy + 7,
                    label,
                    12.0,
                    [160, 165, 190, 255],
                );
                for (li, line_txt) in lines.iter().enumerate() {
                    canvas.draw_text_px(
                        content_x + 158,
                        cy + 6 + li as i32 * 15,
                        line_txt,
                        12.0,
                        [238, 240, 252, 255],
                    );
                }
                cy += row_h + 3;
            }

            // System Updates bar
            cy += 4;
            canvas.fill_rounded_rect_aa(content_x, cy, 506, 42, 8, [34, 38, 54, 245]);
            let upd_txt = truncate_with_ellipsis(&canvas, &state.settings.update_status, 12.0, 188);
            canvas.draw_text_px(content_x + 12, cy + 14, &upd_txt, 12.0, [226, 232, 248, 255]);

            let chk_rect = Rectangle::new((wx + content_x + 210, wy + cy + 7).into(), (92, 28).into());
            canvas.fill_rounded_rect_aa(content_x + 210, cy + 7, 92, 28, 6, [52, 56, 78, 255]);
            let chk_w = canvas.measure_text_px("Check Now", 11.5);
            canvas.draw_text_px(content_x + 210 + (92 - chk_w) / 2, cy + 14, "Check Now", 11.5, [238, 240, 252, 255]);
            state
                .settings
                .hit_regions
                .push((chk_rect, SettingsAction::CheckUpdates));

            let cp_rect = Rectangle::new((wx + content_x + 308, wy + cy + 7).into(), (86, 28).into());
            canvas.fill_rounded_rect_aa(content_x + 308, cy + 7, 86, 28, 6, [52, 56, 78, 255]);
            let cp_w = canvas.measure_text_px("Copy Info", 11.5);
            canvas.draw_text_px(content_x + 308 + (86 - cp_w) / 2, cy + 14, "Copy Info", 11.5, [238, 240, 252, 255]);
            state
                .settings
                .hit_regions
                .push((cp_rect, SettingsAction::CopySystemInfo));

            let inst_rect = Rectangle::new((wx + content_x + 400, wy + cy + 7).into(), (96, 28).into());
            canvas.fill_rounded_rect_aa(
                content_x + 400,
                cy + 7,
                96,
                28,
                6,
                [accent[0], accent[1], accent[2], 235],
            );
            let inst_w = canvas.measure_text_px("Update", 11.5);
            canvas.draw_text_raw(
                content_x + 400 + (96 - inst_w) / 2,
                cy + 14,
                "Update",
                11.5,
                contrast_fg(accent),
            );
            state
                .settings
                .hit_regions
                .push((inst_rect, SettingsAction::InstallUpdates));
        }

        SettingsTab::Shortcuts => {
            section_label(&mut canvas, content_x, cy, "Shortcuts");
            cy += 28;

            let bindings: &[(&str, &str)] = &[
                ("Super + Enter", "Open Terminal"),
                ("Super + D", "Applications"),
                ("Super + O", "Show All Windows"),
                ("Super + I", "System Settings"),
                ("Super + V", "Clipboard History"),
                ("Super + L", "Lock Screen"),
                ("Super + S / PrtSc", "Full Screenshot"),
                ("Super+Shift+S", "Area Screenshot"),
                ("Super + Q", "Close Window"),
                ("Super + F", "Fullscreen"),
                ("Super + T", "Tiling Mode"),
                ("Super + A", "Always On Top"),
                ("Super + C", "Center Window"),
                ("Super + M", "Minimize Window"),
                ("Super+Shift+M", "Restore Window"),
                ("Super + [ / ]", "Master Ratio -/+"),
                ("Super + J / K", "Focus Next / Prev"),
                ("Super+Shift+J/K", "Swap Tiled Windows"),
                ("Super + Arrows", "Snap Half / Corner"),
                ("Super + 1..9", "Switch Desktop"),
                ("Super+Shift+1..9", "Move to Desktop"),
                ("Alt/Super + Tab", "Switch Apps"),
            ];

            let col_w = 248;
            let row_h = 30;
            for (idx, (keys, desc)) in bindings.iter().enumerate() {
                let col = idx / 11;
                let row = idx % 11;
                let rx = content_x + col as i32 * (col_w + 10);
                let ry = cy + row as i32 * row_h;

                canvas.fill_rounded_rect_aa(rx, ry, col_w, row_h - 4, 7, [255, 255, 255, 14]);
                canvas.fill_rounded_rect_aa(
                    rx + 4,
                    ry + 3,
                    118,
                    row_h - 10,
                    5,
                    [accent[0], accent[1], accent[2], 48],
                );
                canvas.draw_text_px(
                    rx + 9,
                    ry + 7,
                    keys,
                    11.0,
                    [accent[0].saturating_add(40), accent[1].saturating_add(40), accent[2].saturating_add(40), 255],
                );
                canvas.draw_text_px(rx + 128, ry + 7, desc, 11.5, [232, 236, 248, 255]);
            }

            let tip_y = cy + 11 * row_h + 6;
            canvas.fill_rounded_rect_aa(content_x, tip_y, 506, 28, 7, [255, 255, 255, 10]);
            canvas.draw_text_px(
                content_x + 10,
                tip_y + 7,
                "Mouse: Super+LMB Drag | Super+RMB Resize | Title 2xClick Max | F2 Rename Icon",
                11.0,
                [172, 180, 206, 255],
            );
        }

        SettingsTab::AdShield => {
            section_label(&mut canvas, content_x, cy, "Ad & Tracker Blocking");
            cy += 28;

            // Main Toggle: System-Wide Ad & Tracker Blocker
            let main_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 36).into());
            draw_setting_button(
                &mut canvas,
                content_x,
                cy,
                506,
                36,
                "System-Wide Ad & Tracker Blocker",
                state.adshield.enabled,
                accent,
            );
            state.settings.hit_regions.push((main_rect, SettingsAction::ToggleAdShield));
            cy += 44;

            // Stats & Update Blocklist row
            let stat_txt = format!(
                "Blocked: {}   |   Rules: {}   |   {}",
                state.adshield.blocked_count, state.adshield.rules_count, state.adshield.status_msg
            );
            let short_stat = truncate_with_ellipsis(&canvas, &stat_txt, 11.5, 326);
            canvas.fill_rounded_rect_aa(content_x, cy, 336, 32, 8, [255, 255, 255, 14]);
            canvas.draw_text_px(content_x + 10, cy + 8, &short_stat, 11.5, [216, 224, 246, 255]);

            let upd_rect = Rectangle::new((wx + content_x + 346, wy + cy).into(), (160, 32).into());
            let upd_lbl = if state.adshield.updating {
                "Updating..."
            } else {
                "Update Lists"
            };
            let upd_bg = if state.adshield.updating {
                [255, 255, 255, 24]
            } else {
                [accent[0], accent[1], accent[2], 215]
            };
            let upd_fg = if state.adshield.updating {
                [200, 206, 224, 230]
            } else {
                contrast_fg(accent)
            };
            canvas.fill_rounded_rect_aa(content_x + 346, cy, 160, 32, 8, upd_bg);
            let uw = canvas.measure_text_px(upd_lbl, 12.0);
            if state.adshield.updating {
                canvas.draw_text_bold_px(content_x + 346 + (160 - uw) / 2, cy + 8, upd_lbl, 12.0, upd_fg);
            } else {
                canvas.draw_text_bold_raw(content_x + 346 + (160 - uw) / 2, cy + 8, upd_lbl, 12.0, upd_fg);
            }
            state.settings.hit_regions.push((upd_rect, SettingsAction::UpdateAdShieldList));
            cy += 42;

            // Custom Whitelist / Blacklist Domain Input
            canvas.draw_text_px(content_x, cy, "Allowed & Blocked Domains", 12.5, [215, 220, 238, 255]);
            cy += 20;
            let inp_rect = Rectangle::new((wx + content_x, wy + cy).into(), (280, 32).into());
            let inp_bg = if state.settings.adshield_input_focused {
                [36, 40, 58, 250]
            } else {
                [26, 28, 42, 235]
            };
            canvas.fill_rounded_rect_aa(content_x, cy, 280, 32, 8, inp_bg);
            if state.settings.adshield_input_focused {
                canvas.stroke_rounded_rect_aa(content_x, cy, 280, 32, 8, [accent[0], accent[1], accent[2], 220]);
            }
            let inp_txt = if state.settings.adshield_domain_input.is_empty() {
                if state.settings.adshield_input_focused {
                    "Domain (e.g. ads.example.com)|".to_string()
                } else {
                    "Add a domain…".to_string()
                }
            } else if state.settings.adshield_input_focused {
                format!("{}|", state.settings.adshield_domain_input)
            } else {
                state.settings.adshield_domain_input.clone()
            };
            let inp_fg = if state.settings.adshield_domain_input.is_empty() {
                [146, 154, 182, 220]
            } else {
                [244, 246, 255, 255]
            };
            let short_inp = truncate_with_ellipsis(&canvas, &inp_txt, 12.0, 260);
            canvas.draw_text_px(content_x + 10, cy + 8, &short_inp, 12.0, inp_fg);
            state.settings.hit_regions.push((inp_rect, SettingsAction::FocusAdShieldInput));

            let wl_btn = Rectangle::new((wx + content_x + 288, wy + cy).into(), (104, 32).into());
            canvas.fill_rounded_rect_aa(content_x + 288, cy, 104, 32, 8, [64, 178, 128, 210]);
            canvas.draw_text_bold_px(content_x + 300, cy + 8, "Allow", 11.5, [18, 24, 20, 255]);
            state.settings.hit_regions.push((wl_btn, SettingsAction::AddAdShieldWhitelist));

            let bl_btn = Rectangle::new((wx + content_x + 400, wy + cy).into(), (106, 32).into());
            canvas.fill_rounded_rect_aa(content_x + 400, cy, 106, 32, 8, [226, 86, 98, 215]);
            canvas.draw_text_bold_px(content_x + 412, cy + 8, "Block", 11.5, [255, 246, 248, 255]);
            state.settings.hit_regions.push((bl_btn, SettingsAction::AddAdShieldBlacklist));
            cy += 40;

            // Active Whitelist & Blacklist pills (up to 3 each)
            if !state.adshield.whitelist.is_empty() || !state.adshield.blacklist.is_empty() {
                let mut px = content_x;
                for dom in state.adshield.whitelist.iter().take(3) {
                    let lbl = format!("WL: {} x", dom.chars().take(14).collect::<String>());
                    let pw = (canvas.measure_text_px(&lbl, 10.5) + 14).min(162);
                    if px + pw > content_x + 506 {
                        break;
                    }
                    let pr = Rectangle::new((wx + px, wy + cy).into(), (pw, 22).into());
                    canvas.fill_rounded_rect_aa(px, cy, pw, 22, 11, [64, 178, 128, 52]);
                    canvas.draw_text_px(px + 7, cy + 4, &lbl, 10.5, [156, 242, 198, 255]);
                    state.settings.hit_regions.push((pr, SettingsAction::RemoveAdShieldWhitelist(dom.clone())));
                    px += pw + 6;
                }
                for dom in state.adshield.blacklist.iter().take(3) {
                    let lbl = format!("BL: {} x", dom.chars().take(14).collect::<String>());
                    let pw = (canvas.measure_text_px(&lbl, 10.5) + 14).min(162);
                    if px + pw > content_x + 506 {
                        break;
                    }
                    let pr = Rectangle::new((wx + px, wy + cy).into(), (pw, 22).into());
                    canvas.fill_rounded_rect_aa(px, cy, pw, 22, 11, [226, 86, 98, 58]);
                    canvas.draw_text_px(px + 7, cy + 4, &lbl, 10.5, [255, 178, 186, 255]);
                    state.settings.hit_regions.push((pr, SettingsAction::RemoveAdShieldBlacklist(dom.clone())));
                    px += pw + 6;
                }
                cy += 28;
            }

            // Recent Blocked Domains list
            canvas.draw_text_px(content_x, cy, "Recently Blocked", 12.5, [215, 220, 238, 255]);
            cy += 20;
            if state.adshield.recent_blocked.is_empty() {
                canvas.fill_rounded_rect_aa(content_x, cy, 506, 42, 10, [255, 255, 255, 10]);
                canvas.draw_text_px(
                    content_x + 12,
                    cy + 13,
                    &format!(
                        "No blocked queries yet (local DNS proxy listening on 127.0.0.1:{}).",
                        crate::adshield::LOCAL_DNS_PORT
                    ),
                    11.5,
                    [156, 164, 190, 230],
                );
            } else {
                let max_rows = ((SETTINGS_HEIGHT - cy - 18) / 26).clamp(1, 8) as usize;
                for (dom, ts) in state.adshield.recent_blocked.iter().take(max_rows) {
                    canvas.fill_rounded_rect_aa(content_x, cy, 506, 23, 6, [255, 255, 255, 10]);
                    let short_dom = truncate_with_ellipsis(&canvas, dom, 11.5, 410);
                    canvas.draw_text_px(content_x + 10, cy + 4, &short_dom, 11.5, [238, 240, 252, 255]);
                    let tw = canvas.measure_text_px(ts, 11.0);
                    canvas.draw_text_px(content_x + 496 - tw, cy + 5, ts, 11.0, [154, 162, 190, 230]);
                    cy += 26;
                }
            }
        }
        SettingsTab::Tweaks => {
            section_label(&mut canvas, content_x, cy, "Advanced Options");
            cy += 32;

            canvas.draw_text_px(content_x, cy, "Animation Speed", 13.0, [215, 220, 238, 255]);
            cy += 22;
            let presets: [(&str, bool, f32); 3] = [
                ("Off", false, 1.0),
                ("Fast", true, 2.0),
                ("Normal", true, 1.0),
            ];
            for (idx, (lbl, en, spd)) in presets.iter().enumerate() {
                let bx = content_x + idx as i32 * 172;
                let active = state.animations.enabled == *en
                    && (!*en || (state.animations.speed - *spd).abs() < 0.15);
                let r = Rectangle::new((wx + bx, wy + cy).into(), (162, 34).into());
                draw_setting_button(&mut canvas, bx, cy, 162, 34, lbl, active, accent);
                state.settings.hit_regions.push((r, SettingsAction::SetAnimPreset(*en, *spd)));
            }
            cy += 48;

            canvas.draw_text_px(content_x, cy, "Refresh Rate Limit", 13.0, [215, 220, 238, 255]);
            cy += 22;
            let hz_opts: [(&str, u32); 4] = [
                ("Auto", 0),
                ("60 Hz", 60),
                ("144 Hz", 144),
                ("240 Hz", 240),
            ];
            for (idx, (lbl, hz)) in hz_opts.iter().enumerate() {
                let bx = content_x + idx as i32 * 128;
                let active = state.panel.target_refresh_hz == *hz;
                let r = Rectangle::new((wx + bx, wy + cy).into(), (120, 34).into());
                draw_setting_button(&mut canvas, bx, cy, 120, 34, lbl, active, accent);
                state.settings.hit_regions.push((r, SettingsAction::SetTargetRefreshHz(*hz)));
            }
            cy += 52;

            let rebuild_rect = Rectangle::new((wx + content_x, wy + cy).into(), (506, 32).into());
            draw_setting_button(
                &mut canvas,
                content_x,
                cy,
                506,
                32,
                "Rebuild Icon Cache",
                true,
                accent,
            );
            state
                .settings
                .hit_regions
                .push((rebuild_rect, SettingsAction::RebuildIconCacheAndReload));
            cy += 40;

            // Window Corner Radius, Opacity & Focus / Titlebar Double-Click
            let rad_lbl = format!("Radius: {}px", state.panel.window_corner_radius);
            let rad_btn = Rectangle::new((wx + content_x, wy + cy).into(), (120, 28).into());
            draw_setting_button(&mut canvas, content_x, cy, 120, 28, &rad_lbl, false, accent);
            state.settings.hit_regions.push((rad_btn, SettingsAction::AdjustCornerRadius(if state.panel.window_corner_radius >= 24 { -24 } else { 4 })));

            let focus_lbl = if state.panel.focus_follows_mouse { "Focus: Hover" } else { "Focus: Click" };
            let focus_btn = Rectangle::new((wx + content_x + 128, wy + cy).into(), (122, 28).into());
            draw_setting_button(&mut canvas, content_x + 128, cy, 122, 28, focus_lbl, state.panel.focus_follows_mouse, accent);
            state.settings.hit_regions.push((focus_btn, SettingsAction::ToggleFocusFollowsMouse));

            let dbl_lbl = format!("Title Bar: {}", state.panel.titlebar_dblclick_action.label());
            let dbl_btn = Rectangle::new((wx + content_x + 258, wy + cy).into(), (140, 28).into());
            draw_setting_button(&mut canvas, content_x + 258, cy, 140, 28, &dbl_lbl, false, accent);
            state.settings.hit_regions.push((dbl_btn, SettingsAction::CycleTitlebarDblClick));

            let gm_btn = Rectangle::new((wx + content_x + 406, wy + cy).into(), (100, 28).into());
            draw_setting_button(&mut canvas, content_x + 406, cy, 100, 28, "Game Mode", state.panel.game_mode, accent);
            state.settings.hit_regions.push((gm_btn, SettingsAction::ToggleGameMode));
            cy += 36;

            // Hot Corners (TL / TR / BL / BR) + Power Profile
            let corner_names = ["TL", "TR", "BL", "BR"];
            for (ci, cname) in corner_names.iter().enumerate() {
                let bx = content_x + ci as i32 * 128;
                let lbl = format!("{}: {}", cname, state.panel.hot_corners[ci].label());
                let cr = Rectangle::new((wx + bx, wy + cy).into(), (120, 28).into());
                let active = state.panel.hot_corners[ci] != crate::panel::HotCornerAction::None;
                draw_setting_button(&mut canvas, bx, cy, 120, 28, &lbl, active, accent);
                state.settings.hit_regions.push((cr, SettingsAction::CycleHotCorner(ci)));
            }
            cy += 36;

            let pwr_opts: [(&str, &str); 3] = [
                ("Performance", "performance"),
                ("Balanced", "balanced"),
                ("Power Saver", "power-saver"),
            ];
            for (pi, (plbl, pval)) in pwr_opts.iter().enumerate() {
                let bx = content_x + pi as i32 * 170;
                let pr = Rectangle::new((wx + bx, wy + cy).into(), (162, 28).into());
                draw_setting_button(&mut canvas, bx, cy, 162, 28, plbl, false, accent);
                state.settings.hit_regions.push((pr, SettingsAction::SetPowerProfile(pval)));
            }
            cy += 36;

            canvas.draw_text_px(
                content_x,
                cy,
                "Tip: scroll over sound or brightness to adjust · middle-click sound to mute, the clock for Do Not Disturb",
                11.0,
                [160, 168, 194, 235],
            );
            cy += 22;
            let font_info = format!("Active Font: {} (TrueType anti-aliased)", active_font_name());
            canvas.draw_text_px(content_x, cy, &font_info, 11.5, [155, 160, 185, 255]);
        }
    }

    let buf = MemoryRenderBuffer::from_slice(
        &canvas.pixels,
        Fourcc::Abgr8888,
        (SETTINGS_WIDTH, SETTINGS_HEIGHT),
        1,
        Transform::Normal,
        None,
    );
    let local_pos = state.settings.position - output_geo.loc;
    let phys_loc: Point<f64, Physical> = local_pos.to_f64().to_physical(scale);

    match MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        phys_loc,
        &buf,
        None,
        None,
        Some((SETTINGS_WIDTH, SETTINGS_HEIGHT).into()),
        Kind::Unspecified,
    ) {
        Ok(elem) => {
            let mut out = vec![OkayRenderElements::Memory(elem)];
            if let Some(sh) = crate::render::panel_backdrop_element(
                state,
                renderer,
                output,
                scale,
                "settings",
                Rectangle::new(local_pos, (SETTINGS_WIDTH, SETTINGS_HEIGHT).into()),
                18.0,
                1.0,
            ) {
                out.push(sh);
            }
            out
        }
        Err(_) => Vec::new(),
    }
}

fn truncate_with_ellipsis(canvas: &Canvas, text: &str, px_size: f32, max_w: i32) -> String {
    if canvas.measure_text_px(text, px_size) <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut next = out.clone();
        next.push(ch);
        next.push_str("...");
        if canvas.measure_text_px(&next, px_size) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push_str("...");
    out
}

fn wrap_text_two_lines(canvas: &Canvas, text: &str, px_size: f32, max_w: i32) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return vec![String::new()];
    }
    if canvas.measure_text_px(trimmed, px_size) <= max_w {
        return vec![trimmed.to_string()];
    }

    let mut line1 = String::new();
    let mut rest_start = 0;
    for (idx, word) in trimmed.split_inclusive(' ').enumerate() {
        let cand = format!("{}{}", line1, word);
        if idx > 0 && canvas.measure_text_px(cand.trim_end(), px_size) > max_w {
            break;
        }
        line1.push_str(word);
        rest_start += word.len();
    }

    let l1 = line1.trim_end();
    let l2 = trimmed[rest_start..].trim_start();
    if l1.is_empty() || l2.is_empty() {
        return vec![truncate_with_ellipsis(canvas, trimmed, px_size, max_w)];
    }
    vec![
        l1.to_string(),
        truncate_with_ellipsis(canvas, l2, px_size, max_w),
    ]
}

struct SettingsCanvas {
    inner: Canvas,
    pal: crate::panel::MaterialPalette,
}

impl std::ops::Deref for SettingsCanvas {
    type Target = Canvas;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl SettingsCanvas {
    fn new(w: i32, h: i32) -> Self {
        Self {
            inner: Canvas::new(w, h),
            pal: crate::panel::active_m3_palette(),
        }
    }

    fn adapt_bg(&self, c: [u8; 4]) -> [u8; 4] {
        if !self.pal.light_mode {
            return c;
        }
        if c[0] >= 245 && c[1] >= 245 && c[2] >= 245 && c[3] <= 90 {
            return [16, 22, 38, c[3].max(16)];
        }
        if c[0] < 75 && c[1] < 75 && c[2] < 95 && c[3] >= 180 {
            if c[0] >= 40 {
                return self.pal.control_bg();
            }
            return self.pal.card_bg();
        }
        c
    }

    fn adapt_fg(&self, c: [u8; 4]) -> [u8; 4] {
        if !self.pal.light_mode {
            return c;
        }
        if c[0] >= 205 && c[1] >= 205 && c[2] >= 210 {
            return self.pal.fg_primary();
        }
        if c[0] >= 130 && c[1] >= 135 && c[2] >= 150 && (c[2] as i32 - c[0] as i32).abs() <= 45 {
            return self.pal.fg_secondary();
        }
        c
    }

    fn fill_rounded_rect_aa(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: [u8; 4]) {
        self.inner.fill_rounded_rect_aa(x, y, w, h, radius, self.adapt_bg(color));
    }

    fn stroke_rounded_rect_aa(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: [u8; 4]) {
        self.inner.stroke_rounded_rect_aa(x, y, w, h, radius, self.adapt_bg(color));
    }

    fn fill_rect_blend(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
        self.inner.fill_rect_blend(x, y, w, h, self.adapt_bg(color));
    }

    fn fill_circle_aa(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
        self.inner.fill_circle_aa(cx, cy, radius, color);
    }

    fn draw_text_px(&mut self, x: i32, y: i32, text: &str, px_size: f32, color: [u8; 4]) {
        self.inner.draw_text_px(x, y, text, px_size, self.adapt_fg(color));
    }

    fn draw_text_bold_px(&mut self, x: i32, y: i32, text: &str, px_size: f32, color: [u8; 4]) {
        self.inner.draw_text_bold_px(x, y, text, px_size, self.adapt_fg(color));
    }

    fn draw_text_raw(&mut self, x: i32, y: i32, text: &str, px_size: f32, color: [u8; 4]) {
        self.inner.draw_text_px(x, y, text, px_size, color);
    }

    fn draw_text_bold_raw(&mut self, x: i32, y: i32, text: &str, px_size: f32, color: [u8; 4]) {
        self.inner.draw_text_bold_px(x, y, text, px_size, color);
    }
}

/// Settings -> Personalization: cursor packs + recolor engine, screenshot shortcuts and the
/// desktop icon glass.
fn draw_personalization_tab(
    state: &mut OkayState,
    canvas: &mut SettingsCanvas,
    content_x: i32,
    mut cy: i32,
    (wx, wy): (i32, i32),
    (pointer_x, pointer_y): (i32, i32),
    accent: [u8; 3],
) {
    let pal = canvas.pal;
    let right = content_x + CARD_W - 12;
    let ptr = pointer_local(pointer_x, pointer_y, wx, wy);
    if state.settings.cursor_packs.is_empty() {
        state.settings.cursor_packs = crate::cursors::discover_packs();
    }
    let recolorable = crate::cursors::active_pack_recolorable();
    let custom = state.panel.cursor_variant == "custom" && recolorable;

    // ---------------- Cursors ----------------
    section_label(canvas, content_x, cy, "Cursors");
    cy += 18;
    let preview_h = 58;
    let card_h = ROW_H + preview_h + ROW_H + 6 + if custom { ROW_H * 3 } else { 0 } + ROW_H;
    card_bg(canvas, content_x, cy, CARD_W, card_h);

    // Pack selector: [Open Folder]  [<] name [>]
    row_label(canvas, content_x, cy, "Cursor Pack");
    let next = (right - 26, cy + 6, 26, 22);
    let name_w = 150;
    let prev = (next.0 - name_w - 26, cy + 6, 26, 22);
    push_button(canvas, &mut state.settings, prev, (wx, wy), ptr, "<", SettingsAction::CycleCursorPack(-1));
    push_button(canvas, &mut state.settings, next, (wx, wy), ptr, ">", SettingsAction::CycleCursorPack(1));
    let active_name = crate::cursors::active_pack_name().unwrap_or_else(|| state.panel.cursor_pack.clone());
    let shown = canvas.inner.ellipsize_bold(&active_name, 12.5, name_w - 12);
    let tw = canvas.inner.measure_text_bold_px(&shown, 12.5);
    canvas.inner.draw_text_bold_px(prev.0 + 26 + (name_w - tw) / 2, cy + 10, &shown, 12.5, pal.fg_primary());
    push_button(canvas, &mut state.settings, (prev.0 - 102, cy + 6, 94, 22), (wx, wy), ptr, "Open Folder", SettingsAction::OpenCursorPacksFolder);
    card_separator(canvas, content_x, cy + ROW_H, CARD_W);
    cy += ROW_H;

    // Live preview strip (rendered by the cursor engine with the current colors).
    const SHAPES: [&str; 9] = ["default", "pointer", "text", "wait", "grab", "crosshair", "nwse-resize", "move", "not-allowed"];
    let cell = 44;
    let px = 40u32;
    let look_key = format!(
        "{}|{}|{:?}|{}",
        active_name, state.panel.cursor_variant, state.panel.cursor_custom_rgb, state.panel.cursor_size
    );
    if state.settings.cursor_previews_key != look_key {
        state.settings.cursor_previews = SHAPES
            .iter()
            .filter_map(|s| crate::cursors::preview_rgba(s, px).map(|p| (s.to_string(), p)))
            .collect();
        state.settings.cursor_previews_key = look_key;
    }
    let n = SHAPES.len() as i32;
    let strip_w = n * cell + (n - 1) * 6;
    let mut tx = content_x + (CARD_W - strip_w) / 2;
    let ty = cy + (preview_h - cell) / 2;
    for shape in SHAPES {
        let tile = if pal.light_mode { [0, 0, 0, 12] } else { [255, 255, 255, 12] };
        canvas.inner.fill_rounded_rect_aa(tx, ty, cell, cell, 9, tile);
        if let Some((_, rgba)) = state.settings.cursor_previews.iter().find(|(s, _)| s == shape) {
            let o = (cell - px as i32) / 2;
            blit_rounded_rgba(&mut canvas.inner, tx + o, ty + o, px as i32, px as i32, 0, rgba);
        }
        tx += cell + 6;
    }
    card_separator(canvas, content_x, cy + preview_h, CARD_W);
    cy += preview_h;

    // Color variants + custom picker swatch.
    row_label(canvas, content_x, cy + 3, "Color");
    let swatches: Vec<(&'static str, Option<[u8; 3]>)> = crate::cursors::VARIANTS
        .iter()
        .map(|(id, _, c)| (*id, Some(*c)))
        .chain(std::iter::once(("custom", None)))
        .collect();
    let sn = swatches.len() as i32;
    let row_h = ROW_H + 6;
    for (i, (id, color)) in swatches.iter().enumerate() {
        let dcx = (right - 10 - (sn - 1 - i as i32) * 30) as f32;
        let dcy = (cy + row_h / 2) as f32;
        let selected = state.panel.cursor_variant == *id;
        let dim = if recolorable { 255 } else { 90 };
        if selected && recolorable {
            canvas.inner.fill_circle_aa(dcx, dcy, 12.0, [accent[0], accent[1], accent[2], 255]);
            canvas.inner.fill_circle_aa(dcx, dcy, 10.2, if pal.light_mode { [255, 255, 255, 255] } else { [28, 30, 42, 255] });
        }
        match color {
            Some(c) if *id == "default" => {
                // macOS default: black fill with a white outline.
                canvas.inner.fill_circle_aa(dcx, dcy, 8.0, [255, 255, 255, dim]);
                canvas.inner.fill_circle_aa(dcx, dcy, 6.4, [c[0], c[1], c[2], dim]);
            }
            Some(c) => canvas.inner.fill_circle_aa(dcx, dcy, 8.0, [c[0], c[1], c[2], dim]),
            None => {
                // Hue wheel swatch, center shows the current custom color.
                for k in 0..24 {
                    let a = k as f32 / 24.0 * std::f32::consts::TAU;
                    let c = hsv_to_rgb([k as f32 * 15.0, 0.85, 1.0]);
                    canvas.inner.fill_circle_aa(dcx + 5.6 * a.cos(), dcy + 5.6 * a.sin(), 2.6, [c[0], c[1], c[2], dim]);
                }
                let c = state.panel.cursor_custom_rgb;
                canvas.inner.fill_circle_aa(dcx, dcy, 3.6, [c[0], c[1], c[2], dim]);
            }
        }
        if recolorable {
            let hit = Rectangle::new((wx + dcx as i32 - 14, wy + cy).into(), (28, row_h).into());
            state.settings.hit_regions.push((hit, SettingsAction::SetCursorVariant(id)));
        }
    }
    if !recolorable {
        canvas.inner.draw_text_px(content_x + 70, cy + 14, "(fixed colors)", 11.0, pal.fg_secondary());
    }
    card_separator(canvas, content_x, cy + row_h, CARD_W);
    cy += row_h;

    if custom {
        let hsv = cursor_hsv(state);
        let rgb = state.panel.cursor_custom_rgb;
        let hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
        let rows: [(&str, String, f64, SliderKind, f32); 3] = [
            ("Hue", hex, hsv[0] as f64 / 360.0, SliderKind::CursorHue, 10.0),
            ("Saturation", format!("{:.0}%", hsv[1] * 100.0), hsv[1] as f64, SliderKind::CursorSat, 0.05),
            ("Brightness", format!("{:.0}%", hsv[2] * 100.0), hsv[2] as f64, SliderKind::CursorBright, 0.05),
        ];
        for (i, (label, value, norm, kind, step)) in rows.into_iter().enumerate() {
            slider_row(
                canvas,
                &mut state.settings,
                (content_x, cy, wx, wy),
                label,
                &value,
                norm,
                rgb,
                kind,
                SettingsAction::AdjustCursorHsv(i, -step),
                SettingsAction::AdjustCursorHsv(i, step),
            );
            card_separator(canvas, content_x, cy + ROW_H, CARD_W);
            cy += ROW_H;
        }
    }

    row_label(canvas, content_x, cy, "Size");
    let lw = canvas.measure_text_px("Size", 13.0);
    canvas.inner.draw_text_px(content_x + 14 + lw + 10, cy + (ROW_H - 12) / 2, &format!("{} px", state.panel.cursor_size), 11.5, pal.fg_secondary());
    let (minus, plus) = stepper(canvas, right, cy);
    state.settings.hit_regions.push((to_global(minus, wx, wy), SettingsAction::AdjustCursorSize(-4)));
    state.settings.hit_regions.push((to_global(plus, wx, wy), SettingsAction::AdjustCursorSize(4)));
    cy += ROW_H + 14;

    // ---------------- Screenshots ----------------
    section_label(canvas, content_x, cy, "Screenshots");
    cy += 18;
    card_bg(canvas, content_x, cy, CARD_W, ROW_H * 3);
    for (slot, label, chord) in [
        (ShortcutSlot::ScreenshotFull, "Capture Entire Screen", state.panel.screenshot_full_keys.clone()),
        (ShortcutSlot::ScreenshotArea, "Capture Selected Region", state.panel.screenshot_area_keys.clone()),
    ] {
        row_label(canvas, content_x, cy, label);
        let recording = state.settings.recording_shortcut == Some(slot);
        let key_rect = (right - 26 - 6 - 170, cy + 5, 170, 24);
        let hovered = local_contains(key_rect, ptr);
        let (bg, fg) = if recording {
            ([accent[0], accent[1], accent[2], 235], contrast_fg(accent))
        } else if hovered {
            (pal.pill_hover(), pal.fg_primary())
        } else if pal.light_mode {
            ([0, 0, 0, 14], pal.fg_primary())
        } else {
            ([255, 255, 255, 18], pal.fg_primary())
        };
        canvas.inner.fill_rounded_rect_aa(key_rect.0, key_rect.1, key_rect.2, key_rect.3, 7, bg);
        let text = if recording {
            "Press keys... (Esc cancels)".to_string()
        } else {
            crate::keychord::KeyChord::parse(&chord).map(|c| c.display()).unwrap_or(chord)
        };
        let text = canvas.inner.ellipsize(&text, 12.0, key_rect.2 - 14);
        let tw = canvas.measure_text_px(&text, 12.0);
        canvas.inner.draw_text_px(key_rect.0 + (key_rect.2 - tw) / 2, key_rect.1 + 5, &text, 12.0, fg);
        state.settings.hit_regions.push((to_global(key_rect, wx, wy), SettingsAction::RecordShortcut(slot)));
        // Reset to default (circular arrow).
        let reset = (right - 26, cy + 5, 26, 24);
        if local_contains(reset, ptr) {
            canvas.inner.fill_rounded_rect_aa(reset.0, reset.1, reset.2, reset.3, 7, pal.pill_hover());
        }
        let (rcx, rcy) = ((reset.0 + 13) as f32, (reset.1 + 12) as f32);
        let fgc = pal.fg_secondary();
        for k in 0..14 {
            let a0 = (40.0 + k as f32 * 20.0).to_radians();
            let a1 = (40.0 + (k + 1) as f32 * 20.0).to_radians();
            crate::icons::draw_thick_line(&mut canvas.inner, rcx + 5.0 * a0.cos(), rcy + 5.0 * a0.sin(), rcx + 5.0 * a1.cos(), rcy + 5.0 * a1.sin(), 0.65, fgc);
        }
        let (hx, hy) = (rcx + 5.0 * 40f32.to_radians().cos(), rcy + 5.0 * 40f32.to_radians().sin());
        crate::icons::draw_thick_line(&mut canvas.inner, hx, hy, hx + 2.8, hy - 0.6, 0.65, fgc);
        crate::icons::draw_thick_line(&mut canvas.inner, hx, hy, hx + 0.4, hy - 2.9, 0.65, fgc);
        state.settings.hit_regions.push((to_global(reset, wx, wy), SettingsAction::ResetShortcut(slot)));
        card_separator(canvas, content_x, cy + ROW_H, CARD_W);
        cy += ROW_H;
    }
    row_label(canvas, content_x, cy, "Show Screenshot Button in Menu Bar");
    toggle_right(canvas, "Topbar Screenshot", right, cy, state.panel.topbar_screenshot_button, accent);
    state.settings.hit_regions.push((to_global((content_x, cy, CARD_W, ROW_H), wx, wy), SettingsAction::ToggleTopbarScreenshot));
    cy += ROW_H + 14;

    // ---------------- Desktop ----------------
    section_label(canvas, content_x, cy, "Desktop");
    cy += 18;
    card_bg(canvas, content_x, cy, CARD_W, ROW_H);
    row_label(canvas, content_x, cy, "Frosted Glass Behind Desktop Icons");
    toggle_right(canvas, "Desktop Icon Glass", right, cy, state.panel.desktop_icon_glass, accent);
    state.settings.hit_regions.push((to_global((content_x, cy, CARD_W, ROW_H), wx, wy), SettingsAction::ToggleIconGlass));
}

/// Converts a window-local rect tuple `(x, y, w, h)` to a global logical rectangle.
fn to_global(r: (i32, i32, i32, i32), wx: i32, wy: i32) -> Rectangle<i32, Logical> {
    Rectangle::new((wx + r.0, wy + r.1).into(), (r.2, r.3).into())
}

/// Pointer position relative to the settings window origin.
fn pointer_local(px: i32, py: i32, wx: i32, wy: i32) -> (i32, i32) {
    (px - wx, py - wy)
}

fn local_contains(r: (i32, i32, i32, i32), p: (i32, i32)) -> bool {
    p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
}

/// Small uppercase-weight caption above a grouped card ("Appearance", "Desktop & Dock", ...).
fn section_label(canvas: &mut SettingsCanvas, x: i32, y: i32, text: &str) {
    let col = canvas.pal.fg_secondary();
    canvas.inner.draw_text_bold_px(x + 4, y, text, 11.5, col);
}

/// Rounded grouped card with a 1px hairline border (macOS System Settings style).
fn card_bg(canvas: &mut SettingsCanvas, x: i32, y: i32, w: i32, h: i32) {
    let (bg, border) = if canvas.pal.light_mode {
        ([255, 255, 255, 205], [0, 0, 0, 22])
    } else {
        ([255, 255, 255, 13], [255, 255, 255, 26])
    };
    canvas.inner.fill_rounded_rect_aa(x, y, w, h, 10, bg);
    canvas.inner.stroke_rounded_rect_aa(x, y, w, h, 10, border);
}

/// Thin inset separator between two rows of a card.
fn card_separator(canvas: &mut SettingsCanvas, x: i32, y: i32, w: i32) {
    let col = if canvas.pal.light_mode { [0, 0, 0, 18] } else { [255, 255, 255, 16] };
    canvas.inner.fill_rect_blend(x + 12, y, w - 24, 1, col);
}

/// Left-aligned primary row label, vertically centered in a `ROW_H` row.
fn row_label(canvas: &mut SettingsCanvas, x: i32, y: i32, text: &str) {
    let col = canvas.pal.fg_primary();
    canvas.inner.draw_text_px(x + 14, y + (ROW_H - 13) / 2, text, 13.0, col);
}

/// Right-aligned on/off switch inside a row.
fn toggle_right(canvas: &mut SettingsCanvas, key: &str, right: i32, y: i32, on: bool, accent: [u8; 3]) {
    crate::panel::draw_animated_toggle_pill(&mut canvas.inner, key, right - 38, y + (ROW_H - 20) / 2, 38, 20, on, accent);
}

/// Right-aligned segmented control (single choice). Returns window-local rects of every segment.
fn segmented_control(
    canvas: &mut SettingsCanvas,
    right: i32,
    y: i32,
    seg_w: i32,
    labels: &[&str],
    selected: usize,
    pointer: (i32, i32),
) -> Vec<(i32, i32, i32, i32)> {
    let pal = canvas.pal;
    let h = 24;
    let n = labels.len() as i32;
    let total_w = seg_w * n;
    let x0 = right - total_w;
    let y0 = y + (ROW_H - h) / 2;
    let track = if pal.light_mode { [0, 0, 0, 16] } else { [255, 255, 255, 20] };
    canvas.inner.fill_rounded_rect_aa(x0, y0, total_w, h, 7, track);
    let mut rects = Vec::with_capacity(labels.len());
    for (i, label) in labels.iter().enumerate() {
        let sx = x0 + i as i32 * seg_w;
        let rect = (sx, y0, seg_w, h);
        let is_sel = i == selected;
        if is_sel {
            if pal.light_mode {
                canvas.inner.fill_rounded_rect_aa(sx + 2, y0 + 3, seg_w - 4, h - 4, 6, [0, 0, 0, 14]);
                canvas.inner.fill_rounded_rect_aa(sx + 2, y0 + 2, seg_w - 4, h - 4, 6, [255, 255, 255, 255]);
            } else {
                canvas.inner.fill_rounded_rect_aa(sx + 2, y0 + 2, seg_w - 4, h - 4, 6, [255, 255, 255, 54]);
            }
        } else {
            if local_contains(rect, pointer) {
                canvas.inner.fill_rounded_rect_aa(sx + 2, y0 + 2, seg_w - 4, h - 4, 6, pal.pill_hover());
            }
            // Hairline divider between two unselected neighbours
            let next_sel = i + 1 == selected;
            if i + 1 < labels.len() && !next_sel {
                canvas.inner.fill_rect_blend(sx + seg_w, y0 + 6, 1, h - 12, pal.divider());
            }
        }
        let fg = if is_sel { pal.fg_primary() } else { pal.fg_secondary() };
        let text = canvas.inner.ellipsize(label, 12.0, seg_w - 10);
        let tw = if is_sel {
            canvas.inner.measure_text_bold_px(&text, 12.0)
        } else {
            canvas.inner.measure_text_px(&text, 12.0)
        };
        let tx = sx + (seg_w - tw) / 2;
        if is_sel {
            canvas.inner.draw_text_bold_px(tx, y0 + 5, &text, 12.0, fg);
        } else {
            canvas.inner.draw_text_px(tx, y0 + 5, &text, 12.0, fg);
        }
        rects.push(rect);
    }
    rects
}

/// Right-aligned `- / +` stepper. Returns window-local rects `(minus, plus)`.
fn stepper(canvas: &mut SettingsCanvas, right: i32, y: i32) -> ((i32, i32, i32, i32), (i32, i32, i32, i32)) {
    let pal = canvas.pal;
    let bw = 26;
    let bh = 22;
    let by = y + (ROW_H - bh) / 2;
    let plus = (right - bw, by, bw, bh);
    let minus = (right - bw * 2 - 1, by, bw, bh);
    let bg = if pal.light_mode { [0, 0, 0, 16] } else { [255, 255, 255, 20] };
    canvas.inner.fill_rounded_rect_aa(minus.0, by, bw * 2 + 1, bh, 6, bg);
    canvas.inner.fill_rect_blend(plus.0 - 1, by + 5, 1, bh - 10, pal.divider());
    let fg = pal.fg_primary();
    let mcx = (minus.0 + bw / 2) as f32;
    let pcx = (plus.0 + bw / 2) as f32;
    let cyf = (by + bh / 2) as f32;
    crate::icons::draw_thick_line(&mut canvas.inner, mcx - 4.0, cyf, mcx + 4.0, cyf, 0.7, fg);
    crate::icons::draw_thick_line(&mut canvas.inner, pcx - 4.0, cyf, pcx + 4.0, cyf, 0.7, fg);
    crate::icons::draw_thick_line(&mut canvas.inner, pcx, cyf - 4.0, pcx, cyf + 4.0, 0.7, fg);
    (minus, plus)
}

/// Row with a label + value on the left and `[-] [slider] [+]` on the right.
#[allow(clippy::too_many_arguments)]
fn slider_row(
    canvas: &mut SettingsCanvas,
    settings: &mut SettingsState,
    (x, y, wx, wy): (i32, i32, i32, i32),
    label: &str,
    value: &str,
    norm: f64,
    accent: [u8; 3],
    kind: SliderKind,
    dec: SettingsAction,
    inc: SettingsAction,
) {
    let pal = canvas.pal;
    row_label(canvas, x, y, label);
    let lw = canvas.measure_text_px(label, 13.0);
    canvas.inner.draw_text_px(x + 14 + lw + 10, y + (ROW_H - 12) / 2, value, 11.5, pal.fg_secondary());

    let right = x + CARD_W - 12;
    let (minus, plus) = stepper(canvas, right, y);
    let track_w = 170;
    let track_x = minus.0 - 12 - track_w;
    let track_y = y + ROW_H / 2 - 2;
    let rail = if pal.light_mode { [0, 0, 0, 26] } else { [255, 255, 255, 30] };
    canvas.inner.fill_rounded_rect_aa(track_x, track_y, track_w, 4, 2, rail);
    let fill = (norm.clamp(0.0, 1.0) * track_w as f64).round() as i32;
    if fill > 0 {
        canvas.inner.fill_rounded_rect_aa(track_x, track_y, fill.max(4), 4, 2, [accent[0], accent[1], accent[2], 255]);
    }
    let knob = (track_x + fill.clamp(7, track_w - 7)) as f32;
    canvas.inner.fill_circle_aa(knob, (track_y + 3) as f32, 8.0, [0, 0, 0, 34]);
    canvas.inner.fill_circle_aa(knob, (track_y + 2) as f32, 7.5, [252, 252, 255, 255]);

    settings.slider_tracks.push((
        Rectangle::new((wx + track_x, wy + y + (ROW_H - 22) / 2).into(), (track_w, 22).into()),
        kind,
    ));
    settings.hit_regions.push((to_global(minus, wx, wy), dec));
    settings.hit_regions.push((to_global(plus, wx, wy), inc));
}

/// Bordered push button with centered label; registers its hit-rect.
#[allow(clippy::too_many_arguments)]
fn push_button(
    canvas: &mut SettingsCanvas,
    settings: &mut SettingsState,
    rect: (i32, i32, i32, i32),
    (wx, wy): (i32, i32),
    pointer: (i32, i32),
    label: &str,
    action: SettingsAction,
) {
    let pal = canvas.pal;
    let hovered = local_contains(rect, pointer);
    let (bg, border) = if pal.light_mode {
        (if hovered { [255, 255, 255, 255] } else { [255, 255, 255, 220] }, [0, 0, 0, 30])
    } else {
        (if hovered { [255, 255, 255, 34] } else { [255, 255, 255, 20] }, [255, 255, 255, 30])
    };
    canvas.inner.fill_rounded_rect_aa(rect.0, rect.1, rect.2, rect.3, 7, bg);
    canvas.inner.stroke_rounded_rect_aa(rect.0, rect.1, rect.2, rect.3, 7, border);
    let text = canvas.inner.ellipsize(label, 12.0, rect.2 - 12);
    let tw = canvas.measure_text_px(&text, 12.0);
    canvas.inner.draw_text_px(rect.0 + (rect.2 - tw) / 2, rect.1 + (rect.3 - 13) / 2, &text, 12.0, pal.fg_primary());
    settings.hit_regions.push((to_global(rect, wx, wy), action));
}

fn draw_setting_button(
    canvas: &mut SettingsCanvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    label: &str,
    active: bool,
    accent: [u8; 3],
) {
    // Grouped card row: hairline-bordered card, label on the left, switch aligned right
    card_bg(canvas, x, y, w, h);
    let pill_w = 38;
    let pill_h = 20;
    let pill_x = x + w - pill_w - 10;
    let pill_y = y + (h - pill_h) / 2;
    crate::panel::draw_animated_toggle_pill(
        &mut canvas.inner,
        label,
        pill_x,
        pill_y,
        pill_w,
        pill_h,
        active,
        accent,
    );
    let col = canvas.pal.fg_primary();
    let text = canvas.inner.ellipsize(label, 13.0, w - pill_w - 34);
    canvas.inner.draw_text_px(x + 12, y + (h - 13) / 2, &text, 13.0, col);
}

fn read_os_release() -> String {
    if let Ok(content) = fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
                return rest.trim_matches('"').to_string();
            }
        }
    }
    "Linux".to_string()
}

fn read_cpu_model() -> String {
    if let Ok(content) = fs::read_to_string("/proc/cpuinfo") {
        let mut model = None;
        let mut cores = 0;
        for line in content.lines() {
            if line.starts_with("processor") {
                cores += 1;
            } else if model.is_none() && line.starts_with("model name") {
                if let Some((_, v)) = line.split_once(':') {
                    model = Some(v.trim().to_string());
                }
            }
        }
        if let Some(m) = model {
            return format!("{} ({} threads)", m, cores.max(1));
        }
    }
    "Unknown CPU".to_string()
}

fn read_cpu_load() -> String {
    if let Ok(content) = fs::read_to_string("/proc/loadavg") {
        let parts: Vec<&str> = content.split_whitespace().take(3).collect();
        if parts.len() == 3 {
            return format!("Load avg: {} (1m), {} (5m), {} (15m)", parts[0], parts[1], parts[2]);
        }
    }
    "Normal".to_string()
}

fn read_ram_summary() -> String {
    if let Ok(content) = fs::read_to_string("/proc/meminfo") {
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in content.lines() {
            if line.starts_with("MemTotal:") {
                total_kb = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            } else if line.starts_with("MemAvailable:") {
                avail_kb = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
        }
        if total_kb > 0 {
            let used_mib = total_kb.saturating_sub(avail_kb) / 1024;
            let total_mib = total_kb / 1024;
            let pct = (used_mib * 100) / total_mib.max(1);
            return format!("{} MiB / {} MiB ({}%)", used_mib, total_mib, pct);
        }
    }
    "Unknown RAM".to_string()
}

fn read_disk_summary() -> String {
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        let Ok(root) = std::ffi::CString::new("/") else {
            return "Unavailable".to_string();
        };
        if libc::statvfs(root.as_ptr(), &mut stat) == 0 && stat.f_blocks > 0 {
            let total_gb = (stat.f_blocks * stat.f_frsize) / (1024 * 1024 * 1024);
            let avail_gb = (stat.f_bavail * stat.f_frsize) / (1024 * 1024 * 1024);
            let used_gb = total_gb.saturating_sub(avail_gb);
            return format!("{} GiB used / {} GiB total", used_gb, total_gb);
        }
    }
    " Mounted /".to_string()
}

fn read_gpu_name() -> String {
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let uevent = entry.path().join("device/uevent");
            if let Ok(text) = fs::read_to_string(uevent) {
                for line in text.lines() {
                    if let Some(drv) = line.strip_prefix("DRIVER=") {
                        return format!("DRM/KMS ({}) + Smithay GlesRenderer", drv);
                    }
                }
            }
        }
    }
    "Smithay GlesRenderer (EGL / OpenGL ES)".to_string()
}

fn read_input_devices() -> Vec<String> {
    let mut list = Vec::new();
    if let Ok(content) = fs::read_to_string("/proc/bus/input/devices") {
        for line in content.lines() {
            if let Some(name) = line.strip_prefix("N: Name=") {
                let clean = name.trim_matches('"').trim();
                if !clean.is_empty()
                    && !clean.contains("Power Button")
                    && !clean.contains("Video Bus")
                    && !clean.contains("Sleep Button")
                    && !list.iter().any(|x| x == clean)
                {
                    list.push(clean.to_string());
                }
            }
        }
    }
    if list.is_empty() {
        list.push("Standard Wayland / libinput Pointer & Keyboard".to_string());
    }
    list
}

/// Copies an RGBA image into the canvas, clipped to an anti-aliased rounded rectangle.
fn blit_rounded_rgba(canvas: &mut Canvas, x: i32, y: i32, w: i32, h: i32, radius: i32, rgba: &[u8]) {
    let r = radius as f32;
    for py in 0..h {
        for px in 0..w {
            let qx = ((px as f32 + 0.5) - w as f32 * 0.5).abs() - (w as f32 * 0.5 - r);
            let qy = ((py as f32 + 0.5) - h as f32 * 0.5).abs() - (h as f32 * 0.5 - r);
            let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let i = ((py * w + px) * 4) as usize;
            let Some(src) = rgba.get(i..i + 4) else { continue };
            let a = (src[3] as f32 * cov).round() as u8;
            canvas.blend_pixel(x + px, y + py, [src[0], src[1], src[2], a]);
        }
    }
}
