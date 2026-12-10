//! Unified, context-aware right-click menus for the compositor shell: empty desktop, desktop
//! icons/files (with an **Open With** submenu built from `.desktop` MIME associations), window
//! titlebars and every menu bar widget.
//!
//! Menus are lists of [`MenuRow`]s with a line icon, label, optional shortcut hint, checkmarks,
//! danger styling and one level of submenus. Menus opened from the menu bar warp out of the
//! clicked widget with the Magic Lamp popover effect (see `popover.rs`); everywhere else they
//! fade/slide in at the pointer.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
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
    utils::{Logical, Physical, Point, Rectangle, Scale, Transform},
};

use crate::{
    overlays::{DesktopIconAction, OverlayClick},
    panel::{Canvas, ClickTarget},
    render::OkayRenderElements,
    settings::SettingsTab,
    state::OkayState,
};

const ROW_H: i32 = 26;
const SEP_H: i32 = 9;
const HEADER_H: i32 = 22;
const PAD: i32 = 6;
const RADIUS: i32 = 11;
const FONT: f32 = 13.0;
const SHORTCUT_FONT: f32 = 11.5;

/// Line icons used in menus (drawn with a uniform 1.4 px stroke).
#[derive(Clone, Debug, PartialEq)]
pub enum MenuIcon {
    NewFolder,
    NewFile,
    Wallpaper,
    Cursor,
    Terminal,
    Refresh,
    Open,
    OpenWith,
    Rename,
    Copy,
    Cut,
    Paste,
    Trash,
    Info,
    Pin,
    Settings,
    Eye,
    Display,
    Minimize,
    Maximize,
    OnTop,
    Center,
    NextDesktop,
    Close,
    Screenshot,
    Region,
    Bell,
    Speaker,
    Mute,
    Shield,
    Chart,
    Cup,
    Pipette,
    Layers,
    Calendar,
    Sliders,
    Moon,
    /// Application icon (icon theme name).
    App(Option<String>),
}

/// What a menu entry does.
#[derive(Clone, Debug)]
pub enum CtxAction {
    Overlay(OverlayClick),
    Panel(ClickTarget),
    NewTextFile,
    PasteToDesktop,
    CopyPaths { paths: Vec<PathBuf>, cut: bool },
    OpenWith { exec: String, path: PathBuf },
    OpenSettings(SettingsTab),
    RefreshDesktop,
    FullScreenshot,
    RegionScreenshot,
    ToggleDnd,
    ToggleAdShield,
    ToggleShowWorkspaces,
    ToggleTopbarScreenshot,
    ToggleDesktopIcons,
    SetVolume(i32),
    RevealInFiles(PathBuf),
}

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub label: String,
    pub icon: MenuIcon,
    pub shortcut: Option<String>,
    pub action: Option<CtxAction>,
    pub enabled: bool,
    pub danger: bool,
    pub checked: Option<bool>,
    pub submenu: Vec<MenuRow>,
}

#[derive(Clone, Debug)]
pub enum MenuRow {
    Item(MenuItem),
    Separator,
    Header(String),
}

