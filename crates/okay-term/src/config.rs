//! `~/.config/okay-term/config.toml`: every visual and behavioural option of the terminal.
//!
//! Missing keys fall back to defaults (`#[serde(default)]` everywhere), so a partial file
//! is valid. The file is written back by the in-app settings panel and hot-reloaded when
//! edited by hand.

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::{
    path::PathBuf,
    time::SystemTime,
};

/// An sRGB colour with straight alpha, written as `#rrggbb` or `#rrggbbaa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b, 255])
    }

    pub fn parse(s: &str) -> Option<Self> {
        let h = s.trim().trim_start_matches('#');
        let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        let nib = |i: usize| u8::from_str_radix(h.get(i..i + 1)?, 16).ok().map(|v| v * 17);
        match h.len() {
            3 => Some(Self([nib(0)?, nib(1)?, nib(2)?, 255])),
            6 => Some(Self([byte(0)?, byte(2)?, byte(4)?, 255])),
            8 => Some(Self([byte(0)?, byte(2)?, byte(4)?, byte(6)?])),
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        let [r, g, b, a] = self.0;
        if a == 255 {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        }
    }

    /// Straight-alpha floats in 0..1.
    pub fn f32(self) -> [f32; 4] {
        self.0.map(|c| c as f32 / 255.0)
    }

    pub fn with_alpha_f(self, a: f32) -> [f32; 4] {
        let [r, g, b, _] = self.f32();
        [r, g, b, a.clamp(0.0, 1.0)]
    }

    pub fn mix(self, other: Rgba, t: f32) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        let mut out = [0u8; 4];
        for i in 0..4 {
            out[i] = (self.0[i] as f32 + (other.0[i] as f32 - self.0[i] as f32) * t).round() as u8;
        }
        Rgba(out)
    }

    pub fn luminance(self) -> f32 {
        let [r, g, b, _] = self.f32();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    pub fn to_hsl(self) -> (f32, f32, f32) {
        let [r, g, b, _] = self.f32();
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) / 2.0;
        if (max - min).abs() < 1e-6 {
            return (0.0, 0.0, l);
        }
        let d = max - min;
        let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
        let h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        (h * 60.0, s, l)
    }

    pub fn from_hsl(h: f32, s: f32, l: f32, a: u8) -> Rgba {
        let h = h.rem_euclid(360.0) / 360.0;
        let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
        if s <= 0.0 {
            let v = (l * 255.0).round() as u8;
            return Rgba([v, v, v, a]);
        }
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        let hue = |mut t: f32| {
            t = t.rem_euclid(1.0);
            let v = if t < 1.0 / 6.0 {
                p + (q - p) * 6.0 * t
            } else if t < 0.5 {
                q
            } else if t < 2.0 / 3.0 {
                p + (q - p) * (2.0 / 3.0 - t) * 6.0
            } else {
                p
            };
            (v * 255.0).round().clamp(0.0, 255.0) as u8
        };
        Rgba([hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0), a])
    }
}

