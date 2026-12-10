//! okay-term — the OKay DE terminal emulator.
//!
//! winit window + wgpu rendering (instanced rounded rects + glyphon text), terminal
//! state from `alacritty_terminal`, a PTY from `portable-pty`, and the effects layer:
//! gliding spring cursor, typing pop/fade, backspace particles, semantic colours,
//! translucent/blurred or image backgrounds. Configured through
//! `~/.config/okay-term/config.toml` and the in-app settings panel (Ctrl+Shift+,).

mod config;
mod effects;
mod gpu;
mod input;
mod pty;
mod semantic;
mod settings;

use alacritty_terminal::{
    event::{Event as TermEvent, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{cell::Flags, color::Colors, Config as TermConfig, Term, TermMode},
    vte::ansi::{self, Color as AnsiColor, CursorShape as AnsiCursor, CursorStyle, NamedColor, Rgb},
};
use config::{BackgroundMode, Config, CursorShape, ParticleMode, Rgba, TypingStyle};
use effects::{CursorAnim, GlyphMask, Particles};
use glyphon::{
    Attrs, Buffer, Cache, Color as GColor, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping, Style, SwashCache,
    SwashContent, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight,
};
use gpu::{Gpu, Quad};
use pty::{Pty, UserEvent};
use std::{
    collections::{hash_map::DefaultHasher, HashMap, VecDeque},
    hash::{Hash, Hasher},
    io::Write as _,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant, SystemTime},
};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition},
    event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, UserAttentionType, Window, WindowId},
};

// ───────────────────────────── command line ─────────────────────────────

#[derive(Default, Clone)]
struct Args {
    working_dir: Option<PathBuf>,
    command: Option<Vec<String>>,
    title: Option<String>,
    settings: bool,
    hold: bool,
}

fn usage() -> ! {
    println!(
        "okay-term {}\n\nUSAGE: okay-term [OPTIONS] [-e COMMAND [ARGS...]]\n\n\
         OPTIONS:\n  -d, --working-directory DIR   start in DIR\n  -e, --command CMD [ARGS...]   run CMD instead of the shell\n  \
         -T, --title TITLE             window title\n      --hold                    keep the window open after the command exits\n      \
         --settings                open the settings panel on start\n  -h, --help                    show this help\n  \
         -V, --version                 show the version\n\nConfig: {}",
        env!("CARGO_PKG_VERSION"),
        config::config_path().display()
    );
    std::process::exit(0)
}

fn parse_args() -> Args {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-d" | "--working-directory" | "--workdir" | "--cwd" => args.working_dir = it.next().map(PathBuf::from),
            "-e" | "--command" | "-x" => {
                let rest: Vec<String> = it.by_ref().collect();
                if !rest.is_empty() {
                    args.command = Some(rest);
                }
            }
            "-T" | "--title" => args.title = it.next(),
            "--hold" => args.hold = true,
            "--settings" => args.settings = true,
            "-h" | "--help" => usage(),
            "-V" | "--version" => {
                println!("okay-term {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0)
            }
            other => {
                if let Some(d) = other.strip_prefix("--working-directory=") {
                    args.working_dir = Some(PathBuf::from(d));
                } else {
                    eprintln!("okay-term: ignoring unknown argument {other:?}");
                }
            }
        }
    }
    args
}

// ───────────────────────────── terminal glue ─────────────────────────────

