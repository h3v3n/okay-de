//! okay-files application model + view: Finder-style sidebar, toolbar, icon/list views,
//! selection, inline rename, context menus, dialogs and background file operations.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use xkbcommon::xkb::keysyms as k;

use crate::canvas::{Canvas, Rgba};
use crate::fsops::{self, ClipMode, Entry, Mount};
use crate::icons::{self, SideGlyph};
use crate::thumbs::{Thumb, Thumbnailer};

pub const SIDEBAR_W: f32 = 200.0;
const TOOLBAR_H: f32 = 52.0;
const STATUS_H: f32 = 28.0;
const HEADER_H: f32 = 28.0;
const ROW_H: f32 = 24.0;
const CELL_W: f32 = 106.0;
const CELL_H: f32 = 108.0;
const GRID_ICON: f32 = 58.0;
const GRID_PAD: f32 = 14.0;
const SIDE_ROW_H: f32 = 28.0;
const MENU_ITEM_H: f32 = 24.0;
const MENU_SEP_H: f32 = 9.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(450);
/// Info (preview) panel on the right.
const INFO_W: f32 = 264.0;
const INFO_ANIM: Duration = Duration::from_millis(200);
/// Search scope bar shown under the toolbar while searching.
const SCOPE_H: f32 = 32.0;
/// Pointer travel before a press on an item turns into a drag.
const DRAG_THRESHOLD: f32 = 5.0;
/// Recursive search stops after this many matches.
const SEARCH_LIMIT: usize = 2000;

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;

/// Accent presets mirrored from the compositor (`panel::ACCENT_PRESETS`).
const ACCENTS: [[u8; 3]; 6] = [
    [201, 160, 220],
    [137, 180, 250],
    [166, 227, 161],
    [243, 139, 168],
    [249, 226, 175],
    [235, 111, 146],
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    fn intersects(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorKind {
    Default,
    Text,
    /// Dragging items (move).
    Grabbing,
    /// Dragging items with Ctrl held (copy).
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Grid,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Date,
    Size,
    Kind,
}

// ============================================================================
// Theme
// ============================================================================

struct Theme {
    light: bool,
    accent: Rgba,
    window: Rgba,
    sidebar: Rgba,
    text: Rgba,
    text2: Rgba,
    text3: Rgba,
    sep: Rgba,
    hover: Rgba,
    active: Rgba,
    control: Rgba,
    field: Rgba,
    stripe: Rgba,
    menu: Rgba,
    selection: Rgba,
    destructive: Rgba,
    glyph: Rgba,
}

fn config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| fsops::home_dir().join(".config"))
        .join("okay-de")
}

/// `~/Documents`-style display of a path inside the home folder.
fn tilde(p: &Path) -> String {
    let home = fsops::home_dir();
    match p.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.to_string_lossy()),
        Err(_) => p.to_string_lossy().into_owned(),
    }
}

fn read_kv(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.starts_with('#') {
                return None;
            }
            let (key, val) = l.split_once('=')?;
            Some((
                key.trim().to_string(),
                val.trim().trim_matches('"').to_string(),
            ))
        })
        .collect()
}

impl Theme {
    fn load() -> Theme {
        let mut light = false;
        let mut accent_idx = 1usize;
        for (key, val) in read_kv(&config_path().join("config.toml")) {
            match key.as_str() {
                "light_mode" => light = val == "true",
                "accent_preset" => accent_idx = val.parse().unwrap_or(1),
                _ => {}
            }
        }
        let [r, g, b] = ACCENTS[accent_idx % ACCENTS.len()];
        let accent = Rgba::rgb(r, g, b);
        if light {
            // Pastel accents need more depth on a light background.
            let deep = accent.mix(Rgba::rgb(20, 40, 90), 0.35);
            Theme {
                light,
                accent: deep,
                window: Rgba::new(250, 250, 252, 0.90),
                sidebar: Rgba::new(234, 234, 239, 0.78),
                text: Rgba::rgb(28, 28, 32),
                text2: Rgba::rgb(92, 92, 102),
                text3: Rgba::rgb(146, 146, 156),
                sep: Rgba::new(0, 0, 0, 0.10),
                hover: Rgba::new(0, 0, 0, 0.05),
                active: Rgba::new(0, 0, 0, 0.09),
                control: Rgba::new(0, 0, 0, 0.06),
                field: Rgba::new(0, 0, 0, 0.05),
                stripe: Rgba::new(0, 0, 0, 0.025),
                menu: Rgba::new(252, 252, 254, 0.98),
                selection: deep.alpha(0.30),
                destructive: Rgba::rgb(230, 60, 52),
                glyph: deep,
            }
        } else {
            Theme {
                light,
                accent,
                window: Rgba::new(28, 28, 33, 0.88),
                sidebar: Rgba::new(40, 40, 47, 0.74),
                text: Rgba::rgb(238, 238, 242),
                text2: Rgba::rgb(172, 172, 182),
                text3: Rgba::rgb(118, 118, 128),
                sep: Rgba::new(255, 255, 255, 0.08),
                hover: Rgba::new(255, 255, 255, 0.06),
                active: Rgba::new(255, 255, 255, 0.11),
                control: Rgba::new(255, 255, 255, 0.07),
                field: Rgba::new(255, 255, 255, 0.07),
                stripe: Rgba::new(255, 255, 255, 0.025),
                menu: Rgba::new(42, 42, 50, 0.97),
                selection: accent.alpha(0.32),
                destructive: Rgba::rgb(255, 82, 72),
                glyph: accent,
            }
        }
    }

    fn on_accent(&self, bg: Rgba) -> Rgba {
        if bg.luminance() > 0.55 {
            Rgba::rgb(22, 22, 26)
        } else {
            Rgba::rgb(255, 255, 255)
        }
    }
}

// ============================================================================
// Text field
// ============================================================================

#[derive(Debug, Clone, Default)]
pub struct TextField {
    pub text: String,
    cursor: usize,
    anchor: usize,
}

enum FieldResult {
    Edited,
    Moved,
    Enter,
    Escape,
    Unhandled,
}