impl MenuItem {
    pub fn new(label: impl Into<String>, icon: MenuIcon, action: CtxAction) -> Self {
        Self { label: label.into(), icon, shortcut: None, action: Some(action), enabled: true, danger: false, checked: None, submenu: Vec::new() }
    }
    pub fn submenu(label: impl Into<String>, icon: MenuIcon, rows: Vec<MenuRow>) -> Self {
        Self { label: label.into(), icon, shortcut: None, action: None, enabled: !rows.is_empty(), danger: false, checked: None, submenu: rows }
    }
    pub fn shortcut(mut self, s: &str) -> Self {
        self.shortcut = Some(s.to_string());
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }
    pub fn row(self) -> MenuRow {
        MenuRow::Item(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitKind {
    /// (submenu index or `usize::MAX` for the root, row index)
    Row(usize, usize),
    /// Card background (absorbs clicks).
    Card,
}

pub struct ContextMenu {
    rows: Vec<MenuRow>,
    /// Global logical position of the top-left corner (before clamping).
    pos: Point<i32, Logical>,
    /// Output-local anchor of a menu bar widget: enables the Genie open/close warp.
    topbar_anchor: Option<(i32, i32)>,
    output_name: String,
    open_sub: Option<usize>,
    opened: Instant,
    hits: Vec<(Rectangle<i32, Logical>, HitKind)>,
}

// ------------------------------------------------------------------------------------------
// Opening
// ------------------------------------------------------------------------------------------

fn open(state: &mut OkayState, rows: Vec<MenuRow>, pos: Point<i32, Logical>, topbar_anchor: Option<(i32, i32)>) {
    let output_name = state
        .space
        .outputs()
        .find(|o| state.space.output_geometry(o).map(|g| g.contains(pos)).unwrap_or(false))
        .or_else(|| state.space.outputs().next())
        .map(|o| o.name())
        .unwrap_or_default();
    state.panel.pin_context_menu = None;
    state.panel.top_bar_menu = None;
    state.context_menu = Some(ContextMenu { rows, pos, topbar_anchor, output_name, open_sub: None, opened: Instant::now(), hits: Vec::new() });
}

fn shortcut_text(chord: &str) -> String {
    crate::keychord::KeyChord::parse(chord).map(|c| c.display()).unwrap_or_else(|| chord.to_string())
}

/// Right-click on empty desktop space.
pub fn open_desktop_menu(state: &mut OkayState, pos: Point<i32, Logical>) {
    let can_paste = read_shared_clipboard().is_some();
    let rows = vec![
        MenuItem::new("New Folder", MenuIcon::NewFolder, CtxAction::Overlay(OverlayClick::ContextNewFolder)).row(),
        MenuItem::new("New Text File", MenuIcon::NewFile, CtxAction::NewTextFile).row(),
        MenuItem::new("Paste", MenuIcon::Paste, CtxAction::PasteToDesktop).enabled(can_paste).row(),
        MenuRow::Separator,
        MenuItem::new("Open Terminal", MenuIcon::Terminal, CtxAction::Overlay(OverlayClick::ContextOpenTerminal))
            .shortcut(&shortcut_text("Super+Return"))
            .row(),
        MenuItem::new("Refresh", MenuIcon::Refresh, CtxAction::RefreshDesktop).row(),
        MenuItem::new("Show Desktop Icons", MenuIcon::Eye, CtxAction::ToggleDesktopIcons)
            .checked(state.overlays.show_desktop_icons)
            .row(),
        MenuRow::Separator,
        MenuItem::new("Change Wallpaper…", MenuIcon::Wallpaper, CtxAction::OpenSettings(SettingsTab::Appearance)).row(),
        MenuItem::new("Cursors & Personalization…", MenuIcon::Cursor, CtxAction::OpenSettings(SettingsTab::Personalization)).row(),
        MenuItem::new("Display Settings…", MenuIcon::Display, CtxAction::OpenSettings(SettingsTab::Displays)).row(),
        MenuItem::new("System Settings…", MenuIcon::Settings, CtxAction::OpenSettings(SettingsTab::Appearance))
            .shortcut(&shortcut_text("Super+I"))
            .row(),
    ];
    open(state, rows, pos, None);
}

/// Right-click on a desktop icon.
pub fn open_icon_menu(state: &mut OkayState, pos: Point<i32, Logical>, idx: usize) {
    let Some(icon) = state.overlays.desktop_icons.get(idx).cloned() else {
        return;
    };
    let path = match &icon.action {
        DesktopIconAction::OpenPath(p) => Some(p.clone()),
        _ => None,
    };
    let mut rows = vec![MenuItem::new("Open", MenuIcon::Open, CtxAction::Overlay(OverlayClick::IconCtxOpen(idx))).row()];
    if let Some(p) = path.as_ref() {
        rows.push(MenuItem::submenu("Open With", MenuIcon::OpenWith, open_with_rows(p)).row());
        rows.push(MenuItem::new("Show in Files", MenuIcon::NewFolder, CtxAction::RevealInFiles(p.clone())).row());
    }
    rows.push(MenuRow::Separator);
    let is_file = path.is_some();
    rows.push(MenuItem::new("Rename", MenuIcon::Rename, CtxAction::Overlay(OverlayClick::IconCtxRename(idx))).shortcut("F2").enabled(is_file).row());
    if let Some(p) = path.as_ref() {
        rows.push(MenuItem::new("Copy", MenuIcon::Copy, CtxAction::CopyPaths { paths: vec![p.clone()], cut: false }).row());
        rows.push(MenuItem::new("Cut", MenuIcon::Cut, CtxAction::CopyPaths { paths: vec![p.clone()], cut: true }).row());
    }
    rows.push(MenuItem::new("Pin to Dock", MenuIcon::Pin, CtxAction::Overlay(OverlayClick::IconCtxPin(idx))).row());
    rows.push(MenuRow::Separator);
    rows.push(MenuItem::new("Properties", MenuIcon::Info, CtxAction::Overlay(OverlayClick::IconCtxProperties(idx))).row());
    rows.push(MenuItem::new("Move to Trash", MenuIcon::Trash, CtxAction::Overlay(OverlayClick::IconCtxDelete(idx))).enabled(is_file).danger().row());
    open(state, rows, pos, None);
}

/// Right-click on a server-side titlebar.
pub fn open_window_menu(state: &mut OkayState, pos: Point<i32, Logical>, id: smithay::reexports::wayland_server::backend::ObjectId) {
    let is_pinned = state.workspaces.always_on_top.contains(&id);
    let is_max = state.workspaces.maximized.contains(&id);
    let rows = vec![
        MenuItem::new("Minimize", MenuIcon::Minimize, CtxAction::Overlay(OverlayClick::WinCtxMinimize(id.clone()))).shortcut(&shortcut_text("Super+M")).row(),
        MenuItem::new(if is_max { "Restore Size" } else { "Maximize" }, MenuIcon::Maximize, CtxAction::Overlay(OverlayClick::WinCtxMaximize(id.clone()))).row(),
        MenuItem::new("Always on Top", MenuIcon::OnTop, CtxAction::Overlay(OverlayClick::WinCtxPin(id.clone()))).shortcut(&shortcut_text("Super+A")).checked(is_pinned).row(),
        MenuRow::Separator,
        MenuItem::new("Center on Screen", MenuIcon::Center, CtxAction::Overlay(OverlayClick::WinCtxCenter(id.clone()))).shortcut(&shortcut_text("Super+C")).row(),
        MenuItem::new("Move to Next Desktop", MenuIcon::NextDesktop, CtxAction::Overlay(OverlayClick::WinCtxNextWs(id.clone()))).row(),
        MenuRow::Separator,
        MenuItem::new("Close Window", MenuIcon::Close, CtxAction::Overlay(OverlayClick::WinCtxClose(id))).shortcut(&shortcut_text("Super+Q")).danger().row(),
    ];
    open(state, rows, pos, None);
}

/// Right-click on the menu bar: widget-specific quick settings + Menu Bar Settings.
/// Returns `false` if `pos` is not on the menu bar.
pub fn open_topbar_menu(state: &mut OkayState, pos: Point<f64, Logical>) -> bool {
    if !(state.panel.dock_mode || state.panel.panel_top) {
        return false;
    }
    let Some(out_geo) = state
        .space
        .outputs()
        .find_map(|o| state.space.output_geometry(o).filter(|g| g.to_f64().contains(pos)))
    else {
        return false;
    };
    let local_y = pos.y - out_geo.loc.y as f64;
    if local_y < 0.0 || local_y >= state.panel.topbar_h() as f64 {
        return false;
    }
    let ipos = Point::<i32, Logical>::from((pos.x.round() as i32, pos.y.round() as i32));
    let target = crate::panel::click_target_at(state, ipos);
    let mut rows: Vec<MenuRow> = Vec::new();
    let header = |rows: &mut Vec<MenuRow>, t: &str| rows.push(MenuRow::Header(t.to_string()));
    match target {
        Some(ClickTarget::ToggleMute) => {
            header(&mut rows, "Sound");
            rows.push(MenuItem::new("Mute", MenuIcon::Mute, CtxAction::Panel(ClickTarget::ToggleMute)).checked(state.panel.volume_muted).row());
            for v in [25, 50, 75, 100] {
                rows.push(
                    MenuItem::new(format!("Volume {v}%"), MenuIcon::Speaker, CtxAction::SetVolume(v))
                        .checked(!state.panel.volume_muted && state.panel.volume_percent == v)
                        .row(),
                );
            }
            rows.push(MenuRow::Separator);
            rows.push(MenuItem::new("Sound Settings…", MenuIcon::Sliders, CtxAction::OpenSettings(SettingsTab::Sound)).row());
        }
        Some(ClickTarget::ToggleNotifDrawer) => {
            header(&mut rows, "Notifications");
            rows.push(MenuItem::new("Do Not Disturb", MenuIcon::Moon, CtxAction::ToggleDnd).checked(state.overlays.dnd_enabled).row());
            rows.push(MenuItem::new("Clear All", MenuIcon::Trash, CtxAction::Overlay(OverlayClick::ClearNotifications)).enabled(!state.overlays.history.is_empty() || !state.overlays.notifications.is_empty()).row());
            rows.push(MenuItem::new("Open Notification Center", MenuIcon::Bell, CtxAction::Panel(ClickTarget::ToggleNotifDrawer)).row());
        }
        Some(ClickTarget::ToggleControlCenter) => {
            header(&mut rows, "Control Center");
            rows.push(MenuItem::new("Open Control Center", MenuIcon::Sliders, CtxAction::Panel(ClickTarget::ToggleControlCenter)).row());
            rows.push(MenuItem::new("Wi-Fi Settings…", MenuIcon::Settings, CtxAction::OpenSettings(SettingsTab::Network)).row());
            rows.push(MenuItem::new("Bluetooth Settings…", MenuIcon::Settings, CtxAction::OpenSettings(SettingsTab::Bluetooth)).row());
        }
        Some(ClickTarget::ToggleSysMonPopup) => {
            header(&mut rows, "Activity");
            rows.push(MenuItem::new("Show Top Processes", MenuIcon::Chart, CtxAction::Panel(ClickTarget::ToggleSysMonPopup)).row());
            rows.push(MenuItem::new("Open System Monitor", MenuIcon::Chart, CtxAction::Panel(ClickTarget::LaunchItem(crate::panel::LauncherItem::SystemMonitor))).row());
            rows.push(MenuItem::new("About This Computer…", MenuIcon::Info, CtxAction::OpenSettings(SettingsTab::SystemInfo)).row());
        }
        Some(ClickTarget::OpenAdShieldSettings) => {
            header(&mut rows, "AdShield");
            rows.push(MenuItem::new("Block Ads & Trackers", MenuIcon::Shield, CtxAction::ToggleAdShield).checked(state.adshield.enabled).row());
            rows.push(MenuItem::new("AdShield Settings…", MenuIcon::Settings, CtxAction::OpenSettings(SettingsTab::AdShield)).row());
        }
        Some(ClickTarget::ToggleCaffeine) => {
            header(&mut rows, "Caffeine");
            rows.push(MenuItem::new("Keep Display Awake", MenuIcon::Cup, CtxAction::Panel(ClickTarget::ToggleCaffeine)).checked(state.panel.caffeine_enabled).row());
        }
        Some(ClickTarget::StartColorPicker) => {
            header(&mut rows, "Color Picker");
            rows.push(MenuItem::new("Pick a Color", MenuIcon::Pipette, CtxAction::Panel(ClickTarget::StartColorPicker)).row());
        }
        Some(ClickTarget::ToggleTrayDrawer) => {
            header(&mut rows, "Running Apps");
            rows.push(MenuItem::new("Show Running Apps", MenuIcon::Layers, CtxAction::Panel(ClickTarget::ToggleTrayDrawer)).row());
            rows.push(MenuItem::new("Show All Windows", MenuIcon::Layers, CtxAction::Panel(ClickTarget::ToggleOverview)).row());
        }
        Some(ClickTarget::StartScreenshot) | Some(ClickTarget::AreaScreenshot) => {
            header(&mut rows, "Screenshot");
            rows.push(MenuItem::new("Capture Entire Screen", MenuIcon::Screenshot, CtxAction::FullScreenshot).shortcut(&shortcut_text(&state.panel.screenshot_full_keys)).row());
            rows.push(MenuItem::new("Capture Selected Region", MenuIcon::Region, CtxAction::RegionScreenshot).shortcut(&shortcut_text(&state.panel.screenshot_area_keys)).row());
            rows.push(MenuItem::new("Open Screenshots Folder", MenuIcon::NewFolder, CtxAction::RevealInFiles(screenshots_dir())).row());
            rows.push(MenuRow::Separator);
            rows.push(MenuItem::new("Screenshot Shortcuts…", MenuIcon::Settings, CtxAction::OpenSettings(SettingsTab::Personalization)).row());
        }
        Some(ClickTarget::ToggleCalendar) => {
            header(&mut rows, "Date & Time");
            rows.push(MenuItem::new("Show Calendar", MenuIcon::Calendar, CtxAction::Panel(ClickTarget::ToggleCalendar)).row());
            rows.push(MenuItem::new("Do Not Disturb", MenuIcon::Moon, CtxAction::ToggleDnd).checked(state.overlays.dnd_enabled).row());
        }
        Some(ClickTarget::Workspace(_)) => {
            header(&mut rows, "Desktops");
            rows.push(MenuItem::new("Show Desktops in Menu Bar", MenuIcon::Eye, CtxAction::ToggleShowWorkspaces).checked(state.panel.show_workspaces).row());
            rows.push(MenuItem::new("Show All Windows", MenuIcon::Layers, CtxAction::Panel(ClickTarget::ToggleOverview)).row());
        }
        _ => {}
    }
    if !rows.is_empty() {
        rows.push(MenuRow::Separator);
    }
    rows.push(MenuItem::new("Show Screenshot Button", MenuIcon::Screenshot, CtxAction::ToggleTopbarScreenshot).checked(state.panel.topbar_screenshot_button).row());
    rows.push(MenuItem::new("Show Desktops", MenuIcon::Layers, CtxAction::ToggleShowWorkspaces).checked(state.panel.show_workspaces).row());
    rows.push(MenuItem::new("Menu Bar Settings…", MenuIcon::Settings, CtxAction::OpenSettings(SettingsTab::Appearance)).row());

    let local_x = ipos.x - out_geo.loc.x;
    let anchor = (local_x, state.panel.topbar_h() - 3);
    let menu_pos = Point::from((ipos.x - 18, out_geo.loc.y + state.panel.topbar_h() + 6));
    open(state, rows, menu_pos, Some(anchor));
    true
}

fn screenshots_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp")).join("Pictures/Screenshots")
}

// ------------------------------------------------------------------------------------------
// Open With (freedesktop MIME associations, see `mimeapps.rs`)
// ------------------------------------------------------------------------------------------

/// Builds the Open With submenu for `path` (default app first, then other capable apps).
fn open_with_rows(path: &Path) -> Vec<MenuRow> {
    let (mime, apps, default_id) = crate::mimeapps::apps_for(path);
    let mut rows = Vec::new();
    for (i, app) in apps.iter().take(14).enumerate() {
        let is_default = i == 0 && Some(&app.id) == default_id.as_ref();
        let label = if is_default { format!("{} (default)", app.name) } else { app.name.clone() };
        rows.push(MenuItem::new(label, MenuIcon::App(app.icon.clone()), CtxAction::OpenWith { exec: app.exec.clone(), path: path.to_path_buf() }).row());
        if is_default && apps.len() > 1 {
            rows.push(MenuRow::Separator);
        }
    }
    if rows.is_empty() {
        rows.push(MenuRow::Header(format!("No apps for {mime}")));
    }
    rows
}

// ------------------------------------------------------------------------------------------
// Shared file clipboard (same format as okay-files)
// ------------------------------------------------------------------------------------------

fn shared_clipboard_file() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("okay-files-clipboard")
}

fn write_shared_clipboard(paths: &[PathBuf], cut: bool) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let mut body: Vec<u8> = if cut { b"cut\n".to_vec() } else { b"copy\n".to_vec() };
    for p in paths {
        body.extend_from_slice(p.as_os_str().as_bytes());
        body.push(b'\n');
    }
    std::fs::write(shared_clipboard_file(), body)
}