#[derive(Clone)]
struct Listener(mpsc::Sender<TermEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.send(event);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GridSize {
    cols: usize,
    lines: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

fn term_config(cfg: &Config) -> TermConfig {
    let shape = match cfg.cursor.shape {
        CursorShape::Block | CursorShape::Pill => AnsiCursor::Block,
        CursorShape::Beam => AnsiCursor::Beam,
        CursorShape::Underline => AnsiCursor::Underline,
    };
    TermConfig {
        scrolling_history: cfg.window.scrollback,
        default_cursor_style: CursorStyle { shape, blinking: cfg.cursor.blink },
        ..TermConfig::default()
    }
}

fn rgb(c: Rgb) -> Rgba {
    Rgba([c.r, c.g, c.b, 255])
}

/// Resolves a cell colour through OSC overrides, the configured palette and the
/// 256-colour cube.
fn resolve(color: AnsiColor, colors: &Colors, cfg: &Config) -> Rgba {
    let pal = &cfg.colors.palette;
    match color {
        AnsiColor::Spec(c) => rgb(c),
        AnsiColor::Indexed(i) => {
            if let Some(c) = colors[i as usize] {
                return rgb(c);
            }
            let i = i as usize;
            if i < 16 {
                pal[i]
            } else if i < 232 {
                let v = i - 16;
                let lvl = |x: usize| if x == 0 { 0 } else { (55 + x * 40) as u8 };
                Rgba([lvl(v / 36), lvl((v / 6) % 6), lvl(v % 6), 255])
            } else {
                let g = (8 + (i - 232) * 10) as u8;
                Rgba([g, g, g, 255])
            }
        }
        AnsiColor::Named(n) => {
            if let Some(c) = colors[n] {
                return rgb(c);
            }
            let idx = n as usize;
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => cfg.colors.text,
                NamedColor::DimForeground => cfg.colors.text.mix(cfg.background.tint, 0.35),
                NamedColor::Background => cfg.background.tint,
                NamedColor::Cursor => cfg.cursor.color,
                _ if idx < 16 => pal[idx],
                _ => {
                    // Dim variants (DimBlack = 259 …).
                    let base = idx.saturating_sub(NamedColor::DimBlack as usize).min(7);
                    pal[base].mix(cfg.background.tint, 0.35)
                }
            }
        }
    }
}

fn gcolor(c: Rgba) -> GColor {
    GColor::rgba(c.0[0], c.0[1], c.0[2], c.0[3])
}

// ───────────────────────────── clipboard ─────────────────────────────

fn clipboard_set(text: &str, primary: bool) {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let mut cmd = if wayland {
        let mut c = Command::new("wl-copy");
        if primary {
            c.arg("--primary");
        }
        c
    } else {
        let mut c = Command::new("xclip");
        c.args(["-selection", if primary { "primary" } else { "clipboard" }]);
        c
    };
    if let Ok(mut child) = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn clipboard_get(primary: bool) -> Option<String> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let out = if wayland {
        let mut c = Command::new("wl-paste");
        c.arg("--no-newline");
        if primary {
            c.arg("--primary");
        }
        c.stderr(Stdio::null()).output().ok()?
    } else {
        Command::new("xclip")
            .args(["-o", "-selection", if primary { "primary" } else { "clipboard" }])
            .stderr(Stdio::null())
            .output()
            .ok()?
    };
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

// ───────────────────────────── window state ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
struct CellMetrics {
    w: f32,
    h: f32,
    font_px: f32,
}

struct RowCache {
    key: u64,
    buffer: Buffer,
}

#[derive(Clone)]
struct RowSnap {
    line: i32,
    col: usize,
    cells: Vec<(char, Rgba, Flags)>,
}

struct TypingAnim {
    line: i32,
    col: usize,
    ch: char,
    start: Instant,
}

struct Win {
    window: Arc<Window>,
    gpu: Gpu,
    font_system: FontSystem,
    swash: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    text: TextRenderer,
    ui_text: TextRenderer,

    term: Term<Listener>,
    parser: ansi::Processor,
    term_events: mpsc::Receiver<TermEvent>,
    pty: Pty,
    pty_rx: mpsc::Receiver<Vec<u8>>,
    pty_pending: Arc<AtomicBool>,
    exited: bool,

    metrics: CellMetrics,
    grid: GridSize,
    scale: f32,
    rows: Vec<RowCache>,
    glyph_bufs: HashMap<(char, bool, bool), Buffer>,
    ui_bufs: HashMap<(String, u32, bool), (Buffer, u64)>,
    frame_no: u64,

    mods: ModifiersState,
    mouse: (f32, f32),
    mouse_left_down: bool,
    selecting: bool,
    last_click: (Instant, u32),
    focused: bool,

    cursor_anim: CursorAnim,
    particles: Particles,
    typing: Vec<TypingAnim>,
    typed_queue: VecDeque<(char, Instant)>,
    type_snap: Option<RowSnap>,
    del_snap: Option<(RowSnap, Instant)>,
    bell_at: Option<Instant>,
    blink_epoch: Instant,

    panel: settings::Panel,
    last_frame: Instant,
    image_error: Option<String>,
    started: Instant,
    snapshot_done: bool,
}

struct App {
    args: Args,
    cfg: Config,
    cfg_error: Option<String>,
    cfg_mtime: Option<SystemTime>,
    last_cfg_check: Instant,
    proxy: EventLoopProxy<UserEvent>,
    win: Option<Win>,
}

fn family(cfg: &Config) -> Family<'_> {
    match cfg.font.family.trim() {
        "" | "monospace" | "Monospace" => Family::Monospace,
        name => Family::Name(name),
    }
}

/// Points cosmic-text's generic families at the desktop's fontconfig choices, so
/// "monospace"/"sans-serif" (and their bold faces) match the rest of the system.
fn apply_fontconfig_defaults(fs: &mut FontSystem) {
    for (generic, setter) in [
        ("monospace", 0),
        ("sans-serif", 1),
        ("serif", 2),
    ] {
        let Ok(out) = Command::new("fc-match").args(["-f", "%{family[0]}", generic]).stderr(Stdio::null()).output() else {
            return;
        };
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if name.is_empty() || !fs.db().faces().any(|f| f.families.iter().any(|(n, _)| *n == name)) {
            continue;
        }
        let db = fs.db_mut();
        match setter {
            0 => db.set_monospace_family(name),
            1 => db.set_sans_serif_family(name),
            _ => db.set_serif_family(name),
        }
    }
}

/// Measures the advance of `M` and the line height at `scale`.
fn measure(font_system: &mut FontSystem, cfg: &Config, scale: f32) -> CellMetrics {
    let font_px = (cfg.font.size * scale).max(4.0);
    let line_h = (font_px * cfg.font.line_height).round().max(font_px.ceil());
    let mut buf = Buffer::new(font_system, Metrics::new(font_px, line_h));
    buf.set_size(None, None);
    buf.set_text("M", &Attrs::new().family(family(cfg)), Shaping::Advanced, None);
    buf.shape_until_scroll(font_system, false);
    let w = buf.layout_runs().next().and_then(|r| r.glyphs.first().map(|g| g.w)).unwrap_or(font_px * 0.6);
    CellMetrics { w: w.max(1.0), h: line_h, font_px }
}

impl Win {
    fn pad(&self, cfg: &Config) -> f32 {
        (cfg.window.padding * self.scale).round()
    }

    fn grid_for(&self, cfg: &Config) -> GridSize {
        let pad = self.pad(cfg);
        let (w, h) = (self.gpu.config.width as f32, self.gpu.config.height as f32);
        GridSize {
            cols: (((w - 2.0 * pad) / self.metrics.w).floor() as usize).max(2),
            lines: (((h - 2.0 * pad) / self.metrics.h).floor() as usize).max(1),
        }
    }

    fn apply_grid(&mut self, cfg: &Config) {
        let g = self.grid_for(cfg);
        if g != self.grid {
            self.grid = g;
            self.term.resize(g);
            self.pty.resize(g.cols as u16, g.lines as u16, (g.cols as f32 * self.metrics.w) as u16, (g.lines as f32 * self.metrics.h) as u16);
            self.typing.clear();
        }
        self.rows.clear();
        self.cursor_anim.snap();
    }

    fn remeasure(&mut self, cfg: &Config) {
        self.metrics = measure(&mut self.font_system, cfg, self.scale);
        self.glyph_bufs.clear();
        self.ui_bufs.clear();
        self.apply_grid(cfg);
    }

    fn cell_rect(&self, cfg: &Config, line_vp: i32, col: usize, width: usize) -> [f32; 4] {
        let pad = self.pad(cfg);
        [pad + col as f32 * self.metrics.w, pad + line_vp as f32 * self.metrics.h, self.metrics.w * width as f32, self.metrics.h]
    }

    fn point_at(&self, cfg: &Config, x: f32, y: f32) -> (Point, Side) {
        let pad = self.pad(cfg);
        let fx = ((x - pad) / self.metrics.w).max(0.0);
        let col = (fx.floor() as usize).min(self.grid.cols - 1);
        let line_vp = (((y - pad) / self.metrics.h).floor().max(0.0) as usize).min(self.grid.lines - 1) as i32;
        let offset = self.term.grid().display_offset() as i32;
        let side = if fx.fract() < 0.5 { Side::Left } else { Side::Right };
        (Point::new(Line(line_vp - offset), Column(col)), side)
    }

    fn write(&mut self, bytes: &[u8]) {
        self.pty.write(bytes);
    }

    fn snapshot_cursor_row(&self, cfg: &Config) -> RowSnap {
        let cursor = self.term.grid().cursor.point;
        let row = &self.term.grid()[cursor.line];
        let colors = self.term.colors();
        let cells = (0..self.grid.cols)
            .map(|c| {
                let cell = &row[Column(c)];
                (cell.c, resolve(cell.fg, colors, cfg), cell.flags)
            })
            .collect();
        RowSnap { line: cursor.line.0, col: cursor.column.0, cells }
    }

    fn paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.term.scroll_display(Scroll::Bottom);
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            let clean = text.replace('\x1b', "");
            self.write(b"\x1b[200~");
            self.write(clean.as_bytes());
            self.write(b"\x1b[201~");
        } else {
            let t = text.replace("\r\n", "\r").replace('\n', "\r");
            self.write(t.as_bytes());
        }
    }

    /// Glyph coverage of `ch` relative to the cell origin (for particle emission).
    fn glyph_mask(&mut self, cfg: &Config, ch: char, bold: bool, italic: bool) -> Option<GlyphMask> {
        let buf = self.glyph_buffer(cfg, ch, bold, italic);
        let (cache_key, line_y, gx, gy) = {
            let run = buf.layout_runs().next()?;
            let g = run.glyphs.first()?;
            let p = g.physical((0.0, 0.0), 1.0);
            (p.cache_key, run.line_y, p.x, p.y)
        };
        let img = self.swash.get_image_uncached(&mut self.font_system, cache_key)?;
        let (w, h) = (img.placement.width, img.placement.height);
        let alpha = match img.content {
            SwashContent::Mask => img.data.clone(),
            SwashContent::Color => img.data.chunks_exact(4).map(|p| p[3]).collect(),
            SwashContent::SubpixelMask => img.data.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).collect(),
        };
        if alpha.len() < (w * h) as usize {
            return None;
        }
        Some(GlyphMask { left: gx + img.placement.left, top: line_y as i32 + gy - img.placement.top, width: w, height: h, alpha })
    }

    fn glyph_buffer(&mut self, cfg: &Config, ch: char, bold: bool, italic: bool) -> &Buffer {
        let m = self.metrics;
        let fs = &mut self.font_system;
        self.glyph_bufs.entry((ch, bold, italic)).or_insert_with(|| {
            let mut b = Buffer::new(fs, Metrics::new(m.font_px, m.h));
            b.set_size(Some(m.w * 3.0), Some(m.h));
            let mut attrs = Attrs::new().family(family(cfg));
            if bold {
                attrs = attrs.weight(Weight::BOLD);
            }
            if italic {
                attrs = attrs.style(Style::Italic);
            }
            b.set_text(&ch.to_string(), &attrs, Shaping::Advanced, None);
            b.shape_until_scroll(fs, false);
            b
        })
    }
}

impl App {
    fn new(args: Args, proxy: EventLoopProxy<UserEvent>) -> Self {
        let (cfg, cfg_error) = config::load();
        if let Some(e) = &cfg_error {
            eprintln!("okay-term: config error, using defaults: {e}");
        }
        Self { args, cfg, cfg_error, cfg_mtime: config::mtime(), last_cfg_check: Instant::now(), proxy, win: None }
    }