impl TextField {
    fn new(text: &str) -> Self {
        let n = text.chars().count();
        TextField {
            text: text.to_string(),
            cursor: n,
            anchor: n,
        }
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte(&self, ci: usize) -> usize {
        self.text
            .char_indices()
            .nth(ci)
            .map(|(b, _)| b)
            .unwrap_or(self.text.len())
    }

    fn selection(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    fn selected_text(&self) -> &str {
        let (a, b) = self.selection();
        &self.text[self.byte(a)..self.byte(b)]
    }

    fn select(&mut self, from: usize, to: usize) {
        self.anchor = from.min(self.len());
        self.cursor = to.min(self.len());
    }

    fn select_all(&mut self) {
        self.select(0, self.len());
    }

    fn delete_selection(&mut self) -> bool {
        let (a, b) = self.selection();
        if a == b {
            return false;
        }
        let (ba, bb) = (self.byte(a), self.byte(b));
        self.text.replace_range(ba..bb, "");
        self.cursor = a;
        self.anchor = a;
        true
    }

    fn insert(&mut self, s: &str) {
        self.delete_selection();
        let b = self.byte(self.cursor);
        self.text.insert_str(b, s);
        self.cursor += s.chars().count();
        self.anchor = self.cursor;
    }

    fn set_cursor(&mut self, pos: usize, extend: bool) {
        self.cursor = pos.min(self.len());
        if !extend {
            self.anchor = self.cursor;
        }
    }

    fn key(&mut self, ks: u32, text: &str, m: Mods) -> FieldResult {
        match ks {
            k::KEY_Return | k::KEY_KP_Enter => FieldResult::Enter,
            k::KEY_Escape => FieldResult::Escape,
            k::KEY_BackSpace => {
                if !self.delete_selection() && self.cursor > 0 {
                    let (a, b) = (self.byte(self.cursor - 1), self.byte(self.cursor));
                    self.text.replace_range(a..b, "");
                    self.cursor -= 1;
                    self.anchor = self.cursor;
                }
                FieldResult::Edited
            }
            k::KEY_Delete | k::KEY_KP_Delete => {
                if !self.delete_selection() && self.cursor < self.len() {
                    let (a, b) = (self.byte(self.cursor), self.byte(self.cursor + 1));
                    self.text.replace_range(a..b, "");
                }
                FieldResult::Edited
            }
            k::KEY_Left | k::KEY_KP_Left => {
                let (a, b) = self.selection();
                if a != b && !m.shift {
                    self.set_cursor(a, false);
                } else {
                    self.set_cursor(self.cursor.saturating_sub(1), m.shift);
                }
                FieldResult::Moved
            }
            k::KEY_Right | k::KEY_KP_Right => {
                let (a, b) = self.selection();
                if a != b && !m.shift {
                    self.set_cursor(b, false);
                } else {
                    self.set_cursor(self.cursor + 1, m.shift);
                }
                FieldResult::Moved
            }
            k::KEY_Home | k::KEY_KP_Home => {
                self.set_cursor(0, m.shift);
                FieldResult::Moved
            }
            k::KEY_End | k::KEY_KP_End => {
                self.set_cursor(self.len(), m.shift);
                FieldResult::Moved
            }
            _ if m.ctrl => match lower(ks) {
                k::KEY_a => {
                    self.select_all();
                    FieldResult::Moved
                }
                k::KEY_c => {
                    let _ = fsops::copy_text_to_system_clipboard(self.selected_text());
                    FieldResult::Moved
                }
                k::KEY_x => {
                    let _ = fsops::copy_text_to_system_clipboard(self.selected_text());
                    self.delete_selection();
                    FieldResult::Edited
                }
                k::KEY_v => {
                    if let Some(t) = paste_system_text() {
                        self.insert(&t);
                    }
                    FieldResult::Edited
                }
                _ => FieldResult::Unhandled,
            },
            _ => {
                if !m.alt && !text.is_empty() && !text.chars().any(|c| c.is_control()) {
                    self.insert(text);
                    FieldResult::Edited
                } else {
                    FieldResult::Unhandled
                }
            }
        }
    }
}

fn paste_system_text() -> Option<String> {
    let out = std::process::Command::new("wl-paste")
        .args(["--no-newline", "--type", "text/plain"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.to_string();
    (!line.is_empty()).then_some(line)
}

/// Lower-cases Latin letter keysyms so Ctrl+Shift+N matches `KEY_n`.
fn lower(ks: u32) -> u32 {
    if (k::KEY_A..=k::KEY_Z).contains(&ks) {
        ks + (k::KEY_a - k::KEY_A)
    } else {
        ks
    }
}

// ============================================================================
// Model types
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum Hit {
    Back,
    Forward,
    Crumb(PathBuf),
    ViewGrid,
    ViewList,
    Search,
    SearchClear,
    Place(usize),
    Eject(usize),
    Header(SortKey),
    Scrollbar,
    RenameField,
    MenuItem(usize),
    SubMenuItem(usize),
    DialogButton(usize),
    DialogField,
    Blocker,
    ToggleInfo,
    /// Search scope: `false` = this folder, `true` = including subfolders.
    Scope(bool),
}

struct Place {
    label: String,
    path: PathBuf,
    glyph: SideGlyph,
    favorite: bool,
    /// User-pinned folder (removable from the sidebar).
    pinned: bool,
    mount: Option<Mount>,
}

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Open,
    OpenNewWindow,
    Rename,
    Copy,
    Cut,
    Paste,
    CopyPath,
    Trash,
    DeletePermanently,
    Restore,
    EmptyTrash,
    NewFolder,
    ToggleHidden,
    SetView(ViewMode),
    Refresh,
    OpenPlace(usize),
    OpenPlaceNewWindow(usize),
    Eject(usize),
    ToggleInfo,
    Pin(PathBuf),
    Unpin(PathBuf),
    /// Open the single selected file with a `.desktop` `Exec=` line.
    OpenWith(String),
    NewFile,
    OpenTerminalHere,
}

struct MenuItem {
    label: String,
    action: Option<Action>,
    enabled: bool,
    checked: bool,
    shortcut: &'static str,
    glyph: icons::MenuGlyph,
    /// One-level submenu (e.g. Open With); the parent has no action.
    submenu: Vec<MenuItem>,
}

impl MenuItem {
    fn new(label: &str, action: Action, shortcut: &'static str) -> Self {
        MenuItem {
            label: label.to_string(),
            action: Some(action),
            enabled: true,
            checked: false,
            shortcut,
            glyph: icons::MenuGlyph::None,
            submenu: Vec::new(),
        }
    }

    fn sep() -> Self {
        MenuItem {
            label: String::new(),
            action: None,
            enabled: false,
            checked: false,
            shortcut: "",
            glyph: icons::MenuGlyph::None,
            submenu: Vec::new(),
        }
    }

    fn submenu(label: &str, glyph: icons::MenuGlyph, items: Vec<MenuItem>) -> Self {
        MenuItem {
            label: label.to_string(),
            action: None,
            enabled: !items.is_empty(),
            checked: false,
            shortcut: "",
            glyph,
            submenu: items,
        }
    }

    fn glyph(mut self, g: icons::MenuGlyph) -> Self {
        self.glyph = g;
        self
    }

    fn is_sep(&self) -> bool {
        self.action.is_none() && self.submenu.is_empty()
    }

    fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }
}

struct Menu {
    x: f32,
    y: f32,
    items: Vec<MenuItem>,
    hover: Option<usize>,
    /// Open submenu: (parent item index, hovered submenu item).
    sub: Option<(usize, Option<usize>)>,
}

enum DialogKind {
    ConfirmDelete(Vec<PathBuf>),
    ConfirmEmptyTrash,
    Error,
    GoTo,
}

struct Dialog {
    kind: DialogKind,
    title: String,
    message: String,
    /// (label, is_default, destructive)
    buttons: Vec<(String, bool, bool)>,
    field: Option<TextField>,
}

pub enum Job {
    Paste {
        mode: ClipMode,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        /// Cut & paste clears the clipboard afterwards; drag & drop leaves it alone.
        from_clipboard: bool,
    },
    Trash(Vec<PathBuf>),
    Delete(Vec<PathBuf>),
    Restore(Vec<PathBuf>),
    EmptyTrash,
}

pub enum OpMsg {
    Progress {
        label: String,
        done: usize,
        total: usize,
    },
    Done {
        errors: Vec<String>,
        created: Vec<PathBuf>,
        clear_clipboard: bool,
    },
    Thumb {
        path: PathBuf,
        mtime: i64,
        thumb: Option<Arc<Thumb>>,
    },
    /// A batch of recursive search matches for search generation `gen`.
    Found {
        gen: u64,
        entries: Vec<Entry>,
        done: bool,
    },
    FolderSize {
        path: PathBuf,
        bytes: u64,
        items: u64,
    },
}

struct Band {
    start: (f32, f32),
    cur: (f32, f32),
    base: HashSet<PathBuf>,
}

/// Items being dragged with the mouse (internal drag & drop).
struct Drag {
    start: (f32, f32),
    paths: Vec<PathBuf>,
    active: bool,
    /// Folder the items would land in if released now.
    target: Option<PathBuf>,
}

/// Get Info details for the item shown in the Info panel.
struct Info {
    path: PathBuf,
    mtime: i64,
    ctime: i64,
    entry: Option<Entry>,
    is_dir: bool,
    size: u64,
    rows: Vec<(&'static str, String)>,
    /// Folder size (bytes, items), filled in by a background walk.
    folder: Option<(u64, u64)>,
}

// ============================================================================
// App
// ============================================================================

pub struct App {
    pub w: f32,
    pub h: f32,
    pub dirty: bool,
    pub exit: bool,
    pub cursor: CursorKind,
    theme: Theme,

    cwd: PathBuf,
    history: Vec<PathBuf>,
    hist_pos: usize,
    entries: Vec<Entry>,
    visible: Vec<usize>,
    load_error: Option<String>,
    dir_stamp: Option<SystemTime>,
    free: Option<(u64, u64)>,

    selected: HashSet<PathBuf>,
    anchor: Option<usize>,
    focus_idx: Option<usize>,

    show_hidden: bool,
    view: ViewMode,
    sort_key: SortKey,
    sort_asc: bool,
    scroll: f32,

    search: TextField,
    search_focus: bool,
    rename: Option<(PathBuf, TextField)>,
    menu: Option<Menu>,
    dialog: Option<Dialog>,

    places: Vec<Place>,
    mounts: Vec<Mount>,
    trash_empty: bool,

    hits: Vec<(Rect, Hit)>,
    hover_hit: Option<Hit>,
    hover_item: Option<usize>,
    pointer: (f32, f32),
    last_click: Option<(Instant, usize)>,
    band: Option<Band>,
    scroll_drag: Option<(f32, f32)>,
    typeahead: (String, Instant),
    focused: bool,

    ops_tx: Sender<OpMsg>,
    jobs_running: usize,
    progress: Option<(String, usize, usize)>,

    thumbs: Thumbnailer,
    pinned: Vec<PathBuf>,
    /// Recursive search results (replace the folder listing while active).
    found: Option<Vec<Entry>>,
    search_subfolders: bool,
    searching: bool,
    search_gen: Arc<AtomicU64>,
    info_open: bool,
    /// Visible fraction of the Info panel (animated).
    info_t: f32,
    info_anim: Option<(f32, Instant)>,
    info: Option<Info>,
    size_gen: Arc<AtomicU64>,
    drag: Option<Drag>,
    mods: Mods,
    /// The folder changed while an inline rename was in progress.
    stale: bool,
}

impl App {
    pub fn new(start: PathBuf, ops_tx: Sender<OpMsg>) -> App {
        let (dir, select) = if start.is_dir() {
            (start, None)
        } else if start.exists() {
            (
                start
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(fsops::home_dir),
                Some(start),
            )
        } else {
            (fsops::home_dir(), None)
        };

        let mut app = App {
            w: 980.0,
            h: 620.0,
            dirty: true,
            exit: false,
            cursor: CursorKind::Default,
            theme: Theme::load(),
            cwd: dir.clone(),
            history: vec![dir],
            hist_pos: 0,
            entries: Vec::new(),
            visible: Vec::new(),
            load_error: None,
            dir_stamp: None,
            free: None,
            selected: HashSet::new(),
            anchor: None,
            focus_idx: None,
            show_hidden: false,
            view: ViewMode::Grid,
            sort_key: SortKey::Name,
            sort_asc: true,
            scroll: 0.0,
            search: TextField::default(),
            search_focus: false,
            rename: None,
            menu: None,
            dialog: None,
            places: Vec::new(),
            mounts: Vec::new(),
            trash_empty: true,
            hits: Vec::new(),
            hover_hit: None,
            hover_item: None,
            pointer: (-1.0, -1.0),
            last_click: None,
            band: None,
            scroll_drag: None,
            typeahead: (String::new(), Instant::now()),
            focused: true,
            thumbs: Thumbnailer::new(ops_tx.clone()),
            ops_tx,
            jobs_running: 0,
            progress: None,
            pinned: Vec::new(),
            found: None,
            search_subfolders: false,
            searching: false,
            search_gen: Arc::new(AtomicU64::new(0)),
            info_open: false,
            info_t: 0.0,
            info_anim: None,
            info: None,
            size_gen: Arc::new(AtomicU64::new(0)),
            drag: None,
            mods: Mods::default(),
            stale: false,
        };
        app.load_prefs();
        app.mounts = fsops::list_mounts();
        app.trash_empty = fsops::trash_is_empty();
        app.rebuild_places();
        app.reload();
        if let Some(sel) = select {
            app.select_paths(&[sel]);
        }
        app
    }

    // ------------------------------------------------------------------------
    // Preferences
    // ------------------------------------------------------------------------

    fn prefs_path() -> PathBuf {
        config_path().join("okay-files.toml")
    }

    fn load_prefs(&mut self) {
        for (key, val) in read_kv(&Self::prefs_path()) {
            match key.as_str() {
                "view" => {
                    self.view = if val == "list" {
                        ViewMode::List
                    } else {
                        ViewMode::Grid
                    }
                }
                "show_hidden" => self.show_hidden = val == "true",
                "sort" => {
                    self.sort_key = match val.as_str() {
                        "date" => SortKey::Date,
                        "size" => SortKey::Size,
                        "kind" => SortKey::Kind,
                        _ => SortKey::Name,
                    }
                }
                "sort_ascending" => self.sort_asc = val != "false",
                "search_subfolders" => self.search_subfolders = val == "true",
                "info_panel" => {
                    self.info_open = val == "true";
                    self.info_t = if self.info_open { 1.0 } else { 0.0 };
                }
                "pinned" => {
                    let p = PathBuf::from(val);
                    if p.is_absolute() && !self.pinned.contains(&p) {
                        self.pinned.push(p);
                    }
                }
                _ => {}
            }
        }
    }

    fn save_prefs(&self) {
        let sort = match self.sort_key {
            SortKey::Name => "name",
            SortKey::Date => "date",
            SortKey::Size => "size",
            SortKey::Kind => "kind",
        };
        let mut body = format!(
            "# okay-files preferences\nview = \"{}\"\nshow_hidden = {}\nsort = \"{}\"\nsort_ascending = {}\nsearch_subfolders = {}\ninfo_panel = {}\n",
            if self.view == ViewMode::List { "list" } else { "grid" },
            self.show_hidden,
            sort,
            self.sort_asc,
            self.search_subfolders,
            self.info_open
        );
        for p in self.pinned.iter().map(|p| p.to_string_lossy()) {
            // `read_kv` keeps values verbatim, so only line breaks can't be stored.
            if !p.contains('\n') {
                body.push_str(&format!("pinned = \"{p}\"\n"));
            }
        }
        let path = Self::prefs_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(path, body);
    }

    // ------------------------------------------------------------------------
    // Places, navigation & loading
    // ------------------------------------------------------------------------

    fn rebuild_places(&mut self) {
        let home = fsops::home_dir();
        let mut places = vec![Place {
            label: "Home".to_string(),
            path: home.clone(),
            glyph: SideGlyph::Home,
            favorite: true,
            pinned: false,
            mount: None,
        }];
        let favorites = [
            ("Desktop", "DESKTOP", "Desktop", SideGlyph::Desktop),
            ("Documents", "DOCUMENTS", "Documents", SideGlyph::Documents),
            ("Downloads", "DOWNLOAD", "Downloads", SideGlyph::Downloads),
            ("Pictures", "PICTURES", "Pictures", SideGlyph::Pictures),
            ("Music", "MUSIC", "Music", SideGlyph::Music),
            ("Videos", "VIDEOS", "Videos", SideGlyph::Videos),
        ];
        for (label, key, fallback, glyph) in favorites {
            let path = fsops::xdg_user_dir(key, fallback);
            // Desktop/Documents/Downloads/Pictures always show; the rest only if present.
            if path.is_dir()
                || matches!(
                    glyph,
                    SideGlyph::Desktop
                        | SideGlyph::Documents
                        | SideGlyph::Downloads
                        | SideGlyph::Pictures
                )
            {
                places.push(Place {
                    label: label.to_string(),
                    path,
                    glyph,
                    favorite: true,
                    pinned: false,
                    mount: None,
                });
            }
        }
        for p in &self.pinned {
            if p.is_dir() && !places.iter().any(|pl| pl.path == *p) {
                places.push(Place {
                    label: self.display_name(p),
                    path: p.clone(),
                    glyph: SideGlyph::Folder,
                    favorite: true,
                    pinned: true,
                    mount: None,
                });
            }
        }
        for m in &self.mounts {
            places.push(Place {
                label: m.name.clone(),
                path: m.path.clone(),
                glyph: if m.removable {
                    SideGlyph::Removable
                } else {
                    SideGlyph::Drive
                },
                favorite: false,
                pinned: false,
                mount: Some(m.clone()),
            });
        }
        places.push(Place {
            label: "Trash".to_string(),
            path: fsops::trash_files_dir(),
            glyph: if self.trash_empty {
                SideGlyph::Trash
            } else {
                SideGlyph::TrashFull
            },
            favorite: false,
            pinned: false,
            mount: None,
        });
        self.places = places;
    }

    fn special_glyph(&self, path: &Path) -> Option<SideGlyph> {
        self.places
            .iter()
            .find(|p| p.favorite && !p.pinned && p.glyph != SideGlyph::Home && p.path == path)
            .map(|p| p.glyph)
    }

    fn in_trash(&self) -> bool {
        self.cwd == fsops::trash_files_dir()
    }

    fn display_name(&self, path: &Path) -> String {
        if path == Path::new("/") {
            return "File System".to_string();
        }
        if path == fsops::trash_files_dir() {
            return "Trash".to_string();
        }
        if let Some(m) = self.mounts.iter().find(|m| m.path == path) {
            return m.name.clone();
        }
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    }

    pub fn title(&self) -> String {
        self.display_name(&self.cwd)
    }

    fn navigate(&mut self, path: PathBuf) {
        let path = fs::canonicalize(&path).unwrap_or(path);
        if path == self.cwd {
            return;
        }
        self.history.truncate(self.hist_pos + 1);
        self.history.push(path.clone());
        self.hist_pos = self.history.len() - 1;
        self.enter_dir(path);
    }

    fn enter_dir(&mut self, path: PathBuf) {
        let previous = std::mem::replace(&mut self.cwd, path);
        self.selected.clear();
        self.anchor = None;
        self.focus_idx = None;
        self.scroll = 0.0;
        self.rename = None;
        self.clear_search();
        self.search_focus = false;
        self.thumbs.cancel_queued();
        self.reload();
        // Going up selects the folder we came from (Finder behaviour).
        if previous.parent() == Some(self.cwd.as_path()) {
            self.select_paths(&[previous]);
        }
        self.dirty = true;
    }

    fn go_back(&mut self) {
        if self.hist_pos > 0 {
            self.hist_pos -= 1;
            let p = self.history[self.hist_pos].clone();
            self.enter_dir(p);
        }
    }

    fn go_forward(&mut self) {
        if self.hist_pos + 1 < self.history.len() {
            self.hist_pos += 1;
            let p = self.history[self.hist_pos].clone();
            self.enter_dir(p);
        }
    }

    fn go_up(&mut self) {
        if let Some(parent) = self.cwd.parent().map(Path::to_path_buf) {
            self.navigate(parent);
        }
    }

    fn dir_mtime(&self) -> Option<SystemTime> {
        fs::metadata(&self.cwd).and_then(|m| m.modified()).ok()
    }

    fn focused_path(&self) -> Option<PathBuf> {
        self.focus_idx
            .and_then(|vi| self.visible.get(vi))
            .and_then(|&i| self.items().get(i))
            .map(|e| e.path.clone())
    }

    /// Entries `visible` indexes into: recursive search results or the folder listing.
    fn items(&self) -> &[Entry] {
        self.found.as_deref().unwrap_or(&self.entries)
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn reload(&mut self) {
        let focus_path = self.focused_path();
        // Old indices are meaningless once `entries` is replaced.
        self.visible.clear();
        self.focus_idx = None;
        self.dir_stamp = self.dir_mtime();
        match fsops::read_entries(&self.cwd) {
            Ok(entries) => {
                self.entries = entries;
                self.load_error = None;
            }
            Err(e) => {
                self.entries.clear();
                self.load_error = Some(if e.kind() == std::io::ErrorKind::PermissionDenied {
                    format!(
                        "You don't have permission to see the contents of “{}”.",
                        self.title()
                    )
                } else {
                    format!("“{}” can't be opened: {e}", self.title())
                });
            }
        }
        if let Some(found) = self.found.as_mut() {
            found.retain(|e| fs::symlink_metadata(&e.path).is_ok());
        }
        self.stale = false;
        self.free = fsops::free_space(&self.cwd);
        let items = self.found.as_deref().unwrap_or(&self.entries);
        let existing: HashSet<&PathBuf> = items.iter().map(|e| &e.path).collect();
        self.selected.retain(|p| existing.contains(p));
        self.rebuild_view();
        self.focus_idx = focus_path.and_then(|p| self.index_of(&p));
        self.dirty = true;
    }

    fn rebuild_view(&mut self) {
        let focus_path = self.focused_path();
        let needle = self.search.text.to_lowercase();
        let entries = self.found.as_deref().unwrap_or(&self.entries);
        let mut vis: Vec<usize> = (0..entries.len())
            .filter(|&i| {
                let e = &entries[i];
                (self.show_hidden || !e.is_hidden())
                    && (needle.is_empty() || e.name.to_lowercase().contains(&needle))
            })
            .collect();
        let (key, asc) = (self.sort_key, self.sort_asc);
        vis.sort_by(|&a, &b| {
            let (ea, eb) = (&entries[a], &entries[b]);
            eb.is_dir.cmp(&ea.is_dir).then_with(|| {
                let o = match key {
                    SortKey::Name => fsops::natural_cmp(&ea.name, &eb.name),
                    SortKey::Date => ea.mtime.cmp(&eb.mtime),
                    SortKey::Size => ea.size.cmp(&eb.size),
                    SortKey::Kind => ea.kind_label.cmp(&eb.kind_label),
                }
                .then_with(|| fsops::natural_cmp(&ea.name, &eb.name));
                if asc {
                    o
                } else {
                    o.reverse()
                }
            })
        });
        self.visible = vis;
        self.focus_idx = focus_path.and_then(|p| self.index_of(&p));
        self.anchor = self.anchor.filter(|&a| a < self.visible.len());
        self.clamp_scroll();
        self.dirty = true;
    }

    fn index_of(&self, path: &Path) -> Option<usize> {
        self.visible
            .iter()
            .position(|&i| self.items()[i].path == path)
    }

    /// Fallback refresh when inotify is unavailable: directory contents, mounts, trash.
    pub fn poll(&mut self) {
        if self.rename.is_none() && self.dir_mtime() != self.dir_stamp {
            self.reload();
        }
        self.refresh_places();
    }

    /// The folder being shown changed on disk (inotify).
    pub fn on_dir_changed(&mut self) {
        if !self.cwd.exists() {
            self.refresh_places();
            if !self.cwd.exists() {
                self.navigate(fsops::home_dir());
            }
        } else if self.rename.is_some() {
            // Don't yank the inline editor away; reload once it closes.
            self.stale = true;
        } else {
            self.reload();
        }
    }

    /// Reloads a listing that changed while renaming, once the rename is over.
    pub fn flush_stale(&mut self) {
        if self.stale && self.rename.is_none() {
            self.reload();
        }
    }

    /// Mounts and trash state (sidebar).
    pub fn refresh_places(&mut self) {
        let mounts = fsops::list_mounts();
        let trash_empty = fsops::trash_is_empty();
        if mounts != self.mounts || trash_empty != self.trash_empty {
            self.mounts = mounts;
            self.trash_empty = trash_empty;
            self.rebuild_places();
            if !self.cwd.exists() {
                self.navigate(fsops::home_dir());
            }
            self.dirty = true;
        }
    }

    // ------------------------------------------------------------------------
    // Selection
    // ------------------------------------------------------------------------

    fn entry(&self, vi: usize) -> &Entry {
        &self.items()[self.visible[vi]]
    }

    fn is_selected(&self, vi: usize) -> bool {
        self.selected.contains(&self.entry(vi).path)
    }

    fn select_only(&mut self, vi: usize) {
        self.selected.clear();
        self.selected.insert(self.entry(vi).path.clone());
        self.anchor = Some(vi);
        self.focus_idx = Some(vi);
    }

    fn select_range(&mut self, a: usize, b: usize) {
        self.selected.clear();
        for vi in a.min(b)..=a.max(b) {
            self.selected.insert(self.entry(vi).path.clone());
        }
        self.focus_idx = Some(b);
    }

    fn select_paths(&mut self, paths: &[PathBuf]) {
        self.selected = paths.iter().cloned().collect();
        let first = paths.iter().filter_map(|p| self.index_of(p)).min();
        self.anchor = first;
        self.focus_idx = first;
        if let Some(vi) = first {
            self.ensure_visible(vi);
        }
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.visible
            .iter()
            .map(|&i| &self.items()[i].path)
            .filter(|p| self.selected.contains(*p))
            .cloned()
            .collect()
    }

    fn selected_indices(&self) -> Vec<usize> {
        (0..self.visible.len())
            .filter(|&vi| self.is_selected(vi))
            .collect()
    }

    // ------------------------------------------------------------------------
    // Layout
    // ------------------------------------------------------------------------

    /// Current width of the Info panel (animated; collapses in very narrow windows).
    fn info_w(&self) -> f32 {
        (INFO_W.min((self.w - SIDEBAR_W - 280.0).max(0.0)) * self.info_t).round()
    }

    fn scope_visible(&self) -> bool {
        !self.search.text.is_empty()
    }

    fn content_rect(&self) -> Rect {
        let top = TOOLBAR_H + if self.scope_visible() { SCOPE_H } else { 0.0 };
        Rect::new(
            SIDEBAR_W,
            top,
            (self.w - SIDEBAR_W - self.info_w()).max(1.0),
            (self.h - top - STATUS_H).max(1.0),
        )
    }

    /// Indices into `visible` that intersect the viewport.
    fn visible_range(&self) -> std::ops::Range<usize> {
        let body = self.body_rect();
        let n = self.visible.len();
        match self.view {
            ViewMode::Grid => {
                let (cols, _) = self.grid_metrics();
                let first_row = ((self.scroll - GRID_PAD) / CELL_H).floor().max(0.0) as usize;
                let last_row = ((self.scroll + body.h) / CELL_H).ceil() as usize + 1;
                (first_row * cols).min(n)..(last_row * cols).min(n)
            }
            ViewMode::List => {
                let first = ((self.scroll - 4.0) / ROW_H).floor().max(0.0) as usize;
                let last = ((self.scroll + body.h) / ROW_H).ceil() as usize + 1;
                first.min(n)..last.min(n)
            }
        }
    }

    fn body_rect(&self) -> Rect {
        let c = self.content_rect();
        match self.view {
            ViewMode::Grid => c,
            ViewMode::List => Rect::new(c.x, c.y + HEADER_H, c.w, (c.h - HEADER_H).max(1.0)),
        }
    }

    fn grid_metrics(&self) -> (usize, f32) {
        let body = self.body_rect();
        let usable = (body.w - 2.0 * GRID_PAD).max(CELL_W);
        let cols = ((usable / CELL_W).floor() as usize).max(1);
        (cols, usable / cols as f32)
    }

    /// Item rectangle in window coordinates (scroll applied).
    fn item_rect(&self, vi: usize) -> Rect {
        let body = self.body_rect();
        match self.view {
            ViewMode::Grid => {
                let (cols, cw) = self.grid_metrics();
                let (col, row) = ((vi % cols) as f32, (vi / cols) as f32);
                let cx = body.x + GRID_PAD + col * cw + cw * 0.5;
                let y = body.y + GRID_PAD + row * CELL_H - self.scroll;
                let w = (cw - 8.0).min(96.0);
                Rect::new(cx - w * 0.5, y, w, CELL_H - 8.0)
            }
            ViewMode::List => Rect::new(
                body.x + 6.0,
                body.y + 4.0 + vi as f32 * ROW_H - self.scroll,
                body.w - 12.0,
                ROW_H,
            ),
        }
    }

    fn content_height(&self) -> f32 {
        let n = self.visible.len();
        match self.view {
            ViewMode::Grid => {
                let (cols, _) = self.grid_metrics();
                n.div_ceil(cols) as f32 * CELL_H + 2.0 * GRID_PAD
            }
            ViewMode::List => n as f32 * ROW_H + 8.0,
        }
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height() - self.body_rect().h).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn ensure_visible(&mut self, vi: usize) {
        let body = self.body_rect();
        let r = self.item_rect(vi);
        if r.y < body.y {
            self.scroll -= body.y - r.y + 4.0;
        } else if r.y + r.h > body.y + body.h {
            self.scroll += r.y + r.h - (body.y + body.h) + 4.0;
        }
        self.clamp_scroll();
    }

    fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        let body = self.body_rect();
        if !body.contains(x, y) {
            return None;
        }
        let vi = match self.view {
            ViewMode::Grid => {
                let (cols, cw) = self.grid_metrics();
                let col = ((x - body.x - GRID_PAD) / cw).floor();
                let row = ((y + self.scroll - body.y - GRID_PAD) / CELL_H).floor();
                if col < 0.0 || row < 0.0 || col as usize >= cols {
                    return None;
                }
                row as usize * cols + col as usize
            }
            ViewMode::List => {
                let row = ((y + self.scroll - body.y - 4.0) / ROW_H).floor();
                if row < 0.0 {
                    return None;
                }
                row as usize
            }
        };
        (vi < self.visible.len() && self.item_rect(vi).contains(x, y)).then_some(vi)
    }

    // ------------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------------

    fn clear_search(&mut self) {
        self.search = TextField::default();
        self.search_gen.fetch_add(1, Ordering::SeqCst);
        self.found = None;
        self.searching = false;
    }

    /// Re-filters (or restarts the recursive walk) after the query or scope changed.
    fn search_changed(&mut self) {
        self.scroll = 0.0;
        let gen = self.search_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let needle = self.search.text.trim().to_string();
        if self.search_subfolders && !needle.is_empty() {
            self.found = Some(Vec::new());
            self.searching = true;
            let tx = self.ops_tx.clone();
            let current = self.search_gen.clone();
            let root = self.cwd.clone();
            let hidden = self.show_hidden;
            std::thread::spawn(move || {
                fsops::search_tree(&root, &needle, hidden, SEARCH_LIMIT, |entries| {
                    if current.load(Ordering::SeqCst) != gen {
                        return false;
                    }
                    entries.is_empty()
                        || tx
                            .send(OpMsg::Found {
                                gen,
                                entries,
                                done: false,
                            })
                            .is_ok()
                });
                let _ = tx.send(OpMsg::Found {
                    gen,
                    entries: Vec::new(),
                    done: true,
                });
            });
        } else {
            self.found = None;
            self.searching = false;
        }
        self.rebuild_view();
    }

    fn set_search_scope(&mut self, subfolders: bool) {
        if self.search_subfolders != subfolders {
            self.search_subfolders = subfolders;
            self.save_prefs();
            self.search_changed();
        }
    }

    // ------------------------------------------------------------------------
    // Info panel & thumbnails
    // ------------------------------------------------------------------------

    fn toggle_info(&mut self) {
        self.info_open = !self.info_open;
        self.info_anim = Some((self.info_t, Instant::now()));
        self.save_prefs();
        self.dirty = true;
    }

    fn step_info_anim(&mut self) {
        let target = if self.info_open { 1.0 } else { 0.0 };
        match self.info_anim {
            Some((from, t0)) => {
                let p = (t0.elapsed().as_secs_f32() / INFO_ANIM.as_secs_f32()).min(1.0);
                let eased = 1.0 - (1.0 - p).powi(3);
                self.info_t = from + (target - from) * eased;
                if p >= 1.0 {
                    self.info_anim = None;
                }
            }
            None => self.info_t = target,
        }
    }

    /// `true` while a transition needs more frames.
    pub fn is_animating(&self) -> bool {
        self.info_anim.is_some()
    }

    /// Queues thumbnails for what is on screen (top rows first) and the Info preview.
    fn request_thumbs(&mut self) {
        let range = self.visible_range();
        let items = self.found.as_deref().unwrap_or(&self.entries);
        // The worker serves the newest request first, so queue bottom-up.
        for vi in range.rev() {
            if let Some(e) = self.visible.get(vi).and_then(|&i| items.get(i)) {
                self.thumbs.request(e);
            }
        }
        if self.info_t > 0.0 {
            if let Some(e) = self.info.as_ref().and_then(|i| i.entry.as_ref()) {
                self.thumbs.request(e);
            }
        }
    }

    /// Rebuilds the Info panel details when the shown item (or its metadata) changed.
    fn refresh_info(&mut self) {
        let sel = self.selected_paths();
        let target = match sel.len() {
            0 => self.cwd.clone(),
            1 => sel[0].clone(),
            _ => {
                self.info = None;
                return;
            }
        };
        let Ok(lmeta) = fs::symlink_metadata(&target) else {
            self.info = None;
            return;
        };
        let is_link = lmeta.file_type().is_symlink();
        let meta = if is_link {
            fs::metadata(&target).unwrap_or(lmeta)
        } else {
            lmeta
        };
        if self
            .info
            .as_ref()
            .is_some_and(|i| i.path == target && i.mtime == meta.mtime() && i.ctime == meta.ctime())
        {
            return;
        }
        let name = self.display_name(&target);
        let entry = fsops::entry_for(target.clone(), name);
        let is_dir = meta.is_dir();
        let date = |t: Option<i64>| t.map(fsops::format_date).unwrap_or_else(|| "--".to_string());
        let created = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        let mut kind = entry
            .as_ref()
            .map(|e| e.kind_label.clone())
            .unwrap_or_default();
        if is_link {
            kind.push_str(" (Alias)");
        }
        let mut rows = vec![
            ("Kind", kind),
            ("Size", String::new()),
            (
                "Where",
                target
                    .parent()
                    .map(tilde)
                    .unwrap_or_else(|| "--".to_string()),
            ),
            ("Created", date(created)),
            ("Modified", date(Some(meta.mtime()))),
            ("Last opened", date(Some(meta.atime()))),
            ("Permissions", fsops::permissions_label(meta.mode())),
            (
                "Owner",
                format!(
                    "{} : {}",
                    fsops::user_name(meta.uid()),
                    fsops::group_name(meta.gid())
                ),
            ),
            ("MIME type", fsops::mime_type(&target, is_dir)),
        ];
        if is_link {
            if let Ok(dest) = fs::read_link(&target) {
                rows.insert(3, ("Original", dest.to_string_lossy().into_owned()));
            }
        }
        let is_volume = target == Path::new("/") || self.mounts.iter().any(|m| m.path == target);
        if is_dir && !is_volume {
            // Folder sizes are computed in the background, like Finder.
            let gen = self.size_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let current = self.size_gen.clone();
            let tx = self.ops_tx.clone();
            let path = target.clone();
            std::thread::spawn(move || {
                let keep_going = || current.load(Ordering::SeqCst) == gen;
                if let Some((bytes, items)) = fsops::tree_size(&path, keep_going) {
                    let _ = tx.send(OpMsg::FolderSize { path, bytes, items });
                }
            });
        }
        self.info = Some(Info {
            path: target,
            mtime: meta.mtime(),
            ctime: meta.ctime(),
            entry,
            is_dir,
            size: meta.len(),
            rows,
            folder: None,
        });
    }

    /// The Size row's text for the Info panel.
    fn info_size_text(&self, info: &Info) -> String {
        if !info.is_dir {
            return format!(
                "{} ({})",
                fsops::format_size(info.size),
                fsops::format_bytes_exact(info.size)
            );
        }
        let is_volume =
            info.path == Path::new("/") || self.mounts.iter().any(|m| m.path == info.path);
        if is_volume {
            return match fsops::free_space(&info.path) {
                Some((avail, total)) => format!(
                    "{} available of {}",
                    fsops::format_size(avail),
                    fsops::format_size(total)
                ),
                None => "--".to_string(),
            };
        }
        match info.folder {
            Some((bytes, items)) => format!(
                "{} for {} item{}",
                fsops::format_size(bytes),
                items,
                if items == 1 { "" } else { "s" }
            ),
            None => "Calculating…".to_string(),
        }
    }

    // ------------------------------------------------------------------------
    // Drag & drop
    // ------------------------------------------------------------------------

    pub fn set_mods(&mut self, m: Mods) {
        self.mods = m;
        if self.drag.as_ref().is_some_and(|d| d.active) {
            let (x, y) = self.pointer;
            let target = self.drop_target_at(x, y);
            if let Some(d) = self.drag.as_mut() {
                d.target = target;
            }
            self.cursor = if m.ctrl {
                CursorKind::Copy
            } else {
                CursorKind::Grabbing
            };
            self.dirty = true;
        }
    }

    /// The folder under the pointer that would accept the dragged items.
    fn drop_target_at(&self, x: f32, y: f32) -> Option<PathBuf> {
        let drag = self.drag.as_ref()?;
        let cand = match self.hit_at(x, y) {
            Some(Hit::Place(i)) => self.places.get(i).map(|p| p.path.clone()),
            Some(Hit::Crumb(p)) => Some(p),
            Some(_) => None,
            None => self
                .item_at(x, y)
                .map(|vi| self.entry(vi))
                .filter(|e| e.is_dir)
                .map(|e| e.path.clone()),
        }?;
        // Never into itself or a descendant; a plain move into the current parent is a no-op.
        let into_self = drag
            .paths
            .iter()
            .any(|src| cand == *src || cand.starts_with(src));
        let no_op = !self.mods.ctrl
            && drag
                .paths
                .iter()
                .all(|src| src.parent() == Some(cand.as_path()));
        (!into_self && !no_op).then_some(cand)
    }

    fn drop_target(&self) -> Option<&PathBuf> {
        self.drag
            .as_ref()
            .filter(|d| d.active)
            .and_then(|d| d.target.as_ref())
    }

    /// Moves (or with Ctrl copies) dropped items into `target`; the Trash trashes them.
    fn drop_paths(&mut self, paths: Vec<PathBuf>, target: PathBuf, copy: bool) {
        if paths.is_empty() {
            return;
        }
        if target == fsops::trash_files_dir() {
            self.run_job(Job::Trash(paths));
            return;
        }
        self.run_job(Job::Paste {
            mode: if copy { ClipMode::Copy } else { ClipMode::Cut },
            sources: paths,
            dest: target,
            from_clipboard: false,
        });
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(x, y))
            .map(|(_, h)| h.clone())
    }

    // ------------------------------------------------------------------------
    // Actions
    // ------------------------------------------------------------------------

    fn error(&mut self, title: &str, message: String) {
        self.dialog = Some(Dialog {
            kind: DialogKind::Error,
            title: title.to_string(),
            message,
            buttons: vec![("OK".to_string(), true, false)],
            field: None,
        });
        self.dirty = true;
    }

    fn open_index(&mut self, vi: usize) {
        let e = self.entry(vi).clone();
        if e.is_dir {
            self.navigate(e.path);
        } else if let Err(err) = fsops::open_with_default_app(&e.path) {
            self.error(
                "Can't Open File",
                format!("“{}” couldn't be opened: {err}", e.name),
            );
        }
    }

    fn open_selection(&mut self) {
        let sel = self.selected_indices();
        let dirs: Vec<usize> = sel
            .iter()
            .copied()
            .filter(|&vi| self.entry(vi).is_dir)
            .collect();
        let files: Vec<usize> = sel
            .iter()
            .copied()
            .filter(|&vi| !self.entry(vi).is_dir)
            .collect();
        for vi in files {
            self.open_index(vi);
        }
        match dirs.len() {
            0 => {}
            1 => self.open_index(dirs[0]),
            _ => {
                for &vi in &dirs {
                    let _ = fsops::open_new_window(&self.entry(vi).path);
                }
            }
        }
    }

    fn start_rename(&mut self) {
        let sel = self.selected_indices();
        let [vi] = sel[..] else { return };
        let e = self.entry(vi);
        let mut field = TextField::new(&e.name);
        let stem_end = if e.is_dir {
            field.len()
        } else {
            match e.name.rfind('.') {
                Some(i) if i > 0 => e.name[..i].chars().count(),
                _ => field.len(),
            }
        };
        field.select(0, stem_end);
        self.rename = Some((e.path.clone(), field));
        self.search_focus = false;
        self.ensure_visible(vi);
        self.dirty = true;
    }

    fn commit_rename(&mut self) {
        let Some((old, field)) = self.rename.take() else {
            return;
        };
        let old_name = old
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let new_name = field.text.clone();
        if new_name == old_name {
            return;
        }
        let dir = old.parent().unwrap_or(&self.cwd).to_path_buf();
        if let Err(msg) = fsops::validate_new_name(&dir, Some(&old_name), &new_name) {
            self.error("Can't Rename", msg);
            return;
        }
        let dest = dir.join(&new_name);
        match fs::rename(&old, &dest) {
            Ok(()) => {
                // Keep a renamed search result in the results list.
                if let Some(e) = self
                    .found
                    .as_mut()
                    .and_then(|f| f.iter_mut().find(|e| e.path == old))
                {
                    if let Some(new_entry) = fsops::entry_for(dest.clone(), new_name.clone()) {
                        *e = new_entry;
                    }
                }
                self.reload();
                self.select_paths(&[dest]);
            }
            Err(e) => self.error(
                "Can't Rename",
                format!("“{old_name}” couldn't be renamed: {e}"),
            ),
        }
    }

    fn new_file(&mut self) {
        if self.in_trash() {
            return;
        }
        let path = fsops::unique_numbered(&self.cwd, "untitled.txt");
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => {
                if !self.search.text.is_empty() {
                    self.clear_search();
                }
                self.reload();
                self.select_paths(&[path]);
                self.start_rename();
            }
            Err(e) => self.error("Can't Create File", format!("The file couldn't be created: {e}")),
        }
    }

    fn new_folder(&mut self) {
        if self.in_trash() {
            return;
        }
        let path = fsops::unique_numbered(&self.cwd, "untitled folder");
        match fs::create_dir(&path) {
            Ok(()) => {
                if !self.search.text.is_empty() {
                    self.clear_search();
                }
                self.reload();
                self.select_paths(&[path]);
                self.start_rename();
                if let Some((_, f)) = self.rename.as_mut() {
                    f.select_all();
                }
            }
            Err(e) => self.error(
                "Can't Create Folder",
                format!("The folder couldn't be created: {e}"),
            ),
        }
    }

    fn clipboard_set(&mut self, mode: ClipMode) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        if let Err(e) = fsops::clipboard_write(mode, &paths) {
            self.error(
                "Clipboard Error",
                format!("The selection couldn't be copied: {e}"),
            );
        }
    }