fn read_shared_clipboard() -> Option<(bool, Vec<PathBuf>)> {
    use std::os::unix::ffi::OsStrExt;
    let data = std::fs::read(shared_clipboard_file()).ok()?;
    let mut lines = data.split(|&b| b == b'\n');
    let cut = match lines.next()? {
        b"copy" => false,
        b"cut" => true,
        _ => return None,
    };
    let paths: Vec<PathBuf> = lines.filter(|l| !l.is_empty()).map(|l| PathBuf::from(std::ffi::OsStr::from_bytes(l))).filter(|p| p.exists()).collect();
    (!paths.is_empty()).then_some((cut, paths))
}

fn unique_target(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().unwrap_or(name).to_string_lossy().into_owned();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 2..1000 {
        let c = dir.join(format!("{stem} {n}{ext}"));
        if !c.exists() {
            return c;
        }
    }
    dir.join(format!("{stem} copy{ext}"))
}

fn copy_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)
    } else if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_recursive(&e.path(), &dst.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

fn desktop_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Desktop"))
}

// ------------------------------------------------------------------------------------------
// Actions
// ------------------------------------------------------------------------------------------

fn run_action(state: &mut OkayState, action: CtxAction, pos: Point<f64, Logical>) {
    let socket = state.socket_name.clone();
    match action {
        CtxAction::Overlay(OverlayClick::ContextOpenTerminal) => {
            let dir = desktop_dir().filter(|d| d.is_dir()).or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| PathBuf::from("/"));
            if crate::mimeapps::open_terminal_in(&dir, Some(&socket)).is_err() {
                crate::overlays::run_overlay_action(state, OverlayClick::ContextOpenTerminal, pos);
            }
        }
        CtxAction::Overlay(a) => {
            crate::overlays::run_overlay_action(state, a, pos);
        }
        CtxAction::Panel(t) => crate::panel::run_click_target(state, t),
        CtxAction::NewTextFile => {
            if let Some(dir) = desktop_dir() {
                let _ = std::fs::create_dir_all(&dir);
                let target = unique_target(&dir, std::ffi::OsStr::new("Untitled.txt"));
                match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
                    Ok(_) => {
                        state.overlays.refresh_desktop_icons();
                        // Jump straight into renaming the new file.
                        if let Some(idx) = state.overlays.desktop_icons.iter().position(|i| matches!(&i.action, DesktopIconAction::OpenPath(p) if *p == target)) {
                            state.overlays.selected_icons = vec![idx];
                            state.overlays.begin_renaming_icon(idx);
                        }
                    }
                    Err(e) => state.overlays.push_notification("Couldn't Create File", format!("{e}")),
                }
            }
        }
        CtxAction::PasteToDesktop => {
            let (Some((cut, paths)), Some(dir)) = (read_shared_clipboard(), desktop_dir()) else {
                return;
            };
            let mut done = 0;
            for src in &paths {
                let Some(name) = src.file_name() else { continue };
                let dst = unique_target(&dir, name);
                let ok = if cut {
                    std::fs::rename(src, &dst).is_ok() || (copy_recursive(src, &dst).is_ok() && remove_any(src).is_ok())
                } else {
                    copy_recursive(src, &dst).is_ok()
                };
                done += ok as usize;
            }
            if cut {
                let _ = std::fs::remove_file(shared_clipboard_file());
            }
            state.overlays.refresh_desktop_icons();
            state.overlays.push_notification(if cut { "Moved to Desktop" } else { "Pasted to Desktop" }, format!("{done} of {} item(s)", paths.len()));
        }
        CtxAction::CopyPaths { paths, cut } => {
            if write_shared_clipboard(&paths, cut).is_ok() {
                let text = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
                state.overlays.push_clipboard_text(text.clone());
                state.set_compositor_clipboard(text);
                state.overlays.show_osd(if cut { "Cut" } else { "Copied" }, &format!("{} item(s)", paths.len()), None);
            }
        }
        CtxAction::OpenWith { exec, path } => {
            if let Err(e) = crate::mimeapps::launch(&exec, &path, Some(&socket)) {
                state.overlays.push_notification("Couldn't Open", format!("{e}"));
            }
        }
        CtxAction::OpenSettings(tab) => {
            state.settings.open = true;
            state.settings.active_tab = tab;
            state.settings.refresh_system_info();
        }
        CtxAction::RefreshDesktop => {
            state.overlays.refresh_desktop_icons();
            state.desktop.reload();
        }
        CtxAction::FullScreenshot => crate::overlays::take_screenshot(state),
        CtxAction::RegionScreenshot => crate::overlays::begin_area_screenshot(state),
        CtxAction::ToggleDnd => {
            state.overlays.dnd_enabled = !state.overlays.dnd_enabled;
            let on = state.overlays.dnd_enabled;
            state.overlays.show_osd("Do Not Disturb", if on { "Enabled" } else { "Disabled" }, None);
        }
        CtxAction::ToggleAdShield => {
            crate::overlays::run_overlay_action(state, OverlayClick::ControlToggleAdShield, pos);
        }
        CtxAction::ToggleShowWorkspaces => {
            state.panel.show_workspaces = !state.panel.show_workspaces;
            save(state);
        }
        CtxAction::ToggleTopbarScreenshot => {
            state.panel.topbar_screenshot_button = !state.panel.topbar_screenshot_button;
            save(state);
        }
        CtxAction::ToggleDesktopIcons => {
            state.overlays.show_desktop_icons = !state.overlays.show_desktop_icons;
        }
        CtxAction::SetVolume(v) => {
            if state.panel.volume_muted {
                state.panel.toggle_mute();
            }
            state.panel.set_volume(v);
            state.overlays.show_osd("Volume", &format!("{v}%"), Some(v));
        }
        CtxAction::RevealInFiles(p) => {
            let _ = std::fs::create_dir_all(if p.is_dir() || !p.exists() { &p } else { p.parent().unwrap_or(&p) });
            let program = crate::panel::file_manager_program(crate::panel::OKAY_FILES);
            if Command::new(&program).arg(&p).env("WAYLAND_DISPLAY", &socket).spawn().is_err() {
                crate::panel::spawn_file_manager(&state.panel.default_file_manager, &socket, Some(&p));
            }
        }
    }
}