    fn create_window(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<Win> {
        let cfg = &self.cfg;
        let mut font_system = FontSystem::new();
        apply_fontconfig_defaults(&mut font_system);
        let logical = measure(&mut font_system, cfg, 1.0);
        let lw = cfg.window.columns as f32 * logical.w + 2.0 * cfg.window.padding;
        let lh = cfg.window.lines as f32 * logical.h + 2.0 * cfg.window.padding;

        let mut attrs = Window::default_attributes()
            .with_title(self.args.title.clone().unwrap_or_else(|| "Terminal".into()))
            .with_inner_size(LogicalSize::new(lw as f64, lh as f64))
            .with_min_inner_size(LogicalSize::new(240.0, 120.0))
            .with_transparent(true);
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attrs = WindowAttributesExtWayland::with_name(attrs, "okay-term", "okay-term");
        }
        {
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtX11::with_name(attrs, "okay-term", "okay-term");
        }
        let window = Arc::new(event_loop.create_window(attrs)?);
        let scale = window.scale_factor() as f32;
        let gpu = pollster::block_on(Gpu::new(window.clone(), Box::new(event_loop.owned_display_handle())))?;

        let swash = SwashCache::new();
        let cache = Cache::new(&gpu.device);
        let viewport = Viewport::new(&gpu.device, &cache);
        let color_mode = if gpu.srgb { ColorMode::Accurate } else { ColorMode::Web };
        let mut atlas = TextAtlas::with_color_mode(&gpu.device, &gpu.queue, &cache, gpu.config.format, color_mode);
        let text = TextRenderer::new(&mut atlas, &gpu.device, wgpu::MultisampleState::default(), None);
        let ui_text = TextRenderer::new(&mut atlas, &gpu.device, wgpu::MultisampleState::default(), None);

        let metrics = measure(&mut font_system, cfg, scale);
        let pad = (cfg.window.padding * scale).round();
        let grid = GridSize {
            cols: (((gpu.config.width as f32 - 2.0 * pad) / metrics.w).floor() as usize).max(2),
            lines: (((gpu.config.height as f32 - 2.0 * pad) / metrics.h).floor() as usize).max(1),
        };

        let (ev_tx, ev_rx) = mpsc::channel();
        let term = Term::new(term_config(cfg), &grid, Listener(ev_tx));
        let (pty, pty_rx, pty_pending) = Pty::spawn(
            cfg,
            self.args.working_dir.as_deref(),
            self.args.command.as_deref(),
            (grid.cols as u16, grid.lines as u16, (grid.cols as f32 * metrics.w) as u16, (grid.lines as f32 * metrics.h) as u16),
            self.proxy.clone(),
        )?;

        let mut win = Win {
            window: window.clone(),
            gpu,
            font_system,
            swash,
            viewport,
            atlas,
            text,
            ui_text,
            term,
            parser: ansi::Processor::new(),
            term_events: ev_rx,
            pty,
            pty_rx,
            pty_pending,
            exited: false,
            metrics,
            grid,
            scale,
            rows: Vec::new(),
            glyph_bufs: HashMap::new(),
            ui_bufs: HashMap::new(),
            frame_no: 0,
            mods: ModifiersState::empty(),
            mouse: (0.0, 0.0),
            mouse_left_down: false,
            selecting: false,
            last_click: (Instant::now() - Duration::from_secs(5), 0),
            focused: true,
            cursor_anim: CursorAnim::default(),
            particles: Particles::default(),
            typing: Vec::new(),
            typed_queue: VecDeque::new(),
            type_snap: None,
            del_snap: None,
            bell_at: None,
            blink_epoch: Instant::now(),
            panel: settings::Panel::default(),
            last_frame: Instant::now(),
            image_error: None,
            started: Instant::now(),
            snapshot_done: false,
        };
        Self::load_image(&mut win, cfg);
        if self.args.title.is_none() {
            // Until the shell sets a title, show which shell is running.
            if let Some(name) = win.pty.shell.file_name().and_then(|n| n.to_str()) {
                win.window.set_title(name);
            }
        }
        if self.args.settings {
            win.panel.toggle();
        }
        if let Some(e) = &self.cfg_error {
            win.panel.message = Some(format!("Config error: {e}"));
        }
        window.request_redraw();
        Ok(win)
    }

    fn load_image(win: &mut Win, cfg: &Config) {
        let path = (cfg.background.mode == BackgroundMode::Image).then(|| cfg.image_path()).flatten();
        win.image_error = win.gpu.set_image(path.as_deref()).err();
        if let Some(e) = &win.image_error {
            eprintln!("okay-term: background image: {e}");
        }
    }

    /// Applies a new config (from the panel or a hot reload).
    fn apply_config(&mut self, new: Config, save: bool) {
        let old = std::mem::replace(&mut self.cfg, new);
        if save {
            if let Err(e) = config::save(&self.cfg) {
                eprintln!("okay-term: saving config failed: {e}");
            }
            self.cfg_mtime = config::mtime();
        }
        let Some(win) = self.win.as_mut() else { return };
        let cfg = &self.cfg;
        if old.font != cfg.font || old.window.padding != cfg.window.padding {
            win.remeasure(cfg);
        }
        if old.background.mode != cfg.background.mode || old.background.image != cfg.background.image {
            Self::load_image(win, cfg);
        }
        if old.cursor != cfg.cursor || old.window.scrollback != cfg.window.scrollback {
            win.term.set_options(term_config(cfg));
        }
        if old.effects.particles != cfg.effects.particles {
            win.particles.clear();
        }
        win.rows.clear();
        win.window.request_redraw();
    }

    fn check_config_reload(&mut self) {
        if self.last_cfg_check.elapsed() < Duration::from_millis(900) {
            return;
        }
        self.last_cfg_check = Instant::now();
        let m = config::mtime();
        if m.is_some() && m != self.cfg_mtime {
            self.cfg_mtime = m;
            let (cfg, err) = config::load();
            self.cfg_error = err.clone();
            if let Some(win) = self.win.as_mut() {
                win.panel.message = err.map(|e| format!("Config error: {e}"));
            }
            if self.cfg_error.is_none() {
                self.apply_config(cfg, false);
            }
        }
    }

    // ───────────── PTY output ─────────────

    fn drain_pty(&mut self, event_loop: &ActiveEventLoop) {
        let Some(win) = self.win.as_mut() else { return };
        win.pty_pending.store(false, Ordering::Release);
        let mut any = false;
        let mut budget = 8 * 1024 * 1024;
        while let Ok(chunk) = win.pty_rx.try_recv() {
            win.parser.advance(&mut win.term, &chunk);
            any = true;
            budget -= chunk.len().min(budget);
            if budget == 0 {
                // Keep the UI responsive under floods; continue next wake-up.
                let _ = self.proxy.send_event(UserEvent::PtyData);
                break;
            }
        }
        self.handle_term_events(event_loop);
        if any {
            self.detect_edits();
            if let Some(win) = self.win.as_mut() {
                win.window.request_redraw();
            }
        }
    }