    fn paste(&mut self) {
        if self.in_trash() {
            return;
        }
        if let Some((mode, sources)) = fsops::clipboard_read() {
            self.run_job(Job::Paste {
                mode,
                sources,
                dest: self.cwd.clone(),
                from_clipboard: true,
            });
        }
    }

    fn trash_selection(&mut self) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        if self.in_trash() {
            self.confirm_delete(paths);
        } else {
            self.run_job(Job::Trash(paths));
        }
    }

    fn confirm_delete(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let title = if paths.len() == 1 {
            let name = paths[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            format!("Are you sure you want to permanently delete “{name}”?")
        } else {
            format!(
                "Are you sure you want to permanently delete these {} items?",
                paths.len()
            )
        };
        self.dialog = Some(Dialog {
            kind: DialogKind::ConfirmDelete(paths),
            title,
            message: "You can't undo this action.".to_string(),
            buttons: vec![
                ("Cancel".to_string(), false, false),
                ("Delete".to_string(), true, true),
            ],
            field: None,
        });
        self.dirty = true;
    }

    fn confirm_empty_trash(&mut self) {
        self.dialog = Some(Dialog {
            kind: DialogKind::ConfirmEmptyTrash,
            title: "Are you sure you want to permanently erase the items in the Trash?".to_string(),
            message: "You can't undo this action.".to_string(),
            buttons: vec![
                ("Cancel".to_string(), false, false),
                ("Empty Trash".to_string(), true, true),
            ],
            field: None,
        });
        self.dirty = true;
    }

    fn open_goto(&mut self, initial: &str) {
        let mut field = TextField::new(initial);
        if initial.is_empty() {
            field = TextField::new(&self.cwd.to_string_lossy());
            field.select_all();
        }
        self.dialog = Some(Dialog {
            kind: DialogKind::GoTo,
            title: "Go to Folder".to_string(),
            message: String::new(),
            buttons: vec![
                ("Cancel".to_string(), false, false),
                ("Go".to_string(), true, false),
            ],
            field: Some(field),
        });
        self.dirty = true;
    }

    fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        if self.found.is_some() {
            // The recursive walk skips hidden folders, so it has to run again.
            self.search_changed();
        } else {
            self.rebuild_view();
        }
        self.save_prefs();
    }

    fn set_view(&mut self, v: ViewMode) {
        if self.view != v {
            self.view = v;
            self.clamp_scroll();
            if let Some(vi) = self.focus_idx {
                self.ensure_visible(vi);
            }
            self.save_prefs();
            self.dirty = true;
        }
    }

    fn set_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_key = key;
            // Dates and sizes are most useful newest/largest first.
            self.sort_asc = key == SortKey::Name || key == SortKey::Kind;
        }
        self.rebuild_view();
        self.save_prefs();
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::Open => self.open_selection(),
            Action::OpenNewWindow => {
                for p in self.selected_paths().into_iter().filter(|p| p.is_dir()) {
                    let _ = fsops::open_new_window(&p);
                }
                if self.selected.is_empty() {
                    let _ = fsops::open_new_window(&self.cwd);
                }
            }
            Action::Rename => self.start_rename(),
            Action::Copy => self.clipboard_set(ClipMode::Copy),
            Action::Cut => self.clipboard_set(ClipMode::Cut),
            Action::Paste => self.paste(),
            Action::CopyPath => {
                let text: Vec<String> = self
                    .selected_paths()
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let text = if text.is_empty() {
                    self.cwd.to_string_lossy().into_owned()
                } else {
                    text.join("\n")
                };
                let _ = fsops::copy_text_to_system_clipboard(&text);
            }
            Action::Trash => self.trash_selection(),
            Action::DeletePermanently => self.confirm_delete(self.selected_paths()),
            Action::Restore => {
                let paths = self.selected_paths();
                if !paths.is_empty() {
                    self.run_job(Job::Restore(paths));
                }
            }
            Action::EmptyTrash => self.confirm_empty_trash(),
            Action::NewFolder => self.new_folder(),
            Action::ToggleHidden => self.toggle_hidden(),
            Action::SetView(v) => self.set_view(v),
            Action::Refresh => {
                self.reload();
                self.poll();
            }
            Action::OpenPlace(i) => {
                if let Some(p) = self.places.get(i) {
                    let path = p.path.clone();
                    if path == fsops::trash_files_dir() {
                        let _ = fs::create_dir_all(&path);
                    }
                    self.navigate(path);
                }
            }
            Action::OpenPlaceNewWindow(i) => {
                if let Some(p) = self.places.get(i) {
                    let _ = fsops::open_new_window(&p.path);
                }
            }
            Action::ToggleInfo => self.toggle_info(),
            Action::OpenWith(exec) => {
                if let Some(path) = self.selected_paths().into_iter().next() {
                    if let Err(e) = crate::mimeapps::launch(&exec, &path, None) {
                        self.error("Can't Open", format!("The application couldn't be started: {e}"));
                    }
                }
            }
            Action::NewFile => self.new_file(),
            Action::OpenTerminalHere => {
                let dir = self
                    .selected_paths()
                    .into_iter()
                    .find(|p| p.is_dir())
                    .unwrap_or_else(|| self.cwd.clone());
                if let Err(e) = crate::mimeapps::open_terminal_in(&dir, None) {
                    self.error("Can't Open Terminal", format!("No terminal emulator could be started: {e}"));
                }
            }
            Action::Pin(path) => {
                if !self.pinned.contains(&path) {
                    self.pinned.push(path);
                    self.save_prefs();
                    self.rebuild_places();
                }
            }
            Action::Unpin(path) => {
                self.pinned.retain(|p| *p != path);
                self.save_prefs();
                self.rebuild_places();
            }
            Action::Eject(i) => {
                let Some(mount) = self.places.get(i).and_then(|p| p.mount.clone()) else {
                    return;
                };
                if self.cwd.starts_with(&mount.path) {
                    self.navigate(fsops::home_dir());
                }
                match fsops::eject(&mount) {
                    Ok(()) => self.poll(),
                    Err(e) => self.error(
                        "Can't Eject",
                        format!("“{}” couldn't be ejected: {e}", mount.name),
                    ),
                }
            }
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------------------
    // Background jobs
    // ------------------------------------------------------------------------

    fn run_job(&mut self, job: Job) {
        let tx = self.ops_tx.clone();
        self.jobs_running += 1;
        self.dirty = true;
        std::thread::spawn(move || {
            let mut errors = Vec::new();
            let mut created = Vec::new();
            let mut clear_clipboard = false;
            let name_of = |p: &Path| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            let progress = |label: &str, done: usize, total: usize| {
                let _ = tx.send(OpMsg::Progress {
                    label: label.to_string(),
                    done,
                    total,
                });
            };
            match job {
                Job::Paste {
                    mode,
                    sources,
                    dest,
                    from_clipboard,
                } => {
                    let label = if mode == ClipMode::Copy {
                        "Copying"
                    } else {
                        "Moving"
                    };
                    let total = sources.len();
                    for (i, src) in sources.iter().enumerate() {
                        progress(label, i, total);
                        let name = name_of(src);
                        let is_dir = src.is_dir();
                        let res = match mode {
                            ClipMode::Copy => {
                                let target = fsops::unique_copy_name(&dest, &name, is_dir);
                                fsops::copy_recursive(src, &target).map(|_| target)
                            }
                            ClipMode::Cut => {
                                if src.parent() == Some(dest.as_path()) {
                                    Ok(src.clone())
                                } else {
                                    let target = fsops::unique_copy_name(&dest, &name, is_dir);
                                    let res = fsops::move_path(src, &target).map(|_| target);
                                    // Dragged out of the Trash by hand: drop its .trashinfo.
                                    if res.is_ok() && fsops::is_in_trash(src) {
                                        fsops::forget_trash_info(src);
                                    }
                                    res
                                }
                            }
                        };
                        match res {
                            Ok(t) => created.push(t),
                            Err(e) => errors.push(format!("“{name}”: {e}")),
                        }
                    }
                    clear_clipboard = from_clipboard && mode == ClipMode::Cut && errors.is_empty();
                }
                Job::Trash(paths) => {
                    let total = paths.len();
                    for (i, p) in paths.iter().enumerate() {
                        progress("Moving to Trash", i, total);
                        if let Err(e) = fsops::move_to_trash(p) {
                            errors.push(format!("“{}”: {e}", name_of(p)));
                        }
                    }
                }
                Job::Delete(paths) => {
                    let total = paths.len();
                    for (i, p) in paths.iter().enumerate() {
                        progress("Deleting", i, total);
                        if let Err(e) = fsops::delete_permanently(p) {
                            errors.push(format!("“{}”: {e}", name_of(p)));
                        }
                    }
                }
                Job::Restore(paths) => {
                    let total = paths.len();
                    for (i, p) in paths.iter().enumerate() {
                        progress("Putting Back", i, total);
                        if let Err(e) = fsops::restore_from_trash(p) {
                            errors.push(format!("“{}”: {e}", name_of(p)));
                        }
                    }
                }
                Job::EmptyTrash => {
                    progress("Emptying Trash", 0, 1);
                    if let Err(e) = fsops::empty_trash() {
                        errors.push(e.to_string());
                    }
                }
            }
            let _ = tx.send(OpMsg::Done {
                errors,
                created,
                clear_clipboard,
            });
        });
    }

    pub fn on_op(&mut self, msg: OpMsg) {
        match msg {
            OpMsg::Thumb { path, mtime, thumb } => self.thumbs.finish(path, mtime, thumb),
            OpMsg::Found {
                gen,
                entries,
                done,
            } => {
                if gen != self.search_gen.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(found) = self.found.as_mut() {
                    found.extend(entries);
                }
                if done {
                    self.searching = false;
                }
                self.rebuild_view();
            }
            OpMsg::FolderSize { path, bytes, items } => {
                if let Some(info) = self.info.as_mut().filter(|i| i.path == path) {
                    info.folder = Some((bytes, items));
                }
            }
            OpMsg::Progress { label, done, total } => self.progress = Some((label, done, total)),
            OpMsg::Done {
                errors,
                created,
                clear_clipboard,
            } => {
                self.jobs_running = self.jobs_running.saturating_sub(1);
                if self.jobs_running == 0 {
                    self.progress = None;
                }
                if clear_clipboard {
                    fsops::clipboard_clear();
                }
                self.reload();
                self.poll();
                let here: Vec<PathBuf> = created
                    .into_iter()
                    .filter(|p| p.parent() == Some(self.cwd.as_path()))
                    .collect();
                if !here.is_empty() {
                    self.select_paths(&here);
                }
                if !errors.is_empty() {
                    let mut msg = errors
                        .iter()
                        .take(4)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n");
                    if errors.len() > 4 {
                        msg.push_str(&format!("\n…and {} more", errors.len() - 4));
                    }
                    self.error("The Operation Couldn't Be Completed", msg);
                }
            }
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------------------
    // Context menus
    // ------------------------------------------------------------------------

    fn open_menu(&mut self, x: f32, y: f32, items: Vec<MenuItem>) {
        self.menu = Some(Menu {
            x,
            y,
            items,
            hover: None,
            sub: None,
        });
        self.dirty = true;
    }

    fn item_menu(&self) -> Vec<MenuItem> {
        let sel = self.selected_indices();
        let single = sel.len() == 1;
        if self.in_trash() {
            use icons::MenuGlyph as G;
            return vec![
                MenuItem::new("Put Back", Action::Restore, "").glyph(G::Restore),
                MenuItem::new("Delete Immediately…", Action::DeletePermanently, "Del").glyph(G::Delete),
                MenuItem::sep(),
                MenuItem::new("Copy", Action::Copy, "Ctrl+C").glyph(G::Copy),
                MenuItem::sep(),
                MenuItem::new("Empty Trash…", Action::EmptyTrash, "").enabled(!self.trash_empty).glyph(G::Trash),
            ];
        }
        use icons::MenuGlyph as G;
        let single_dir = single && self.entry(sel[0]).is_dir;
        let mut items = vec![MenuItem::new("Open", Action::Open, "Enter").glyph(G::Open)];
        if single && !single_dir {
            items.push(MenuItem::submenu("Open With", G::OpenWith, self.open_with_items(&self.entry(sel[0]).path.clone())));
        }
        if single_dir {
            items.push(MenuItem::new(
                "Open in New Window",
                Action::OpenNewWindow,
                "",
            ).glyph(G::NewWindow));
            items.push(MenuItem::new("Open in Terminal", Action::OpenTerminalHere, "").glyph(G::Terminal));
        }
        items.push(MenuItem::sep());
        items.push(
            MenuItem::new("Properties", Action::ToggleInfo, "Ctrl+I").checked(self.info_open).glyph(G::Info),
        );
        if single_dir {
            let path = self.entry(sel[0]).path.clone();
            items.push(if self.pinned.contains(&path) {
                MenuItem::new("Remove from Sidebar", Action::Unpin(path), "").glyph(G::Pin)
            } else {
                MenuItem::new("Add to Sidebar", Action::Pin(path), "").glyph(G::Pin)
            });
        }
        items.extend([
            MenuItem::sep(),
            MenuItem::new("Rename…", Action::Rename, "F2").enabled(single).glyph(G::Rename),
            MenuItem::sep(),
            MenuItem::new("Copy", Action::Copy, "Ctrl+C").glyph(G::Copy),
            MenuItem::new("Cut", Action::Cut, "Ctrl+X").glyph(G::Cut),
            MenuItem::new("Copy Path", Action::CopyPath, "").glyph(G::Path),
            MenuItem::sep(),
            MenuItem::new("Move to Trash", Action::Trash, "Del").glyph(G::Trash),
            MenuItem::new(
                "Delete Permanently…",
                Action::DeletePermanently,
                "Shift+Del",
            ).glyph(G::Delete),
        ]);
        items
    }

    /// Open With submenu entries for `path` (default handler first).
    fn open_with_items(&self, path: &Path) -> Vec<MenuItem> {
        let (mime, apps, default_id) = crate::mimeapps::apps_for(path);
        let mut out = Vec::new();
        for (i, app) in apps.iter().take(14).enumerate() {
            let is_default = i == 0 && Some(&app.id) == default_id.as_ref();
            let label = if is_default { format!("{} (default)", app.name) } else { app.name.clone() };
            out.push(MenuItem::new(&label, Action::OpenWith(app.exec.clone()), "").glyph(icons::MenuGlyph::App));
            if is_default && apps.len() > 1 {
                out.push(MenuItem::sep());
            }
        }
        if out.is_empty() {
            out.push(MenuItem::new(&format!("No apps for {mime}"), Action::Open, "").enabled(false));
        }
        out
    }

    fn background_menu(&self) -> Vec<MenuItem> {
        use icons::MenuGlyph as G;
        let mut items = Vec::new();
        if self.in_trash() {
            items.push(
                MenuItem::new("Empty Trash…", Action::EmptyTrash, "").enabled(!self.trash_empty).glyph(G::Trash),
            );
            items.push(MenuItem::sep());
        } else {
            items.push(MenuItem::new(
                "New Folder",
                Action::NewFolder,
                "Ctrl+Shift+N",
            ).glyph(G::NewFolder));
            items.push(MenuItem::new("New Text File", Action::NewFile, "").glyph(G::NewFile));
            items.push(
                MenuItem::new("Paste", Action::Paste, "Ctrl+V")
                    .enabled(fsops::clipboard_read().is_some())
                    .glyph(G::Paste),
            );
            items.push(MenuItem::sep());
            items.push(MenuItem::new("Open in Terminal", Action::OpenTerminalHere, "").glyph(G::Terminal));
            items.push(MenuItem::sep());
            let name = self.title();
            if self.pinned.contains(&self.cwd) {
                items.push(MenuItem::new(
                    &format!("Remove “{name}” from Sidebar"),
                    Action::Unpin(self.cwd.clone()),
                    "",
                ));
                items.push(MenuItem::sep());
            } else if !self.places.iter().any(|p| p.path == self.cwd) {
                items.push(MenuItem::new(
                    &format!("Add “{name}” to Sidebar"),
                    Action::Pin(self.cwd.clone()),
                    "",
                ));
                items.push(MenuItem::sep());
            }
        }
        items.extend([
            MenuItem::new("as Icons", Action::SetView(ViewMode::Grid), "Ctrl+1")
                .checked(self.view == ViewMode::Grid)
                .glyph(G::Grid),
            MenuItem::new("as List", Action::SetView(ViewMode::List), "Ctrl+2")
                .checked(self.view == ViewMode::List)
                .glyph(G::List),
            MenuItem::new(
                if self.show_hidden {
                    "Hide Hidden Files"
                } else {
                    "Show Hidden Files"
                },
                Action::ToggleHidden,
                "Ctrl+H",
            )
            .glyph(G::Eye),
            MenuItem::new("Show Info Panel", Action::ToggleInfo, "Ctrl+I")
                .checked(self.info_open)
                .glyph(G::Info),
            MenuItem::sep(),
            MenuItem::new("Open in New Window", Action::OpenNewWindow, "").glyph(G::NewWindow),
            MenuItem::new("Copy Path", Action::CopyPath, "").glyph(G::Path),
            MenuItem::new("Refresh", Action::Refresh, "F5").glyph(G::Refresh),
        ]);
        items
    }

    fn place_menu(&self, i: usize) -> Vec<MenuItem> {
        use icons::MenuGlyph as G;
        let mut items = vec![
            MenuItem::new("Open", Action::OpenPlace(i), "").glyph(G::Open),
            MenuItem::new("Open in New Window", Action::OpenPlaceNewWindow(i), "").glyph(G::NewWindow),
        ];
        let place = &self.places[i];
        if place.pinned {
            items.push(MenuItem::sep());
            items.push(MenuItem::new(
                "Remove from Sidebar",
                Action::Unpin(place.path.clone()),
                "",
            ));
        }
        if place.mount.as_ref().is_some_and(|m| m.removable) {
            items.push(MenuItem::sep());
            items.push(MenuItem::new(
                &format!("Eject “{}”", place.label),
                Action::Eject(i),
                "",
            ));
        }
        if place.path == fsops::trash_files_dir() {
            items.push(MenuItem::sep());
            items.push(
                MenuItem::new("Empty Trash…", Action::EmptyTrash, "").enabled(!self.trash_empty),
            );
        }
        items
    }

    // ------------------------------------------------------------------------
    // Pointer input
    // ------------------------------------------------------------------------

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.dirty = true;
        }
    }

    pub fn pointer_leave(&mut self) {
        self.pointer = (-1.0, -1.0);
        if self.hover_item.take().is_some() || self.hover_hit.take().is_some() {
            self.dirty = true;
        }
    }

    pub fn pointer_motion(&mut self, x: f32, y: f32) {
        self.pointer = (x, y);
        if let Some((start_y, start_scroll)) = self.scroll_drag {
            let body = self.body_rect();
            let ratio = self.content_height() / body.h.max(1.0);
            self.scroll = start_scroll + (y - start_y) * ratio;
            self.clamp_scroll();
            self.dirty = true;
            return;
        }
        if self.band.is_some() {
            self.update_band(x, y);
            return;
        }
        if let Some(drag) = self.drag.as_ref() {
            let (sx, sy) = drag.start;
            if drag.active || (x - sx).hypot(y - sy) > DRAG_THRESHOLD {
                let target = self.drop_target_at(x, y);
                if let Some(d) = self.drag.as_mut() {
                    d.active = true;
                    d.target = target;
                }
                self.last_click = None;
                self.hover_item = None;
                self.hover_hit = None;
                self.cursor = if self.mods.ctrl {
                    CursorKind::Copy
                } else {
                    CursorKind::Grabbing
                };
                self.dirty = true;
                return;
            }
        }
        let hit = self.hit_at(x, y);
        let item = if self.menu.is_none() && self.dialog.is_none() && hit.is_none() {
            self.item_at(x, y)
        } else {
            None
        };
        if let Some(menu) = self.menu.as_mut() {
            match &hit {
                Some(Hit::MenuItem(i)) => {
                    let i = *i;
                    let opens_sub = menu.items.get(i).is_some_and(|it| it.enabled && !it.submenu.is_empty());
                    let sub = if opens_sub { Some((i, None)) } else { None };
                    if menu.hover != Some(i) || (menu.sub.map(|s| s.0) != sub.map(|s| s.0)) {
                        menu.hover = Some(i);
                        menu.sub = sub;
                        self.dirty = true;
                    }
                }
                Some(Hit::SubMenuItem(j)) => {
                    if let Some((p, h)) = menu.sub.as_mut() {
                        if *h != Some(*j) {
                            *h = Some(*j);
                            menu.hover = Some(*p);
                            self.dirty = true;
                        }
                    }
                }
                _ => {
                    // Keep an open submenu while travelling toward it; only clear row hover.
                    if menu.sub.is_none() && menu.hover.is_some() {
                        menu.hover = None;
                        self.dirty = true;
                    } else if let Some((_, h)) = menu.sub.as_mut() {
                        if h.is_some() {
                            *h = None;
                            self.dirty = true;
                        }
                    }
                }
            }
        }
        if hit != self.hover_hit || item != self.hover_item {
            self.hover_hit = hit.clone();
            self.hover_item = item;
            self.dirty = true;
        }
        self.cursor = match hit {
            Some(Hit::Search) | Some(Hit::DialogField) | Some(Hit::RenameField) => CursorKind::Text,
            _ => CursorKind::Default,
        };
    }

    fn update_band(&mut self, x: f32, y: f32) {
        let Some(band) = self.band.as_mut() else {
            return;
        };
        band.cur = (x, y + self.scroll);
        let (sx, sy) = band.start;
        let (cx, cy) = band.cur;
        let r = Rect::new(sx.min(cx), sy.min(cy), (sx - cx).abs(), (sy - cy).abs());
        let mut sel = band.base.clone();
        for vi in 0..self.visible.len() {
            let mut ir = self.item_rect(vi);
            ir.y += self.scroll;
            if ir.intersects(&r) {
                sel.insert(self.entry(vi).path.clone());
            }
        }
        self.selected = sel;
        self.dirty = true;
    }

    pub fn scroll_by(&mut self, dy: f32) {
        if self.menu.is_some() || self.dialog.is_some() {
            return;
        }
        let before = self.scroll;
        self.scroll += dy;
        self.clamp_scroll();
        if self.scroll != before {
            self.dirty = true;
            let (x, y) = self.pointer;
            if let Some(band) = self.band.as_ref() {
                let _ = band;
                self.update_band(x, y);
            } else {
                self.hover_item = self.item_at(x, y);
            }
        }
    }

    pub fn button(&mut self, x: f32, y: f32, button: u32, pressed: bool, m: Mods) {
        self.dirty = true;
        self.pointer = (x, y);
        self.mods = m;
        if !pressed {
            if button == BTN_LEFT {
                self.band = None;
                self.scroll_drag = None;
                if let Some(drag) = self.drag.take() {
                    if drag.active {
                        self.cursor = CursorKind::Default;
                        // Re-evaluate with the final modifiers (Ctrl = copy).
                        self.drag = Some(drag);
                        let target = self.drop_target_at(x, y);
                        if let (Some(drag), Some(target)) = (self.drag.take(), target) {
                            self.drop_paths(drag.paths, target, m.ctrl);
                        }
                    }
                }
            }
            return;
        }
        if self.dialog.is_some() {
            if button == BTN_LEFT {
                if let Some(Hit::DialogButton(i)) = self.hit_at(x, y) {
                    self.dialog_activate(i);
                }
            }
            return;
        }
        if let Some(mut menu) = self.menu.take() {
            match self.hit_at(x, y) {
                Some(Hit::MenuItem(i)) => {
                    let has_sub = menu.items.get(i).is_some_and(|it| !it.submenu.is_empty());
                    if has_sub {
                        // Clicking a submenu parent just (re)opens it.
                        menu.hover = Some(i);
                        menu.sub = Some((i, None));
                        self.menu = Some(menu);
                        self.dirty = true;
                        return;
                    }
                    if let Some(item) = menu.items.into_iter().nth(i) {
                        if let (true, Some(action)) = (item.enabled, item.action) {
                            self.perform(action);
                        }
                    }
                }
                Some(Hit::SubMenuItem(j)) => {
                    if let Some((p, _)) = menu.sub {
                        if let Some(item) = menu.items.into_iter().nth(p).and_then(|it| it.submenu.into_iter().nth(j)) {
                            if let (true, Some(action)) = (item.enabled, item.action) {
                                self.perform(action);
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        match button {
            BTN_SIDE => return self.go_back(),
            BTN_EXTRA => return self.go_forward(),
            _ => {}
        }

        let hit = self.hit_at(x, y);
        if self.rename.is_some() && hit != Some(Hit::RenameField) {
            self.commit_rename();
            if self.dialog.is_some() {
                return;
            }
        }
        if hit != Some(Hit::Search) && hit != Some(Hit::SearchClear) {
            self.search_focus = false;
        }

        if let Some(hit) = hit {
            self.click_chrome(hit, x, y, button);
            return;
        }

        let body = self.body_rect();
        if !body.contains(x, y) {
            return;
        }
        let item = self.item_at(x, y);
        match button {
            BTN_LEFT => match item {
                Some(vi) => {
                    let now = Instant::now();
                    let double = self
                        .last_click
                        .is_some_and(|(t, i)| i == vi && now.duration_since(t) < DOUBLE_CLICK);
                    if m.ctrl {
                        let p = self.entry(vi).path.clone();
                        if !self.selected.remove(&p) {
                            self.selected.insert(p);
                        }
                        self.anchor = Some(vi);
                        self.focus_idx = Some(vi);
                    } else if m.shift && self.anchor.is_some() {
                        let a = self.anchor.unwrap_or(vi);
                        self.select_range(a, vi);
                    } else if !self.is_selected(vi) || double {
                        self.select_only(vi);
                    } else {
                        self.anchor = Some(vi);
                        self.focus_idx = Some(vi);
                    }
                    if double && !m.ctrl && !m.shift {
                        self.last_click = None;
                        self.open_selection();
                    } else {
                        self.last_click = Some((now, vi));
                        if self.is_selected(vi) {
                            // Pressing a selected item may start dragging the selection.
                            self.drag = Some(Drag {
                                start: (x, y),
                                paths: self.selected_paths(),
                                active: false,
                                target: None,
                            });
                        }
                    }
                }
                None => {
                    let base = if m.ctrl || m.shift {
                        self.selected.clone()
                    } else {
                        HashSet::new()
                    };
                    self.selected = base.clone();
                    self.band = Some(Band {
                        start: (x, y + self.scroll),
                        cur: (x, y + self.scroll),
                        base,
                    });
                    self.last_click = None;
                }
            },
            BTN_RIGHT => match item {
                Some(vi) => {
                    if !self.is_selected(vi) {
                        self.select_only(vi);
                    }
                    let items = self.item_menu();
                    self.open_menu(x, y, items);
                }
                None => {
                    self.selected.clear();
                    let items = self.background_menu();
                    self.open_menu(x, y, items);
                }
            },
            BTN_MIDDLE => {
                if let Some(vi) = item {
                    if self.entry(vi).is_dir {
                        let _ = fsops::open_new_window(&self.entry(vi).path);
                    }
                }
            }
            _ => {}
        }
    }

    fn click_chrome(&mut self, hit: Hit, x: f32, y: f32, button: u32) {
        if button == BTN_RIGHT {
            if let Hit::Place(i) = hit {
                let items = self.place_menu(i);
                self.open_menu(x, y, items);
            }
            return;
        }
        if button == BTN_MIDDLE {
            if let Hit::Place(i) = hit {
                self.perform(Action::OpenPlaceNewWindow(i));
            }
            return;
        }
        if button != BTN_LEFT {
            return;
        }
        match hit {
            Hit::Back => self.go_back(),
            Hit::Forward => self.go_forward(),
            Hit::Crumb(p) => self.navigate(p),
            Hit::ViewGrid => self.set_view(ViewMode::Grid),
            Hit::ViewList => self.set_view(ViewMode::List),
            Hit::Search => {
                self.search_focus = true;
                self.search.set_cursor(self.search.len(), false);
            }
            Hit::SearchClear => {
                self.clear_search();
                self.search_focus = true;
                self.rebuild_view();
            }
            Hit::ToggleInfo => self.toggle_info(),
            Hit::Scope(subfolders) => self.set_search_scope(subfolders),
            Hit::Place(i) => self.perform(Action::OpenPlace(i)),
            Hit::Eject(i) => self.perform(Action::Eject(i)),
            Hit::Header(key) => self.set_sort(key),
            Hit::Scrollbar => {
                let body = self.body_rect();
                let total = self.content_height();
                let thumb_h = (body.h * body.h / total).max(28.0);
                let thumb_y =
                    body.y + (body.h - thumb_h) * (self.scroll / self.max_scroll().max(1.0));
                if y < thumb_y || y > thumb_y + thumb_h {
                    // Jump so the thumb centres on the click.
                    let t = ((y - body.y - thumb_h * 0.5) / (body.h - thumb_h).max(1.0))
                        .clamp(0.0, 1.0);
                    self.scroll = t * self.max_scroll();
                }
                self.scroll_drag = Some((y, self.scroll));
            }
            Hit::RenameField
            | Hit::MenuItem(_)
            | Hit::SubMenuItem(_)
            | Hit::DialogButton(_)
            | Hit::DialogField
            | Hit::Blocker => {}
        }
    }

    // ------------------------------------------------------------------------
    // Keyboard input
    // ------------------------------------------------------------------------

    pub fn key(&mut self, ks: u32, text: &str, m: Mods) {
        self.dirty = true;
        if self.dialog.is_some() {
            return self.dialog_key(ks, text, m);
        }
        if self.menu.is_some() {
            return self.menu_key(ks);
        }
        if let Some((_, field)) = self.rename.as_mut() {
            match field.key(ks, text, m) {
                FieldResult::Enter => self.commit_rename(),
                FieldResult::Escape => self.rename = None,
                _ => {}
            }
            return;
        }

        if m.ctrl {
            let handled = match lower(ks) {
                k::KEY_h => {
                    self.toggle_hidden();
                    true
                }
                k::KEY_f => {
                    self.search_focus = true;
                    self.search.select_all();
                    true
                }
                k::KEY_l => {
                    self.open_goto("");
                    true
                }
                k::KEY_g if m.shift => {
                    self.open_goto("");
                    true
                }
                k::KEY_1 => {
                    self.set_view(ViewMode::Grid);
                    true
                }
                k::KEY_2 => {
                    self.set_view(ViewMode::List);
                    true
                }
                k::KEY_w | k::KEY_q => {
                    self.exit = true;
                    true
                }
                k::KEY_n if m.shift => {
                    self.new_folder();
                    true
                }
                k::KEY_n => {
                    let _ = fsops::open_new_window(&self.cwd);
                    true
                }
                k::KEY_r => {
                    self.perform(Action::Refresh);
                    true
                }
                k::KEY_i => {
                    self.toggle_info();
                    true
                }
                _ => false,
            };
            if handled {
                return;
            }
        }

        if self.search_focus {
            let before = self.search.text.clone();
            match self.search.key(ks, text, m) {
                FieldResult::Enter | FieldResult::Unhandled
                    if matches!(
                        ks,
                        k::KEY_Return | k::KEY_KP_Enter | k::KEY_Down | k::KEY_Tab
                    ) =>
                {
                    self.search_focus = false;
                    if !self.visible.is_empty() && self.selected.is_empty() {
                        self.select_only(0);
                    }
                }
                FieldResult::Escape => {
                    self.search = TextField::default();
                    self.search_focus = false;
                }
                _ => {}
            }
            if self.search.text != before {
                self.search_changed();
            }
            return;
        }

        if m.ctrl {
            match lower(ks) {
                k::KEY_a => {
                    self.selected = self
                        .visible
                        .iter()
                        .map(|&i| self.items()[i].path.clone())
                        .collect();
                }
                k::KEY_c => self.clipboard_set(ClipMode::Copy),
                k::KEY_x => self.clipboard_set(ClipMode::Cut),
                k::KEY_v => self.paste(),
                _ => {}
            }
            return;
        }

        if m.alt {
            match ks {
                k::KEY_Left => self.go_back(),
                k::KEY_Right => self.go_forward(),
                k::KEY_Up => self.go_up(),
                k::KEY_Down => self.open_selection(),
                k::KEY_Home => self.navigate(fsops::home_dir()),
                _ => {}
            }
            return;
        }

        let (cols, _) = self.grid_metrics();
        let grid = self.view == ViewMode::Grid;
        let page = ((self.body_rect().h / if grid { CELL_H } else { ROW_H }).floor() as isize)
            .max(1)
            * if grid { cols as isize } else { 1 };
        match ks {
            k::KEY_Return | k::KEY_KP_Enter => self.open_selection(),
            k::KEY_BackSpace => self.go_back(),
            k::KEY_Delete | k::KEY_KP_Delete => {
                if m.shift {
                    self.confirm_delete(self.selected_paths());
                } else {
                    self.trash_selection();
                }
            }
            k::KEY_F2 => self.start_rename(),
            k::KEY_F5 => self.perform(Action::Refresh),
            k::KEY_Escape => {
                if !self.search.text.is_empty() {
                    self.clear_search();
                    self.rebuild_view();
                } else {
                    self.selected.clear();
                }
            }
            k::KEY_Left | k::KEY_KP_Left if grid => self.move_focus(-1, m.shift),
            k::KEY_Right | k::KEY_KP_Right if grid => self.move_focus(1, m.shift),
            k::KEY_Up | k::KEY_KP_Up => {
                self.move_focus(if grid { -(cols as isize) } else { -1 }, m.shift)
            }
            k::KEY_Down | k::KEY_KP_Down => {
                self.move_focus(if grid { cols as isize } else { 1 }, m.shift)
            }
            k::KEY_Page_Up | k::KEY_KP_Page_Up => self.move_focus(-page, m.shift),
            k::KEY_Page_Down | k::KEY_KP_Page_Down => self.move_focus(page, m.shift),
            k::KEY_Home | k::KEY_KP_Home => self.move_focus(isize::MIN / 2, m.shift),
            k::KEY_End | k::KEY_KP_End => self.move_focus(isize::MAX / 2, m.shift),
            // Space toggles the preview panel (Quick Look) unless it continues a type-ahead.
            k::KEY_space
                if self.typeahead.0.is_empty()
                    || self.typeahead.1.elapsed() > Duration::from_millis(900) =>
            {
                self.toggle_info()
            }
            _ => {
                if text == "/" || text == "~" {
                    self.open_goto(text);
                } else if !text.is_empty() && !text.chars().any(|c| c.is_control()) {
                    self.typeahead(text);
                }
            }
        }
    }

    fn move_focus(&mut self, delta: isize, extend: bool) {
        let n = self.visible.len();
        if n == 0 {
            return;
        }
        let next = match self.focus_idx {
            None => {
                if delta < 0 {
                    n - 1
                } else {
                    0
                }
            }
            Some(cur) => (cur as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        if extend {
            let a = self.anchor.unwrap_or(next);
            self.anchor = Some(a);
            self.select_range(a, next);
        } else {
            self.select_only(next);
        }
        self.ensure_visible(next);
    }

    fn typeahead(&mut self, text: &str) {
        let now = Instant::now();
        if now.duration_since(self.typeahead.1) > Duration::from_millis(900) {
            self.typeahead.0.clear();
        }
        self.typeahead.0.push_str(&text.to_lowercase());
        self.typeahead.1 = now;
        let prefix = self.typeahead.0.clone();
        if let Some(vi) = (0..self.visible.len())
            .find(|&vi| self.entry(vi).name.to_lowercase().starts_with(&prefix))
        {
            self.select_only(vi);
            self.ensure_visible(vi);
        }
    }

    fn menu_key(&mut self, ks: u32) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        let enabled: Vec<usize> = menu
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.enabled && it.action.is_some())
            .map(|(i, _)| i)
            .collect();
        if enabled.is_empty() {
            self.menu = None;
            return;
        }
        let pos = menu
            .hover
            .and_then(|h| enabled.iter().position(|&i| i == h));
        match ks {
            k::KEY_Escape => self.menu = None,
            k::KEY_Down => {
                menu.hover = Some(enabled[pos.map(|p| (p + 1) % enabled.len()).unwrap_or(0)])
            }
            k::KEY_Up => {
                menu.hover = Some(
                    enabled[pos
                        .map(|p| (p + enabled.len() - 1) % enabled.len())
                        .unwrap_or(enabled.len() - 1)],
                )
            }
            k::KEY_Return | k::KEY_KP_Enter => {
                let action = menu
                    .hover
                    .and_then(|h| menu.items.get(h))
                    .and_then(|it| it.action.clone());
                self.menu = None;
                if let Some(a) = action {
                    self.perform(a);
                }
            }
            _ => {}
        }
    }

    fn dialog_key(&mut self, ks: u32, text: &str, m: Mods) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let default_idx = dialog.buttons.iter().position(|b| b.1).unwrap_or(0);
        let cancel_idx = if dialog.buttons.len() > 1 {
            Some(0)
        } else {
            None
        };
        if let Some(field) = dialog.field.as_mut() {
            match field.key(ks, text, m) {
                FieldResult::Enter => self.dialog_activate(default_idx),
                FieldResult::Escape => self.dialog = None,
                _ => {}
            }
            return;
        }
        match ks {
            k::KEY_Return | k::KEY_KP_Enter | k::KEY_space => self.dialog_activate(default_idx),
            k::KEY_Escape => match cancel_idx {
                Some(i) => self.dialog_activate(i),
                None => self.dialog = None,
            },
            _ => {}
        }
    }

    fn dialog_activate(&mut self, idx: usize) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        let confirmed = dialog.buttons.get(idx).is_some_and(|b| b.1);
        if !confirmed {
            return;
        }
        match dialog.kind {
            DialogKind::ConfirmDelete(paths) => self.run_job(Job::Delete(paths)),
            DialogKind::ConfirmEmptyTrash => self.run_job(Job::EmptyTrash),
            DialogKind::Error => {}
            DialogKind::GoTo => {
                let raw = dialog.field.map(|f| f.text).unwrap_or_default();
                let path = fsops::parse_location(raw.trim());
                if path.is_dir() {
                    self.navigate(path);
                } else if path.exists() {
                    if let Some(parent) = path.parent() {
                        self.navigate(parent.to_path_buf());
                        self.select_paths(&[path]);
                    }
                } else {
                    self.error(
                        "Folder Not Found",
                        format!("The folder “{}” can't be found.", raw.trim()),
                    );
                }
            }
        }
    }

    // ========================================================================
    // Drawing
    // ========================================================================

    pub fn draw(&mut self, c: &mut Canvas) {
        self.step_info_anim();
        self.clamp_scroll();
        if self.info_t > 0.0 {
            self.refresh_info();
        }
        self.request_thumbs();
        let mut hits = Vec::new();
        c.clear(Rgba::new(0, 0, 0, 0.0));
        c.fill_rect(
            SIDEBAR_W,
            0.0,
            self.w - SIDEBAR_W,
            self.h,
            self.theme.window,
        );
        self.draw_sidebar(c, &mut hits);
        self.draw_content(c, &mut hits);
        self.draw_toolbar(c, &mut hits);
        self.draw_status(c);
        self.draw_info(c);
        self.draw_drag(c);
        if self.menu.is_some() {
            self.draw_menu(c, &mut hits);
        }
        if self.dialog.is_some() {
            self.draw_dialog(c, &mut hits);
        }
        self.hits = hits;
    }

    fn draw_sidebar(&self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        c.fill_rect(0.0, 0.0, SIDEBAR_W, self.h, t.sidebar);
        c.vline(SIDEBAR_W - 1.0 / c.s, 0.0, self.h, t.sep);
        c.set_clip(0.0, 0.0, SIDEBAR_W, self.h);

        let mut y = 14.0;
        let section = |c: &mut Canvas, y: &mut f32, label: &str| {
            c.text_mid(18.0, *y + 9.0, label, 11.0, true, t.text3);
            *y += 22.0;
        };
        section(c, &mut y, "Favorites");
        let mut in_locations = false;
        for (i, place) in self.places.iter().enumerate() {
            if !place.favorite && !in_locations {
                in_locations = true;
                y += 8.0;
                section(c, &mut y, "Locations");
            }
            let row = Rect::new(8.0, y, SIDEBAR_W - 16.0, SIDE_ROW_H - 2.0);
            let active = self.cwd == place.path;
            let hovered = self.hover_hit == Some(Hit::Place(i));
            if self.drop_target() == Some(&place.path) {
                c.fill_rrect(row.x, row.y, row.w, row.h, 6.0, t.accent.alpha(0.28));
                c.stroke_rrect(row.x, row.y, row.w, row.h, 6.0, 1.5, t.accent);
            } else if active {
                c.fill_rrect(row.x, row.y, row.w, row.h, 6.0, t.active);
            } else if hovered {
                c.fill_rrect(row.x, row.y, row.w, row.h, 6.0, t.hover);
            }
            icons::side_glyph(
                c,
                18.0,
                y + (row.h - 16.0) * 0.5,
                16.0,
                place.glyph,
                t.glyph,
            );
            let removable = place.mount.as_ref().is_some_and(|m| m.removable);
            let label_w = row.w - 38.0 - if removable { 24.0 } else { 0.0 };
            let label = c.ellipsize(&place.label, 13.0, false, label_w);
            c.text_mid(42.0, y + row.h * 0.5, &label, 13.0, false, t.text);
            hits.push((row, Hit::Place(i)));
            if removable {
                let er = Rect::new(row.x + row.w - 26.0, y + 2.0, 22.0, row.h - 4.0);
                if self.hover_hit == Some(Hit::Eject(i)) {
                    c.fill_rrect(er.x, er.y, er.w, er.h, 5.0, t.hover);
                }
                icons::eject(c, er.x + er.w * 0.5, er.y + er.h * 0.5, t.text2);
                hits.push((er, Hit::Eject(i)));
            }
            y += SIDE_ROW_H;
        }
        c.reset_clip();
    }

    fn breadcrumbs(&self) -> Vec<(String, PathBuf)> {
        let home = fsops::home_dir();
        let trash = fsops::trash_files_dir();
        let (root_label, root) = if self.cwd.starts_with(&trash) {
            ("Trash".to_string(), trash)
        } else if self.cwd.starts_with(&home) {
            (self.display_name(&home), home)
        } else if let Some(m) = self
            .mounts
            .iter()
            .filter(|m| m.path != Path::new("/") && self.cwd.starts_with(&m.path))
            .max_by_key(|m| m.path.as_os_str().len())
        {
            (m.name.clone(), m.path.clone())
        } else {
            ("File System".to_string(), PathBuf::from("/"))
        };
        let mut out = vec![(root_label, root.clone())];
        let mut acc = root.clone();
        if let Ok(rest) = self.cwd.strip_prefix(&root) {
            for comp in rest.components() {
                acc = acc.join(comp);
                out.push((comp.as_os_str().to_string_lossy().into_owned(), acc.clone()));
            }
        }
        out
    }

    fn draw_toolbar(&self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        let x0 = SIDEBAR_W;
        c.fill_rect(x0, 0.0, self.w - x0, TOOLBAR_H, t.window);
        c.hline(x0, TOOLBAR_H - 1.0 / c.s, self.w - x0, t.sep);
        let cy = TOOLBAR_H * 0.5;

        // Back / forward.
        let can_back = self.hist_pos > 0;
        let can_fwd = self.hist_pos + 1 < self.history.len();
        for (i, (hit, enabled)) in [(Hit::Back, can_back), (Hit::Forward, can_fwd)]
            .into_iter()
            .enumerate()
        {
            let r = Rect::new(x0 + 12.0 + i as f32 * 32.0, cy - 14.0, 30.0, 28.0);
            if enabled && self.hover_hit.as_ref() == Some(&hit) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 7.0, t.hover);
            }
            let col = if enabled { t.text } else { t.text3 };
            if i == 0 {
                icons::chevron_left(c, r.x + r.w * 0.5, cy, 12.0, 1.9, col);
            } else {
                icons::chevron_right(c, r.x + r.w * 0.5, cy, 12.0, 1.9, col);
            }
            hits.push((r, hit));
        }

        // Search field + view toggle on the right.
        let content_w = self.w - x0;
        let search_w = (content_w * 0.28).clamp(130.0, 220.0);
        let sr = Rect::new(self.w - 12.0 - search_w, cy - 14.0, search_w, 28.0);
        let seg = Rect::new(sr.x - 12.0 - 68.0, cy - 14.0, 68.0, 28.0);
        self.draw_segmented(c, seg, hits);
        self.draw_search(c, sr, hits);

        // Info / preview panel toggle.
        let ib = Rect::new(seg.x - 8.0 - 32.0, cy - 14.0, 32.0, 28.0);
        if self.info_open {
            c.fill_rrect(ib.x, ib.y, ib.w, ib.h, 7.0, t.active);
        } else if self.hover_hit == Some(Hit::ToggleInfo) {
            c.fill_rrect(ib.x, ib.y, ib.w, ib.h, 7.0, t.hover);
        }
        icons::info_glyph(
            c,
            ib.x + ib.w * 0.5,
            cy,
            if self.info_open { t.accent } else { t.text2 },
        );
        hits.push((ib, Hit::ToggleInfo));

        // Breadcrumbs.
        let bx0 = x0 + 12.0 + 64.0 + 10.0;
        let avail = (ib.x - 10.0 - bx0).max(40.0);
        let crumbs = self.breadcrumbs();
        let sep_w = 18.0;
        let widths: Vec<f32> = crumbs
            .iter()
            .enumerate()
            .map(|(i, (l, _))| c.text_width(l, 13.0, i + 1 == crumbs.len()) + 12.0)
            .collect();
        let mut first = 0;
        let total = |from: usize| -> f32 {
            widths[from..].iter().sum::<f32>()
                + sep_w * (widths.len() - from).saturating_sub(1) as f32
                + if from > 0 {
                    c.text_width("…", 13.0, false) + 12.0 + sep_w
                } else {
                    0.0
                }
        };
        while first + 1 < crumbs.len() && total(first) > avail {
            first += 1;
        }
        c.set_clip(bx0, 0.0, avail, TOOLBAR_H);
        let mut x = bx0;
        if first > 0 {
            let w = c.text_width("…", 13.0, false) + 12.0;
            let r = Rect::new(x, cy - 12.0, w, 24.0);
            let target = crumbs[first - 1].1.clone();
            if self.drop_target() == Some(&target) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 6.0, t.accent.alpha(0.28));
            } else if self.hover_hit == Some(Hit::Crumb(target.clone())) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 6.0, t.hover);
            }
            c.text_mid(x + 6.0, cy, "…", 13.0, false, t.text2);
            hits.push((r, Hit::Crumb(target)));
            x += w;
            icons::chevron_right(c, x + sep_w * 0.5, cy, 8.0, 1.4, t.text3);
            x += sep_w;
        }
        for i in first..crumbs.len() {
            let last = i + 1 == crumbs.len();
            let (label, path) = &crumbs[i];
            let room = (bx0 + avail - x).max(20.0);
            let w = widths[i].min(room);
            let r = Rect::new(x, cy - 12.0, w, 24.0);
            if self.drop_target() == Some(path) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 6.0, t.accent.alpha(0.28));
                c.stroke_rrect(r.x, r.y, r.w, r.h, 6.0, 1.5, t.accent);
            } else if !last && self.hover_hit == Some(Hit::Crumb(path.clone())) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 6.0, t.hover);
            }
            let shown = c.ellipsize(label, 13.0, last, w - 12.0);
            c.text_mid(
                x + 6.0,
                cy,
                &shown,
                13.0,
                last,
                if last { t.text } else { t.text2 },
            );
            if !last {
                hits.push((r, Hit::Crumb(path.clone())));
            }
            x += w;
            if !last {
                icons::chevron_right(c, x + sep_w * 0.5, cy, 8.0, 1.4, t.text3);
                x += sep_w;
            }
        }
        c.reset_clip();
    }

    fn draw_segmented(&self, c: &mut Canvas, r: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        c.fill_rrect(r.x, r.y, r.w, r.h, 7.0, t.control);
        let half = r.w * 0.5;
        for (i, (hit, mode)) in [
            (Hit::ViewGrid, ViewMode::Grid),
            (Hit::ViewList, ViewMode::List),
        ]
        .into_iter()
        .enumerate()
        {
            let sr = Rect::new(r.x + i as f32 * half, r.y, half, r.h);
            let on = self.view == mode;
            if on {
                let fill = if t.light {
                    Rgba::rgb(255, 255, 255)
                } else {
                    Rgba::new(255, 255, 255, 0.16)
                };
                c.shadow(
                    sr.x + 2.0,
                    sr.y + 2.5,
                    sr.w - 4.0,
                    sr.h - 4.0,
                    5.5,
                    2.0,
                    Rgba::new(0, 0, 0, 0.18),
                );
                c.fill_rrect(sr.x + 2.0, sr.y + 2.0, sr.w - 4.0, sr.h - 4.0, 5.5, fill);
            } else if self.hover_hit.as_ref() == Some(&hit) {
                c.fill_rrect(sr.x + 2.0, sr.y + 2.0, sr.w - 4.0, sr.h - 4.0, 5.5, t.hover);
            }
            let col = if on { t.text } else { t.text2 };
            let (gx, gy) = (sr.x + sr.w * 0.5, sr.y + sr.h * 0.5);
            if mode == ViewMode::Grid {
                icons::grid_glyph(c, gx, gy, col);
            } else {
                icons::list_glyph(c, gx, gy, col);
            }
            hits.push((sr, hit));
        }
    }

    fn draw_search(&self, c: &mut Canvas, r: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        c.fill_rrect(r.x, r.y, r.w, r.h, 7.0, t.field);
        if self.search_focus {
            c.stroke_rrect(
                r.x - 1.5,
                r.y - 1.5,
                r.w + 3.0,
                r.h + 3.0,
                8.5,
                2.5,
                t.accent.alpha(0.55),
            );
        }
        icons::magnifier(c, r.x + 14.0, r.y + r.h * 0.5, t.text2);
        let has_text = !self.search.text.is_empty();
        let field = Rect::new(
            r.x + 26.0,
            r.y,
            r.w - 26.0 - if has_text { 24.0 } else { 6.0 },
            r.h,
        );
        draw_field(c, t, field, &self.search, 13.0, self.search_focus, "Search");
        hits.push((r, Hit::Search));
        if has_text {
            let cr = Rect::new(r.x + r.w - 24.0, r.y + 4.0, 20.0, r.h - 8.0);
            icons::clear_x(
                c,
                cr.x + cr.w * 0.5,
                cr.y + cr.h * 0.5,
                t.text3,
                t.window.alpha(1.0 / t.window.a.max(0.01)),
            );
            hits.push((cr, Hit::SearchClear));
        }
    }

    fn draw_content(&self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        let content = self.content_rect();
        let body = self.body_rect();
        if self.scope_visible() {
            self.draw_scope_bar(c, content, hits);
        }
        if self.view == ViewMode::List {
            self.draw_list_header(c, content, hits);
        }
        c.set_clip(body.x, body.y, body.w, body.h);

        if let Some(err) = &self.load_error {
            self.draw_empty(c, body, err);
        } else if self.visible.is_empty() {
            let msg = if self.searching {
                "Searching…".to_string()
            } else if !self.search.text.is_empty() {
                format!("No items match “{}”", self.search.text)
            } else if self.in_trash() {
                "Trash is empty".to_string()
            } else {
                "This folder is empty".to_string()
            };
            self.draw_empty(c, body, &msg);
        } else {
            match self.view {
                ViewMode::Grid => self.draw_grid(c, hits),
                ViewMode::List => self.draw_list(c, body, hits),
            }
        }

        if let Some(band) = &self.band {
            let (sx, sy) = band.start;
            let (cx, cy) = band.cur;
            let r = Rect::new(
                sx.min(cx),
                sy.min(cy) - self.scroll,
                (sx - cx).abs(),
                (sy - cy).abs(),
            );
            c.fill_rect(r.x, r.y, r.w, r.h, t.accent.alpha(0.14));
            c.stroke_rrect(r.x, r.y, r.w, r.h, 0.0, 1.0, t.accent.alpha(0.6));
        }

        // Overlay scrollbar.
        let total = self.content_height();
        if total > body.h + 0.5 {
            let thumb_h = (body.h * body.h / total).max(28.0);
            let thumb_y = body.y + (body.h - thumb_h) * (self.scroll / self.max_scroll().max(1.0));
            let track = Rect::new(body.x + body.w - 12.0, body.y, 12.0, body.h);
            let active = self.scroll_drag.is_some() || self.hover_hit == Some(Hit::Scrollbar);
            let w = if active { 7.0 } else { 5.0 };
            c.fill_rrect(
                body.x + body.w - w - 3.0,
                thumb_y + 2.0,
                w,
                thumb_h - 4.0,
                w * 0.5,
                t.text.alpha(if active { 0.45 } else { 0.28 }),
            );
            hits.push((track, Hit::Scrollbar));
        }
        c.reset_clip();
    }

    /// Finder-style "Search: “Folder” | Including Subfolders" scope bar.
    fn draw_scope_bar(&self, c: &mut Canvas, content: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        let y = content.y - SCOPE_H;
        let cy = y + SCOPE_H * 0.5;
        c.fill_rect(content.x, y, content.w, SCOPE_H, t.window);
        c.hline(content.x, y + SCOPE_H - 1.0 / c.s, content.w, t.sep);
        let saved = c.clip_state();
        c.set_clip(content.x, y, content.w, SCOPE_H);
        let mut x = content.x + 14.0;
        x += c.text_mid(x, cy, "Search:", 12.0, false, t.text3) + 8.0;
        let here = format!("“{}”", c.ellipsize(&self.title(), 12.0, true, 200.0));
        for (label, subfolders) in [(here.as_str(), false), ("Including Subfolders", true)] {
            let on = self.search_subfolders == subfolders;
            let w = c.text_width(label, 12.0, on) + 18.0;
            let r = Rect::new(x, cy - 11.0, w, 22.0);
            if on {
                c.fill_rrect(r.x, r.y, r.w, r.h, 6.0, t.active);
            } else if self.hover_hit == Some(Hit::Scope(subfolders)) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 6.0, t.hover);
            }
            c.text_mid(x + 9.0, cy, label, 12.0, on, if on { t.text } else { t.text2 });
            hits.push((r, Hit::Scope(subfolders)));
            x += w + 6.0;
        }
        if self.searching {
            let label = "Searching…";
            let w = c.text_width(label, 11.5, false);
            c.text_mid(content.x + content.w - 14.0 - w, cy, label, 11.5, false, t.text3);
        }
        c.restore_clip(saved);
    }

    fn draw_empty(&self, c: &mut Canvas, body: Rect, msg: &str) {
        let t = &self.theme;
        let lines = c.wrap(msg, 14.0, false, (body.w - 60.0).max(80.0));
        let mut y = body.y + body.h * 0.45 - lines.len() as f32 * 10.0;
        for l in lines {
            c.text_center(body.x + body.w * 0.5, y, &l, 14.0, false, t.text3);
            y += 20.0;
        }
    }

    fn icon_for(&self, c: &mut Canvas, e: &Entry, x: f32, y: f32, size: f32) {
        if let Some(thumb) = self.thumbs.get(e) {
            self.draw_thumb(c, thumb, x, y, size, size);
        } else if e.is_dir {
            let emblem = if e.path == fsops::trash_files_dir() {
                Some(SideGlyph::Trash)
            } else {
                self.special_glyph(&e.path)
            };
            icons::folder(c, x, y, size, emblem);
        } else {
            icons::file_icon(c, x, y, size, e.kind);
        }
        if e.is_link {
            let s = (size * 0.3).max(8.0);
            icons::link_arrow(c, x + size * 0.06, y + size - s - size * 0.04, s);
        }
    }

    /// An image thumbnail fitted (aspect preserved) and centred in the `bw`×`bh` box.
    fn draw_thumb(&self, c: &mut Canvas, thumb: &Thumb, x: f32, y: f32, bw: f32, bh: f32) {
        let k = (bw / thumb.w as f32).min(bh / thumb.h as f32);
        let (w, h) = ((thumb.w as f32 * k).max(1.0), (thumb.h as f32 * k).max(1.0));
        let (ix, iy) = (x + (bw - w) * 0.5, y + (bh - h) * 0.5);
        let r = (bw.min(bh) * 0.06).clamp(1.5, 8.0);
        if bw >= 32.0 {
            c.shadow(ix, iy + 1.5, w, h, r, 3.0, Rgba::new(0, 0, 0, 0.28));
        }
        c.image(ix, iy, w, h, r, &thumb.px, thumb.w, thumb.h);
        c.stroke_rrect(ix, iy, w, h, r, 1.0 / c.s, self.theme.sep.alpha(1.4));
    }

    fn selection_bg(&self) -> Rgba {
        if self.focused {
            self.theme.selection
        } else {
            self.theme.active
        }
    }

    fn draw_grid(&self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        for vi in self.visible_range() {
            let e = self.entry(vi);
            let r = self.item_rect(vi);
            let selected = self.is_selected(vi);
            let icon_x = r.x + (r.w - GRID_ICON) * 0.5;
            let icon_y = r.y + 6.0;
            if self.drop_target() == Some(&e.path) {
                c.fill_rrect(
                    icon_x - 6.0,
                    icon_y - 5.0,
                    GRID_ICON + 12.0,
                    GRID_ICON + 10.0,
                    8.0,
                    t.accent.alpha(0.25),
                );
                c.stroke_rrect(
                    icon_x - 6.0,
                    icon_y - 5.0,
                    GRID_ICON + 12.0,
                    GRID_ICON + 10.0,
                    8.0,
                    1.5,
                    t.accent,
                );
            } else if selected {
                c.fill_rrect(
                    icon_x - 6.0,
                    icon_y - 5.0,
                    GRID_ICON + 12.0,
                    GRID_ICON + 10.0,
                    8.0,
                    t.active,
                );
            } else if self.hover_item == Some(vi) {
                c.fill_rrect(
                    icon_x - 6.0,
                    icon_y - 5.0,
                    GRID_ICON + 12.0,
                    GRID_ICON + 10.0,
                    8.0,
                    t.hover,
                );
            }
            self.icon_for(c, e, icon_x, icon_y, GRID_ICON);

            let label_y = icon_y + GRID_ICON + 8.0;
            let renaming = self.rename.as_ref().filter(|(p, _)| *p == e.path);
            if let Some((_, field)) = renaming {
                let fr = Rect::new(r.x - 4.0, label_y - 1.0, r.w + 8.0, 20.0);
                c.fill_rrect(
                    fr.x,
                    fr.y,
                    fr.w,
                    fr.h,
                    4.0,
                    if t.light {
                        Rgba::rgb(255, 255, 255)
                    } else {
                        Rgba::rgb(30, 30, 36)
                    },
                );
                c.stroke_rrect(
                    fr.x - 1.0,
                    fr.y - 1.0,
                    fr.w + 2.0,
                    fr.h + 2.0,
                    5.0,
                    2.0,
                    t.accent,
                );
                draw_field(
                    c,
                    t,
                    Rect::new(fr.x + 4.0, fr.y, fr.w - 8.0, fr.h),
                    field,
                    12.0,
                    true,
                    "",
                );
                hits.push((fr, Hit::RenameField));
                continue;
            }
            let lines = c.wrap_name(&e.name, 12.0, r.w - 6.0);
            let line_h = 15.0;
            if selected {
                let lw = lines
                    .iter()
                    .map(|l| c.text_width(l, 12.0, false))
                    .fold(0.0, f32::max)
                    + 10.0;
                let bg = if self.focused { t.accent } else { t.active };
                c.fill_rrect(
                    r.x + (r.w - lw) * 0.5,
                    label_y - 1.0,
                    lw,
                    lines.len() as f32 * line_h + 3.0,
                    5.0,
                    bg,
                );
            }
            let fg = if selected && self.focused {
                t.on_accent(t.accent)
            } else if e.is_hidden() {
                t.text2
            } else {
                t.text
            };
            for (li, line) in lines.iter().enumerate() {
                c.text_center(
                    r.x + r.w * 0.5,
                    label_y + 7.0 + li as f32 * line_h,
                    line,
                    12.0,
                    false,
                    fg,
                );
            }
        }
    }

    fn list_columns(&self, content: Rect) -> (f32, Vec<(SortKey, &'static str, f32, f32)>) {
        // (name column width, [(key, title, x, width)]) for the secondary columns.
        let mut cols: Vec<(SortKey, &'static str, f32)> = Vec::new();
        if content.w >= 420.0 {
            cols.push((SortKey::Date, "Date Modified", 180.0));
        }
        if content.w >= 340.0 {
            cols.push((SortKey::Size, "Size", 84.0));
        }
        if content.w >= 600.0 {
            cols.push((SortKey::Kind, "Kind", 130.0));
        }
        let fixed: f32 = cols.iter().map(|c| c.2).sum();
        let name_w = content.w - 12.0 - fixed;
        let mut x = content.x + 6.0 + name_w;
        let out = cols
            .into_iter()
            .map(|(k, title, w)| {
                let item = (k, title, x, w);
                x += w;
                item
            })
            .collect();
        (name_w, out)
    }

    fn draw_list_header(&self, c: &mut Canvas, content: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        let (name_w, cols) = self.list_columns(content);
        let y = content.y;
        let cy = y + HEADER_H * 0.5;
        let mut all = vec![(SortKey::Name, "Name", content.x + 6.0, name_w)];
        all.extend(cols);
        for (i, (key, title, x, w)) in all.into_iter().enumerate() {
            let r = Rect::new(x, y, w, HEADER_H);
            let sorted = self.sort_key == key;
            if self.hover_hit == Some(Hit::Header(key)) {
                c.fill_rect(r.x, r.y + 3.0, r.w, r.h - 6.0, t.hover);
            }
            if i > 0 {
                c.vline(x, y + 7.0, HEADER_H - 14.0, t.sep);
            }
            let tx = x + if i == 0 { 32.0 } else { 10.0 };
            let tw = c.text(
                tx,
                cy + 4.0,
                title,
                11.5,
                sorted,
                if sorted { t.text } else { t.text2 },
            );
            if sorted {
                if self.sort_asc {
                    icons::chevron_up(c, tx + tw + 9.0, cy, 7.0, 1.4, t.text2);
                } else {
                    icons::chevron_down(c, tx + tw + 9.0, cy, 7.0, 1.4, t.text2);
                }
            }
            hits.push((r, Hit::Header(key)));
        }
        c.hline(content.x, y + HEADER_H - 1.0 / c.s, content.w, t.sep);
    }

    fn draw_list(&self, c: &mut Canvas, body: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        let content = self.content_rect();
        let (name_w, cols) = self.list_columns(content);
        let range = self.visible_range();
        let first = ((self.scroll - 4.0) / ROW_H).floor().max(0.0) as usize;

        // Zebra stripes across the whole body, aligned with rows.
        let mut row = first;
        loop {
            let ry = body.y + 4.0 + row as f32 * ROW_H - self.scroll;
            if ry > body.y + body.h {
                break;
            }
            if row % 2 == 1 {
                c.fill_rrect(body.x + 6.0, ry, body.w - 12.0, ROW_H, 5.0, t.stripe);
            }
            row += 1;
        }

        for vi in range {
            let e = self.entry(vi);
            let r = self.item_rect(vi);
            let selected = self.is_selected(vi);
            if self.drop_target() == Some(&e.path) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 5.0, t.accent.alpha(0.25));
                c.stroke_rrect(r.x, r.y, r.w, r.h, 5.0, 1.5, t.accent);
            } else if selected {
                c.fill_rrect(r.x, r.y, r.w, r.h, 5.0, self.selection_bg());
            } else if self.hover_item == Some(vi) {
                c.fill_rrect(r.x, r.y, r.w, r.h, 5.0, t.hover);
            }
            let cy = r.y + r.h * 0.5;
            self.icon_for(c, e, r.x + 8.0, cy - 9.0, 18.0);
            let name_x = r.x + 32.0;
            let name_max = name_w - 40.0;
            if let Some((_, field)) = self.rename.as_ref().filter(|(p, _)| *p == e.path) {
                let fr = Rect::new(
                    name_x - 4.0,
                    r.y + 1.0,
                    name_max.min(360.0).max(120.0),
                    r.h - 2.0,
                );
                c.fill_rrect(
                    fr.x,
                    fr.y,
                    fr.w,
                    fr.h,
                    4.0,
                    if t.light {
                        Rgba::rgb(255, 255, 255)
                    } else {
                        Rgba::rgb(30, 30, 36)
                    },
                );
                c.stroke_rrect(
                    fr.x - 1.0,
                    fr.y - 1.0,
                    fr.w + 2.0,
                    fr.h + 2.0,
                    5.0,
                    2.0,
                    t.accent,
                );
                draw_field(
                    c,
                    t,
                    Rect::new(fr.x + 4.0, fr.y, fr.w - 8.0, fr.h),
                    field,
                    13.0,
                    true,
                    "",
                );
                hits.push((fr, Hit::RenameField));
            } else {
                let name = c.ellipsize_middle(&e.name, 13.0, false, name_max);
                c.text_mid(
                    name_x,
                    cy,
                    &name,
                    13.0,
                    false,
                    if e.is_hidden() { t.text2 } else { t.text },
                );
            }
            for &(key, _, x, w) in &cols {
                let s = match key {
                    SortKey::Date => fsops::format_date(e.mtime),
                    SortKey::Size => {
                        if e.is_dir {
                            "--".to_string()
                        } else {
                            fsops::format_size(e.size)
                        }
                    }
                    SortKey::Kind => e.kind_label.clone(),
                    SortKey::Name => String::new(),
                };
                let s = c.ellipsize(&s, 12.0, false, w - 18.0);
                c.text_mid(x + 10.0, cy, &s, 12.0, false, t.text2);
            }
        }
    }

    fn draw_status(&self, c: &mut Canvas) {
        let t = &self.theme;
        let y = self.h - STATUS_H;
        let sw = self.w - SIDEBAR_W - self.info_w();
        c.fill_rect(SIDEBAR_W, y, sw, STATUS_H, t.window);
        c.hline(SIDEBAR_W, y, sw, t.sep);
        let n = self.visible.len();
        let mut s = if n == 1 {
            "1 item".to_string()
        } else {
            format!("{n} items")
        };
        let sel = self.selected.len();
        if sel > 0 {
            s = format!("{sel} of {n} selected");
        }
        if let Some((avail, _)) = self.free {
            s.push_str(&format!(", {} available", fsops::format_size(avail)));
        }
        if self.show_hidden {
            s.push_str(" · hidden files shown");
        }
        // Recursive search: show where the focused result lives.
        if self.found.is_some() {
            if let Some(parent) = self.focused_path().as_deref().and_then(Path::parent) {
                let rel = parent.strip_prefix(&self.cwd).unwrap_or(parent);
                s = format!(
                    "{s}  —  {} › {}",
                    self.title(),
                    if rel.as_os_str().is_empty() {
                        ".".to_string()
                    } else {
                        rel.to_string_lossy().into_owned()
                    }
                );
            }
        }
        let s = c.ellipsize_middle(&s, 11.5, false, (sw - 220.0).max(80.0));
        let cx = SIDEBAR_W + sw * 0.5;
        c.text_center(cx, y + STATUS_H * 0.5, &s, 11.5, false, t.text2);
        if self.jobs_running > 0 {
            let label = match &self.progress {
                Some((l, done, total)) if *total > 1 => format!("{l} {} of {total}…", done + 1),
                Some((l, _, _)) => format!("{l}…"),
                None => "Working…".to_string(),
            };
            c.text_mid(
                SIDEBAR_W + 14.0,
                y + STATUS_H * 0.5,
                &label,
                11.5,
                true,
                t.accent,
            );
        }
    }

    /// Finder-style preview / Get Info panel sliding in from the right.
    fn draw_info(&self, c: &mut Canvas) {
        let iw = self.info_w();
        if iw < 1.0 {
            return;
        }
        let t = &self.theme;
        let (x, y0, h) = (self.w - iw, TOOLBAR_H, self.h - TOOLBAR_H);
        c.fill_rect(x, y0, iw, h, t.window);
        c.vline(x, y0, h, t.sep);
        let saved = c.clip_state();
        c.set_clip(x + 1.0, y0, iw - 1.0, h);
        // Laid out at full width so the panel is revealed rather than squeezed.
        let full = INFO_W.min((self.w - SIDEBAR_W - 280.0).max(0.0));
        let px = x + 18.0;
        let inner = full - 36.0;
        let mut y = y0 + 18.0;

        let sel = self.selected_paths();
        if sel.len() > 1 {
            // Multiple items: stacked icons + totals.
            let items = self.items();
            let chosen: Vec<&Entry> = items.iter().filter(|e| self.selected.contains(&e.path)).collect();
            let preview_h = 132.0;
            for (k, e) in chosen.iter().take(3).enumerate().rev() {
                let off = k as f32 * 10.0;
                self.icon_for(c, e, px + inner * 0.5 - 40.0 + off, y + 18.0 - off * 0.6, 80.0);
            }
            y += preview_h + 10.0;
            let title = format!("{} items", sel.len());
            c.text_center(px + inner * 0.5, y, &title, 14.0, true, t.text);
            y += 20.0;
            let bytes: u64 = chosen.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
            let folders = chosen.iter().filter(|e| e.is_dir).count();
            let sub = if folders > 0 {
                format!("{} · {} folder{}", fsops::format_size(bytes), folders, if folders == 1 { "" } else { "s" })
            } else {
                fsops::format_size(bytes)
            };
            c.text_center(px + inner * 0.5, y, &sub, 12.0, false, t.text2);
            c.restore_clip(saved);
            return;
        }
        let Some(info) = self.info.as_ref() else {
            c.restore_clip(saved);
            return;
        };

        // Preview: thumbnail for images, a large icon otherwise.
        let preview = Rect::new(px, y, inner, 150.0);
        let thumb = info.entry.as_ref().and_then(|e| self.thumbs.get(e));
        if let Some(thumb) = thumb {
            self.draw_thumb(c, thumb, preview.x, preview.y, preview.w, preview.h);
        } else if let Some(e) = info.entry.as_ref() {
            let s = 104.0;
            self.icon_for(c, e, px + (inner - s) * 0.5, y + (preview.h - s) * 0.5, s);
        }
        y += preview.h + 16.0;

        let name = info
            .entry
            .as_ref()
            .map(|e| e.name.clone())
            .unwrap_or_else(|| self.display_name(&info.path));
        for line in c.wrap(&name, 14.0, true, inner).into_iter().take(3) {
            c.text_center(px + inner * 0.5, y, &line, 14.0, true, t.text);
            y += 19.0;
        }
        let kind = info.rows.first().map(|r| r.1.clone()).unwrap_or_default();
        let size = self.info_size_text(info);
        let short_size = size.split(" (").next().unwrap_or("").to_string();
        let sub = c.ellipsize(&format!("{kind} — {short_size}"), 12.0, false, inner);
        c.text_center(px + inner * 0.5, y, &sub, 12.0, false, t.text2);
        y += 22.0;

        c.hline(px, y, inner, t.sep);
        y += 14.0;
        c.text(px, y + 10.0, "Information", 12.0, true, t.text);
        y += 26.0;

        let mut rows: Vec<(&str, String)> = info.rows.clone();
        for row in rows.iter_mut() {
            if row.0 == "Size" {
                row.1 = size.clone();
            }
        }
        if let Some(th) = thumb {
            rows.insert(2, ("Dimensions", format!("{} × {}", th.src_w, th.src_h)));
        }
        let label_w = 84.0;
        for (label, value) in rows {
            if y > self.h - 20.0 {
                break;
            }
            c.text(px, y + 10.0, label, 11.5, false, t.text3);
            let max_w = inner - label_w;
            let lines = if label == "Where" || label == "Original" || label == "MIME type" {
                vec![c.ellipsize_middle(&value, 11.5, false, max_w)]
            } else {
                c.wrap(&value, 11.5, false, max_w).into_iter().take(2).collect()
            };
            for line in &lines {
                let w = c.text_width(line, 11.5, false);
                c.text(px + inner - w, y + 10.0, line, 11.5, false, t.text);
                y += 16.0;
            }
            y += 5.0;
        }
        c.restore_clip(saved);
    }

    /// The chip that follows the pointer while dragging items.
    fn draw_drag(&self, c: &mut Canvas) {
        let Some(drag) = self.drag.as_ref().filter(|d| d.active) else {
            return;
        };
        let t = &self.theme;
        let (x, y) = self.pointer;
        let n = drag.paths.len();
        let first = drag.paths.first();
        let entry = self.items().iter().find(|e| Some(&e.path) == first);
        let label = if n == 1 {
            entry
                .map(|e| e.name.clone())
                .or_else(|| first.map(|p| self.display_name(p)))
                .unwrap_or_default()
        } else {
            format!("{n} items")
        };
        let label = c.ellipsize(&label, 12.0, false, 180.0);
        let w = 46.0 + c.text_width(&label, 12.0, false) + 14.0;
        let (rx, ry, rh) = (x + 12.0, y + 10.0, 36.0);
        c.shadow(rx, ry + 4.0, w, rh, 9.0, 14.0, Rgba::new(0, 0, 0, 0.32));
        c.fill_rrect(rx, ry, w, rh, 9.0, t.menu);
        c.stroke_rrect(rx, ry, w, rh, 9.0, 1.0, t.sep.alpha(1.6));
        match entry {
            Some(e) => self.icon_for(c, e, rx + 9.0, ry + 6.0, 24.0),
            None => icons::file_icon(c, rx + 9.0, ry + 6.0, 24.0, fsops::FileKind::Other),
        }
        c.text_mid(rx + 42.0, ry + rh * 0.5, &label, 12.0, false, t.text);
        if n > 1 {
            let count = n.to_string();
            let bw = (c.text_width(&count, 10.5, true) + 9.0).max(17.0);
            c.fill_rrect(rx + 26.0, ry - 4.0, bw, 17.0, 8.5, t.destructive);
            c.text_center(rx + 26.0 + bw * 0.5, ry + 4.5, &count, 10.5, true, Rgba::rgb(255, 255, 255));
        }
        if self.mods.ctrl {
            // Copy badge.
            let (bx, by) = (rx - 4.0, ry - 4.0);
            c.fill_circle(bx + 7.5, by + 7.5, 7.5, Rgba::rgb(52, 199, 89));
            c.line(bx + 4.0, by + 7.5, bx + 11.0, by + 7.5, 1.8, Rgba::rgb(255, 255, 255));
            c.line(bx + 7.5, by + 4.0, bx + 7.5, by + 11.0, 1.8, Rgba::rgb(255, 255, 255));
        }
    }

    fn menu_geometry(&self, c: &Canvas, menu: &Menu) -> (Rect, Vec<Rect>) {
        self.menu_box(c, menu.x, menu.y, &menu.items, false)
    }

    /// Lays out a menu card for `items` at (`x`, `y`); `exact_y` keeps submenus aligned to
    /// their parent row instead of flipping above the pointer.
    fn menu_box(&self, c: &Canvas, x: f32, y: f32, items: &[MenuItem], exact_y: bool) -> (Rect, Vec<Rect>) {
        let label_w = items
            .iter()
            .map(|i| c.text_width(&i.label, 13.0, false))
            .fold(0.0, f32::max);
        let short_w = items
            .iter()
            .map(|i| c.text_width(i.shortcut, 12.0, false))
            .fold(0.0, f32::max);
        let has_sub = items.iter().any(|i| !i.submenu.is_empty());
        let w = (label_w + short_w + 72.0 + if has_sub { 14.0 } else { 0.0 }).max(200.0);
        let h: f32 = items
            .iter()
            .map(|i| if i.is_sep() { MENU_SEP_H } else { MENU_ITEM_H })
            .sum::<f32>()
            + 10.0;
        let x = x.min(self.w - w - 4.0).max(4.0);
        let y = if exact_y {
            y.min(self.h - h - 4.0).max(4.0)
        } else if y + h > self.h - 4.0 {
            (y - h).max(4.0)
        } else {
            y
        };
        let mut rows = Vec::new();
        let mut cy = y + 5.0;
        for item in items {
            let ih = if item.is_sep() { MENU_SEP_H } else { MENU_ITEM_H };
            rows.push(Rect::new(x + 5.0, cy, w - 10.0, ih));
            cy += ih;
        }
        (Rect::new(x, y, w, h), rows)
    }

    fn draw_menu(&self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>) {
        let Some(menu) = &self.menu else { return };
        let (r, rows) = self.menu_geometry(c, menu);
        let open_sub = menu.sub.map(|s| s.0);
        self.draw_menu_card(c, r, &rows, &menu.items, menu.hover, open_sub);
        for (i, (item, row)) in menu.items.iter().zip(rows.iter()).enumerate() {
            if !item.is_sep() {
                hits.push((*row, Hit::MenuItem(i)));
            }
        }
        // Submenu card to the right of its parent row (flipped left near the window edge).
        if let Some((p, sub_hover)) = menu.sub {
            if let (Some(parent), Some(prow)) = (menu.items.get(p), rows.get(p)) {
                let probe = self.menu_box(c, 0.0, 0.0, &parent.submenu, true).0;
                let mut sx = r.x + r.w - 4.0;
                if sx + probe.w > self.w - 4.0 {
                    sx = (r.x - probe.w + 4.0).max(4.0);
                }
                let (sr, srows) = self.menu_box(c, sx, prow.y - 5.0, &parent.submenu, true);
                // The submenu card absorbs clicks between its rows.
                hits.push((sr, Hit::Blocker));
                self.draw_menu_card(c, sr, &srows, &parent.submenu, sub_hover, None);
                for (j, (item, row)) in parent.submenu.iter().zip(srows.iter()).enumerate() {
                    if !item.is_sep() {
                        hits.push((*row, Hit::SubMenuItem(j)));
                    }
                }
            }
        }
    }

    fn draw_menu_card(&self, c: &mut Canvas, r: Rect, rows: &[Rect], items: &[MenuItem], hover: Option<usize>, open_sub: Option<usize>) {
        let t = &self.theme;
        c.shadow(r.x, r.y + 6.0, r.w, r.h, 9.0, 18.0, Rgba::new(0, 0, 0, 0.35));
        c.fill_rrect(r.x, r.y, r.w, r.h, 9.0, t.menu);
        c.stroke_rrect(r.x, r.y, r.w, r.h, 9.0, 1.0, t.sep.alpha(1.6));
        for (i, (item, row)) in items.iter().zip(rows.iter()).enumerate() {
            if item.is_sep() {
                c.hline(row.x + 6.0, row.y + row.h * 0.5, row.w - 12.0, t.sep);
                continue;
            }
            let hovered = (hover == Some(i) || open_sub == Some(i)) && item.enabled;
            let fg = if hovered {
                t.on_accent(t.accent)
            } else if item.enabled {
                t.text
            } else {
                t.text3
            };
            if hovered {
                c.fill_rrect(row.x, row.y, row.w, row.h, 5.0, t.accent);
            }
            let cy = row.y + row.h * 0.5;
            let gx = row.x + 14.0;
            if item.checked {
                c.polyline(&[(gx - 5.0, cy), (gx - 2.0, cy + 3.5), (gx + 4.0, cy - 4.0)], 1.7, fg);
            } else {
                icons::menu_glyph(c, gx, cy, item.glyph, fg);
            }
            c.text_mid(row.x + 30.0, cy, &item.label, 13.0, false, fg);
            let mut right = row.x + row.w - 10.0;
            if !item.submenu.is_empty() {
                icons::chevron_right(c, right - 2.0, cy, 3.5, 1.5, fg);
                right -= 14.0;
            }
            if !item.shortcut.is_empty() {
                let sw = c.text_width(item.shortcut, 12.0, false);
                c.text_mid(right - sw, cy, item.shortcut, 12.0, false, if hovered { fg } else { t.text3 });
            }
        }
    }

    fn draw_dialog(&self, c: &mut Canvas, hits: &mut Vec<(Rect, Hit)>) {
        let t = &self.theme;
        let Some(d) = &self.dialog else { return };
        c.fill_rect(0.0, 0.0, self.w, self.h, Rgba::new(0, 0, 0, 0.25));
        hits.push((Rect::new(0.0, 0.0, self.w, self.h), Hit::Blocker));

        let w = 400.0_f32.min(self.w - 40.0);
        let inner = w - 48.0;
        let title_lines = c.wrap(&d.title, 14.0, true, inner);
        let msg_lines: Vec<String> = d
            .message
            .lines()
            .flat_map(|l| c.wrap(l, 12.5, false, inner))
            .collect();
        let mut h = 24.0 + title_lines.len() as f32 * 19.0;
        if !msg_lines.is_empty() {
            h += 8.0 + msg_lines.len() as f32 * 17.0;
        }
        if d.field.is_some() {
            h += 14.0 + 30.0;
        }
        h += 20.0 + 28.0 + 20.0;
        let x = ((self.w - w) * 0.5).round();
        let y = ((self.h - h) * 0.42).round().max(10.0);
        c.shadow(x, y + 10.0, w, h, 12.0, 30.0, Rgba::new(0, 0, 0, 0.45));
        c.fill_rrect(x, y, w, h, 12.0, t.menu);
        c.stroke_rrect(x, y, w, h, 12.0, 1.0, t.sep.alpha(1.6));

        let mut cy = y + 24.0;
        for l in &title_lines {
            c.text(x + 24.0, cy + 13.0, l, 14.0, true, t.text);
            cy += 19.0;
        }
        if !msg_lines.is_empty() {
            cy += 8.0;
            for l in &msg_lines {
                c.text(x + 24.0, cy + 12.0, l, 12.5, false, t.text2);
                cy += 17.0;
            }
        }
        if let Some(field) = &d.field {
            cy += 14.0;
            let fr = Rect::new(x + 24.0, cy, inner, 30.0);
            c.fill_rrect(fr.x, fr.y, fr.w, fr.h, 7.0, t.field);
            c.stroke_rrect(
                fr.x - 1.5,
                fr.y - 1.5,
                fr.w + 3.0,
                fr.h + 3.0,
                8.5,
                2.5,
                t.accent.alpha(0.55),
            );
            draw_field(
                c,
                t,
                Rect::new(fr.x + 10.0, fr.y, fr.w - 20.0, fr.h),
                field,
                13.0,
                true,
                "",
            );
            hits.push((fr, Hit::DialogField));
            cy += 30.0;
        }
        cy += 20.0;
        let mut bx = x + w - 24.0;
        for (i, (label, is_default, destructive)) in d.buttons.iter().enumerate().rev() {
            let bw = (c.text_width(label, 13.0, *is_default) + 32.0).max(86.0);
            bx -= bw;
            let br = Rect::new(bx, cy, bw, 28.0);
            let hovered = self.hover_hit == Some(Hit::DialogButton(i));
            let bg = if *destructive {
                t.destructive
            } else if *is_default {
                t.accent
            } else {
                t.control
            };
            c.fill_rrect(br.x, br.y, br.w, br.h, 7.0, bg);
            if hovered {
                c.fill_rrect(br.x, br.y, br.w, br.h, 7.0, Rgba::new(255, 255, 255, 0.12));
            }
            let fg = if *destructive {
                Rgba::rgb(255, 255, 255)
            } else if *is_default {
                t.on_accent(t.accent)
            } else {
                t.text
            };
            c.text_center(
                br.x + br.w * 0.5,
                br.y + br.h * 0.5,
                label,
                13.0,
                *is_default,
                fg,
            );
            hits.push((br, Hit::DialogButton(i)));
            bx -= 10.0;
        }
    }
}

