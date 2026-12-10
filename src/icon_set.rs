//! OKay DE icon set — the single source of truth for every vector icon the shell draws and for
//! the `okay-icons` theme that applications use.
//!
//! Design rules (shared by every icon so the set reads as one family):
//! * **Symbols** live on a 16-unit grid with a uniform 1.5-unit round stroke, 2-unit corner
//!   radii and no fills except small dots. They are used in the menu bar, Control Center,
//!   Settings badges, context menus and as emblems.
//! * **App tiles** are 48-unit continuous-curvature squircles (superellipse n = 5) with a subtle
//!   top-to-bottom gradient, a soft top sheen and a hairline edge; the glyph is a white symbol at
//!   a 3-unit stroke.
//! * **Folders** and **documents** reuse the symbols as embossed emblems / accent glyphs.
//!
//! Everything is generated as SVG and rasterized with resvg (cached), so icons stay crisp at any
//! size and scale. `okay-de --export-icon-theme <dir>` regenerates the theme files.

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt::Write as _,
    path::Path,
};

use crate::panel::Canvas;

/// Line symbols (16-unit grid).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Symbol {
    Bell,
    Speaker,
    SpeakerMuted,
    Wifi,
    Bluetooth,
    Tiling,
    Shield,
    ShieldCheck,
    Cpu,
    Memory,
    Pipette,
    Cup,
    CupSteam,
    Sun,
    Moon,
    Grid,
    Sparkle,
    Gear,
    Display,
    Mouse,
    Keyboard,
    Info,
    Sliders,
    Screenshot,
    Home,
    Document,
    Download,
    Music,
    Picture,
    Video,
    Template,
    Share,
    Globe,
    Code,
    Prompt,
    Zip,
    Play,
    Font,
    Question,
    Activity,
    Pencil,
    Calculator,
    Calendar,
    Clock,
    Camera,
    Lock,
    Power,
    Reboot,
    Exit,
    Install,
    Folder,
    Compass,
    Brush,
    Contrast,
}