impl Serialize for Rgba {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgba {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Rgba::parse(&s).ok_or_else(|| de::Error::custom(format!("invalid colour {s:?} (expected #rrggbb or #rrggbbaa)")))
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum BackgroundMode {
    /// Translucent tint over the compositor's frosted blur.
    Blur,
    /// A picture with a tint overlay.
    Image,
    /// Plain tint colour (opacity still applies, no blur).
    Solid,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CursorShape {
    Block,
    Beam,
    Underline,
    Pill,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TypingStyle {
    Off,
    Pop,
    Fade,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ParticleMode {
    Off,
    Sparks,
    PixelDust,
    Ash,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ShellConfig {
    /// Program to run; empty = auto-detect (`/usr/bin/fish`, `$SHELL`, bash, sh).
    pub program: String,
    pub args: Vec<String>,
    /// Push the semantic colours into fish's own syntax highlighter (`fish_color_*`).
    pub theme_fish: bool,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self { program: String::new(), args: Vec::new(), theme_fish: true }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct FontConfig {
    /// Font family name; "monospace" uses the system's default monospace face.
    pub family: String,
    pub size: f32,
    /// Line height as a multiple of the font size.
    pub line_height: f32,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self { family: "monospace".into(), size: 14.0, line_height: 1.28 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct WindowConfig {
    pub columns: u16,
    pub lines: u16,
    pub padding: f32,
    pub scrollback: usize,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self { columns: 96, lines: 28, padding: 14.0, scrollback: 10_000 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct BackgroundConfig {
    pub mode: BackgroundMode,
    /// Opacity of the tint layer in blur/solid mode (0 = fully see-through).
    pub opacity: f32,
    pub tint: Rgba,
    /// Image path for `mode = "image"` (`~` is expanded).
    pub image: String,
    /// Opacity of the tint drawn over the image.
    pub image_tint_opacity: f32,
}

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            mode: BackgroundMode::Blur,
            opacity: 0.78,
            tint: Rgba::rgb(0x16, 0x17, 0x1d),
            image: String::new(),
            image_tint_opacity: 0.55,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ColorsConfig {
    /// Default text colour.
    pub text: Rgba,
    pub command: Rgba,
    pub flag: Rgba,
    pub string: Rgba,
    pub path: Rgba,
    pub error: Rgba,
    pub selection: Rgba,
    /// Highlight commands/flags/strings/paths/errors in uncoloured output and prompts.
    pub semantic: bool,
    /// ANSI colours 0–15 (normal then bright).
    pub palette: Vec<Rgba>,
}

pub const DEFAULT_PALETTE: [Rgba; 16] = [
    Rgba::rgb(0x2a, 0x2c, 0x35),
    Rgba::rgb(0xff, 0x6b, 0x6b),
    Rgba::rgb(0x6b, 0xdb, 0x8f),
    Rgba::rgb(0xf5, 0xc5, 0x6b),
    Rgba::rgb(0x6b, 0xa8, 0xff),
    Rgba::rgb(0xc6, 0x8c, 0xff),
    Rgba::rgb(0x5f, 0xd7, 0xe0),
    Rgba::rgb(0xd8, 0xdc, 0xe6),
    Rgba::rgb(0x5c, 0x61, 0x70),
    Rgba::rgb(0xff, 0x8f, 0x8f),
    Rgba::rgb(0x8f, 0xec, 0xab),
    Rgba::rgb(0xff, 0xd9, 0x8f),
    Rgba::rgb(0x8f, 0xc0, 0xff),
    Rgba::rgb(0xd9, 0xae, 0xff),
    Rgba::rgb(0x8f, 0xea, 0xf0),
    Rgba::rgb(0xff, 0xff, 0xff),
];

impl Default for ColorsConfig {
    fn default() -> Self {
        Self {
            text: Rgba::rgb(0xe6, 0xe8, 0xef),
            command: Rgba::rgb(0x7a, 0xd7, 0xa0),
            flag: Rgba::rgb(0x8f, 0xb8, 0xff),
            string: Rgba::rgb(0xf5, 0xc8, 0x7a),
            path: Rgba::rgb(0x7f, 0xdb, 0xe6),
            error: Rgba::rgb(0xff, 0x6b, 0x6b),
            selection: Rgba([0x5a, 0x8d, 0xff, 0x66]),
            semantic: true,
            palette: DEFAULT_PALETTE.to_vec(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct CursorConfig {
    pub shape: CursorShape,
    pub color: Rgba,
    /// Spring-animated movement between cells.
    pub glide: bool,
    /// Spring stiffness (higher = snappier). 200–2000.
    pub stiffness: f32,
    pub blink: bool,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self { shape: CursorShape::Block, color: Rgba::rgb(0xff, 0x9f, 0x43), glide: true, stiffness: 700.0, blink: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct EffectsConfig {
    pub typing: TypingStyle,
    pub particles: ParticleMode,
    /// Particle amount multiplier, 0.25–3.
    pub particle_intensity: f32,
}

impl Default for EffectsConfig {
    fn default() -> Self {
        Self { typing: TypingStyle::Pop, particles: ParticleMode::Sparks, particle_intensity: 1.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Config {
    pub shell: ShellConfig,
    pub font: FontConfig,
    pub window: WindowConfig,
    pub background: BackgroundConfig,
    pub colors: ColorsConfig,
    pub cursor: CursorConfig,
    pub effects: EffectsConfig,
}

impl Config {
    /// Clamps numeric ranges and repairs the palette length after loading/editing.
    pub fn sanitize(&mut self) {
        self.font.size = self.font.size.clamp(6.0, 72.0);
        self.font.line_height = self.font.line_height.clamp(0.9, 2.5);
        if self.font.family.trim().is_empty() {
            self.font.family = "monospace".into();
        }
        self.window.padding = self.window.padding.clamp(0.0, 64.0);
        self.window.columns = self.window.columns.clamp(20, 500);
        self.window.lines = self.window.lines.clamp(5, 300);
        self.window.scrollback = self.window.scrollback.min(200_000);
        self.background.opacity = self.background.opacity.clamp(0.0, 1.0);
        self.background.image_tint_opacity = self.background.image_tint_opacity.clamp(0.0, 1.0);
        self.cursor.stiffness = self.cursor.stiffness.clamp(100.0, 3000.0);
        self.effects.particle_intensity = self.effects.particle_intensity.clamp(0.25, 3.0);
        self.colors.palette.truncate(16);
        while self.colors.palette.len() < 16 {
            self.colors.palette.push(DEFAULT_PALETTE[self.colors.palette.len()]);
        }
    }

    /// Resolved image path (`~/` expanded), if image mode has a path.
    pub fn image_path(&self) -> Option<PathBuf> {
        let p = self.background.image.trim();
        if p.is_empty() {
            return None;
        }
        Some(match p.strip_prefix("~/") {
            Some(rest) => home_dir().join(rest),
            None => PathBuf::from(p),
        })
    }
}

/// Built-in colour presets offered by the settings panel.
pub fn presets() -> Vec<(&'static str, ColorsConfig, Rgba)> {
    let base = ColorsConfig::default();
    let graphite = (base.clone(), Rgba::rgb(0x16, 0x17, 0x1d));
    let aurora = (
        ColorsConfig {
            text: Rgba::rgb(0xe2, 0xec, 0xf5),
            command: Rgba::rgb(0x6e, 0xe7, 0xc8),
            flag: Rgba::rgb(0xa0, 0x9c, 0xff),
            string: Rgba::rgb(0xf0, 0xa6, 0xca),
            path: Rgba::rgb(0x72, 0xc8, 0xff),
            error: Rgba::rgb(0xff, 0x5f, 0x87),
            selection: Rgba([0x6e, 0xe7, 0xc8, 0x55]),
            ..base.clone()
        },
        Rgba::rgb(0x0e, 0x16, 0x24),
    );
    let ember = (
        ColorsConfig {
            text: Rgba::rgb(0xf2, 0xe6, 0xdc),
            command: Rgba::rgb(0xff, 0xb3, 0x47),
            flag: Rgba::rgb(0xe8, 0x9b, 0x7c),
            string: Rgba::rgb(0xc9, 0xd8, 0x7a),
            path: Rgba::rgb(0xf7, 0xd0, 0x8a),
            error: Rgba::rgb(0xff, 0x4d, 0x4d),
            selection: Rgba([0xff, 0x8a, 0x3d, 0x55]),
            ..base.clone()
        },
        Rgba::rgb(0x1e, 0x14, 0x12),
    );
    let paper = (
        ColorsConfig {
            text: Rgba::rgb(0x2b, 0x2d, 0x33),
            command: Rgba::rgb(0x1f, 0x8a, 0x4c),
            flag: Rgba::rgb(0x2f, 0x5f, 0xd0),
            string: Rgba::rgb(0xa8, 0x60, 0x0a),
            path: Rgba::rgb(0x0e, 0x7c, 0x86),
            error: Rgba::rgb(0xd0, 0x2f, 0x2f),
            selection: Rgba([0x2f, 0x5f, 0xd0, 0x40]),
            palette: vec![
                Rgba::rgb(0x2b, 0x2d, 0x33),
                Rgba::rgb(0xc8, 0x2d, 0x2d),
                Rgba::rgb(0x1f, 0x8a, 0x4c),
                Rgba::rgb(0x9a, 0x6a, 0x00),
                Rgba::rgb(0x2f, 0x5f, 0xd0),
                Rgba::rgb(0x8a, 0x3f, 0xc8),
                Rgba::rgb(0x0e, 0x7c, 0x86),
                Rgba::rgb(0xb8, 0xbc, 0xc6),
                Rgba::rgb(0x6c, 0x70, 0x7a),
                Rgba::rgb(0xe0, 0x4a, 0x4a),
                Rgba::rgb(0x2f, 0xa8, 0x62),
                Rgba::rgb(0xb8, 0x84, 0x10),
                Rgba::rgb(0x4a, 0x7c, 0xf0),
                Rgba::rgb(0xa6, 0x5c, 0xe6),
                Rgba::rgb(0x1a, 0x9a, 0xa6),
                Rgba::rgb(0x1a, 0x1c, 0x22),
            ],
            ..base
        },
        Rgba::rgb(0xf6, 0xf4, 0xef),
    );
    vec![
        ("Graphite", graphite.0, graphite.1),
        ("Aurora", aurora.0, aurora.1),
        ("Ember", ember.0, ember.1),
        ("Paper", paper.0, paper.1),
    ]
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_path() -> PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => home_dir().join(".config"),
    };
    base.join("okay-term").join("config.toml")
}

pub fn mtime() -> Option<SystemTime> {
    std::fs::metadata(config_path()).and_then(|m| m.modified()).ok()
}

/// Loads the config; writes the defaults when no file exists yet. Parse errors are
/// returned alongside the default config so the terminal still starts.
pub fn load() -> (Config, Option<String>) {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(mut c) => {
                c.sanitize();
                (c, None)
            }
            Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
        },
        Err(_) => {
            let c = Config::default();
            let _ = save(&c);
            (c, None)
        }
    }
}

pub fn save(cfg: &Config) -> std::io::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let body = toml::to_string_pretty(cfg).map_err(std::io::Error::other)?;
    let text = format!(
        "# okay-term configuration — edited live by the settings panel (Ctrl+Shift+,).\n\
         # background.mode: blur | image | solid   cursor.shape: block | beam | underline | pill\n\
         # effects.typing: off | pop | fade        effects.particles: off | sparks | pixel-dust | ash\n\n{body}"
    );
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_parsing() {
        assert_eq!(Rgba::parse("#fff"), Some(Rgba([255, 255, 255, 255])));
        assert_eq!(Rgba::parse("12ab34"), Some(Rgba([0x12, 0xab, 0x34, 255])));
        assert_eq!(Rgba::parse("#12ab3480"), Some(Rgba([0x12, 0xab, 0x34, 0x80])));
        assert_eq!(Rgba::parse("#12ab3"), None);
        let c = Rgba::rgb(200, 80, 30);
        let (h, s, l) = c.to_hsl();
        let back = Rgba::from_hsl(h, s, l, 255);
        for i in 0..3 {
            assert!((back.0[i] as i32 - c.0[i] as i32).abs() <= 1);
        }
    }

    #[test]
    fn round_trip_and_partial_file() {
        let c = Config::default();
        let text = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(c, back);
        let partial: Config = toml::from_str("[cursor]\nshape = \"pill\"\n[effects]\nparticles = \"pixel-dust\"\n").unwrap();
        assert_eq!(partial.cursor.shape, CursorShape::Pill);
        assert_eq!(partial.effects.particles, ParticleMode::PixelDust);
        assert_eq!(partial.font, FontConfig::default());
    }
}