    fn handle_term_events(&mut self, event_loop: &ActiveEventLoop) {
        let Some(win) = self.win.as_mut() else { return };
        while let Ok(ev) = win.term_events.try_recv() {
            match ev {
                TermEvent::PtyWrite(s) => win.write(s.as_bytes()),
                TermEvent::Title(t) => {
                    if self.args.title.is_none() {
                        win.window.set_title(&t);
                    }
                }
                TermEvent::ResetTitle => {
                    if self.args.title.is_none() {
                        win.window.set_title("Terminal");
                    }
                }
                TermEvent::ClipboardStore(kind, text) => clipboard_set(&text, kind == alacritty_terminal::term::ClipboardType::Selection),
                TermEvent::ClipboardLoad(kind, fmt) => {
                    let text = clipboard_get(kind == alacritty_terminal::term::ClipboardType::Selection).unwrap_or_default();
                    win.write(fmt(&text).as_bytes());
                }
                TermEvent::ColorRequest(idx, fmt) => {
                    let c = match idx {
                        i if i < 256 => resolve(AnsiColor::Indexed(i as u8), win.term.colors(), &self.cfg),
                        257 => self.cfg.background.tint,
                        258 => self.cfg.cursor.color,
                        _ => self.cfg.colors.text,
                    };
                    win.write(fmt(Rgb { r: c.0[0], g: c.0[1], b: c.0[2] }).as_bytes());
                }
                TermEvent::TextAreaSizeRequest(fmt) => {
                    let ws = WindowSize {
                        num_lines: win.grid.lines as u16,
                        num_cols: win.grid.cols as u16,
                        cell_width: win.metrics.w as u16,
                        cell_height: win.metrics.h as u16,
                    };
                    win.write(fmt(ws).as_bytes());
                }
                TermEvent::Bell => {
                    win.bell_at = Some(Instant::now());
                    if !win.focused {
                        win.window.request_user_attention(Some(UserAttentionType::Informational));
                    }
                }
                TermEvent::MouseCursorDirty | TermEvent::CursorBlinkingChange | TermEvent::Wakeup => {}
                TermEvent::Exit | TermEvent::ChildExit(_) => {
                    if !self.args.hold {
                        event_loop.exit();
                    }
                }
            }
        }
    }

    /// Compares the cursor row with the snapshot taken at key press to start typing
    /// animations and backspace particles exactly where glyphs appeared/vanished.
    fn detect_edits(&mut self) {
        let cfg = self.cfg.clone();
        let Some(win) = self.win.as_mut() else { return };
        if win.term.mode().contains(TermMode::ALT_SCREEN) {
            win.type_snap = None;
            win.del_snap = None;
            win.typed_queue.clear();
            return;
        }
        let now = Instant::now();
        let cur = win.snapshot_cursor_row(&cfg);

        // Deletions: cursor moved left on the same line → the cells it passed held
        // the deleted glyphs.
        if let Some((snap, at)) = win.del_snap.clone() {
            if now.duration_since(at) > Duration::from_millis(700) {
                win.del_snap = None;
            } else if cur.line == snap.line && cur.col < snap.col {
                if cfg.effects.particles != ParticleMode::Off {
                    let offset = win.term.grid().display_offset() as i32;
                    for c in cur.col..snap.col.min(snap.cells.len()) {
                        let (ch, color, flags) = snap.cells[c];
                        if ch.is_whitespace() || flags.contains(Flags::WIDE_CHAR_SPACER) {
                            continue;
                        }
                        let rect = win.cell_rect(&cfg, snap.line + offset, c, 1);
                        let mask = win.glyph_mask(&cfg, ch, flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC));
                        win.particles.spawn(cfg.effects.particles, cfg.effects.particle_intensity, rect, color, mask.as_ref(), win.scale);
                    }
                }
                win.del_snap = Some((cur.clone(), at));
            }
        }