/// SVG body of a symbol on the 16-unit grid (stroke color/width set by the caller's group).
fn symbol_body(sym: Symbol) -> &'static str {
    use Symbol::*;
    match sym {
        Bell => r#"<path d="M4 11.2V7.4a4 4 0 0 1 8 0v3.8l1.3 1.4H2.7z"/><path d="M6.5 14.2a1.6 1.6 0 0 0 3 0"/><path d="M8 2.2v1.2"/>"#,
        Speaker => r#"<path d="M2.3 6.2h2.6l3.6-3v9.6l-3.6-3H2.3z"/><path d="M10.8 5.6a3.4 3.4 0 0 1 0 4.8"/><path d="M12.9 3.6a6.2 6.2 0 0 1 0 8.8"/>"#,
        SpeakerMuted => r##"<path d="M2.3 6.2h2.6l3.6-3v9.6l-3.6-3H2.3z"/><path d="M11 6l3.6 4M14.6 6L11 10" stroke="#ff6c68"/>"##,
        Wifi => r#"<path d="M1.6 6.4a9.2 9.2 0 0 1 12.8 0"/><path d="M3.9 8.8a5.9 5.9 0 0 1 8.2 0"/><path d="M6.2 11.2a2.6 2.6 0 0 1 3.6 0"/><circle cx="8" cy="13.4" r="0.9" fill="currentColor" stroke="none"/>"#,
        Bluetooth => r#"<path d="M4.6 5.2l6.6 5.6L8 13.6V2.4l3.2 2.8-6.6 5.6"/>"#,
        Tiling => r#"<rect x="2" y="2.5" width="5" height="11" rx="1.6"/><rect x="9" y="2.5" width="5" height="4.6" rx="1.6"/><rect x="9" y="8.9" width="5" height="4.6" rx="1.6"/>"#,
        Shield => r#"<path d="M8 1.8l5 1.9v4.1c0 3.2-2.1 5.4-5 6.5-2.9-1.1-5-3.3-5-6.5V3.7z"/>"#,
        ShieldCheck => r#"<path d="M8 1.8l5 1.9v4.1c0 3.2-2.1 5.4-5 6.5-2.9-1.1-5-3.3-5-6.5V3.7z"/><path d="M5.6 8.1l1.7 1.7 3.2-3.4"/>"#,
        Cpu => r#"<rect x="3.5" y="3.5" width="9" height="9" rx="2"/><rect x="6.3" y="6.3" width="3.4" height="3.4" rx="0.6" fill="currentColor" stroke="none"/><path d="M6 1.4v2M10 1.4v2M6 12.6v2M10 12.6v2M1.4 6h2M1.4 10h2M12.6 6h2M12.6 10h2"/>"#,
        Memory => r#"<rect x="1.8" y="4.5" width="12.4" height="6" rx="1.4"/><path d="M4.6 7.5h1.2M7.4 7.5h1.2M10.2 7.5h1.2M4 10.5v2M8 10.5v2M12 10.5v2"/>"#,
        Pipette => r#"<path d="M10.2 2.6l3.2 3.2-1.6 1.6-3.2-3.2z"/><path d="M9.4 6.6L3.6 12.4l-.8 1.6 1.6-.8 5.8-5.8"/>"#,
        Cup => r#"<path d="M2.8 6.6h8.4v3.6a3 3 0 0 1-3 3H5.8a3 3 0 0 1-3-3z"/><path d="M11.2 7.4h.8a1.8 1.8 0 0 1 0 3.6h-.9"/>"#,
        CupSteam => r#"<path d="M2.8 6.6h8.4v3.6a3 3 0 0 1-3 3H5.8a3 3 0 0 1-3-3z" fill="currentColor"/><path d="M11.2 7.4h.8a1.8 1.8 0 0 1 0 3.6h-.9"/><path d="M5.4 1.8c-.6.9.6 1.6 0 2.6M8.6 1.8c-.6.9.6 1.6 0 2.6"/>"#,
        Sun => r#"<circle cx="8" cy="8" r="2.8"/><path d="M8 1.6v1.3M8 13.1v1.3M1.6 8h1.3M13.1 8h1.3M3.5 3.5l.9.9M11.6 11.6l.9.9M3.5 12.5l.9-.9M11.6 4.4l.9-.9"/>"#,
        Moon => r#"<path d="M13.4 9.6A5.8 5.8 0 1 1 6.4 2.6a4.6 4.6 0 0 0 7 7z"/>"#,
        Grid => r#"<rect x="2.2" y="2.2" width="4.6" height="4.6" rx="1.4"/><rect x="9.2" y="2.2" width="4.6" height="4.6" rx="1.4"/><rect x="2.2" y="9.2" width="4.6" height="4.6" rx="1.4"/><rect x="9.2" y="9.2" width="4.6" height="4.6" rx="1.4"/>"#,
        Sparkle => r#"<path d="M6.4 3.2l1.2 3.2 3.2 1.2-3.2 1.2-1.2 3.2-1.2-3.2-3.2-1.2 3.2-1.2z"/><path d="M12.2 1.8v2.8M10.8 3.2h2.8"/>"#,
        Gear => r#"<circle cx="8" cy="8" r="2.2"/><path d="M8 1.8l1.2 1.5 1.9-.4.5 1.9 1.8.8-.6 1.8 1.2 1.6-1.6 1.1.2 1.9-1.9.4-.8 1.8-1.8-.7L8 14.2l-1.2-1.5-1.9.4-.5-1.9-1.8-.8.6-1.8L2 7l1.6-1.1-.2-1.9 1.9-.4.8-1.8 1.8.7z"/>"#,
        Display => r#"<rect x="1.8" y="2.6" width="12.4" height="8.4" rx="1.8"/><path d="M8 11v2.4M5.2 13.6h5.6"/>"#,
        Mouse => r#"<rect x="4.2" y="1.8" width="7.6" height="12.4" rx="3.8"/><path d="M8 4.2v2.4"/>"#,
        Keyboard => r#"<rect x="1.4" y="3.6" width="13.2" height="8.8" rx="1.8"/><path d="M4 6.4h.1M6.6 6.4h.1M9.3 6.4h.1M12 6.4h.1M4 8.6h.1M12 8.6h.1M6.2 10h3.6"/>"#,
        Info => r#"<circle cx="8" cy="8" r="6.2"/><path d="M8 7.4v3.6"/><circle cx="8" cy="5" r="0.9" fill="currentColor" stroke="none"/>"#,
        Sliders => r#"<path d="M2 4.4h12M2 8h12M2 11.6h12"/><circle cx="10.4" cy="4.4" r="1.6" fill="currentColor"/><circle cx="5.2" cy="8" r="1.6" fill="currentColor"/><circle cx="9.2" cy="11.6" r="1.6" fill="currentColor"/>"#,
        Screenshot => r#"<path d="M2 5.2V3.6A1.6 1.6 0 0 1 3.6 2h1.6M10.8 2h1.6A1.6 1.6 0 0 1 14 3.6v1.6M14 10.8v1.6a1.6 1.6 0 0 1-1.6 1.6h-1.6M5.2 14H3.6A1.6 1.6 0 0 1 2 12.4v-1.6"/><circle cx="8" cy="8" r="2.2"/>"#,
        Home => r#"<path d="M2.4 7.4L8 2.6l5.6 4.8"/><path d="M3.8 6.4v6.2a1 1 0 0 0 1 1h2.1V10h2.2v3.6h2.1a1 1 0 0 0 1-1V6.4"/>"#,
        Document => r#"<path d="M4 1.8h5.2l3 3v8.4a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V2.8a1 1 0 0 1 1-1z"/><path d="M5.6 8h4.8M5.6 10.8h4.8"/>"#,
        Download => r#"<path d="M8 2v8.2M4.6 7l3.4 3.4L11.4 7"/><path d="M2.6 12.4v.6a1 1 0 0 0 1 1h8.8a1 1 0 0 0 1-1v-.6"/>"#,
        Music => r#"<path d="M6 12.2V3.4l7-1.4v8.6"/><circle cx="4.4" cy="12.2" r="1.8"/><circle cx="11.4" cy="10.6" r="1.8"/>"#,
        Picture => r#"<rect x="1.8" y="2.6" width="12.4" height="10.8" rx="1.8"/><path d="M2.4 12l3.6-3.8 2.6 2.6 1.8-1.8 3.2 3.2"/><circle cx="10.6" cy="5.8" r="1.1"/>"#,
        Video => r#"<rect x="1.8" y="3.6" width="9" height="8.8" rx="1.8"/><path d="M10.8 6.6l3.4-2v6.8l-3.4-2"/>"#,
        Template => r#"<rect x="2.2" y="2.2" width="11.6" height="11.6" rx="1.8"/><path d="M2.2 6h11.6M6 6v7.8"/>"#,
        Share => r#"<circle cx="8" cy="5" r="2.4"/><path d="M3 13.6a5 5 0 0 1 10 0"/>"#,
        Globe => r#"<circle cx="8" cy="8" r="6.2"/><path d="M1.8 8h12.4"/><path d="M8 1.8c1.8 1.8 2.6 3.9 2.6 6.2S9.8 12.4 8 14.2C6.2 12.4 5.4 10.3 5.4 8S6.2 3.6 8 1.8z"/>"#,
        Code => r#"<path d="M5.2 4.4L1.8 8l3.4 3.6M10.8 4.4L14.2 8l-3.4 3.6M9.2 2.8l-2.4 10.4"/>"#,
        Prompt => r#"<path d="M3 4.6L6.6 8 3 11.4M8.6 12h4.6"/>"#,
        Zip => r#"<path d="M8 1.8v1.4M8 4.6v1.4M8 7.4v1.4"/><rect x="6.2" y="9.6" width="3.6" height="4.4" rx="1"/>"#,
        Play => r#"<path d="M5 3.2v9.6c0 .6.6.9 1.1.6l7-4.8a.7.7 0 0 0 0-1.2l-7-4.8c-.5-.3-1.1 0-1.1.6z"/>"#,
        Font => r#"<path d="M2.4 13.4L6.4 2.6h.8l4 10.8M3.8 9.6h6"/><path d="M11.8 7.6a1.9 1.9 0 0 1 2 1.9v3.9M13.8 10.4h-1.6a1.5 1.5 0 0 0 0 3c.9 0 1.6-.6 1.6-1.6"/>"#,
        Question => r#"<path d="M5.8 5.8a2.3 2.3 0 1 1 3.3 2c-.7.4-1.1.9-1.1 1.7v.5"/><circle cx="8" cy="12.6" r="0.9" fill="currentColor" stroke="none"/>"#,
        Activity => r#"<path d="M1.6 8.6h2.8l1.8-4.4 3 8.2 2-5.4 1 1.6h2.2"/>"#,
        Pencil => r#"<path d="M10.8 2.4l2.8 2.8-7.8 7.8-3.6.8.8-3.6z"/><path d="M9.4 3.8l2.8 2.8"/>"#,
        Calculator => r#"<path d="M4.6 2.4v4.4M2.4 4.6h4.4M9.2 4.6h4.4M2.8 10l3.6 3.6M6.4 10l-3.6 3.6M9.2 10.6h4.4M9.2 13.2h4.4"/>"#,
        Calendar => r#"<rect x="2" y="3" width="12" height="11" rx="2"/><path d="M2 6.6h12M5.2 1.6v2.6M10.8 1.6v2.6"/><circle cx="5.4" cy="9.6" r="0.8" fill="currentColor" stroke="none"/><circle cx="8" cy="9.6" r="0.8" fill="currentColor" stroke="none"/><circle cx="10.6" cy="9.6" r="0.8" fill="currentColor" stroke="none"/>"#,
        Clock => r#"<circle cx="8" cy="8" r="6.2"/><path d="M8 4.4V8l2.6 1.6"/>"#,
        Camera => r#"<path d="M2 5.4a1.4 1.4 0 0 1 1.4-1.4h1.8l1.2-1.6h3.2L10.8 4h1.8A1.4 1.4 0 0 1 14 5.4v6.2a1.4 1.4 0 0 1-1.4 1.4H3.4A1.4 1.4 0 0 1 2 11.6z"/><circle cx="8" cy="8.4" r="2.4"/>"#,
        Lock => r#"<rect x="3" y="7" width="10" height="7" rx="2"/><path d="M5.2 7V5a2.8 2.8 0 0 1 5.6 0v2"/>"#,
        Power => r#"<path d="M8 1.8v6"/><path d="M4.4 4.2a5.4 5.4 0 1 0 7.2 0"/>"#,
        Reboot => r#"<path d="M13.2 8A5.2 5.2 0 1 1 11.6 4.2"/><path d="M12.2 1.8v2.8H9.4"/>"#,
        Exit => r#"<path d="M6.4 2.4H3.6a1.2 1.2 0 0 0-1.2 1.2v8.8a1.2 1.2 0 0 0 1.2 1.2h2.8"/><path d="M6.8 8h7M11 5.2L13.8 8 11 10.8"/>"#,
        Install => r#"<path d="M8 1.8v7.4M5 6.4l3 3 3-3"/><path d="M2.2 9.8l1.2 3.2a1 1 0 0 0 .9.6h7.4a1 1 0 0 0 .9-.6l1.2-3.2"/>"#,
        Folder => r#"<path d="M1.8 4.2a1.4 1.4 0 0 1 1.4-1.4h3l1.4 1.6h5.2a1.4 1.4 0 0 1 1.4 1.4v6.6a1.4 1.4 0 0 1-1.4 1.4H3.2a1.4 1.4 0 0 1-1.4-1.4z"/>"#,
        Compass => r#"<circle cx="8" cy="8" r="6.2"/><path d="M10.6 5.4L9 9 5.4 10.6 7 7z"/>"#,
        Contrast => r#"<circle cx="8" cy="8" r="6.2"/><path d="M8 1.8a6.2 6.2 0 0 1 0 12.4z" fill="currentColor" stroke="none"/>"#,
        Brush => r#"<path d="M13.6 2.4L7.4 8.6"/><path d="M6.6 8.4c-1.6-.4-3 .6-3.1 2.2-.1 1.2-.6 2-1.5 2.6 2.6.6 5.4-.2 5.6-2.6z"/>"#,
    }
}