fn remove_any(p: &Path) -> std::io::Result<()> {
    if p.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

fn save(state: &OkayState) {
    state.panel.save_full_config(
        state.pointer_sensitivity,
        state.natural_scroll,
        state.animations.enabled,
        state.animations.speed,
        state.animations.minimize_effect,
        &state.settings.xkb_layout,
    );
}

/// Pointer press while a menu is open. Returns `true` when the press was consumed.
pub fn handle_press(state: &mut OkayState, pos: Point<f64, Logical>, button: u32) -> bool {
    let Some(menu) = state.context_menu.as_mut() else {
        return false;
    };
    let hit = menu.hits.iter().rev().find(|(r, _)| r.to_f64().contains(pos)).map(|(_, k)| *k);
    match hit {
        Some(HitKind::Row(level, idx)) => {
            let rows = if level == usize::MAX { &menu.rows } else {
                match menu.rows.get(level) {
                    Some(MenuRow::Item(it)) => &it.submenu,
                    _ => return true,
                }
            };
            let Some(MenuRow::Item(item)) = rows.get(idx) else {
                return true;
            };
            if !item.enabled {
                return true;
            }
            if !item.submenu.is_empty() {
                menu.open_sub = Some(idx);
                return true;
            }
            if let Some(action) = item.action.clone() {
                state.context_menu = None;
                run_action(state, action, pos);
            }
            true
        }
        Some(HitKind::Card) => true,
        None => {
            state.context_menu = None;
            // A right-click elsewhere re-targets (opens the menu for the new spot).
            button == 0x110
        }
    }
}

// ------------------------------------------------------------------------------------------
// Rendering
// ------------------------------------------------------------------------------------------

fn row_height(row: &MenuRow) -> i32 {
    match row {
        MenuRow::Item(_) => ROW_H,
        MenuRow::Separator => SEP_H,
        MenuRow::Header(_) => HEADER_H,
    }
}

fn measure(canvas: &Canvas, rows: &[MenuRow]) -> (i32, i32) {
    let mut w = 196;
    let mut h = PAD * 2;
    for r in rows {
        h += row_height(r);
        match r {
            MenuRow::Item(it) => {
                let mut rw = 40 + canvas.measure_text_px(&it.label, FONT) + 24;
                if let Some(s) = &it.shortcut {
                    rw += canvas.measure_text_px(s, SHORTCUT_FONT) + 18;
                }
                if !it.submenu.is_empty() {
                    rw += 16;
                }
                w = w.max(rw);
            }
            MenuRow::Header(t) => w = w.max(canvas.measure_text_bold_px(t, 11.5) + 32),
            MenuRow::Separator => {}
        }
    }
    (w.min(420), h)
}

/// Draws a card for `rows`; returns the canvas and the local rects of item rows.
fn draw_card(rows: &[MenuRow], w: i32, h: i32, hovered: Option<usize>, open_sub: Option<usize>, accent: [u8; 3]) -> (Canvas, Vec<(usize, (i32, i32, i32, i32))>) {
    let pal = crate::panel::active_m3_palette();
    let mut c = Canvas::new(w, h);
    c.fill_frosted_backdrop_panel(0, 0, w, h, RADIUS);
    let (fg, fg2) = (pal.fg_primary(), pal.fg_secondary());
    let mut rects = Vec::new();
    let mut y = PAD;
    for (i, row) in rows.iter().enumerate() {
        match row {
            MenuRow::Separator => {
                c.fill_rect_blend(12, y + SEP_H / 2, w - 24, 1, pal.divider());
            }
            MenuRow::Header(t) => {
                c.draw_text_bold_px(14, y + 5, t, 11.5, fg2);
            }
            MenuRow::Item(it) => {
                let r = (PAD, y, w - PAD * 2, ROW_H);
                let lit = it.enabled && (hovered == Some(i) || open_sub == Some(i));
                let (text_col, sub_col) = if lit {
                    let bg = if it.danger { [215, 60, 72] } else { accent };
                    c.fill_rounded_rect_aa(r.0, r.1, r.2, r.3, 6, [bg[0], bg[1], bg[2], 235]);
                    let f = crate::panel::contrast_fg(bg);
                    (f, [f[0], f[1], f[2], 210])
                } else if !it.enabled {
                    ([fg[0], fg[1], fg[2], 95], [fg2[0], fg2[1], fg2[2], 80])
                } else if it.danger {
                    (if pal.light_mode { [198, 42, 56, 255] } else { [255, 120, 128, 255] }, fg2)
                } else {
                    (fg, fg2)
                };
                let icx = (PAD + 15) as f32;
                let icy = (y + ROW_H / 2) as f32;
                if let Some(on) = it.checked {
                    if on {
                        crate::icons::draw_thick_line(&mut c, icx - 4.5, icy, icx - 1.5, icy + 3.2, 0.8, text_col);
                        crate::icons::draw_thick_line(&mut c, icx - 1.5, icy + 3.2, icx + 4.5, icy - 3.8, 0.8, text_col);
                    }
                } else {
                    draw_menu_icon(&mut c, &it.icon, icx, icy, text_col);
                }
                c.draw_text_px(PAD + 32, y + (ROW_H - 14) / 2, &it.label, FONT, text_col);
                let mut rx = w - PAD - 10;
                if !it.submenu.is_empty() {
                    crate::icons::draw_thick_line(&mut c, rx as f32 - 3.0, icy - 4.0, rx as f32 + 0.5, icy, 0.7, text_col);
                    crate::icons::draw_thick_line(&mut c, rx as f32 + 0.5, icy, rx as f32 - 3.0, icy + 4.0, 0.7, text_col);
                    rx -= 14;
                }
                if let Some(s) = &it.shortcut {
                    let sw = c.measure_text_px(s, SHORTCUT_FONT);
                    c.draw_text_px(rx - sw, y + (ROW_H - 12) / 2, s, SHORTCUT_FONT, sub_col);
                }
                rects.push((i, r));
            }
        }
        y += row_height(row);
    }
    (c, rects)
}

fn upload(renderer: &mut GlesRenderer, c: &Canvas, pos: Point<i32, Logical>, scale: Scale<f64>, alpha: f32) -> Option<OkayRenderElements> {
    let buf = MemoryRenderBuffer::from_slice(&c.pixels, Fourcc::Abgr8888, (c.width, c.height), 1, Transform::Normal, None);
    let phys: Point<f64, Physical> = pos.to_f64().to_physical(scale);
    MemoryRenderBufferRenderElement::from_buffer(renderer, phys, &buf, Some(alpha), None, Some((c.width, c.height).into()), Kind::Unspecified)
        .ok()
        .map(OkayRenderElements::Memory)
}

/// Render elements (front-to-back) of the open context menu on `output`.
pub fn render_elements(state: &mut OkayState, renderer: &mut GlesRenderer, output: &Output, scale: Scale<f64>) -> Vec<OkayRenderElements> {
    let mut out = Vec::new();
    let Some(output_geo) = state.space.output_geometry(output) else {
        return out;
    };
    let topbar_open = state.context_menu.as_ref().map(|m| m.topbar_anchor.is_some() && m.output_name == output.name()).unwrap_or(false);
    let genie_t = state.animations.step_popover("ctx_menu", topbar_open);
    let accent = state.panel.accent_rgb();
    let pointer = state.pointer_location;
    let anim = state.animations.enabled;

    let Some(mut menu) = state.context_menu.take() else {
        // Let a closing menu bar menu finish its warp back into the widget.
        out.extend(crate::popover::topbar_popover_elements(state, renderer, output, scale, "ctx_menu", None, genie_t));
        return out;
    };
    if menu.output_name != output.name() {
        state.context_menu = Some(menu);
        return out;
    }
    out = render_menu(state, &mut menu, renderer, output, output_geo, scale, accent, pointer, anim, genie_t);
    state.context_menu = Some(menu);
    out
}

#[allow(clippy::too_many_arguments)]
fn render_menu(
    state: &OkayState,
    menu: &mut ContextMenu,
    renderer: &mut GlesRenderer,
    output: &Output,
    output_geo: Rectangle<i32, Logical>,
    scale: Scale<f64>,
    accent: [u8; 3],
    pointer: Point<f64, Logical>,
    anim: bool,
    genie_t: f32,
) -> Vec<OkayRenderElements> {
    let mut out = Vec::new();
    menu.hits.clear();
    let probe = Canvas::new(1, 1);
    let (w, h) = measure(&probe, &menu.rows);
    let lx = (menu.pos.x - output_geo.loc.x).clamp(6, (output_geo.size.w - w - 6).max(6));
    let ly = (menu.pos.y - output_geo.loc.y).clamp(6, (output_geo.size.h - h - 6).max(6));
    let to_global = |r: (i32, i32, i32, i32), ox: i32, oy: i32| -> Rectangle<i32, Logical> {
        Rectangle::new((output_geo.loc.x + ox + r.0, output_geo.loc.y + oy + r.1).into(), (r.2, r.3).into())
    };

    // Hover → root row; hovering an item with a submenu opens it.
    let mut hovered_root = None;
    {
        let mut y = PAD;
        for (i, row) in menu.rows.iter().enumerate() {
            if let MenuRow::Item(it) = row {
                let g = to_global((PAD, y, w - PAD * 2, ROW_H), lx, ly);
                if g.to_f64().contains(pointer) {
                    hovered_root = Some(i);
                    if it.enabled && !it.submenu.is_empty() {
                        menu.open_sub = Some(i);
                    } else {
                        menu.open_sub = None;
                    }
                }
            }
            y += row_height(row);
        }
    }

    // Submenu card (drawn in front of the root card).
    if let Some(si) = menu.open_sub {
        if let Some(MenuRow::Item(parent)) = menu.rows.get(si) {
            let sub = parent.submenu.clone();
            let (sw, sh) = measure(&probe, &sub);
            let row_y = PAD + menu.rows[..si].iter().map(row_height).sum::<i32>();
            let mut sx = lx + w - 4;
            if sx + sw > output_geo.size.w - 6 {
                sx = lx - sw + 4;
            }
            let sy = (ly + row_y - PAD).clamp(6, (output_geo.size.h - sh - 6).max(6));
            let mut hovered_sub = None;
            let mut y = PAD;
            for (i, row) in sub.iter().enumerate() {
                if matches!(row, MenuRow::Item(_)) {
                    let g = to_global((PAD, y, sw - PAD * 2, ROW_H), sx, sy);
                    if g.to_f64().contains(pointer) {
                        hovered_sub = Some(i);
                    }
                    menu.hits.push((g, HitKind::Row(si, i)));
                }
                y += row_height(row);
            }
            menu.hits.insert(0, (to_global((0, 0, sw, sh), sx, sy), HitKind::Card));
            let (canvas, _) = draw_card(&sub, sw, sh, hovered_sub, None, accent);
            if let Some(e) = upload(renderer, &canvas, Point::from((sx, sy)), scale, 1.0) {
                out.push(e);
            }
            if let Some(bd) = crate::render::panel_backdrop_element(state, renderer, output, scale, "ctx_menu_sub", Rectangle::new((sx, sy).into(), (sw, sh).into()), RADIUS as f32, 1.0) {
                out.push(bd);
            }
        }
    }

    let (canvas, rects) = draw_card(&menu.rows, w, h, hovered_root, menu.open_sub, accent);
    for (i, r) in rects {
        menu.hits.push((to_global(r, lx, ly), HitKind::Row(usize::MAX, i)));
    }
    menu.hits.insert(0, (to_global((0, 0, w, h), lx, ly), HitKind::Card));

    if let Some(anchor) = menu.topbar_anchor {
        let frame = crate::popover::PopoverFrame::new(canvas.pixels, w, h, (lx, ly), anchor.0, anchor.1, RADIUS as f32);
        out.extend(crate::popover::topbar_popover_elements(state, renderer, output, scale, "ctx_menu", Some(frame), genie_t));
        return out;
    }

    // Pointer menus: quick fade + 4 px slide-in.
    let t = if anim { (menu.opened.elapsed().as_secs_f32() / 0.12).clamp(0.0, 1.0) } else { 1.0 };
    let e = 1.0 - (1.0 - t).powi(3);
    let pos = Point::from((lx, ly - ((1.0 - e) * 4.0).round() as i32));
    if let Some(el) = upload(renderer, &canvas, pos, scale, e) {
        out.push(el);
    }
    if let Some(bd) = crate::render::panel_backdrop_element(state, renderer, output, scale, "ctx_menu", Rectangle::new(pos, (w, h).into()), RADIUS as f32, e) {
        out.push(bd);
    }
    out
}

// ------------------------------------------------------------------------------------------
// Icons
// ------------------------------------------------------------------------------------------

/// Draws a 14 px line icon centered at (`cx`, `cy`).
pub fn draw_menu_icon(c: &mut Canvas, icon: &MenuIcon, cx: f32, cy: f32, col: [u8; 4]) {
    let l = |c: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32| crate::icons::draw_thick_line(c, cx + x0, cy + y0, cx + x1, cy + y1, 0.7, col);
    let rect = |c: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32| {
        crate::icons::draw_thick_line(c, cx + x0, cy + y0, cx + x1, cy + y0, 0.7, col);
        crate::icons::draw_thick_line(c, cx + x1, cy + y0, cx + x1, cy + y1, 0.7, col);
        crate::icons::draw_thick_line(c, cx + x1, cy + y1, cx + x0, cy + y1, 0.7, col);
        crate::icons::draw_thick_line(c, cx + x0, cy + y1, cx + x0, cy + y0, 0.7, col);
    };
    let arc = |c: &mut Canvas, r: f32, a0: f32, a1: f32| {
        let n = 16;
        for k in 0..n {
            let t0 = (a0 + (a1 - a0) * k as f32 / n as f32).to_radians();
            let t1 = (a0 + (a1 - a0) * (k + 1) as f32 / n as f32).to_radians();
            crate::icons::draw_thick_line(c, cx + r * t0.cos(), cy + r * t0.sin(), cx + r * t1.cos(), cy + r * t1.sin(), 0.7, col);
        }
    };
    match icon {
        MenuIcon::NewFolder => {
            l(c, -6.0, -4.0, -2.0, -4.0);
            l(c, -2.0, -4.0, -0.5, -2.5);
            l(c, -0.5, -2.5, 6.0, -2.5);
            rect(c, -6.0, -2.5, 6.0, 4.5);
        }
        MenuIcon::NewFile => {
            l(c, -4.5, -6.0, 1.5, -6.0);
            l(c, 1.5, -6.0, 4.5, -3.0);
            l(c, 4.5, -3.0, 4.5, 6.0);
            l(c, 4.5, 6.0, -4.5, 6.0);
            l(c, -4.5, 6.0, -4.5, -6.0);
            l(c, -2.0, 0.0, 2.0, 0.0);
            l(c, -2.0, 2.8, 2.0, 2.8);
        }
        MenuIcon::Wallpaper | MenuIcon::Display => {
            rect(c, -6.5, -5.0, 6.5, 3.5);
            if *icon == MenuIcon::Display {
                l(c, -2.5, 6.0, 2.5, 6.0);
                l(c, 0.0, 3.5, 0.0, 6.0);
            } else {
                l(c, -6.0, 3.0, -2.0, -1.0);
                l(c, -2.0, -1.0, 1.0, 2.0);
                l(c, 1.0, 2.0, 3.0, 0.0);
                l(c, 3.0, 0.0, 6.0, 3.0);
                c.fill_circle_aa(cx + 3.0, cy - 2.5, 1.1, col);
            }
        }
        MenuIcon::Cursor => {
            let p = [(-3.5, -6.0), (-3.5, 5.0), (-0.8, 2.6), (1.2, 6.2), (2.9, 5.4), (1.0, 1.8), (4.4, 1.8)];
            for k in 0..p.len() {
                let (a, b) = (p[k], p[(k + 1) % p.len()]);
                l(c, a.0, a.1, b.0, b.1);
            }
        }
        MenuIcon::Terminal => {
            rect(c, -6.5, -5.0, 6.5, 5.0);
            l(c, -4.0, -2.0, -1.5, 0.0);
            l(c, -1.5, 0.0, -4.0, 2.0);
            l(c, 0.5, 2.5, 3.5, 2.5);
        }
        MenuIcon::Refresh => {
            arc(c, 5.0, -60.0, 230.0);
            let (ax, ay) = (5.0 * (-60f32).to_radians().cos(), 5.0 * (-60f32).to_radians().sin());
            l(c, ax, ay, ax - 3.2, ay - 0.4);
            l(c, ax, ay, ax + 0.4, ay + 3.0);
        }
        MenuIcon::Open => {
            rect(c, -6.0, -4.0, 4.0, 6.0);
            l(c, -1.0, 1.0, 6.0, -6.0);
            l(c, 6.0, -6.0, 2.0, -6.0);
            l(c, 6.0, -6.0, 6.0, -2.0);
        }
        MenuIcon::OpenWith => {
            for (dx, dy) in [(-3.2, -3.2), (3.2, -3.2), (-3.2, 3.2), (3.2, 3.2)] {
                c.stroke_rounded_rect_aa((cx + dx - 2.3).round() as i32, (cy + dy - 2.3).round() as i32, 5, 5, 1, col);
            }
        }
        MenuIcon::Rename => {
            l(c, -5.5, 5.5, -5.0, 2.5);
            l(c, -5.0, 2.5, 3.0, -5.5);
            l(c, 3.0, -5.5, 5.5, -3.0);
            l(c, 5.5, -3.0, -2.5, 5.0);
            l(c, -2.5, 5.0, -5.5, 5.5);
        }
        MenuIcon::Copy => {
            rect(c, -3.0, -6.0, 5.5, 3.0);
            l(c, -5.5, -3.0, -5.5, 6.0);
            l(c, -5.5, 6.0, 2.5, 6.0);
        }
        MenuIcon::Cut => {
            c.stroke_rounded_rect_aa((cx - 6.0).round() as i32, (cy + 1.5).round() as i32, 5, 5, 2, col);
            c.stroke_rounded_rect_aa((cx + 1.0).round() as i32, (cy + 1.5).round() as i32, 5, 5, 2, col);
            l(c, -2.0, 1.5, 4.0, -6.0);
            l(c, 2.0, 1.5, -4.0, -6.0);
        }
        MenuIcon::Paste => {
            rect(c, -5.0, -4.5, 5.0, 6.0);
            rect(c, -2.0, -6.5, 2.0, -3.5);
        }
        MenuIcon::Trash => {
            l(c, -6.0, -4.0, 6.0, -4.0);
            l(c, -2.0, -4.0, -1.5, -6.0);
            l(c, -1.5, -6.0, 1.5, -6.0);
            l(c, 1.5, -6.0, 2.0, -4.0);
            l(c, -4.5, -4.0, -3.5, 6.0);
            l(c, -3.5, 6.0, 3.5, 6.0);
            l(c, 3.5, 6.0, 4.5, -4.0);
            l(c, -1.0, -1.5, -1.0, 3.5);
            l(c, 1.0, -1.5, 1.0, 3.5);
        }
        MenuIcon::Info => {
            arc(c, 6.0, 0.0, 360.0);
            l(c, 0.0, -0.5, 0.0, 3.5);
            c.fill_circle_aa(cx, cy - 3.0, 0.9, col);
        }
        MenuIcon::Pin => {
            l(c, -3.0, -6.0, 3.0, -6.0);
            l(c, -2.0, -6.0, -2.0, -1.0);
            l(c, 2.0, -6.0, 2.0, -1.0);
            l(c, -4.5, -1.0, 4.5, -1.0);
            l(c, 0.0, -1.0, 0.0, 6.5);
        }
        MenuIcon::Settings => {
            arc(c, 3.0, 0.0, 360.0);
            for k in 0..8 {
                let a = (k as f32 * 45.0).to_radians();
                l(c, 4.6 * a.cos(), 4.6 * a.sin(), 6.4 * a.cos(), 6.4 * a.sin());
            }
            arc(c, 4.8, 0.0, 360.0);
        }
        MenuIcon::Eye => {
            for s in [-1.0f32, 1.0] {
                let n = 10;
                for k in 0..n {
                    let x0 = -6.5 + 13.0 * k as f32 / n as f32;
                    let x1 = -6.5 + 13.0 * (k + 1) as f32 / n as f32;
                    let y = |x: f32| s * 4.2 * (1.0 - (x / 6.5).powi(2));
                    l(c, x0, y(x0), x1, y(x1));
                }
            }
            arc(c, 2.0, 0.0, 360.0);
        }
        MenuIcon::Minimize => l(c, -5.0, 3.5, 5.0, 3.5),
        MenuIcon::Maximize => {
            rect(c, -5.5, -5.5, 5.5, 5.5);
            l(c, -5.5, -3.0, 5.5, -3.0);
        }
        MenuIcon::OnTop => {
            rect(c, -6.0, -1.0, 3.0, 6.0);
            rect(c, -3.0, -5.5, 6.0, 1.5);
        }
        MenuIcon::Center => {
            rect(c, -6.0, -6.0, 6.0, 6.0);
            rect(c, -2.5, -2.5, 2.5, 2.5);
        }
        MenuIcon::NextDesktop => {
            rect(c, -6.5, -4.5, 1.5, 4.5);
            l(c, 3.0, 0.0, 7.0, 0.0);
            l(c, 7.0, 0.0, 5.0, -2.0);
            l(c, 7.0, 0.0, 5.0, 2.0);
        }
        MenuIcon::Close => {
            l(c, -4.5, -4.5, 4.5, 4.5);
            l(c, 4.5, -4.5, -4.5, 4.5);
        }
        MenuIcon::Screenshot => crate::icons::draw_screenshot_glyph(c, cx, cy, 0.85, col),
        MenuIcon::Region => {
            for k in 0..5 {
                let t = k as f32 * 2.8;
                l(c, -6.0 + t, -5.0, -6.0 + t + 1.4, -5.0);
                l(c, -6.0 + t, 5.0, -6.0 + t + 1.4, 5.0);
            }
            for k in 0..4 {
                let t = k as f32 * 2.8;
                l(c, -6.0, -5.0 + t, -6.0, -5.0 + t + 1.4);
                l(c, 6.0, -5.0 + t, 6.0, -5.0 + t + 1.4);
            }
        }
        MenuIcon::Bell => crate::icons::draw_bell_glyph(c, cx, cy, 0.8, col),
        MenuIcon::Speaker => crate::icons::draw_speaker_glyph(c, cx - 5.0, cy, false, 0.8, col),
        MenuIcon::Mute => crate::icons::draw_speaker_glyph(c, cx - 5.0, cy, true, 0.8, col),
        MenuIcon::Shield => crate::icons::draw_shield_glyph(c, cx, cy, false, 0.85, col),
        MenuIcon::Chart => {
            l(c, -6.0, 6.0, 6.0, 6.0);
            l(c, -4.0, 6.0, -4.0, 1.0);
            l(c, 0.0, 6.0, 0.0, -5.0);
            l(c, 4.0, 6.0, 4.0, -1.5);
        }
        MenuIcon::Moon => crate::icons::draw_moon_glyph(c, cx, cy, 0.8, col),
        MenuIcon::Cup => crate::icons::draw_cup_glyph(c, cx, cy + 1.0, 0.8, false, col),
        MenuIcon::Pipette => crate::icons::draw_pipette_glyph(c, cx, cy, 0.8, col),
        MenuIcon::Layers => {
            rect(c, -5.0, -1.0, 5.0, 5.0);
            l(c, -4.0, -3.0, 4.0, -3.0);
            l(c, -3.0, -5.0, 3.0, -5.0);
        }
        MenuIcon::Calendar => {
            rect(c, -6.0, -4.5, 6.0, 6.0);
            l(c, -6.0, -1.5, 6.0, -1.5);
            l(c, -3.0, -6.5, -3.0, -3.5);
            l(c, 3.0, -6.5, 3.0, -3.5);
        }
        MenuIcon::Sliders => {
            for (y, k) in [(-3.5f32, 2.0f32), (0.0, -2.5), (3.5, 1.0)] {
                l(c, -6.0, y, 6.0, y);
                c.fill_circle_aa(cx + k, cy + y, 1.7, col);
            }
        }
        MenuIcon::App(name) => {
            let kind = crate::icons::VectorIconKind::GenericApp;
            crate::icons::draw_app_icon(c, (cx - 8.0).round() as i32, (cy - 8.0).round() as i32, 16, name.as_deref(), kind);
        }
    }
}