        // Typed characters: new glyphs between the old and new cursor column.
        win.typed_queue.retain(|(_, t)| now.duration_since(*t) < Duration::from_millis(700));
        if win.typed_queue.is_empty() {
            win.type_snap = None;
        } else if let Some(snap) = win.type_snap.clone() {
            if cur.line == snap.line && cur.col > snap.col {
                for c in snap.col..cur.col.min(cur.cells.len()) {
                    let Some(&(want, _)) = win.typed_queue.front() else { break };
                    let (ch, _, _) = cur.cells[c];
                    if ch == want {
                        win.typed_queue.pop_front();
                        if cfg.effects.typing != TypingStyle::Off {
                            win.typing.push(TypingAnim { line: cur.line, col: c, ch, start: now });
                        }
                    }
                }
                win.type_snap = Some(cur);
            }
        }
    }

    // ───────────── keyboard ─────────────

    fn on_key(&mut self, event_loop: &ActiveEventLoop, ev: KeyEvent) {
        if ev.state != ElementState::Pressed {
            return;
        }
        let Some(win) = self.win.as_mut() else { return };
        let mods = win.mods;
        let ctrl_shift = mods.control_key() && mods.shift_key();
        let key_char = match &ev.logical_key {
            Key::Character(s) => s.chars().next().map(|c| c.to_ascii_lowercase()),
            _ => None,
        };

        // Global shortcuts.
        if mods.control_key() && matches!(key_char, Some(',') | Some('<')) {
            win.panel.toggle();
            win.window.request_redraw();
            return;
        }
        if ctrl_shift {
            match key_char {
                Some('c') => {
                    if let Some(text) = win.term.selection_to_string().filter(|t| !t.is_empty()) {
                        clipboard_set(&text, false);
                    }
                    return;
                }
                Some('v') => {
                    if let Some(text) = clipboard_get(false) {
                        if win.panel.open {
                            win.panel.paste(&text);
                        } else {
                            win.paste(&text);
                        }
                        win.window.request_redraw();
                    }
                    return;
                }
                Some('n') => {
                    let mut cmd = Command::new(std::env::current_exe().unwrap_or_else(|_| PathBuf::from("okay-term")));
                    if let Some(dir) = win.pty.cwd() {
                        cmd.arg("--working-directory").arg(dir);
                    }
                    if let Ok(mut child) = cmd.stdin(Stdio::null()).spawn() {
                        std::thread::spawn(move || {
                            let _ = child.wait();
                        });
                    }
                    return;
                }
                _ => {}
            }
        }
        // Zoom: Ctrl+Shift+Plus / Minus / 0 (plain Ctrl+- is readline undo).
        if ctrl_shift && !win.panel.open {
            let delta = match key_char {
                Some('=') | Some('+') => Some(1.0),
                Some('-') | Some('_') => Some(-1.0),
                Some('0') | Some(')') => Some(0.0),
                _ => None,
            };
            if let Some(d) = delta {
                let mut cfg = self.cfg.clone();
                cfg.font.size = if d == 0.0 { config::FontConfig::default().size } else { (cfg.font.size + d).clamp(6.0, 72.0) };
                self.apply_config(cfg, true);
                return;
            }
        }
        if mods.shift_key() && !win.panel.open && !win.term.mode().contains(TermMode::ALT_SCREEN) {
            let scroll = match ev.logical_key {
                Key::Named(NamedKey::PageUp) => Some(Scroll::PageUp),
                Key::Named(NamedKey::PageDown) => Some(Scroll::PageDown),
                Key::Named(NamedKey::Home) => Some(Scroll::Top),
                Key::Named(NamedKey::End) => Some(Scroll::Bottom),
                _ => None,
            };
            if let Some(s) = scroll {
                win.term.scroll_display(s);
                win.rows.clear();
                win.window.request_redraw();
                return;
            }
        }

        // Settings panel owns the keyboard while open.
        if win.panel.open {
            let mut cfg = self.cfg.clone();
            let outcome = win.panel.key(&ev, mods, &mut cfg);
            self.on_panel_outcome(event_loop, outcome, cfg);
            return;
        }

        let Some(bytes) = input::key_to_bytes(&ev, mods, *win.term.mode()) else { return };
        let cfg = self.cfg.clone();
        let now = Instant::now();
        // Effects bookkeeping (snapshot before the shell echoes).
        let is_delete = matches!(ev.logical_key, Key::Named(NamedKey::Backspace))
            || (mods.control_key() && matches!(key_char, Some('w') | Some('h') | Some('u')));
        if is_delete {
            if win.del_snap.is_none() {
                win.del_snap = Some((win.snapshot_cursor_row(&cfg), now));
            } else if let Some((_, t)) = win.del_snap.as_mut() {
                *t = now;
            }
        } else if !mods.control_key() && !mods.alt_key() {
            if let Some(text) = ev.text.as_ref() {
                let printable: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
                if !printable.is_empty() {
                    if win.typed_queue.is_empty() {
                        win.type_snap = Some(win.snapshot_cursor_row(&cfg));
                    }
                    win.typed_queue.extend(printable.into_iter().map(|c| (c, now)));
                }
            }
        }
        win.blink_epoch = now;
        if win.term.grid().display_offset() != 0 {
            win.term.scroll_display(Scroll::Bottom);
            win.rows.clear();
        }
        if win.term.selection.is_some() {
            win.term.selection = None;
        }
        win.write(&bytes);
        win.window.request_redraw();
    }

    fn on_panel_outcome(&mut self, _event_loop: &ActiveEventLoop, outcome: settings::Outcome, cfg: Config) {
        match outcome {
            settings::Outcome::None => {}
            settings::Outcome::Redraw => {
                if let Some(w) = &self.win {
                    w.window.request_redraw();
                }
            }
            settings::Outcome::Changed => {
                let mut cfg = cfg;
                cfg.sanitize();
                self.apply_config(cfg, true);
                if let Some(w) = self.win.as_mut() {
                    w.panel.message = w.image_error.clone().filter(|_| self.cfg.background.mode == BackgroundMode::Image);
                }
            }
            settings::Outcome::Close => {
                if let Some(w) = self.win.as_mut() {
                    w.panel.toggle();
                    w.window.request_redraw();
                }
            }
            settings::Outcome::Run(settings::Action::OpenConfig) => {
                let _ = config::save(&self.cfg);
                self.cfg_mtime = config::mtime();
                let path = config::config_path();
                let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).ok();
                let spawned = match editor {
                    // Terminal editors run inside a new okay-term window.
                    Some(ed) => Command::new(std::env::current_exe().unwrap_or_else(|_| PathBuf::from("okay-term")))
                        .arg("-e")
                        .args(ed.split_whitespace())
                        .arg(&path)
                        .spawn(),
                    None => Command::new("xdg-open").arg(&path).spawn(),
                };
                match spawned {
                    Ok(mut child) => {
                        std::thread::spawn(move || {
                            let _ = child.wait();
                        });
                    }
                    Err(e) => {
                        if let Some(w) = self.win.as_mut() {
                            w.panel.message = Some(format!("Could not open editor: {e}"));
                        }
                    }
                }
            }
            settings::Outcome::Run(settings::Action::Reset) => {
                self.apply_config(Config::default(), true);
                if let Some(w) = self.win.as_mut() {
                    w.panel.message = Some("Settings reset to defaults".into());
                }
            }
        }
    }

    // ───────────── mouse ─────────────

    fn mouse_mode(&self) -> bool {
        self.win.as_ref().is_some_and(|w| w.term.mode().intersects(TermMode::MOUSE_MODE) && !w.mods.shift_key())
    }

    fn on_mouse_button(&mut self, event_loop: &ActiveEventLoop, state: ElementState, button: MouseButton) {
        let mouse_mode = self.mouse_mode();
        let cfg = self.cfg.clone();
        let Some(win) = self.win.as_mut() else { return };
        let pressed = state == ElementState::Pressed;
        if win.panel.visible() {
            if pressed && button == MouseButton::Left {
                let mut c = cfg.clone();
                let outcome = win.panel.press(win.mouse, &mut c);
                self.on_panel_outcome(event_loop, outcome, c);
            } else if !pressed {
                win.panel.release();
            }
            return;
        }
        if mouse_mode {
            let code = match button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                MouseButton::Right => 2,
                _ => return,
            };
            let (p, _) = win.point_at(&cfg, win.mouse.0, win.mouse.1);
            let line = (p.line.0 + win.term.grid().display_offset() as i32).max(0) as usize;
            let sgr = win.term.mode().contains(TermMode::SGR_MOUSE);
            let bytes = input::mouse_report(code, p.column.0, line, pressed, false, win.mods, sgr);
            win.mouse_left_down = pressed && button == MouseButton::Left;
            win.write(&bytes);
            return;
        }
        match (button, pressed) {
            (MouseButton::Left, true) => {
                let now = Instant::now();
                let count = if now.duration_since(win.last_click.0) < Duration::from_millis(400) { win.last_click.1 % 3 + 1 } else { 1 };
                win.last_click = (now, count);
                let (p, side) = win.point_at(&cfg, win.mouse.0, win.mouse.1);
                let ty = match count {
                    2 => SelectionType::Semantic,
                    3 => SelectionType::Lines,
                    _ if win.mods.control_key() || win.mods.alt_key() => SelectionType::Block,
                    _ => SelectionType::Simple,
                };
                win.term.selection = Some(Selection::new(ty, p, side));
                win.mouse_left_down = true;
                win.selecting = true;
                win.window.request_redraw();
            }
            (MouseButton::Left, false) => {
                win.mouse_left_down = false;
                win.selecting = false;
                if let Some(text) = win.term.selection_to_string().filter(|t| !t.is_empty()) {
                    clipboard_set(&text, true);
                } else {
                    win.term.selection = None;
                }
                win.window.request_redraw();
            }
            (MouseButton::Middle, true) => {
                if let Some(text) = clipboard_get(true) {
                    win.paste(&text);
                }
            }
            _ => {}
        }
    }

    fn on_cursor_moved(&mut self, pos: PhysicalPosition<f64>) {
        let mouse_mode = self.mouse_mode();
        let cfg = self.cfg.clone();
        let Some(win) = self.win.as_mut() else { return };
        let old_point = win.point_at(&cfg, win.mouse.0, win.mouse.1).0;
        win.mouse = (pos.x as f32, pos.y as f32);
        if win.panel.visible() {
            win.window.set_cursor(CursorIcon::Default);
            let mut c = cfg.clone();
            if let settings::Outcome::Changed = win.panel.drag(win.mouse, &mut c) {
                c.sanitize();
                self.apply_config(c, true);
            }
            return;
        }
        win.window.set_cursor(if mouse_mode { CursorIcon::Default } else { CursorIcon::Text });
        let (p, side) = win.point_at(&cfg, win.mouse.0, win.mouse.1);
        if mouse_mode {
            let m = win.term.mode();
            let report = (m.contains(TermMode::MOUSE_DRAG) && win.mouse_left_down) || m.contains(TermMode::MOUSE_MOTION);
            if report && p != old_point {
                let line = (p.line.0 + win.term.grid().display_offset() as i32).max(0) as usize;
                let sgr = m.contains(TermMode::SGR_MOUSE);
                let code = if win.mouse_left_down { 0 } else { 3 };
                let bytes = input::mouse_report(code, p.column.0, line, true, true, win.mods, sgr);
                win.write(&bytes);
            }
            return;
        }
        if win.selecting {
            // Auto-scroll when dragging past the edges.
            let pad = win.pad(&cfg);
            if win.mouse.1 < pad {
                win.term.scroll_display(Scroll::Delta(1));
            } else if win.mouse.1 > win.gpu.config.height as f32 - pad {
                win.term.scroll_display(Scroll::Delta(-1));
            }
            if let Some(sel) = win.term.selection.as_mut() {
                sel.update(p, side);
            }
            win.window.request_redraw();
        }
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        let mouse_mode = self.mouse_mode();
        let cfg = self.cfg.clone();
        let Some(win) = self.win.as_mut() else { return };
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * 3.0,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / win.metrics.h,
        };
        if win.panel.visible() {
            win.panel.scroll_by(lines * 14.0 * win.scale);
            win.window.request_redraw();
            return;
        }
        let n = lines.round() as i32;
        if n == 0 {
            return;
        }
        let mode = *win.term.mode();
        if mouse_mode {
            let (p, _) = win.point_at(&cfg, win.mouse.0, win.mouse.1);
            let line = (p.line.0 + win.term.grid().display_offset() as i32).max(0) as usize;
            let code = if n > 0 { 64 } else { 65 };
            for _ in 0..n.unsigned_abs().min(10) {
                let bytes = input::mouse_report(code, p.column.0, line, true, false, win.mods, mode.contains(TermMode::SGR_MOUSE));
                win.write(&bytes);
            }
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let seq: &[u8] = match (n > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            for _ in 0..n.unsigned_abs() {
                win.write(seq);
            }
        } else {
            win.term.scroll_display(Scroll::Delta(n));
            win.rows.clear();
            win.window.request_redraw();
        }
    }

    // ───────────── rendering ─────────────

    fn redraw(&mut self) {
        let cfg = self.cfg.clone();
        let Some(win) = self.win.as_mut() else { return };
        let now = Instant::now();
        let dt = now.duration_since(win.last_frame).as_secs_f32().clamp(0.0, 0.05);
        win.last_frame = now;
        win.frame_no += 1;

        let (w, h) = (win.gpu.config.width as f32, win.gpu.config.height as f32);
        let s = win.scale;
        let m = win.metrics;
        let pad = win.pad(&cfg);
        let mut quads: Vec<Quad> = Vec::with_capacity(4096);

        // ── background ──
        let opaque = !win.gpu.transparent;
        let tint = cfg.background.tint;
        match (cfg.background.mode, win.gpu.image_size) {
            (BackgroundMode::Image, Some((iw, ih))) => {
                let (ia, wa) = (iw as f32 / ih as f32, w / h.max(1.0));
                let uv = if ia > wa {
                    let u = wa / ia;
                    [(1.0 - u) * 0.5, 0.0, (1.0 + u) * 0.5, 1.0]
                } else {
                    let v = ia / wa;
                    [0.0, (1.0 - v) * 0.5, 1.0, (1.0 + v) * 0.5]
                };
                quads.push(Quad::image(0.0, 0.0, w, h, uv, 1.0));
                quads.push(Quad::fill(0.0, 0.0, w, h, tint.with_alpha_f(cfg.background.image_tint_opacity), 0.0));
            }
            _ => {
                let a = if opaque { 1.0 } else { cfg.background.opacity };
                quads.push(Quad::fill(0.0, 0.0, w, h, tint.with_alpha_f(a), 0.0));
            }
        }
        if let Some(t) = win.bell_at {
            let k = 1.0 - t.elapsed().as_secs_f32() / 0.18;
            if k > 0.0 {
                quads.push(Quad::fill(0.0, 0.0, w, h, [1.0, 1.0, 1.0, 0.07 * k], 0.0));
            } else {
                win.bell_at = None;
            }
        }

        // ── grid ──
        let term = &win.term;
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let colors = content.colors;
        let selection = content.selection;
        let alt_screen = content.mode.contains(TermMode::ALT_SCREEN);
        let cursor_point = content.cursor.point;
        let app_shape = content.cursor.shape;
        let semantic_on = cfg.colors.semantic && !alt_screen;

        // Cursor geometry (target) and whether to invert the glyph under it.
        let default_shape = term_config(&cfg).default_cursor_style.shape;
        let shape = match app_shape {
            AnsiCursor::Hidden => None,
            AnsiCursor::HollowBlock => Some(CursorShape::Block),
            s if s == default_shape => Some(cfg.cursor.shape),
            AnsiCursor::Beam => Some(CursorShape::Beam),
            AnsiCursor::Underline => Some(CursorShape::Underline),
            AnsiCursor::Block => Some(CursorShape::Block),
        };
        let cursor_vp = cursor_point.line.0 + offset;
        let cursor_visible = shape.is_some() && cursor_vp >= 0 && (cursor_vp as usize) < win.grid.lines;
        let cursor_wide = term.grid()[cursor_point].flags.contains(Flags::WIDE_CHAR);
        let cell_x = pad + cursor_point.column.0 as f32 * m.w;
        let cell_y = pad + cursor_vp as f32 * m.h;
        let cw = m.w * if cursor_wide { 2.0 } else { 1.0 };
        let target = match shape.unwrap_or(CursorShape::Block) {
            CursorShape::Block => [cell_x, cell_y, cw, m.h],
            CursorShape::Beam => [cell_x - 0.5 * s, cell_y + m.h * 0.08, (2.0 * s).max(2.0), m.h * 0.84],
            CursorShape::Underline => [cell_x, cell_y + m.h - (2.5 * s).max(2.0), cw, (2.5 * s).max(2.0)],
            CursorShape::Pill => [cell_x - 1.0 * s, cell_y + m.h * 0.04, cw + 2.0 * s, m.h * 0.92],
        };
        win.cursor_anim.set_target(target, cfg.cursor.glide);
        if cfg.cursor.glide {
            win.cursor_anim.step(dt, cfg.cursor.stiffness);
        } else {
            win.cursor_anim.snap();
        }
        let head = win.cursor_anim.rect();
        let arrived = (head[0] - target[0]).abs() < m.w * 0.5 && (head[1] - target[1]).abs() < m.h * 0.5;
        let blink_on = !cfg.cursor.blink || !win.focused || {
            let t = win.blink_epoch.elapsed().as_secs_f32();
            t < 0.6 || ((t - 0.6) / 0.53) as u32 % 2 == 0
        };
        let filled_cursor = matches!(shape, Some(CursorShape::Block | CursorShape::Pill)) && win.focused;
        let invert_under_cursor = cursor_visible && filled_cursor && arrived && blink_on;

        // Typing animations still running.
        let typing_style = cfg.effects.typing;
        win.typing.retain(|a| effects::typing_transform(typing_style, a.start.elapsed().as_secs_f32()).is_some());

        struct CellText {
            c: char,
            color: Rgba,
            bold: bool,
            italic: bool,
        }
        let lines = win.grid.lines;
        let cols = win.grid.cols;
        let mut row_cells: Vec<Vec<Option<CellText>>> = (0..lines).map(|_| (0..cols).map(|_| None).collect()).collect();
        let mut row_default: Vec<Vec<bool>> = vec![vec![false; cols]; lines];
        let mut deco: Vec<Quad> = Vec::new();
        let mut anim_texts: Vec<(char, bool, bool, Rgba, f32, f32, f32, f32)> = Vec::new();
        let sel_color = cfg.colors.selection;

        for indexed in content.display_iter {
            let vp = indexed.point.line.0 + offset;
            if vp < 0 || vp as usize >= lines {
                continue;
            }
            let (row, col) = (vp as usize, indexed.point.column.0);
            if col >= cols {
                continue;
            }
            let cell = indexed.cell;
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) || flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let width = if flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
            let mut fg = resolve(cell.fg, colors, &cfg);
            let mut bg = resolve(cell.bg, colors, &cfg);
            let mut bg_default = cell.bg == AnsiColor::Named(NamedColor::Background);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                bg_default = false;
            }
            if flags.contains(Flags::DIM) {
                fg = fg.mix(tint, 0.4);
            }
            let x = pad + col as f32 * m.w;
            let y = pad + row as f32 * m.h;
            if !bg_default {
                quads.push(Quad::fill(x, y, m.w * width as f32, m.h, bg.f32(), 0.0));
            }
            if selection.is_some_and(|r| r.contains(indexed.point)) {
                quads.push(Quad::fill(x, y, m.w * width as f32, m.h, sel_color.f32(), 0.0));
            }
            // Underline / strikeout decorations.
            let thick = (1.0 * s).max(1.0).round();
            let ul_y = y + m.h * 0.86;
            if flags.intersects(Flags::ALL_UNDERLINES) {
                let fw = m.w * width as f32;
                if flags.contains(Flags::DOUBLE_UNDERLINE) {
                    deco.push(Quad::fill(x, ul_y - 2.0 * thick, fw, thick, fg.f32(), 0.0));
                    deco.push(Quad::fill(x, ul_y, fw, thick, fg.f32(), 0.0));
                } else if flags.contains(Flags::UNDERCURL) {
                    let steps = 4;
                    for i in 0..steps {
                        let yy = ul_y + if i % 2 == 0 { -thick } else { thick * 0.5 };
                        deco.push(Quad::fill(x + fw * i as f32 / steps as f32, yy, fw / steps as f32 + 0.5, thick * 1.3, fg.f32(), thick));
                    }
                } else if flags.intersects(Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE) {
                    let dash = if flags.contains(Flags::DOTTED_UNDERLINE) { thick * 2.0 } else { m.w * 0.4 };
                    let mut xx = x;
                    while xx < x + fw {
                        deco.push(Quad::fill(xx, ul_y, dash.min(x + fw - xx), thick, fg.f32(), 0.0));
                        xx += dash * 2.0;
                    }
                } else {
                    deco.push(Quad::fill(x, ul_y, fw, thick, fg.f32(), 0.0));
                }
            }
            if flags.contains(Flags::STRIKEOUT) {
                deco.push(Quad::fill(x, y + m.h * 0.52, m.w * width as f32, thick, fg.f32(), 0.0));
            }
            if flags.contains(Flags::HIDDEN) || cell.c == ' ' || cell.c == '\0' {
                continue;
            }
            let bold = flags.contains(Flags::BOLD);
            let italic = flags.contains(Flags::ITALIC);
            if invert_under_cursor && indexed.point == cursor_point {
                fg = if cfg.cursor.color.luminance() > 0.55 { Rgba::rgb(0x12, 0x12, 0x16) } else { Rgba::rgb(0xfa, 0xfa, 0xfa) };
            }
            // Typing animation: draw this glyph separately, transformed.
            if let Some(anim) = win.typing.iter().find(|a| a.line == indexed.point.line.0 && a.col == col && a.ch == cell.c) {
                if let Some((sc, alpha, rise)) = effects::typing_transform(typing_style, anim.start.elapsed().as_secs_f32()) {
                    anim_texts.push((cell.c, bold, italic, fg, x, y + rise * m.h, sc, alpha));
                    row_cells[row][col] = None;
                    continue;
                }
            }
            row_default[row][col] = cell.fg == AnsiColor::Named(NamedColor::Foreground) && !flags.contains(Flags::INVERSE);
            row_cells[row][col] = Some(CellText { c: cell.c, color: fg, bold, italic });
        }

        // Semantic colours on uncoloured text.
        if semantic_on {
            for (row, cells) in row_cells.iter_mut().enumerate() {
                if !row_default[row].iter().any(|d| *d) {
                    continue;
                }
                let chars: Vec<char> = cells.iter().map(|c| c.as_ref().map(|c| c.c).unwrap_or(' ')).collect();
                let cats = semantic::classify(&chars);
                for (col, cat) in cats.into_iter().enumerate() {
                    let (Some(cat), Some(cell)) = (cat, cells[col].as_mut()) else { continue };
                    if !row_default[row][col] || (invert_under_cursor && row as i32 == cursor_vp && col == cursor_point.column.0) {
                        continue;
                    }
                    cell.color = match cat {
                        semantic::Category::Command => cfg.colors.command,
                        semantic::Category::Flag => cfg.colors.flag,
                        semantic::Category::String => cfg.colors.string,
                        semantic::Category::Path => cfg.colors.path,
                        semantic::Category::Error => cfg.colors.error,
                    };
                }
            }
        }

        // Cursor quads (filled shapes behind the text; beam/underline above).
        let mut cursor_fg: Vec<Quad> = Vec::new();
        if cursor_visible && blink_on {
            let ccol = cfg.cursor.color;
            let radius_for = |r: &[f32; 4]| match shape {
                Some(CursorShape::Pill) => r[2].min(r[3]) * 0.5,
                Some(CursorShape::Block) => 2.0 * s,
                _ => r[2].min(r[3]) * 0.5,
            };
            for (r, a) in win.cursor_anim.trail() {
                let q = Quad::fill(r[0], r[1], r[2], r[3], ccol.with_alpha_f(a * 0.8), radius_for(&r));
                if filled_cursor { quads.push(q) } else { cursor_fg.push(q) }
            }
            if !win.focused {
                cursor_fg.push(Quad::ring(head[0], head[1], head[2], head[3], ccol.with_alpha_f(0.9), radius_for(&head), (1.2 * s).max(1.0)));
            } else {
                // Soft glow under the cursor.
                let glow = 6.0 * s;
                let gq = Quad::soft(head[0], head[1], head[2], head[3], ccol.with_alpha_f(0.28), radius_for(&head), glow);
                let q = Quad::fill(head[0], head[1], head[2], head[3], ccol.with_alpha_f(1.0), radius_for(&head));
                if filled_cursor {
                    quads.push(gq);
                    quads.push(q);
                } else {
                    cursor_fg.push(gq);
                    cursor_fg.push(q);
                }
            }
        }

        // Row buffers (shaped once per content change).
        let font_family = cfg.font.family.clone();
        let fam = match font_family.trim() {
            "" | "monospace" | "Monospace" => Family::Monospace,
            name => Family::Name(name),
        };
        if win.rows.len() != lines {
            win.rows.clear();
        }
        while win.rows.len() < lines {
            let mut b = Buffer::new(&mut win.font_system, Metrics::new(m.font_px, m.h));
            b.set_monospace_width(Some(m.w));
            b.set_size(Some(w + m.w * 4.0), Some(m.h * 2.0));
            win.rows.push(RowCache { key: u64::MAX, buffer: b });
        }
        for (row, cells) in row_cells.iter().enumerate() {
            let mut hasher = DefaultHasher::new();
            (m.w.to_bits(), m.h.to_bits(), m.font_px.to_bits(), &font_family).hash(&mut hasher);
            let mut text = String::with_capacity(cols);
            let mut spans: Vec<(usize, usize, Rgba, bool, bool)> = Vec::new();
            let mut col = 0;
            while col < cols {
                match &cells[col] {
                    Some(ct) => {
                        let start = text.len();
                        text.push(ct.c);
                        (col, ct.c, ct.color, ct.bold, ct.italic).hash(&mut hasher);
                        match spans.last_mut() {
                            Some(sp) if sp.1 == start && sp.2 == ct.color && sp.3 == ct.bold && sp.4 == ct.italic => sp.1 = text.len(),
                            _ => spans.push((start, text.len(), ct.color, ct.bold, ct.italic)),
                        }
                        // A wide glyph covers the next column.
                        let wide = ct.c.len_utf8() > 1 && row_cells_is_wide(term, offset, row, col);
                        if wide {
                            col += 1;
                        }
                    }
                    None => text.push(' '),
                }
                col += 1;
            }
            let key = hasher.finish();
            let rc = &mut win.rows[row];
            if rc.key == key {
                continue;
            }
            rc.key = key;
            let base = Attrs::new().family(fam);
            let mut rich: Vec<(&str, Attrs)> = Vec::new();
            let mut last = 0;
            for (a, b, color, bold, italic) in &spans {
                if *a > last {
                    rich.push((&text[last..*a], base.clone()));
                }
                let mut at = base.clone().color(gcolor(*color));
                if *bold {
                    at = at.weight(Weight::BOLD);
                }
                if *italic {
                    at = at.style(Style::Italic);
                }
                rich.push((&text[*a..*b], at));
                last = *b;
            }
            if last < text.len() {
                rich.push((&text[last..], base.clone()));
            }
            rc.buffer.set_monospace_width(Some(m.w));
            rc.buffer.set_rich_text(rich, &base, Shaping::Advanced, None);
            rc.buffer.shape_until_scroll(&mut win.font_system, false);
        }

        // Typing animation glyph buffers.
        for (c, bold, italic, ..) in &anim_texts {
            let _ = win.glyph_buffer(&cfg, *c, *bold, *italic);
        }

        // Particles + panel.
        win.particles.step(dt, s);
        let n_back = quads.len() as u32;
        quads.extend(deco);
        quads.extend(cursor_fg);
        win.particles.quads(&mut quads);
        win.panel.step(dt);
        let mut ui_texts: Vec<settings::UiText> = Vec::new();
        win.panel.build(&cfg, (w, h), s, &mut quads, &mut ui_texts);
        let n_total = quads.len() as u32;

        // UI text buffers.
        let frame = win.frame_no;
        for t in &ui_texts {
            let key = (t.text.clone(), t.size.to_bits(), t.bold);
            let fs = &mut win.font_system;
            let entry = win.ui_bufs.entry(key).or_insert_with(|| {
                let mut b = Buffer::new(fs, Metrics::new(t.size, t.size * 1.3));
                b.set_size(Some(t.max_w.max(1.0)), Some(t.size * 1.6));
                b.set_wrap(glyphon::Wrap::None);
                let mut at = Attrs::new().family(Family::SansSerif);
                if t.bold {
                    at = at.weight(Weight::BOLD);
                }
                b.set_text(&t.text, &at, Shaping::Advanced, None);
                b.shape_until_scroll(fs, false);
                (b, frame)
            });
            entry.1 = frame;
        }
        win.ui_bufs.retain(|_, (_, f)| frame.saturating_sub(*f) < 120);

        // ── GPU ──
        win.gpu.upload(&quads);
        win.viewport.update(&win.gpu.queue, Resolution { width: win.gpu.config.width, height: win.gpu.config.height });
        let full = TextBounds { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let mut areas: Vec<TextArea> = win
            .rows
            .iter()
            .enumerate()
            .map(|(row, rc)| TextArea {
                buffer: &rc.buffer,
                left: pad,
                top: pad + row as f32 * m.h,
                scale: 1.0,
                bounds: full,
                default_color: gcolor(cfg.colors.text),
                custom_glyphs: &[],
            })
            .collect();
        for (c, bold, italic, color, x, y, sc, alpha) in &anim_texts {
            let Some(buf) = win.glyph_bufs.get(&(*c, *bold, *italic)) else { continue };
            let mut col = *color;
            col.0[3] = (alpha * 255.0) as u8;
            areas.push(TextArea {
                buffer: buf,
                left: x + m.w * (1.0 - sc) * 0.5,
                top: y + m.h * (1.0 - sc) * 0.5,
                scale: *sc,
                bounds: full,
                default_color: gcolor(col),
                custom_glyphs: &[],
            });
        }
        let _ = win.text.prepare(&win.gpu.device, &win.gpu.queue, &mut win.font_system, &mut win.atlas, &win.viewport, areas, &mut win.swash);

        let ui_areas: Vec<TextArea> = ui_texts
            .iter()
            .filter_map(|t| {
                let (buf, _) = win.ui_bufs.get(&(t.text.clone(), t.size.to_bits(), t.bold))?;
                let tw = buf.layout_runs().map(|r| r.line_w).fold(0.0, f32::max).min(t.max_w);
                let left = if t.align_right { t.x - tw } else { t.x };
                let c = t.color;
                Some(TextArea {
                    buffer: buf,
                    left,
                    top: t.y,
                    scale: 1.0,
                    bounds: TextBounds { left: left as i32, top: 0, right: (left + t.max_w) as i32 + 1, bottom: h as i32 },
                    default_color: GColor::rgba((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, (c[3] * 255.0) as u8),
                    custom_glyphs: &[],
                })
            })
            .collect();
        let _ = win.ui_text.prepare(&win.gpu.device, &win.gpu.queue, &mut win.font_system, &mut win.atlas, &win.viewport, ui_areas, &mut win.swash);

        let frame_tex = match win.gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Lost => {
                if let Ok(surface) = win.gpu.instance.create_surface(win.window.clone()) {
                    win.gpu.surface = surface;
                }
                let (cw, ch) = (win.gpu.config.width, win.gpu.config.height);
                win.gpu.resize(cw, ch);
                win.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                let (cw, ch) = (win.gpu.config.width, win.gpu.config.height);
                win.gpu.resize(cw, ch);
                win.window.request_redraw();
                return;
            }
            _ => {
                win.window.request_redraw();
                return;
            }
        };
        let view = frame_tex.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = win.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("okay-term frame") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("okay-term pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            win.gpu.draw(&mut pass, 0..n_back);
            let _ = win.text.render(&win.atlas, &win.viewport, &mut pass);
            win.gpu.draw(&mut pass, n_back..n_total);
            let _ = win.ui_text.render(&win.atlas, &win.viewport, &mut pass);
        }
        // Debug aid: OKAY_TERM_SNAPSHOT=<file.png> saves one frame ~1.5 s after start.
        let snap = match std::env::var_os("OKAY_TERM_SNAPSHOT") {
            Some(p) if !win.snapshot_done && win.started.elapsed() > Duration::from_millis(1500) => {
                win.snapshot_done = true;
                win.gpu.snapshot(&mut encoder, &frame_tex.texture).map(|s| (s, PathBuf::from(p)))
            }
            _ => None,
        };
        win.gpu.queue.submit(Some(encoder.finish()));
        if let Some((pending, path)) = snap {
            if let Err(e) = win.gpu.save_snapshot(pending, &path) {
                eprintln!("okay-term: snapshot failed: {e}");
            }
        }
        win.window.pre_present_notify();
        win.gpu.queue.present(frame_tex);
        win.atlas.trim();

        let animating = (cfg.cursor.glide && win.cursor_anim.animating())
            || win.particles.active()
            || !win.typing.is_empty()
            || win.panel.animating()
            || win.bell_at.is_some()
            || (!win.snapshot_done && std::env::var_os("OKAY_TERM_SNAPSHOT").is_some());
        if animating {
            win.window.request_redraw();
        }
    }
}