/// Single-line text field contents (selection, caret, placeholder), scrolled so the caret
/// stays visible.
fn draw_field(
    c: &mut Canvas,
    t: &Theme,
    r: Rect,
    f: &TextField,
    size: f32,
    active: bool,
    placeholder: &str,
) {
    let cy = r.y + r.h * 0.5;
    if f.text.is_empty() && !placeholder.is_empty() && !active {
        c.text_mid(r.x, cy, placeholder, size, false, t.text3);
        return;
    }
    let prefix_w = |n: usize| -> f32 {
        let s: String = f.text.chars().take(n).collect();
        c.text_width(&s, size, false)
    };
    let caret_x = prefix_w(f.cursor);
    let (a, b) = f.selection();
    let (sa, sb) = (prefix_w(a), prefix_w(b));
    let offset = (caret_x - r.w + 2.0).max(0.0);
    let saved_clip = c.clip_state();
    c.set_clip(r.x - 1.0, r.y, r.w + 2.0, r.h);
    if active && a != b {
        c.fill_rect(
            r.x + sa - offset,
            cy - size * 0.72,
            sb - sa,
            size * 1.44,
            t.accent.alpha(0.40),
        );
    }
    if f.text.is_empty() && !placeholder.is_empty() {
        c.text_mid(r.x, cy, placeholder, size, false, t.text3);
    }
    c.text_mid(r.x - offset, cy, &f.text, size, false, t.text);
    if active {
        c.fill_rect(
            r.x + caret_x - offset,
            cy - size * 0.66,
            1.5,
            size * 1.32,
            t.accent,
        );
    }
    c.restore_clip(saved_clip);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Fonts;
    use smithay_client_toolkit::reexports::calloop::{channel, EventLoop};

    struct Harness {
        app: App,
        fonts: Fonts,
        px: Vec<u32>,
        ev: EventLoop<'static, App>,
    }

    impl Harness {
        fn draw(&mut self) {
            let (w, h) = (self.app.w as i32, self.app.h as i32);
            self.px.resize((w * h) as usize, 0);
            let mut c = Canvas::new(&mut self.px, w, h, 1.0, &mut self.fonts);
            self.app.draw(&mut c);
        }

        fn key(&mut self, ks: u32, text: &str, m: Mods) {
            self.app.key(ks, text, m);
            self.draw();
        }

        fn typ(&mut self, s: &str) {
            for ch in s.chars() {
                self.key(ch as u32, &ch.to_string(), Mods::default());
            }
        }

        fn click(&mut self, x: f32, y: f32, button: u32, m: Mods) {
            self.app.pointer_motion(x, y);
            self.app.button(x, y, button, true, m);
            self.app.button(x, y, button, false, m);
            self.draw();
        }

        fn pump_until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(&self.app) && Instant::now() < deadline {
                self.ev
                    .dispatch(Some(Duration::from_millis(20)), &mut self.app)
                    .unwrap();
                self.draw();
            }
            assert!(done(&self.app), "timed out waiting for {what}");
        }

        fn hit_center(&self, want: &Hit) -> (f32, f32) {
            let r = self
                .app
                .hits
                .iter()
                .find(|(_, h)| h == want)
                .map(|(r, _)| *r)
                .unwrap_or_else(|| panic!("no hit region for {want:?}"));
            (r.x + r.w * 0.5, r.y + r.h * 0.5)
        }

        /// Press on `from`, move past the drag threshold to `to`, release.
        fn drag(&mut self, from: (f32, f32), to: (f32, f32), m: Mods) {
            self.app.set_mods(m);
            self.app.pointer_motion(from.0, from.1);
            self.app.button(from.0, from.1, BTN_LEFT, true, m);
            self.app.pointer_motion(from.0 + 12.0, from.1 + 12.0);
            self.draw();
            self.app.pointer_motion(to.0, to.1);
            self.draw();
            self.snapshot("drag.png");
            self.app.button(to.0, to.1, BTN_LEFT, false, m);
            self.app.set_mods(Mods::default());
            self.draw();
        }

        fn wait_jobs(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.app.jobs_running > 0 && Instant::now() < deadline {
                self.ev
                    .dispatch(Some(Duration::from_millis(20)), &mut self.app)
                    .unwrap();
            }
            assert_eq!(self.app.jobs_running, 0, "job did not finish");
            self.draw();
        }

        fn center_of(&self, name: &str) -> (f32, f32) {
            let vi = (0..self.app.visible.len())
                .find(|&vi| self.app.entry(vi).name == name)
                .expect(name);
            let r = self.app.item_rect(vi);
            (r.x + r.w * 0.5, r.y + 20.0)
        }

        fn snapshot(&self, name: &str) {
            let Some(dir) = std::env::var_os("OKAY_FILES_TEST_SNAPSHOTS") else {
                return;
            };
            let mut rgba = Vec::new();
            for &p in &self.px {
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
            let f = fs::File::create(Path::new(&dir).join(name)).unwrap();
            let mut enc = png::Encoder::new(
                std::io::BufWriter::new(f),
                self.app.w as u32,
                self.app.h as u32,
            );
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&rgba).unwrap();
        }
    }

    /// Keeps tests away from the user's config, data, runtime and cache folders.
    fn isolate_env(root: &Path) {
        std::env::set_var("XDG_DATA_HOME", root.join("data"));
        std::env::set_var("XDG_RUNTIME_DIR", root);
        std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
        std::env::set_var("XDG_CACHE_HOME", root.join("cache"));
    }

    fn harness(dir: &Path) -> Harness {
        let ev: EventLoop<App> = EventLoop::try_new().unwrap();
        let (tx, rx) = channel::channel::<OpMsg>();
        ev.handle()
            .insert_source(rx, |e, _, app: &mut App| {
                if let channel::Event::Msg(m) = e {
                    app.on_op(m);
                }
            })
            .unwrap();
        let mut app = App::new(dir.to_path_buf(), tx);
        app.w = 980.0;
        app.h = 600.0;
        let mut h = Harness {
            app,
            fonts: Fonts::load().unwrap(),
            px: Vec::new(),
            ev,
        };
        h.draw();
        h
    }

    #[test]
    fn drag_drop_search_info_and_pins() {
        let _env = fsops::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("okay-files-dnd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("home");
        fs::create_dir_all(dir.join("Inbox")).unwrap();
        fs::create_dir_all(dir.join("Archive/deep")).unwrap();
        fs::write(dir.join("a.txt"), b"alpha").unwrap();
        fs::write(dir.join("b.txt"), b"beta").unwrap();
        fs::write(dir.join("Archive/deep/a-note.txt"), b"note").unwrap();
        // A real 64x32 PNG for the thumbnailer.
        {
            let f = fs::File::create(dir.join("pic.png")).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), 64, 32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let px: Vec<u8> = (0..64 * 32)
                .flat_map(|i| [(i % 64 * 4) as u8, 120, 200, 255])
                .collect();
            enc.write_header().unwrap().write_image_data(&px).unwrap();
        }
        isolate_env(&root);
        let dir = fs::canonicalize(&dir).unwrap();
        let mut h = harness(&dir);
        h.app.view = ViewMode::Grid;

        // Thumbnails are generated in the background and cached FreeDesktop-style.
        h.pump_until("thumbnail", |app| {
            app.items()
                .iter()
                .find(|e| e.name == "pic.png")
                .is_some_and(|e| app.thumbs.get(e).is_some())
        });
        let uri = format!("file://{}", fsops::percent_encode_path(&dir.join("pic.png")));
        let cached = root
            .join("cache/thumbnails/large")
            .join(format!("{}.png", crate::thumbs::md5_hex(uri.as_bytes())));
        assert!(cached.exists(), "thumbnail not written to the shared cache");
        h.snapshot("thumbs.png");

        // Drag a.txt onto the Inbox folder: move.
        let (from, to) = (h.center_of("a.txt"), h.center_of("Inbox"));
        h.drag(from, to, Mods::default());
        h.wait_jobs();
        assert!(dir.join("Inbox/a.txt").exists() && !dir.join("a.txt").exists());

        // Ctrl-drag b.txt onto Archive: copy.
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let (from, to) = (h.center_of("b.txt"), h.center_of("Archive"));
        h.drag(from, to, ctrl);
        h.wait_jobs();
        assert!(dir.join("Archive/b.txt").exists() && dir.join("b.txt").exists());

        // Drop onto a breadcrumb: from Inbox back to the home folder.
        h.app.navigate(dir.join("Inbox"));
        h.draw();
        let crumb = h.hit_center(&Hit::Crumb(dir.clone()));
        let from = h.center_of("a.txt");
        h.drag(from, crumb, Mods::default());
        h.wait_jobs();
        assert!(dir.join("a.txt").exists() && !dir.join("Inbox/a.txt").exists());

        // Drop onto the Trash in the sidebar.
        h.app.navigate(dir.clone());
        h.draw();
        let trash_idx = h
            .app
            .places
            .iter()
            .position(|p| p.path == fsops::trash_files_dir())
            .unwrap();
        let trash = h.hit_center(&Hit::Place(trash_idx));
        let from = h.center_of("b.txt");
        h.drag(from, trash, Mods::default());
        h.wait_jobs();
        assert!(!dir.join("b.txt").exists());
        assert!(fsops::trash_files_dir().join("b.txt").exists());

        // Pinned folders show up in Favorites and persist in the prefs.
        h.app.perform(Action::Pin(dir.join("Archive")));
        assert!(h.app.places.iter().any(|p| p.pinned && p.label == "Archive"));
        let prefs = fs::read_to_string(App::prefs_path()).unwrap();
        assert!(prefs.contains(&format!("pinned = \"{}\"", dir.join("Archive").display())));
        h.app.perform(Action::Unpin(dir.join("Archive")));
        assert!(!h.app.places.iter().any(|p| p.pinned));

        // Search: this folder only, then including subfolders.
        h.key(k::KEY_f, "f", ctrl);
        h.typ("note");
        assert!(h.app.visible.is_empty());
        let scope = h.hit_center(&Hit::Scope(true));
        h.click(scope.0, scope.1, BTN_LEFT, Mods::default());
        h.pump_until("recursive search", |app| !app.searching);
        assert_eq!(h.app.visible.len(), 1);
        assert_eq!(h.app.entry(0).name, "a-note.txt");
        h.snapshot("search.png");
        h.key(k::KEY_Escape, "", Mods::default());
        h.key(k::KEY_Escape, "", Mods::default());
        assert!(h.app.found.is_none());

        // Info panel: slides in, shows exact size and image dimensions.
        h.key(k::KEY_i, "i", ctrl);
        std::thread::sleep(INFO_ANIM + Duration::from_millis(30));
        h.draw();
        assert!(h.app.info_t >= 1.0 && h.app.info_w() > 0.0);
        let (x, y) = h.center_of("pic.png");
        h.click(x, y, BTN_LEFT, Mods::default());
        let info = h.app.info.as_ref().expect("info for pic.png");
        assert_eq!(info.path, dir.join("pic.png"));
        assert!(info.rows.iter().any(|(k, v)| *k == "MIME type" && v == "image/png"));
        h.snapshot("info.png");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn finder_workflow() {
        let _env = fsops::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("okay-files-ui-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("home");
        fs::create_dir_all(dir.join("Alpha")).unwrap();
        fs::write(dir.join("report.pdf"), b"%PDF").unwrap();
        fs::write(dir.join("photo.png"), b"png").unwrap();
        fs::write(dir.join(".secret"), b"x").unwrap();
        isolate_env(&root);

        let ev: EventLoop<App> = EventLoop::try_new().unwrap();
        let (tx, rx) = channel::channel::<OpMsg>();
        ev.handle()
            .insert_source(rx, |e, _, app: &mut App| {
                if let channel::Event::Msg(m) = e {
                    app.on_op(m);
                }
            })
            .unwrap();
        let mut app = App::new(dir.clone(), tx);
        app.view = ViewMode::Grid;
        app.show_hidden = false;
        app.rebuild_view();
        app.w = 900.0;
        app.h = 560.0;
        let mut h = Harness {
            app,
            fonts: Fonts::load().unwrap(),
            px: Vec::new(),
            ev,
        };
        h.draw();
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let ctrl_shift = Mods {
            ctrl: true,
            shift: true,
            ..Mods::default()
        };
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };

        // Hidden files toggle with Ctrl+H.
        assert_eq!(h.app.visible.len(), 3);
        h.key(k::KEY_h, "h", ctrl);
        assert_eq!(h.app.visible.len(), 4);
        h.key(k::KEY_h, "h", ctrl);

        // New folder + inline rename.
        h.key(k::KEY_N, "N", ctrl_shift);
        assert!(dir.join("untitled folder").is_dir());
        assert!(h.app.rename.is_some());
        h.typ("Beta");
        h.key(k::KEY_Return, "\r", Mods::default());
        assert!(dir.join("Beta").is_dir() && !dir.join("untitled folder").exists());

        // Select report.pdf by click, copy, open Beta by double-click, paste.
        let (x, y) = h.center_of("report.pdf");
        h.click(x, y, BTN_LEFT, Mods::default());
        assert_eq!(h.app.selected_paths(), vec![dir.join("report.pdf")]);
        h.key(k::KEY_c, "c", ctrl);
        let (x, y) = h.center_of("Beta");
        h.click(x, y, BTN_LEFT, Mods::default());
        h.click(x, y, BTN_LEFT, Mods::default());
        assert_eq!(h.app.cwd, fs::canonicalize(dir.join("Beta")).unwrap());
        h.key(k::KEY_v, "v", ctrl);
        h.wait_jobs();
        assert!(dir.join("Beta/report.pdf").exists());
        assert!(dir.join("report.pdf").exists());

        // Back, then cut photo.png into Alpha via the context menu-free path.
        h.key(k::KEY_BackSpace, "", Mods::default());
        assert_eq!(h.app.cwd, dir);
        let (x, y) = h.center_of("photo.png");
        h.click(x, y, BTN_LEFT, Mods::default());
        h.key(k::KEY_x, "x", ctrl);
        h.app.navigate(dir.join("Alpha"));
        h.key(k::KEY_v, "v", ctrl);
        h.wait_jobs();
        assert!(dir.join("Alpha/photo.png").exists() && !dir.join("photo.png").exists());

        // Move to Trash with Delete, then Put Back from the Trash.
        h.key(k::KEY_a, "a", ctrl);
        h.key(k::KEY_Delete, "", Mods::default());
        h.wait_jobs();
        assert!(!dir.join("Alpha/photo.png").exists());
        assert!(fsops::trash_files_dir().join("photo.png").exists());
        h.app.navigate(fsops::trash_files_dir());
        h.key(k::KEY_a, "a", ctrl);
        h.app.perform(Action::Restore);
        h.wait_jobs();
        assert!(dir.join("Alpha/photo.png").exists());

        // Search filter.
        h.app.navigate(dir.clone());
        h.key(k::KEY_f, "f", ctrl);
        h.typ("rep");
        assert_eq!(h.app.visible.len(), 1);
        h.key(k::KEY_Escape, "", Mods::default());
        assert_eq!(h.app.visible.len(), 3);

        // Context menu on an item, rendered.
        h.app.set_view(ViewMode::List);
        h.draw();
        let (x, y) = h.center_of("report.pdf");
        h.click(x, y, BTN_RIGHT, Mods::default());
        assert!(h.app.menu.is_some());
        h.app.pointer_motion(x + 30.0, y + 60.0);
        h.draw();
        h.snapshot("menu.png");
        h.key(k::KEY_Escape, "", Mods::default());
        assert!(h.app.menu.is_none());

        // Shift+Delete asks for confirmation, Enter deletes permanently.
        h.click(x, y, BTN_LEFT, Mods::default());
        h.key(k::KEY_Delete, "", shift);
        assert!(h.app.dialog.is_some());
        h.snapshot("dialog.png");
        h.key(k::KEY_Return, "\r", Mods::default());
        h.wait_jobs();
        assert!(!dir.join("report.pdf").exists());

        // F2 rename with a clashing name shows an error instead of overwriting.
        let (x, y) = h.center_of("Alpha");
        h.click(x, y, BTN_LEFT, Mods::default());
        h.key(k::KEY_F2, "", Mods::default());
        h.key(k::KEY_a, "a", ctrl);
        h.typ("Beta");
        h.key(k::KEY_Return, "\r", Mods::default());
        assert!(h.app.dialog.is_some() && dir.join("Alpha").is_dir());
        h.key(k::KEY_Return, "\r", Mods::default());

        fs::remove_dir_all(&root).unwrap();
    }
}