fn symbol_svg(sym: Symbol, color: [u8; 4]) -> String {
    let c = format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2]);
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16" color="{c}"><g fill="none" stroke="{c}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">{}</g></svg>"#,
        symbol_body(sym).replace("currentColor", &c)
    )
}

// ------------------------------------------------------------------------------------------
// Rasterization (cached) + Canvas blitting
// ------------------------------------------------------------------------------------------

type RasterKey = (String, u32);

thread_local! {
    static RASTER_CACHE: RefCell<HashMap<RasterKey, Option<(Vec<u8>, u32)>>> = RefCell::new(HashMap::new());
}

/// Rasterizes `svg` into a `px`×`px` straight-alpha RGBA image (cached by key).
fn raster_cached(key: String, px: u32, svg: impl FnOnce() -> String) -> Option<(Vec<u8>, u32)> {
    RASTER_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() > 768 {
            map.clear();
        }
        map.entry((key, px)).or_insert_with(|| rasterize(&svg(), px)).clone()
    })
}

fn rasterize(svg: &str, px: u32) -> Option<(Vec<u8>, u32)> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg, &opt).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px)?;
    let s = px as f32 / tree.size().width().max(1.0);
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pixmap.as_mut());
    let mut data = pixmap.take();
    for p in data.chunks_exact_mut(4) {
        let a = p[3] as u16;
        if a > 0 && a < 255 {
            for ch in &mut p[..3] {
                *ch = ((*ch as u16 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some((data, px))
}

fn blit(canvas: &mut Canvas, x: i32, y: i32, img: &[u8], px: u32, alpha: u8) {
    let n = px as i32;
    for yy in 0..n {
        for xx in 0..n {
            let i = ((yy * n + xx) * 4) as usize;
            let a = img[i + 3];
            if a == 0 {
                continue;
            }
            let a = ((a as u16 * alpha as u16) / 255) as u8;
            canvas.blend_pixel(x + xx, y + yy, [img[i], img[i + 1], img[i + 2], a]);
        }
    }
}

/// Draws `sym` centered at (`cx`, `cy`) in a `box_px` square with `color`.
pub fn draw_symbol(canvas: &mut Canvas, sym: Symbol, cx: f32, cy: f32, box_px: f32, color: [u8; 4]) {
    let px = box_px.round().clamp(6.0, 256.0) as u32;
    let key = format!("sym:{sym:?}:{:02x}{:02x}{:02x}", color[0], color[1], color[2]);
    if let Some((img, px)) = raster_cached(key, px, || symbol_svg(sym, color)) {
        let x = (cx - px as f32 * 0.5).round() as i32;
        let y = (cy - px as f32 * 0.5).round() as i32;
        blit(canvas, x, y, &img, px, color[3]);
    }
}

// ------------------------------------------------------------------------------------------
// App tiles, folders, documents (48-unit grid)
// ------------------------------------------------------------------------------------------

/// Superellipse (n = 5) squircle path inside `[x0, x0 + w] × [y0, y0 + h]`.
fn squircle_path(x0: f32, y0: f32, w: f32, h: f32) -> String {
    let (cx, cy, a, b) = (x0 + w * 0.5, y0 + h * 0.5, w * 0.5, h * 0.5);
    let n = 5.0f32;
    let steps = 96;
    let mut d = String::new();
    for i in 0..steps {
        let t = i as f32 / steps as f32 * std::f32::consts::TAU;
        let (c, s) = (t.cos(), t.sin());
        let x = cx + a * c.signum() * c.abs().powf(2.0 / n);
        let y = cy + b * s.signum() * s.abs().powf(2.0 / n);
        let _ = write!(d, "{}{:.2} {:.2}", if i == 0 { "M" } else { "L" }, x, y);
    }
    d.push('Z');
    d
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// A squircle app tile with a white `glyph` symbol.
pub fn tile_svg(top: [u8; 3], bottom: [u8; 3], glyph: Symbol) -> String {
    let p = squircle_path(3.0, 3.0, 42.0, 42.0);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48"><defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{t}"/><stop offset="1" stop-color="{b}"/></linearGradient><linearGradient id="sheen" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffffff" stop-opacity="0.22"/><stop offset="0.5" stop-color="#ffffff" stop-opacity="0"/></linearGradient><filter id="gs" x="-20%" y="-20%" width="140%" height="140%"><feDropShadow dx="0" dy="0.6" stdDeviation="0.6" flood-color="#000000" flood-opacity="0.22"/></filter></defs><path d="{p}" fill="url(#bg)"/><path d="{p}" fill="url(#sheen)"/><path d="{p}" fill="none" stroke="#000000" stroke-opacity="0.16" stroke-width="0.8"/><g transform="translate(12 12) scale(1.5)" fill="none" stroke="#ffffff" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" filter="url(#gs)">{g}</g></svg>"##,
        t = hex(top),
        b = hex(bottom),
        g = symbol_body(glyph).replace("currentColor", "#ffffff").replace("#ff6c68", "#ffffff"),
    )
}

/// Blue folder with an optional embossed emblem.
pub fn folder_svg(emblem: Option<Symbol>, open: bool) -> String {
    let emb = emblem
        .map(|s| {
            format!(
                r##"<g transform="translate(17 22.5) scale(0.875)" fill="none" stroke="#1c5fae" stroke-opacity="0.62" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{}</g>"##,
                symbol_body(s).replace("currentColor", "#1c5fae")
            )
        })
        .unwrap_or_default();
    let front = if open {
        r#"<path d="M7.5 19.5h36.2a1.6 1.6 0 0 1 1.5 2.1l-4.6 16.6a3 3 0 0 1-2.9 2.2H7a2.5 2.5 0 0 1-2.5-2.5V22a2.5 2.5 0 0 1 3-2.5z" fill="url(#front)"/>"#
    } else {
        r#"<rect x="4.5" y="16.5" width="39" height="24" rx="3.2" fill="url(#front)"/>"#
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48"><defs><linearGradient id="back" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#5eaaf3"/><stop offset="1" stop-color="#2f78d6"/></linearGradient><linearGradient id="front" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#8fd0ff"/><stop offset="1" stop-color="#4ea4f2"/></linearGradient><filter id="fs" x="-10%" y="-10%" width="120%" height="130%"><feDropShadow dx="0" dy="0.8" stdDeviation="0.8" flood-color="#0b2a55" flood-opacity="0.28"/></filter></defs><g filter="url(#fs)"><path d="M4.5 11a3 3 0 0 1 3-3h9.4a3 3 0 0 1 2.2.9l2.2 2.3h19.2a3 3 0 0 1 3 3V38a3 3 0 0 1-3 3h-33a3 3 0 0 1-3-3z" fill="url(#back)"/>{front}<path d="M5 17.6h38" stroke="#ffffff" stroke-opacity="0.45" stroke-width="0.8"/></g>{emb}</svg>"##
    )
}

/// White document page with an accent `glyph` (or a colored band for PDFs/archives).
pub fn document_svg(accent: [u8; 3], glyph: Symbol, band: bool) -> String {
    let a = hex(accent);
    let content = if band {
        format!(
            r##"<rect x="10" y="30" width="28" height="9" rx="2" fill="{a}"/><g transform="translate(17.5 18) scale(0.82)" fill="none" stroke="{a}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{}</g>"##,
            symbol_body(glyph).replace("currentColor", &a)
        )
    } else {
        format!(
            r##"<g transform="translate(16 20) scale(1.0)" fill="none" stroke="{a}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{}</g>"##,
            symbol_body(glyph).replace("currentColor", &a)
        )
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48"><defs><linearGradient id="pg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#eceff4"/></linearGradient><filter id="ds" x="-15%" y="-10%" width="130%" height="125%"><feDropShadow dx="0" dy="0.8" stdDeviation="0.9" flood-color="#000000" flood-opacity="0.24"/></filter></defs><g filter="url(#ds)"><path d="M12 4.5h16.8l9.7 9.7V41a2.5 2.5 0 0 1-2.5 2.5H12A2.5 2.5 0 0 1 9.5 41V7A2.5 2.5 0 0 1 12 4.5z" fill="url(#pg)"/></g><path d="M12 4.5h16.8l9.7 9.7V41a2.5 2.5 0 0 1-2.5 2.5H12A2.5 2.5 0 0 1 9.5 41V7A2.5 2.5 0 0 1 12 4.5z" fill="none" stroke="#000000" stroke-opacity="0.12" stroke-width="0.8"/><path d="M28.8 4.5v7.2a2.5 2.5 0 0 0 2.5 2.5h7.2z" fill="#d9dee7"/>{content}</svg>"##
    )
}

/// Trash can (empty or full).
pub fn trash_svg(full: bool) -> String {
    let papers = if full {
        r##"<path d="M15 14l3-6 6 2-2 5z" fill="#ffffff" stroke="#9aa3b2" stroke-width="0.6"/><path d="M23 14l5-7 5 4-3 4z" fill="#f4f6fa" stroke="#9aa3b2" stroke-width="0.6"/>"##
    } else {
        ""
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48"><defs><linearGradient id="tb" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#c9ced8"/><stop offset="0.5" stop-color="#f1f3f7"/><stop offset="1" stop-color="#b8bec9"/></linearGradient><filter id="ts" x="-10%" y="-10%" width="120%" height="125%"><feDropShadow dx="0" dy="0.8" stdDeviation="0.9" flood-color="#000000" flood-opacity="0.25"/></filter></defs>{papers}<g filter="url(#ts)"><path d="M10.5 15h27l-2.3 25.2a3 3 0 0 1-3 2.8H15.8a3 3 0 0 1-3-2.8z" fill="url(#tb)"/></g><path d="M18 20v17M24 20v17M30 20v17" stroke="#8a93a3" stroke-opacity="0.7" stroke-width="1.4" stroke-linecap="round"/><rect x="8.5" y="12.5" width="31" height="4" rx="2" fill="#dfe3ea" stroke="#8a93a3" stroke-opacity="0.6" stroke-width="0.6"/></svg>"##
    )
}

// ------------------------------------------------------------------------------------------
// Theme catalogue
// ------------------------------------------------------------------------------------------

/// `(icon name, aliases, tile top, tile bottom, glyph)` for application icons.
const APPS: &[(&str, &[&str], [u8; 3], [u8; 3], Symbol)] = &[
    ("utilities-terminal", &["org.gnome.Terminal", "foot", "kitty", "alacritty", "wezterm", "okay-term"], [70, 76, 92], [30, 33, 42], Symbol::Prompt),
    ("system-file-manager", &["org.gnome.Nautilus", "thunar", "pcmanfm", "pcmanfm-qt", "okay-files"], [92, 176, 255], [32, 112, 230], Symbol::Folder),
    ("web-browser", &["firefox", "chromium"], [80, 200, 255], [24, 110, 232], Symbol::Compass),
    ("preferences-system", &["systemsettings", "okay-settings"], [164, 170, 186], [92, 98, 116], Symbol::Gear),
    ("preferences-desktop", &[], [190, 110, 250], [118, 56, 214], Symbol::Brush),
    ("utilities-system-monitor", &["org.gnome.SystemMonitor"], [150, 118, 255], [90, 54, 214], Symbol::Activity),
    ("applets-screenshooter", &["accessories-screenshot"], [255, 120, 168], [214, 52, 118], Symbol::Screenshot),
    ("accessories-text-editor", &["org.gnome.TextEditor"], [255, 202, 92], [240, 140, 30], Symbol::Pencil),
    ("accessories-calculator", &["org.gnome.Calculator"], [255, 164, 72], [232, 92, 16], Symbol::Calculator),
    ("x-office-calendar", &["org.gnome.Calendar"], [255, 104, 112], [214, 46, 66], Symbol::Calendar),
    ("preferences-system-time", &["org.gnome.clocks"], [72, 80, 104], [30, 34, 48], Symbol::Clock),
    ("multimedia-audio-player", &[], [255, 96, 170], [196, 40, 124], Symbol::Music),
    ("multimedia-video-player", &[], [255, 120, 96], [214, 58, 40], Symbol::Play),
    ("image-viewer", &["org.gnome.Loupe"], [64, 220, 170], [14, 158, 112], Symbol::Picture),
    ("camera-app", &["org.gnome.Snapshot"], [140, 152, 176], [70, 82, 104], Symbol::Camera),
    ("system-software-install", &[], [92, 150, 255], [60, 84, 230], Symbol::Install),
    ("help-about", &[], [96, 170, 255], [40, 110, 226], Symbol::Info),
    ("system-lock-screen", &[], [84, 92, 112], [40, 44, 58], Symbol::Lock),
    ("system-suspend", &[], [92, 104, 168], [48, 56, 120], Symbol::Moon),
    ("system-shutdown", &[], [255, 112, 104], [208, 44, 52], Symbol::Power),
    ("system-reboot", &[], [255, 176, 72], [226, 112, 22], Symbol::Reboot),
    ("application-exit", &[], [120, 128, 146], [64, 70, 86], Symbol::Exit),
];

/// `(name, aliases, emblem, open)` for folders.
const PLACES: &[(&str, &[&str], Option<Symbol>, bool)] = &[
    ("folder", &["inode-directory"], None, false),
    ("folder-open", &[], None, true),
    ("user-home", &["folder-home"], Some(Symbol::Home), false),
    ("user-desktop", &["folder-desktop"], Some(Symbol::Display), false),
    ("folder-documents", &[], Some(Symbol::Document), false),
    ("folder-download", &["folder-downloads"], Some(Symbol::Download), false),
    ("folder-music", &[], Some(Symbol::Music), false),
    ("folder-pictures", &[], Some(Symbol::Picture), false),
    ("folder-videos", &[], Some(Symbol::Video), false),
    ("folder-templates", &[], Some(Symbol::Template), false),
    ("folder-publicshare", &[], Some(Symbol::Share), false),
    ("network-workgroup", &[], Some(Symbol::Globe), false),
];

/// `(name, aliases, accent, glyph, band)` for MIME types.
const MIMES: &[(&str, &[&str], [u8; 3], Symbol, bool)] = &[
    ("text-x-generic", &["text-plain"], [120, 128, 144], Symbol::Document, false),
    ("text-html", &[], [40, 120, 240], Symbol::Code, false),
    ("text-x-script", &[], [24, 160, 96], Symbol::Prompt, false),
    ("application-pdf", &[], [226, 52, 52], Symbol::Document, true),
    ("application-zip", &["application-x-archive", "package-x-generic"], [214, 140, 24], Symbol::Zip, true),
    ("audio-x-generic", &[], [222, 50, 128], Symbol::Music, false),
    ("video-x-generic", &[], [140, 70, 230], Symbol::Play, false),
    ("image-x-generic", &[], [16, 160, 128], Symbol::Picture, false),
    ("font-x-generic", &[], [70, 80, 100], Symbol::Font, false),
    ("application-x-executable", &[], [82, 92, 220], Symbol::Gear, false),
    ("unknown", &["application-octet-stream"], [130, 138, 154], Symbol::Question, false),
];

/// Writes the generated `apps`, `places` and `mimetypes` icons (plus aliases as symlinks) and
/// `index.theme` into the theme directory `dir`. Existing `status`/`devices` icons are kept.
pub fn export_theme(dir: &Path) -> std::io::Result<usize> {
    let mut count = 0;
    let mut write = |sub: &str, name: &str, aliases: &[&str], svg: String| -> std::io::Result<()> {
        let d = dir.join("scalable").join(sub);
        std::fs::create_dir_all(&d)?;
        let file = format!("{name}.svg");
        let target = d.join(&file);
        let _ = std::fs::remove_file(&target);
        std::fs::write(&target, svg)?;
        count += 1;
        for a in aliases {
            let link = d.join(format!("{a}.svg"));
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&file, &link)?;
        }
        Ok(())
    };
    for (name, aliases, top, bot, glyph) in APPS {
        write("apps", name, aliases, tile_svg(*top, *bot, *glyph))?;
    }
    for (name, aliases, emblem, open) in PLACES {
        write("places", name, aliases, folder_svg(*emblem, *open))?;
    }
    write("places", "user-trash", &[], trash_svg(false))?;
    write("places", "user-trash-full", &[], trash_svg(true))?;
    for (name, aliases, accent, glyph, band) in MIMES {
        write("mimetypes", name, aliases, document_svg(*accent, *glyph, *band))?;
    }
    write("mimetypes", "inode-directory", &[], folder_svg(None, false))?;
    let index = "[Icon Theme]\nName=OKay Icons\nComment=Minimal squircle icon set for OKay DE (generated by okay-de --export-icon-theme)\nInherits=hicolor,Adwaita\nExample=folder\nDirectories=scalable/apps,scalable/places,scalable/mimetypes,scalable/devices,scalable/status\n\n[scalable/apps]\nContext=Applications\nSize=48\nMinSize=16\nMaxSize=512\nType=Scalable\n\n[scalable/places]\nContext=Places\nSize=48\nMinSize=16\nMaxSize=512\nType=Scalable\n\n[scalable/mimetypes]\nContext=MimeTypes\nSize=48\nMinSize=16\nMaxSize=512\nType=Scalable\n\n[scalable/devices]\nContext=Devices\nSize=48\nMinSize=16\nMaxSize=512\nType=Scalable\n\n[scalable/status]\nContext=Status\nSize=22\nMinSize=16\nMaxSize=512\nType=Scalable\n";
    std::fs::write(dir.join("index.theme"), index)?;
    Ok(count)
}

// ------------------------------------------------------------------------------------------
// Shell entry points
// ------------------------------------------------------------------------------------------

/// Tile colors + glyph for a built-in vector icon kind.
fn kind_tile(kind: crate::icons::VectorIconKind) -> ([u8; 3], [u8; 3], Symbol) {
    use crate::icons::VectorIconKind as K;
    let by_name = |n: &str| APPS.iter().find(|a| a.0 == n).map(|a| (a.2, a.3, a.4));
    let t = match kind {
        K::Home => Some(([92, 176, 255], [32, 112, 230], Symbol::Home)),
        K::Terminal => by_name("utilities-terminal"),
        K::Files | K::Folder => by_name("system-file-manager"),
        K::Browser => by_name("web-browser"),
        K::Settings => by_name("preferences-system"),
        K::SystemMonitor => by_name("utilities-system-monitor"),
        K::Screenshot => by_name("applets-screenshooter"),
        K::TextEditor => by_name("accessories-text-editor"),
        K::Calculator => by_name("accessories-calculator"),
        K::Calendar => by_name("x-office-calendar"),
        K::Clock => by_name("preferences-system-time"),
        K::Camera => by_name("camera-app"),
        K::AudioPlayer => by_name("multimedia-audio-player"),
        K::GenericApp => Some(([110, 140, 255], [70, 84, 222], Symbol::Grid)),
    };
    t.unwrap_or(([110, 140, 255], [70, 84, 222], Symbol::Grid))
}

/// Draws the squircle app tile for `kind` at (`x`, `y`) with edge `size`. Returns `false` if
/// rasterization failed.
pub fn draw_app_tile(canvas: &mut Canvas, x: i32, y: i32, size: i32, kind: crate::icons::VectorIconKind) -> bool {
    let px = size.clamp(8, 512) as u32;
    let key = format!("tile:{kind:?}");
    let (top, bot, glyph) = kind_tile(kind);
    match raster_cached(key, px, || tile_svg(top, bot, glyph)) {
        Some((img, px)) => {
            blit(canvas, x, y, &img, px, 255);
            true
        }
        None => false,
    }
}

/// Draws a settings-style badge: squircle tinted with `tint`, white `sym`.
pub fn draw_badge(canvas: &mut Canvas, x: i32, y: i32, size: i32, tint: [u8; 3], sym: Symbol) {
    let px = size.clamp(8, 256) as u32;
    let lighter = [tint[0].saturating_add(26), tint[1].saturating_add(26), tint[2].saturating_add(26)];
    let darker = [tint[0].saturating_sub(18), tint[1].saturating_sub(18), tint[2].saturating_sub(18)];
    let key = format!("badge:{sym:?}:{}", hex(tint));
    if let Some((img, px)) = raster_cached(key, px, || tile_svg(lighter, darker, sym)) {
        blit(canvas, x, y, &img, px, 255);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[Symbol] = &[
        Symbol::Bell, Symbol::Speaker, Symbol::SpeakerMuted, Symbol::Wifi, Symbol::Bluetooth, Symbol::Tiling, Symbol::Shield,
        Symbol::ShieldCheck, Symbol::Cpu, Symbol::Memory, Symbol::Pipette, Symbol::Cup, Symbol::CupSteam, Symbol::Sun,
        Symbol::Moon, Symbol::Grid, Symbol::Sparkle, Symbol::Gear, Symbol::Display, Symbol::Mouse, Symbol::Keyboard,
        Symbol::Info, Symbol::Sliders, Symbol::Screenshot, Symbol::Home, Symbol::Document, Symbol::Download, Symbol::Music,
        Symbol::Picture, Symbol::Video, Symbol::Template, Symbol::Share, Symbol::Globe, Symbol::Code, Symbol::Prompt,
        Symbol::Zip, Symbol::Play, Symbol::Font, Symbol::Question, Symbol::Activity, Symbol::Pencil, Symbol::Calculator,
        Symbol::Calendar, Symbol::Clock, Symbol::Camera, Symbol::Lock, Symbol::Power, Symbol::Reboot, Symbol::Exit,
        Symbol::Install, Symbol::Folder, Symbol::Compass, Symbol::Brush, Symbol::Contrast,
    ];

    #[test]
    fn every_icon_renders() {
        for s in ALL {
            let (px, _) = rasterize(&symbol_svg(*s, [20, 20, 20, 255]), 32).expect("symbol parses");
            assert!(px.chunks_exact(4).any(|p| p[3] > 128), "{s:?} empty");
        }
        for (n, _, t, b, g) in APPS {
            assert!(rasterize(&tile_svg(*t, *b, *g), 48).is_some(), "{n}");
        }
        for (n, _, e, o) in PLACES {
            assert!(rasterize(&folder_svg(*e, *o), 48).is_some(), "{n}");
        }
        for (n, _, a, g, band) in MIMES {
            assert!(rasterize(&document_svg(*a, *g, *band), 48).is_some(), "{n}");
        }
        assert!(rasterize(&trash_svg(true), 48).is_some());
    }

    /// `OKAY_ICON_SHEET=/path/sheet.png cargo test icon_contact_sheet -- --ignored`
    #[test]
    #[ignore]
    fn icon_contact_sheet() {
        let Some(out) = std::env::var_os("OKAY_ICON_SHEET") else { return };
        let mut imgs: Vec<Vec<u8>> = Vec::new();
        for s in ALL {
            imgs.push(rasterize(&symbol_svg(*s, [235, 238, 245, 255]), 64).unwrap().0);
        }
        for (_, _, t, b, g) in APPS {
            imgs.push(rasterize(&tile_svg(*t, *b, *g), 64).unwrap().0);
        }
        for (_, _, e, o) in PLACES {
            imgs.push(rasterize(&folder_svg(*e, *o), 64).unwrap().0);
        }
        imgs.push(rasterize(&trash_svg(false), 64).unwrap().0);
        imgs.push(rasterize(&trash_svg(true), 64).unwrap().0);
        for (_, _, a, g, band) in MIMES {
            imgs.push(rasterize(&document_svg(*a, *g, *band), 64).unwrap().0);
        }
        let cols = 12u32;
        let cell = 76u32;
        let rows = (imgs.len() as u32).div_ceil(cols);
        let (w, h) = (cols * cell, rows * cell);
        let mut sheet = vec![0u8; (w * h * 4) as usize];
        for p in sheet.chunks_exact_mut(4) {
            p.copy_from_slice(&[44, 48, 60, 255]);
        }
        for (i, img) in imgs.iter().enumerate() {
            let (ox, oy) = ((i as u32 % cols) * cell + 6, (i as u32 / cols) * cell + 6);
            for y in 0..64 {
                for x in 0..64 {
                    let s = ((y * 64 + x) * 4) as usize;
                    let d = (((oy + y) * w + ox + x) * 4) as usize;
                    let a = img[s + 3] as u32;
                    for c in 0..3 {
                        sheet[d + c] = ((img[s + c] as u32 * a + sheet[d + c] as u32 * (255 - a)) / 255) as u8;
                    }
                }
            }
        }
        let f = std::fs::File::create(out).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&sheet).unwrap();
    }
}