/// Whether the cell at viewport (`row`, `col`) is a wide glyph.
fn row_cells_is_wide(term: &Term<Listener>, offset: i32, row: usize, col: usize) -> bool {
    let line = Line(row as i32 - offset);
    let grid = term.grid();
    if line.0 < -(grid.history_size() as i32) || line.0 >= grid.screen_lines() as i32 || col >= grid.columns() {
        return false;
    }
    grid[line][Column(col)].flags.contains(Flags::WIDE_CHAR)
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.win.is_some() {
            return;
        }
        match self.create_window(event_loop) {
            Ok(w) => self.win = Some(w),
            Err(e) => {
                eprintln!("okay-term: failed to start: {e:#}");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::PtyData => self.drain_pty(event_loop),
            UserEvent::PtyExit => {
                self.drain_pty(event_loop);
                if let Some(w) = self.win.as_mut() {
                    w.exited = true;
                }
                if !self.args.hold {
                    event_loop.exit();
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                let cfg = self.cfg.clone();
                if let Some(w) = self.win.as_mut() {
                    w.gpu.resize(size.width, size.height);
                    w.apply_grid(&cfg);
                    w.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let cfg = self.cfg.clone();
                if let Some(w) = self.win.as_mut() {
                    w.scale = scale_factor as f32;
                    w.remeasure(&cfg);
                    w.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                if let Some(w) = self.win.as_mut() {
                    w.mods = m.state();
                }
            }
            WindowEvent::Focused(f) => {
                if let Some(w) = self.win.as_mut() {
                    w.focused = f;
                    if w.term.mode().contains(TermMode::FOCUS_IN_OUT) {
                        w.write(if f { b"\x1b[I" } else { b"\x1b[O" });
                    }
                    w.blink_epoch = Instant::now();
                    w.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => self.on_key(event_loop, event),
            WindowEvent::MouseInput { state, button, .. } => self.on_mouse_button(event_loop, state, button),
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(position),
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: winit::event::StartCause) {
        // Blink phase flips arrive as timer wake-ups.
        if matches!(cause, winit::event::StartCause::ResumeTimeReached { .. }) && self.cfg.cursor.blink {
            if let Some(w) = &self.win {
                w.window.request_redraw();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.check_config_reload();
        let mut wake = Instant::now() + Duration::from_millis(1000);
        if let Some(w) = &self.win {
            if self.cfg.cursor.blink && w.focused {
                // Next blink phase flip.
                let t = w.blink_epoch.elapsed().as_secs_f32();
                let next = if t < 0.6 { 0.6 - t } else { 0.53 - (t - 0.6) % 0.53 };
                let at = Instant::now() + Duration::from_secs_f32(next.max(0.01));
                if at < wake {
                    wake = at;
                }
            }
            if w.exited && self.args.hold {
                w.window.set_title("Terminal — process exited");
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
    }
}

fn main() {
    let args = parse_args();
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("okay-term: cannot open a display: {e}");
            std::process::exit(1);
        }
    };
    let mut app = App::new(args, event_loop.create_proxy());
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("okay-term: {e}");
        std::process::exit(1);
    }
}
