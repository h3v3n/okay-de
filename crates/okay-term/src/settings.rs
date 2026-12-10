//! In-terminal settings panel (Ctrl+Shift+,): every config option, editable with the
//! keyboard or mouse, applied live and saved to `config.toml`.

use crate::config::{self, BackgroundMode, Config, ParticleMode, Rgba, TypingStyle};
use crate::gpu::Quad;
use winit::{
    event::KeyEvent,
    keyboard::{Key, ModifiersState, NamedKey},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Preset,
    BgMode,
    Opacity,
    Tint,
    Image,
    ImageTint,
    FontFamily,
    FontSize,
    LineHeight,
    Padding,
    CursorShape,
    CursorColor,
    Glide,
    Stiffness,
    Blink,
    Typing,
    Particles,
    Intensity,
    Semantic,
    ThemeFish,
    Text,
    Command,
    Flag,
    Str,
    Path,
    Error,
    Selection,
    Palette(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    OpenConfig,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Header(&'static str),
    Field(Field),
    Action(Action),
}

const PALETTE_NAMES: [&str; 16] = [
    "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White", "Bright Black", "Bright Red", "Bright Green",
    "Bright Yellow", "Bright Blue", "Bright Magenta", "Bright Cyan", "Bright White",
];

pub fn rows() -> Vec<Row> {
    use Field::*;
    let mut r = vec![
        Row::Header("Background"),
        Row::Field(BgMode),
        Row::Field(Opacity),
        Row::Field(Tint),
        Row::Field(Image),
        Row::Field(ImageTint),
        Row::Header("Text"),
        Row::Field(FontFamily),
        Row::Field(FontSize),
        Row::Field(LineHeight),
        Row::Field(Padding),
        Row::Header("Cursor"),
        Row::Field(CursorShape),
        Row::Field(CursorColor),
        Row::Field(Glide),
        Row::Field(Stiffness),
        Row::Field(Blink),
        Row::Header("Effects"),
        Row::Field(Typing),
        Row::Field(Particles),
        Row::Field(Intensity),
        Row::Header("Colors"),
        Row::Field(Preset),
        Row::Field(Semantic),
        Row::Field(ThemeFish),
        Row::Field(Text),
        Row::Field(Command),
        Row::Field(Flag),
        Row::Field(Str),
        Row::Field(Path),
        Row::Field(Error),
        Row::Field(Selection),
        Row::Header("ANSI Palette"),
    ];
    r.extend((0..16).map(|i| Row::Field(Palette(i))));
    r.extend([Row::Header("Config"), Row::Action(Action::OpenConfig), Row::Action(Action::Reset)]);
    r
}

pub enum Value {
    Choice(String),
    Slider { frac: f32, text: String },
    Toggle(bool),
    Color(Rgba),
    Text(String),
}

fn label(f: Field) -> String {
    use Field::*;
    match f {
        Preset => "Theme preset".into(),
        BgMode => "Mode".into(),
        Opacity => "Opacity".into(),
        Tint => "Tint".into(),
        Image => "Image".into(),
        ImageTint => "Image tint".into(),
        FontFamily => "Font family".into(),
        FontSize => "Font size".into(),
        LineHeight => "Line height".into(),
        Padding => "Padding".into(),
        CursorShape => "Shape".into(),
        CursorColor => "Color".into(),
        Glide => "Smooth glide".into(),
        Stiffness => "Glide speed".into(),
        Blink => "Blink".into(),
        Typing => "Typing animation".into(),
        Particles => "Backspace particles".into(),
        Intensity => "Particle intensity".into(),
        Semantic => "Semantic highlighting".into(),
        ThemeFish => "Theme fish syntax colors".into(),
        Text => "Text".into(),
        Command => "Commands".into(),
        Flag => "Flags".into(),
        Str => "Strings".into(),
        Path => "Paths".into(),
        Error => "Errors".into(),
        Selection => "Selection".into(),
        Palette(i) => PALETTE_NAMES[i].into(),
    }
}

fn slider(v: f32, lo: f32, hi: f32, text: String) -> Value {
    Value::Slider { frac: ((v - lo) / (hi - lo)).clamp(0.0, 1.0), text }
}

fn current_preset(cfg: &Config) -> Option<usize> {
    config::presets().iter().position(|(_, c, tint)| *c == cfg.colors && *tint == cfg.background.tint)
}

pub fn value(f: Field, cfg: &Config) -> Value {
    use Field::*;
    match f {
        Preset => Value::Choice(current_preset(cfg).map(|i| config::presets()[i].0.to_string()).unwrap_or_else(|| "Custom".into())),
        BgMode => Value::Choice(
            match cfg.background.mode {
                BackgroundMode::Blur => "Blur",
                BackgroundMode::Image => "Image",
                BackgroundMode::Solid => "Solid",
            }
            .into(),
        ),
        Opacity => slider(cfg.background.opacity, 0.0, 1.0, format!("{:.0}%", cfg.background.opacity * 100.0)),
        Tint => Value::Color(cfg.background.tint),
        Image => Value::Text(if cfg.background.image.is_empty() { "None".into() } else { cfg.background.image.clone() }),
        ImageTint => slider(cfg.background.image_tint_opacity, 0.0, 1.0, format!("{:.0}%", cfg.background.image_tint_opacity * 100.0)),
        FontFamily => Value::Text(cfg.font.family.clone()),
        FontSize => slider(cfg.font.size, 8.0, 32.0, format!("{:.1} px", cfg.font.size)),
        LineHeight => slider(cfg.font.line_height, 1.0, 2.0, format!("{:.2}×", cfg.font.line_height)),
        Padding => slider(cfg.window.padding, 0.0, 40.0, format!("{:.0} px", cfg.window.padding)),
        CursorShape => Value::Choice(
            match cfg.cursor.shape {
                crate::config::CursorShape::Block => "Block",
                crate::config::CursorShape::Beam => "Beam",
                crate::config::CursorShape::Underline => "Underline",
                crate::config::CursorShape::Pill => "Rounded Pill",
            }
            .into(),
        ),
        CursorColor => Value::Color(cfg.cursor.color),
        Glide => Value::Toggle(cfg.cursor.glide),
        Stiffness => slider(cfg.cursor.stiffness, 150.0, 2000.0, format!("{:.0}", cfg.cursor.stiffness)),
        Blink => Value::Toggle(cfg.cursor.blink),
        Typing => Value::Choice(
            match cfg.effects.typing {
                TypingStyle::Off => "Off",
                TypingStyle::Pop => "Pop",
                TypingStyle::Fade => "Fade-in",
            }
            .into(),
        ),
        Particles => Value::Choice(
            match cfg.effects.particles {
                ParticleMode::Off => "Off",
                ParticleMode::Sparks => "Sparks",
                ParticleMode::PixelDust => "Pixel Dust",
                ParticleMode::Ash => "Ash / Dissolve",
            }
            .into(),
        ),
        Intensity => slider(cfg.effects.particle_intensity, 0.25, 3.0, format!("{:.2}×", cfg.effects.particle_intensity)),
        Semantic => Value::Toggle(cfg.colors.semantic),
        ThemeFish => Value::Toggle(cfg.shell.theme_fish),
        Text => Value::Color(cfg.colors.text),
        Command => Value::Color(cfg.colors.command),
        Flag => Value::Color(cfg.colors.flag),
        Str => Value::Color(cfg.colors.string),
        Path => Value::Color(cfg.colors.path),
        Error => Value::Color(cfg.colors.error),
        Selection => Value::Color(cfg.colors.selection),
        Palette(i) => Value::Color(cfg.colors.palette[i]),
    }
}

fn color_mut(f: Field, cfg: &mut Config) -> Option<&mut Rgba> {
    use Field::*;
    Some(match f {
        Tint => &mut cfg.background.tint,
        CursorColor => &mut cfg.cursor.color,
        Text => &mut cfg.colors.text,
        Command => &mut cfg.colors.command,
        Flag => &mut cfg.colors.flag,
        Str => &mut cfg.colors.string,
        Path => &mut cfg.colors.path,
        Error => &mut cfg.colors.error,
        Selection => &mut cfg.colors.selection,
        Palette(i) => &mut cfg.colors.palette[i],
        _ => return None,
    })
}

fn cycle<T: Copy + PartialEq>(items: &[T], cur: T, dir: i32) -> T {
    let i = items.iter().position(|x| *x == cur).unwrap_or(0) as i32;
    items[(i + dir).rem_euclid(items.len() as i32) as usize]
}

fn step(v: &mut f32, dir: i32, step: f32, lo: f32, hi: f32) {
    *v = ((*v + dir as f32 * step) / step).round() * step;
    *v = v.clamp(lo, hi);
}

/// Adjusts `f` by one step in `dir` (±1). `fine` (Shift) changes colour lightness
/// instead of hue. Returns whether the config changed.
pub fn adjust(f: Field, cfg: &mut Config, dir: i32, fine: bool) -> bool {
    use Field::*;
    let before = cfg.clone();
    match f {
        Preset => {
            let presets = config::presets();
            let next = match current_preset(cfg) {
                Some(i) => (i as i32 + dir).rem_euclid(presets.len() as i32) as usize,
                None => 0,
            };
            cfg.colors = presets[next].1.clone();
            cfg.background.tint = presets[next].2;
        }
        BgMode => {
            cfg.background.mode = cycle(&[BackgroundMode::Blur, BackgroundMode::Image, BackgroundMode::Solid], cfg.background.mode, dir)
        }
        Opacity => step(&mut cfg.background.opacity, dir, 0.05, 0.0, 1.0),
        ImageTint => step(&mut cfg.background.image_tint_opacity, dir, 0.05, 0.0, 1.0),
        FontSize => step(&mut cfg.font.size, dir, 0.5, 8.0, 32.0),
        LineHeight => step(&mut cfg.font.line_height, dir, 0.02, 1.0, 2.0),
        Padding => step(&mut cfg.window.padding, dir, 1.0, 0.0, 40.0),
        CursorShape => {
            cfg.cursor.shape = cycle(
                &[crate::config::CursorShape::Block, crate::config::CursorShape::Beam, crate::config::CursorShape::Underline, crate::config::CursorShape::Pill],
                cfg.cursor.shape,
                dir,
            )
        }
        Glide => cfg.cursor.glide = !cfg.cursor.glide,
        Stiffness => step(&mut cfg.cursor.stiffness, dir, 50.0, 150.0, 2000.0),
        Blink => cfg.cursor.blink = !cfg.cursor.blink,
        Typing => cfg.effects.typing = cycle(&[TypingStyle::Off, TypingStyle::Pop, TypingStyle::Fade], cfg.effects.typing, dir),
        Particles => {
            cfg.effects.particles = cycle(
                &[ParticleMode::Off, ParticleMode::Sparks, ParticleMode::PixelDust, ParticleMode::Ash],
                cfg.effects.particles,
                dir,
            )
        }
        Intensity => step(&mut cfg.effects.particle_intensity, dir, 0.25, 0.25, 3.0),
        Semantic => cfg.colors.semantic = !cfg.colors.semantic,
        ThemeFish => cfg.shell.theme_fish = !cfg.shell.theme_fish,
        Image | FontFamily => {}
        _ => {
            if let Some(c) = color_mut(f, cfg) {
                let (h, s, l) = c.to_hsl();
                let a = c.0[3];
                *c = if fine {
                    Rgba::from_hsl(h, s, l + dir as f32 * 0.04, a)
                } else if s < 0.04 {
                    // Grey: give it some saturation so hue changes are visible.
                    Rgba::from_hsl(h + dir as f32 * 10.0, 0.35, l, a)
                } else {
                    Rgba::from_hsl(h + dir as f32 * 10.0, s, l, a)
                };
            }
        }
    }
    *cfg != before
}

/// Sets a slider to a fraction (mouse drag).
fn set_fraction(f: Field, cfg: &mut Config, frac: f32) -> bool {
    use Field::*;
    let before = cfg.clone();
    let lerp = |lo: f32, hi: f32, st: f32| ((lo + (hi - lo) * frac.clamp(0.0, 1.0)) / st).round() * st;
    match f {
        Opacity => cfg.background.opacity = lerp(0.0, 1.0, 0.01),
        ImageTint => cfg.background.image_tint_opacity = lerp(0.0, 1.0, 0.01),
        FontSize => cfg.font.size = lerp(8.0, 32.0, 0.5),
        LineHeight => cfg.font.line_height = lerp(1.0, 2.0, 0.02),
        Padding => cfg.window.padding = lerp(0.0, 40.0, 1.0),
        Stiffness => cfg.cursor.stiffness = lerp(150.0, 2000.0, 10.0),
        Intensity => cfg.effects.particle_intensity = lerp(0.25, 3.0, 0.05),
        _ => {}
    }
    *cfg != before
}

fn edit_text(f: Field, cfg: &Config) -> Option<String> {
    match f {
        Field::Image => Some(cfg.background.image.clone()),
        Field::FontFamily => Some(cfg.font.family.clone()),
        _ => match value(f, cfg) {
            Value::Color(c) => Some(c.to_hex()),
            _ => None,
        },
    }
}

/// Applies an edited text value. Returns an error message for invalid input.
fn commit_text(f: Field, cfg: &mut Config, text: &str) -> Result<(), String> {
    match f {
        Field::Image => {
            cfg.background.image = text.trim().to_string();
            if !cfg.background.image.is_empty() {
                cfg.background.mode = BackgroundMode::Image;
            }
            Ok(())
        }
        Field::FontFamily => {
            cfg.font.family = if text.trim().is_empty() { "monospace".into() } else { text.trim().to_string() };
            Ok(())
        }
        _ => {
            let c = Rgba::parse(text).ok_or_else(|| format!("“{text}” is not a colour (#rrggbb or #rrggbbaa)"))?;
            if let Some(slot) = color_mut(f, cfg) {
                *slot = c;
            }
            Ok(())
        }
    }
}

pub enum Outcome {
    None,
    /// The config changed: apply + save.
    Changed,
    Close,
    Run(Action),
    /// Only the panel's own visual state changed.
    Redraw,
}

#[derive(Clone, Copy)]
enum HitKind {
    Row,
    Dec,
    Inc,
    Track { x0: f32, w: f32 },
    Toggle,
    Edit,
    Close,
}

/// Text drawn by the panel; the renderer shapes these with glyphon.
pub struct UiText {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub color: [f32; 4],
    pub bold: bool,
    pub align_right: bool,
    pub max_w: f32,
}

#[derive(Default)]
pub struct Panel {
    pub open: bool,
    rows: Vec<Row>,
    selected: usize,
    scroll: f32,
    editing: Option<String>,
    pub message: Option<String>,
    hits: Vec<([f32; 4], usize, HitKind)>,
    dragging: Option<usize>,
    /// 0 → 1 open animation.
    pub anim: f32,
}

impl Panel {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.rows = rows();
            if !matches!(self.rows.get(self.selected), Some(Row::Field(_) | Row::Action(_))) {
                self.selected = 1;
            }
            self.editing = None;
            self.message = None;
        }
    }

    pub fn animating(&self) -> bool {
        (self.open && self.anim < 1.0) || (!self.open && self.anim > 0.0)
    }

    pub fn step(&mut self, dt: f32) {
        let target = if self.open { 1.0 } else { 0.0 };
        let speed = dt / 0.16;
        self.anim = if self.anim < target { (self.anim + speed).min(1.0) } else { (self.anim - speed).max(0.0) };
    }

    pub fn visible(&self) -> bool {
        self.open || self.anim > 0.0
    }

    fn move_sel(&mut self, dir: i32) {
        let n = self.rows.len() as i32;
        let mut i = self.selected as i32;
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if !matches!(self.rows[i as usize], Row::Header(_)) {
                break;
            }
        }
        self.selected = i as usize;
    }

    fn activate(&mut self, cfg: &mut Config, idx: usize) -> Outcome {
        match self.rows.get(idx).copied() {
            Some(Row::Field(f)) => {
                if let Some(t) = edit_text(f, cfg) {
                    self.editing = Some(t);
                    Outcome::Redraw
                } else if adjust(f, cfg, 1, false) {
                    Outcome::Changed
                } else {
                    Outcome::None
                }
            }
            Some(Row::Action(a)) => Outcome::Run(a),
            _ => Outcome::None,
        }
    }

    pub fn paste(&mut self, text: &str) -> Outcome {
        match &mut self.editing {
            Some(buf) => {
                buf.push_str(text.lines().next().unwrap_or(""));
                Outcome::Redraw
            }
            None => Outcome::None,
        }
    }

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState, cfg: &mut Config) -> Outcome {
        if let Some(buf) = &mut self.editing {
            match &ev.logical_key {
                Key::Named(NamedKey::Escape) => self.editing = None,
                Key::Named(NamedKey::Enter) => {
                    let text = self.editing.take().unwrap_or_default();
                    if let Some(Row::Field(f)) = self.rows.get(self.selected).copied() {
                        let before = cfg.clone();
                        match commit_text(f, cfg, &text) {
                            Ok(()) => {
                                self.message = None;
                                return if *cfg != before { Outcome::Changed } else { Outcome::Redraw };
                            }
                            Err(e) => self.message = Some(e),
                        }
                    }
                }
                Key::Named(NamedKey::Backspace) => {
                    if mods.control_key() {
                        buf.clear();
                    } else {
                        buf.pop();
                    }
                }
                _ => {
                    if let Some(t) = ev.text.as_ref().filter(|_| !mods.control_key()) {
                        buf.extend(t.chars().filter(|c| !c.is_control()));
                    }
                }
            }
            return Outcome::Redraw;
        }
        let fine = mods.shift_key();
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => Outcome::Close,
            Key::Named(NamedKey::ArrowUp) => {
                self.move_sel(-1);
                Outcome::Redraw
            }
            Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::Tab) => {
                self.move_sel(if fine && matches!(ev.logical_key, Key::Named(NamedKey::Tab)) { -1 } else { 1 });
                Outcome::Redraw
            }
            Key::Named(NamedKey::PageUp) => {
                for _ in 0..8 {
                    self.move_sel(-1);
                }
                Outcome::Redraw
            }
            Key::Named(NamedKey::PageDown) => {
                for _ in 0..8 {
                    self.move_sel(1);
                }
                Outcome::Redraw
            }
            Key::Named(k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight)) => {
                let dir = if *k == NamedKey::ArrowLeft { -1 } else { 1 };
                match self.rows.get(self.selected).copied() {
                    Some(Row::Field(f)) if adjust(f, cfg, dir, fine) => Outcome::Changed,
                    _ => Outcome::None,
                }
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => self.activate(cfg, self.selected),
            _ => Outcome::None,
        }
    }

    pub fn scroll_by(&mut self, dy: f32) -> Outcome {
        self.scroll = (self.scroll - dy).max(0.0);
        Outcome::Redraw
    }

    /// Mouse press at `pos`; `None` = outside the panel (closes it).
    pub fn press(&mut self, pos: (f32, f32), cfg: &mut Config) -> Outcome {
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, _, _)| pos.0 >= r[0] && pos.0 < r[0] + r[2] && pos.1 >= r[1] && pos.1 < r[1] + r[3])
            .map(|(_, i, k)| (*i, *k));
        let Some((idx, kind)) = hit else { return Outcome::Close };
        if !matches!(kind, HitKind::Close) {
            self.selected = idx;
            self.editing = None;
        }
        let field = match self.rows.get(idx) {
            Some(Row::Field(f)) => Some(*f),
            _ => None,
        };
        match (kind, field) {
            (HitKind::Close, _) => Outcome::Close,
            (HitKind::Dec, Some(f)) if adjust(f, cfg, -1, false) => Outcome::Changed,
            (HitKind::Inc, Some(f)) if adjust(f, cfg, 1, false) => Outcome::Changed,
            (HitKind::Toggle, Some(f)) if adjust(f, cfg, 1, false) => Outcome::Changed,
            (HitKind::Track { x0, w }, Some(f)) => {
                self.dragging = Some(idx);
                if set_fraction(f, cfg, (pos.0 - x0) / w) {
                    Outcome::Changed
                } else {
                    Outcome::Redraw
                }
            }
            (HitKind::Edit, _) => self.activate(cfg, idx),
            (HitKind::Row, _) if matches!(self.rows.get(idx), Some(Row::Action(_))) => self.activate(cfg, idx),
            _ => Outcome::Redraw,
        }
    }

    pub fn drag(&mut self, pos: (f32, f32), cfg: &mut Config) -> Outcome {
        let Some(idx) = self.dragging else { return Outcome::None };
        let Some(Row::Field(f)) = self.rows.get(idx).copied() else { return Outcome::None };
        let track = self.hits.iter().find_map(|(_, i, k)| match k {
            HitKind::Track { x0, w } if *i == idx => Some((*x0, *w)),
            _ => None,
        });
        match track {
            Some((x0, w)) if set_fraction(f, cfg, (pos.0 - x0) / w) => Outcome::Changed,
            _ => Outcome::None,
        }
    }

    pub fn release(&mut self) {
        self.dragging = None;
    }

    /// Lays out the panel: background quads (drawn over the terminal) and texts.
    pub fn build(&mut self, cfg: &Config, win: (f32, f32), s: f32, quads: &mut Vec<Quad>, texts: &mut Vec<UiText>) {
        self.hits.clear();
        if !self.visible() {
            return;
        }
        if self.rows.is_empty() {
            self.rows = rows();
        }
        let ease = 1.0 - (1.0 - self.anim).powi(3);
        let alpha = ease;
        // Dim the terminal behind.
        quads.push(Quad::fill(0.0, 0.0, win.0, win.1, [0.0, 0.0, 0.0, 0.35 * alpha], 0.0));

        let pw = (540.0 * s).min(win.0 - 24.0 * s).max(200.0 * s);
        let ph = (win.1 - 36.0 * s).max(160.0 * s);
        let px = (win.0 - pw) * 0.5;
        let py = (win.1 - ph) * 0.5 + (1.0 - ease) * 18.0 * s;
        let radius = 16.0 * s;
        let accent = cfg.cursor.color;
        let fg = [0.93, 0.94, 0.96, alpha];
        let dim = [0.62, 0.64, 0.70, alpha];

        quads.push(Quad::soft(px, py + 8.0 * s, pw, ph, [0.0, 0.0, 0.0, 0.45 * alpha], radius, 22.0 * s));
        quads.push(Quad::fill(px, py, pw, ph, [0.105, 0.11, 0.135, 0.96 * alpha], radius));
        quads.push(Quad::ring(px, py, pw, ph, [1.0, 1.0, 1.0, 0.09 * alpha], radius, 1.0 * s.max(1.0)));

        let head_h = 62.0 * s;
        texts.push(UiText { text: "Terminal Settings".into(), x: px + 22.0 * s, y: py + 16.0 * s, size: 17.0 * s, color: fg, bold: true, align_right: false, max_w: pw });
        texts.push(UiText {
            text: format!("Saved to {}", config::config_path().display()).replace(&config::home_dir().display().to_string(), "~"),
            x: px + 22.0 * s,
            y: py + 39.0 * s,
            size: 11.0 * s,
            color: dim,
            bold: false,
            align_right: false,
            max_w: pw - 44.0 * s,
        });
        // Close button.
        let cb = 24.0 * s;
        let (cx, cy) = (px + pw - 18.0 * s - cb, py + 16.0 * s);
        quads.push(Quad::fill(cx, cy, cb, cb, [1.0, 1.0, 1.0, 0.08 * alpha], cb * 0.5));
        texts.push(UiText { text: "✕".into(), x: cx + cb * 0.5 + 5.0 * s, y: cy + 3.5 * s, size: 12.0 * s, color: dim, bold: false, align_right: true, max_w: cb });
        self.hits.push(([cx, cy, cb, cb], 0, HitKind::Close));

        // Body.
        let foot_h = 34.0 * s;
        let body_top = py + head_h;
        let body_h = ph - head_h - foot_h;
        quads.push(Quad::fill(px + 14.0 * s, body_top - 1.0 * s, pw - 28.0 * s, 1.0 * s.max(1.0), [1.0, 1.0, 1.0, 0.07 * alpha], 0.0));
        let row_h = 32.0 * s;
        let header_h = 30.0 * s;
        let heights: Vec<f32> = self.rows.iter().map(|r| if matches!(r, Row::Header(_)) { header_h } else { row_h }).collect();
        let total: f32 = heights.iter().sum::<f32>() + 8.0 * s;
        // Keep the selection visible.
        let sel_top: f32 = heights[..self.selected].iter().sum();
        let sel_bottom = sel_top + heights[self.selected];
        if sel_top - self.scroll < 0.0 {
            self.scroll = sel_top - header_h;
        }
        if sel_bottom - self.scroll > body_h {
            self.scroll = sel_bottom - body_h + 6.0 * s;
        }
        self.scroll = self.scroll.clamp(0.0, (total - body_h).max(0.0));

        let mut y = body_top + 4.0 * s - self.scroll;
        let lx = px + 22.0 * s;
        let rx = px + pw - 22.0 * s;
        for (idx, row) in self.rows.clone().iter().enumerate() {
            let h = heights[idx];
            // Only fully visible rows are drawn, so nothing spills over header/footer.
            let visible = y >= body_top - 0.5 && y + h <= body_top + body_h + 0.5;
            if visible {
                match row {
                    Row::Header(t) => {
                        texts.push(UiText {
                            text: t.to_uppercase(),
                            x: lx,
                            y: y + 12.0 * s,
                            size: 10.5 * s,
                            color: [accent.f32()[0], accent.f32()[1], accent.f32()[2], 0.9 * alpha],
                            bold: true,
                            align_right: false,
                            max_w: pw,
                        });
                    }
                    Row::Field(f) => {
                        let sel = idx == self.selected;
                        if sel {
                            quads.push(Quad::fill(px + 10.0 * s, y + 1.0 * s, pw - 20.0 * s, h - 2.0 * s, accent.with_alpha_f(0.16 * alpha), 8.0 * s));
                        }
                        self.hits.push(([px, y, pw, h], idx, HitKind::Row));
                        let ty = y + (h - 13.0 * s) * 0.5 - 1.0 * s;
                        texts.push(UiText { text: label(*f), x: lx, y: ty, size: 13.0 * s, color: fg, bold: false, align_right: false, max_w: pw * 0.45 });
                        self.build_value(*f, cfg, idx, sel, (rx, y, h, pw), s, alpha, quads, texts);
                    }
                    Row::Action(a) => {
                        let sel = idx == self.selected;
                        let bw = pw - 44.0 * s;
                        let bg = if sel { accent.with_alpha_f(0.28 * alpha) } else { [1.0, 1.0, 1.0, 0.06 * alpha] };
                        quads.push(Quad::fill(lx, y + 3.0 * s, bw, h - 6.0 * s, bg, 8.0 * s));
                        let t = match a {
                            Action::OpenConfig => "Open config file in editor",
                            Action::Reset => "Reset all settings to defaults",
                        };
                        texts.push(UiText { text: t.into(), x: lx + 12.0 * s, y: y + (h - 13.0 * s) * 0.5 - 1.0 * s, size: 13.0 * s, color: fg, bold: false, align_right: false, max_w: bw });
                        self.hits.push(([lx, y + 3.0 * s, bw, h - 6.0 * s], idx, HitKind::Row));
                    }
                }
            }
            y += h;
        }

        // Footer.
        let fy = py + ph - foot_h;
        quads.push(Quad::fill(px + 14.0 * s, fy, pw - 28.0 * s, 1.0 * s.max(1.0), [1.0, 1.0, 1.0, 0.07 * alpha], 0.0));
        let (hint, color) = match (&self.message, &self.editing) {
            (Some(m), _) => (m.clone(), [1.0, 0.45, 0.45, alpha]),
            (None, Some(_)) => ("Type a value · Enter to apply · Esc to cancel".to_string(), dim),
            _ => ("↑↓ select · ←→ adjust (Shift: lightness) · Enter edit · Esc close".to_string(), dim),
        };
        texts.push(UiText { text: hint, x: px + 22.0 * s, y: fy + 10.0 * s, size: 11.0 * s, color, bold: false, align_right: false, max_w: pw - 44.0 * s });
    }

    #[allow(clippy::too_many_arguments)]
    fn build_value(&mut self, f: Field, cfg: &Config, idx: usize, sel: bool, (rx, y, h, pw): (f32, f32, f32, f32), s: f32, alpha: f32, quads: &mut Vec<Quad>, texts: &mut Vec<UiText>) {
        let fg = [0.93, 0.94, 0.96, alpha];
        let dim = [0.66, 0.68, 0.74, alpha];
        let accent = cfg.cursor.color;
        let ty = y + (h - 13.0 * s) * 0.5 - 1.0 * s;
        let editing = sel && self.editing.is_some();
        if editing {
            let text = format!("{}▏", self.editing.as_deref().unwrap_or(""));
            let bw = pw * 0.5;
            quads.push(Quad::fill(rx - bw, y + 4.0 * s, bw, h - 8.0 * s, [0.0, 0.0, 0.0, 0.35 * alpha], 6.0 * s));
            quads.push(Quad::ring(rx - bw, y + 4.0 * s, bw, h - 8.0 * s, accent.with_alpha_f(0.8 * alpha), 6.0 * s, 1.5 * s));
            texts.push(UiText { text, x: rx - 8.0 * s, y: ty, size: 12.5 * s, color: fg, bold: false, align_right: true, max_w: bw - 16.0 * s });
            return;
        }
        match value(f, cfg) {
            Value::Choice(t) => {
                let aw = 18.0 * s;
                texts.push(UiText { text: "›".into(), x: rx, y: ty - 1.0 * s, size: 15.0 * s, color: dim, bold: true, align_right: true, max_w: aw });
                texts.push(UiText { text: t, x: rx - aw, y: ty, size: 13.0 * s, color: fg, bold: false, align_right: true, max_w: pw * 0.4 });
                let vw = 150.0 * s;
                texts.push(UiText { text: "‹".into(), x: rx - aw - vw, y: ty - 1.0 * s, size: 15.0 * s, color: dim, bold: true, align_right: false, max_w: aw });
                self.hits.push(([rx - aw - vw - 4.0 * s, y, (vw + aw) * 0.5, h], idx, HitKind::Dec));
                self.hits.push(([rx - (vw + aw) * 0.5 - 4.0 * s, y, (vw + aw) * 0.5 + 8.0 * s, h], idx, HitKind::Inc));
            }
            Value::Slider { frac, text } => {
                let tw = 150.0 * s;
                let th = 4.0 * s;
                let tx = rx - tw;
                let tyy = y + h * 0.5 - th * 0.5;
                quads.push(Quad::fill(tx, tyy, tw, th, [1.0, 1.0, 1.0, 0.14 * alpha], th * 0.5));
                quads.push(Quad::fill(tx, tyy, tw * frac, th, accent.with_alpha_f(alpha), th * 0.5));
                let kr = 7.0 * s;
                quads.push(Quad::soft(tx + tw * frac - kr, y + h * 0.5 - kr + 1.0 * s, kr * 2.0, kr * 2.0, [0.0, 0.0, 0.0, 0.35 * alpha], kr, 2.0 * s));
                quads.push(Quad::fill(tx + tw * frac - kr, y + h * 0.5 - kr, kr * 2.0, kr * 2.0, [0.97, 0.97, 0.98, alpha], kr));
                texts.push(UiText { text, x: tx - 12.0 * s, y: ty, size: 12.5 * s, color: dim, bold: false, align_right: true, max_w: 90.0 * s });
                self.hits.push(([tx - kr, y, tw + kr * 2.0, h], idx, HitKind::Track { x0: tx, w: tw }));
            }
            Value::Toggle(on) => {
                let (sw, sh) = (36.0 * s, 20.0 * s);
                let (sx, sy) = (rx - sw, y + (h - sh) * 0.5);
                let bg = if on { accent.with_alpha_f(alpha) } else { [1.0, 1.0, 1.0, 0.16 * alpha] };
                quads.push(Quad::fill(sx, sy, sw, sh, bg, sh * 0.5));
                let kd = sh - 4.0 * s;
                let kx = if on { sx + sw - kd - 2.0 * s } else { sx + 2.0 * s };
                quads.push(Quad::fill(kx, sy + 2.0 * s, kd, kd, [1.0, 1.0, 1.0, alpha], kd * 0.5));
                self.hits.push(([sx - 8.0 * s, y, sw + 16.0 * s, h], idx, HitKind::Toggle));
            }
            Value::Color(c) => {
                let sz = 18.0 * s;
                let (sx, sy) = (rx - sz, y + (h - sz) * 0.5);
                // Checkerboard hint for translucent colours.
                if c.0[3] < 255 {
                    quads.push(Quad::fill(sx, sy, sz, sz, [0.8, 0.8, 0.8, alpha], 5.0 * s));
                    quads.push(Quad::fill(sx, sy, sz * 0.5, sz * 0.5, [0.55, 0.55, 0.55, alpha], 2.0 * s));
                    quads.push(Quad::fill(sx + sz * 0.5, sy + sz * 0.5, sz * 0.5, sz * 0.5, [0.55, 0.55, 0.55, alpha], 2.0 * s));
                }
                let mut col = c.f32();
                col[3] *= alpha;
                quads.push(Quad::fill(sx, sy, sz, sz, col, 5.0 * s));
                quads.push(Quad::ring(sx, sy, sz, sz, [1.0, 1.0, 1.0, 0.25 * alpha], 5.0 * s, 1.0 * s));
                texts.push(UiText { text: c.to_hex(), x: sx - 10.0 * s, y: ty, size: 12.5 * s, color: dim, bold: false, align_right: true, max_w: 100.0 * s });
                self.hits.push(([sx - 110.0 * s, y, 110.0 * s + sz, h], idx, HitKind::Edit));
            }
            Value::Text(t) => {
                texts.push(UiText { text: t, x: rx, y: ty, size: 12.5 * s, color: dim, bold: false, align_right: true, max_w: pw * 0.5 });
                self.hits.push(([rx - pw * 0.5, y, pw * 0.5, h], idx, HitKind::Edit));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjust_every_field() {
        let mut cfg = Config::default();
        for row in rows() {
            if let Row::Field(f) = row {
                let _ = adjust(f, &mut cfg, 1, false);
                let _ = adjust(f, &mut cfg, -1, true);
                let _ = value(f, &cfg);
            }
        }
        cfg.sanitize();
        assert!(adjust(Field::CursorShape, &mut cfg, 1, false));
        assert!(commit_text(Field::Command, &mut cfg, "#123456").is_ok());
        assert_eq!(cfg.colors.command, Rgba::rgb(0x12, 0x34, 0x56));
        assert!(commit_text(Field::Command, &mut cfg, "nope").is_err());
    }
}
