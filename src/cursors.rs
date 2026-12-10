//! Cursor engine: dynamically discovered cursor packs, a high-DPI vector renderer with a
//! real-time recolor engine, and an Xcursor theme exporter so client applications show the very
//! same pointer as the compositor.
//!
//! # Packs
//! Two kinds of packs are discovered at runtime:
//!
//! * **Vector packs** — a directory with a `pack.conf` and one SVG per cursor shape, searched in
//!   `~/.local/share/okay-de/cursors/`, `./cursors/packs/`, `<exe>/../../cursors/packs/` and
//!   `/usr/share/okay-de/cursors/`. SVGs may contain the tokens `{{fill}}` (primary fill — the
//!   only thing color variants change), `{{outline}}` (contrast outline) and `{{angle}}`
//!   (rotation for animated shapes). Shadows are part of the SVG and never recolored.
//! * **Xcursor themes** — any icon theme with a `cursors/` directory (Adwaita, Breeze, the legacy
//!   `okay-cursors` "Dark Glass" pack, …). They are shown as-is (not recolorable).
//!
//! `pack.conf` format (whitespace separated, `#` comments):
//! ```text
//! name macOS
//! fill #000000
//! outline #ffffff
//! cursor <shape> <file.svg> <hotspot-x> <hotspot-y> [<frames> <delay-ms>]
//! alias <shape> <name> <name> ...
//! ```
//! Coordinates use the SVG's 32×32 design grid; a 32-unit image is drawn at `size * 4/3`
//! logical pixels (so the standard size 24 gives a 32 px canvas, like macOS).
//!
//! The built-in **macOS** pack is generated from the templates in this file and installed to
//! `~/.local/share/okay-de/cursors/macOS` on startup (and can be exported with
//! `okay-de --export-cursor-pack <dir>`).

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt::Write as _,
    path::{Path, PathBuf},
};

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    utils::{Logical, Point, Size, Transform},
};

/// Built-in color variants: `(config id, label, primary fill)`. `default` uses the pack's fill.
pub const VARIANTS: [(&str, &str, [u8; 3]); 6] = [
    ("default", "Default", [0, 0, 0]),
    ("green", "Green", [48, 209, 88]),
    ("blue", "Blue", [10, 132, 255]),
    ("purple", "Purple", [191, 90, 242]),
    ("red", "Red", [255, 69, 58]),
    ("pink", "Pink", [255, 55, 95]),
];

/// Name of the generated Xcursor theme clients load (`XCURSOR_THEME`).
pub const ACTIVE_THEME: &str = "okay-active-cursors";
const BUILTIN_PACK: &str = "macOS";
const BUILTIN_VERSION: &str = "2";
const DESIGN_GRID: f32 = 32.0;

#[derive(Clone, Debug)]
struct VectorShape {
    svg: String,
    hotspot: (f32, f32),
    frames: u32,
    delay_ms: u32,
}

#[derive(Clone, Debug)]
enum PackKind {
    Vector {
        shapes: HashMap<String, VectorShape>,
        aliases: HashMap<String, String>,
        fill: [u8; 3],
        outline: [u8; 3],
    },
    Xcursor {
        cursors_dir: PathBuf,
    },
}

#[derive(Clone, Debug)]
pub struct PackInfo {
    pub name: String,
    pub dir: PathBuf,
    pub recolorable: bool,
}

#[derive(Clone, Debug)]
struct LoadedPack {
    name: String,
    kind: PackKind,
}

/// Effective cursor appearance.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorLook {
    pub pack: String,
    /// `None` → the pack's own fill.
    pub fill: Option<[u8; 3]>,
    /// Logical nominal size (24 = standard).
    pub size: i32,
}

impl CursorLook {
    pub fn from_panel(panel: &crate::panel::PanelState) -> Self {
        Self { pack: panel.cursor_pack.clone(), fill: variant_fill(&panel.cursor_variant, panel.cursor_custom_rgb), size: panel.cursor_size.clamp(16, 96) }
    }
}

/// Primary fill of a variant id (`None` for `default`).
pub fn variant_fill(variant: &str, custom: [u8; 3]) -> Option<[u8; 3]> {
    match variant {
        "default" | "" => None,
        "custom" => Some(custom),
        v => VARIANTS.iter().find(|(id, _, _)| *id == v).map(|(_, _, c)| *c),
    }
}

struct Frame {
    buffer: MemoryRenderBuffer,
    logical: Size<i32, Logical>,
    hotspot: Point<f64, Logical>,
    delay_ms: u64,
}

struct Engine {
    look: Option<CursorLook>,
    pack: Option<LoadedPack>,
    /// (shape name, physical px of the 32-unit canvas) → frames
    cache: HashMap<(String, u32), Option<Vec<Frame>>>,
}

thread_local! {
    static ENGINE: RefCell<Engine> = RefCell::new(Engine { look: None, pack: None, cache: HashMap::new() });
}

// ------------------------------------------------------------------------------------------
// Discovery & loading
// ------------------------------------------------------------------------------------------

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

fn data_home() -> Option<PathBuf> {
    match std::env::var_os("XDG_DATA_HOME") {
        Some(d) if !d.is_empty() => Some(PathBuf::from(d)),
        _ => home().map(|h| h.join(".local/share")),
    }
}

/// User directory for vector cursor packs.
pub fn user_packs_dir() -> Option<PathBuf> {
    data_home().map(|d| d.join("okay-de/cursors"))
}

fn vector_pack_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = user_packs_dir() {
        dirs.push(d);
    }
    dirs.push(PathBuf::from("cursors/packs"));
    if let Some(root) = std::env::current_exe().ok().and_then(|e| e.parent()?.parent()?.parent().map(Path::to_path_buf)) {
        dirs.push(root.join("cursors/packs"));
    }
    dirs.push(PathBuf::from("/usr/local/share/okay-de/cursors"));
    dirs.push(PathBuf::from("/usr/share/okay-de/cursors"));
    dirs
}

fn xcursor_theme_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = data_home() {
        dirs.push(d.join("icons"));
    }
    if let Some(h) = home() {
        dirs.push(h.join(".icons"));
    }
    dirs.push(PathBuf::from("cursors"));
    dirs.push(PathBuf::from("/usr/local/share/icons"));
    dirs.push(PathBuf::from("/usr/share/icons"));
    dirs
}

/// Lists every available pack (vector packs first, then Xcursor themes), deduplicated by name.
pub fn discover_packs() -> Vec<PackInfo> {
    let mut out: Vec<PackInfo> = Vec::new();
    let push = |info: PackInfo, out: &mut Vec<PackInfo>| {
        if !out.iter().any(|p| p.name.eq_ignore_ascii_case(&info.name)) {
            out.push(info);
        }
    };
    for base in vector_pack_dirs() {
        let Ok(rd) = std::fs::read_dir(&base) else { continue };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join("pack.conf").is_file()).collect();
        entries.sort();
        for dir in entries {
            let name = read_pack_name(&dir).unwrap_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned());
            push(PackInfo { name, dir, recolorable: true }, &mut out);
        }
    }
    for base in xcursor_theme_dirs() {
        let Ok(rd) = std::fs::read_dir(&base) else { continue };
        let mut entries: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let c = p.join("cursors");
                c.join("default").exists() || c.join("left_ptr").exists()
            })
            .collect();
        entries.sort();
        for dir in entries {
            let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name == ACTIVE_THEME {
                continue;
            }
            push(PackInfo { name, dir, recolorable: false }, &mut out);
        }
    }
    out
}

fn read_pack_name(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("pack.conf")).ok()?;
    text.lines().find_map(|l| l.trim().strip_prefix("name ").map(|n| n.trim().to_string()))
}

fn load_pack(info: &PackInfo) -> Option<LoadedPack> {
    if !info.recolorable {
        return Some(LoadedPack { name: info.name.clone(), kind: PackKind::Xcursor { cursors_dir: info.dir.join("cursors") } });
    }
    let conf = std::fs::read_to_string(info.dir.join("pack.conf")).ok()?;
    let mut shapes = HashMap::new();
    let mut aliases = HashMap::new();
    let mut fill = [0, 0, 0];
    let mut outline = [255, 255, 255];
    for line in conf.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.first().copied() {
            Some("fill") if parts.len() >= 2 => fill = crate::panel::parse_hex_rgb(parts[1]).unwrap_or(fill),
            Some("outline") if parts.len() >= 2 => outline = crate::panel::parse_hex_rgb(parts[1]).unwrap_or(outline),
            Some("cursor") if parts.len() >= 5 => {
                let Ok(svg) = std::fs::read_to_string(info.dir.join(parts[2])) else {
                    tracing::warn!(pack = %info.name, file = parts[2], "Cursor SVG missing");
                    continue;
                };
                let hx = parts[3].parse::<f32>().unwrap_or(0.0);
                let hy = parts[4].parse::<f32>().unwrap_or(0.0);
                let frames = parts.get(5).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).clamp(1, 60);
                let delay_ms = parts.get(6).and_then(|v| v.parse::<u32>().ok()).unwrap_or(50).max(16);
                shapes.insert(parts[1].to_string(), VectorShape { svg, hotspot: (hx, hy), frames, delay_ms });
            }
            Some("alias") if parts.len() >= 3 => {
                for name in &parts[2..] {
                    aliases.insert((*name).to_string(), parts[1].to_string());
                }
            }
            _ => {}
        }
    }
    if shapes.is_empty() {
        return None;
    }
    Some(LoadedPack { name: info.name.clone(), kind: PackKind::Vector { shapes, aliases, fill, outline } })
}

fn resolve_pack(name: &str) -> Option<LoadedPack> {
    let packs = discover_packs();
    let info = packs
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .or_else(|| packs.iter().find(|p| p.name == BUILTIN_PACK))?;
    load_pack(info)
}

// ------------------------------------------------------------------------------------------
// Public API
// ------------------------------------------------------------------------------------------

/// Applies `look` to the compositor cursor immediately (cache is rebuilt lazily).
/// Returns `false` when it was already active.
pub fn set_look(look: CursorLook) -> bool {
    ENGINE.with(|e| {
        let mut e = e.borrow_mut();
        if e.look.as_ref() == Some(&look) {
            return false;
        }
        let pack_changed = e.look.as_ref().map(|l| l.pack != look.pack).unwrap_or(true) || e.pack.is_none();
        if pack_changed {
            e.pack = resolve_pack(&look.pack);
        }
        e.look = Some(look);
        e.cache.clear();
        true
    })
}

/// Applies the cursor preferences from `panel`: updates the compositor cursor now and, when the
/// look changed (or `force_export`), regenerates the client Xcursor theme on a background thread.
pub fn apply_prefs(panel: &crate::panel::PanelState, force_export: bool) {
    let look = CursorLook::from_panel(panel);
    if set_look(look.clone()) || force_export {
        export_client_theme(look);
    }
}

/// Updates only the compositor cursor (live preview while dragging the color picker).
pub fn preview_prefs(panel: &crate::panel::PanelState) {
    set_look(CursorLook::from_panel(panel));
}

/// Whether the active pack supports color variants.
pub fn active_pack_recolorable() -> bool {
    ENGINE.with(|e| matches!(e.borrow().pack.as_ref().map(|p| &p.kind), Some(PackKind::Vector { .. })))
}

/// Name of the pack actually in use (after fallback).
pub fn active_pack_name() -> Option<String> {
    ENGINE.with(|e| e.borrow().pack.as_ref().map(|p| p.name.clone()))
}

/// Returns the frame of cursor `name` to draw at `elapsed_ms`, rendered for output `scale`:
/// `(buffer, logical size, hotspot)`.
pub fn cursor_frame(name: &str, elapsed_ms: u64, scale: f64) -> Option<(MemoryRenderBuffer, Size<i32, Logical>, Point<f64, Logical>)> {
    ENGINE.with(|cell| {
        let mut e = cell.borrow_mut();
        let look = e.look.clone()?;
        let logical_px = logical_canvas_px(look.size);
        let phys_px = ((logical_px as f64) * scale.max(0.5)).round().max(8.0) as u32;
        let key = (name.to_string(), phys_px);
        if !e.cache.contains_key(&key) {
            let frames = build_frames(&e, &look, name, phys_px, logical_px).or_else(|| {
                let fallback = fallback_name(name);
                if fallback != name {
                    build_frames(&e, &look, fallback, phys_px, logical_px)
                } else {
                    None
                }
            });
            e.cache.insert(key.clone(), frames);
        }
        let frames = e.cache.get(&key)?.as_ref()?;
        let frame = pick_frame(frames, elapsed_ms);
        Some((frame.buffer.clone(), frame.logical, frame.hotspot))
    })
}

/// Straight-alpha RGBA preview of cursor `name` at `px`×`px` with the current look (frame 0).
pub fn preview_rgba(name: &str, px: u32) -> Option<Vec<u8>> {
    ENGINE.with(|cell| {
        let e = cell.borrow();
        let look = e.look.clone()?;
        match &e.pack.as_ref()?.kind {
            PackKind::Vector { shapes, aliases, fill, outline } => {
                let shape = lookup_shape(shapes, aliases, name)?;
                let svg = instantiate(&shape.svg, look.fill.unwrap_or(*fill), *outline, 0.0);
                let premul = rasterize(&svg, px)?;
                Some(unpremultiply(premul))
            }
            PackKind::Xcursor { cursors_dir } => {
                let (_, frames) = read_xcursor(&cursors_dir.join(xcursor_file_name(cursors_dir, name)?), px)?;
                let (rgba, w, h, _, _, _) = frames.into_iter().next()?;
                Some(unpremultiply(fit_square(&rgba, w, h, px)))
            }
        }
    })
}

fn logical_canvas_px(size: i32) -> i32 {
    ((size as f32) * DESIGN_GRID / 24.0).round() as i32
}

fn pick_frame(frames: &[Frame], elapsed_ms: u64) -> &Frame {
    if frames.len() == 1 {
        return &frames[0];
    }
    let total: u64 = frames.iter().map(|f| f.delay_ms).sum();
    let mut rem = if total > 0 { elapsed_ms % total } else { 0 };
    for f in frames {
        if rem < f.delay_ms {
            return f;
        }
        rem -= f.delay_ms;
    }
    &frames[0]
}

/// CSS name fallbacks for shapes a pack does not ship.
fn fallback_name(name: &str) -> &'static str {
    match name {
        "progress" | "wait" => "wait",
        "pointer" | "grab" | "grabbing" => "pointer",
        "text" | "vertical-text" => "text",
        n if n.ends_with("-resize") => "move",
        _ => "default",
    }
}

fn lookup_shape<'a>(shapes: &'a HashMap<String, VectorShape>, aliases: &HashMap<String, String>, name: &str) -> Option<&'a VectorShape> {
    shapes.get(name).or_else(|| aliases.get(name).and_then(|n| shapes.get(n)))
}

fn build_frames(e: &Engine, look: &CursorLook, name: &str, phys_px: u32, logical_px: i32) -> Option<Vec<Frame>> {
    let pack = e.pack.as_ref()?;
    let logical: Size<i32, Logical> = (logical_px, logical_px).into();
    match &pack.kind {
        PackKind::Vector { shapes, aliases, fill, outline } => {
            let shape = lookup_shape(shapes, aliases, name)?;
            let fill = look.fill.unwrap_or(*fill);
            let mut frames = Vec::with_capacity(shape.frames as usize);
            for i in 0..shape.frames {
                let angle = 360.0 * i as f32 / shape.frames as f32;
                let svg = instantiate(&shape.svg, fill, *outline, angle);
                let rgba = rasterize(&svg, phys_px)?;
                let buffer = MemoryRenderBuffer::from_slice(&rgba, Fourcc::Abgr8888, (phys_px as i32, phys_px as i32), 1, Transform::Normal, None);
                let k = logical_px as f64 / DESIGN_GRID as f64;
                frames.push(Frame {
                    buffer,
                    logical,
                    hotspot: Point::from((shape.hotspot.0 as f64 * k, shape.hotspot.1 as f64 * k)),
                    delay_ms: shape.delay_ms as u64,
                });
            }
            Some(frames)
        }
        PackKind::Xcursor { cursors_dir } => {
            let file = xcursor_file_name(cursors_dir, name)?;
            // Request the nominal size matching the output scale, then map the image found
            // (whose nominal size may differ) back onto `look.size` logical pixels.
            let wanted = (look.size as f64 * phys_px as f64 / logical_px.max(1) as f64).round() as u32;
            let (found, raw) = read_xcursor(&cursors_dir.join(file), wanted)?;
            let k = look.size as f64 / found.max(1) as f64;
            let frames = raw
                .into_iter()
                .map(|(rgba, w, h, xhot, yhot, delay)| {
                    let lw = (w as f64 * k).round().max(1.0) as i32;
                    let lh = (h as f64 * k).round().max(1.0) as i32;
                    let buffer = MemoryRenderBuffer::from_slice(&rgba, Fourcc::Abgr8888, (w as i32, h as i32), 1, Transform::Normal, None);
                    Frame {
                        buffer,
                        logical: (lw, lh).into(),
                        hotspot: Point::from((xhot as f64 * lw as f64 / w.max(1) as f64, yhot as f64 * lh as f64 / h.max(1) as f64)),
                        delay_ms: delay.max(16) as u64,
                    }
                })
                .collect::<Vec<_>>();
            if frames.is_empty() {
                None
            } else {
                Some(frames)
            }
        }
    }
}

fn xcursor_file_name(cursors_dir: &Path, name: &str) -> Option<String> {
    let mut candidates = vec![name.to_string()];
    for (css, legacy) in LEGACY_NAMES {
        if *css == name {
            candidates.extend(legacy.iter().map(|s| s.to_string()));
        }
    }
    candidates.push(fallback_name(name).to_string());
    candidates.push("left_ptr".into());
    candidates.into_iter().find(|c| cursors_dir.join(c).exists())
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn instantiate(template: &str, fill: [u8; 3], outline: [u8; 3], angle: f32) -> String {
    template
        .replace("{{fill}}", &hex(fill))
        .replace("{{outline}}", &hex(outline))
        .replace("{{angle}}", &format!("{:.2}", angle))
}

/// Rasterizes an SVG to a `px`×`px` premultiplied RGBA image.
fn rasterize(svg: &str, px: u32) -> Option<Vec<u8>> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg, &opt).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px)?;
    let s = px as f32 / tree.size().width().max(1.0);
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pixmap.as_mut());
    Some(pixmap.take())
}

fn unpremultiply(mut px: Vec<u8>) -> Vec<u8> {
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u16;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u16 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    px
}

/// Nearest-neighbour fit of a `w`×`h` image into a centered `px`×`px` square.
fn fit_square(rgba: &[u8], w: u32, h: u32, px: u32) -> Vec<u8> {
    let mut out = vec![0u8; (px * px * 4) as usize];
    let s = (px as f32 / w.max(h).max(1) as f32).min(1.0);
    let (dw, dh) = ((w as f32 * s) as u32, (h as f32 * s) as u32);
    let (ox, oy) = ((px - dw) / 2, (px - dh) / 2);
    for y in 0..dh {
        for x in 0..dw {
            let sx = ((x as f32 / s) as u32).min(w - 1);
            let sy = ((y as f32 / s) as u32).min(h - 1);
            let si = ((sy * w + sx) * 4) as usize;
            let di = (((oy + y) * px + ox + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
        }
    }
    out
}

// ------------------------------------------------------------------------------------------
// Xcursor I/O
// ------------------------------------------------------------------------------------------

const XCURSOR_IMAGE_TYPE: u32 = 0xfffd_0002;

/// One decoded Xcursor image: `(premultiplied RGBA, w, h, xhot, yhot, delay_ms)`.
type XcursorImage = (Vec<u8>, u32, u32, u32, u32, u32);

/// Reads all frames of the nominal size closest to `target` from an Xcursor file.
/// Returns `(chosen nominal size, frames)`.
pub fn read_xcursor(path: &Path, target: u32) -> Option<(u32, Vec<XcursorImage>)> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 16 || &data[0..4] != b"Xcur" {
        return None;
    }
    let rd = |off: usize| -> Option<u32> { data.get(off..off + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])) };
    let header = rd(4)? as usize;
    let ntoc = rd(12)? as usize;
    let mut toc = Vec::new();
    for i in 0..ntoc.min(4096) {
        let off = header + i * 12;
        if rd(off)? == XCURSOR_IMAGE_TYPE {
            toc.push((rd(off + 4)?, rd(off + 8)? as usize));
        }
    }
    let best = toc.iter().map(|(n, _)| *n).min_by_key(|n| n.abs_diff(target))?;
    let mut frames = Vec::new();
    for (nominal, pos) in toc {
        if nominal != best {
            continue;
        }
        let (w, h) = (rd(pos + 16)?, rd(pos + 20)?);
        if w == 0 || h == 0 || w > 512 || h > 512 {
            continue;
        }
        let len = (w * h * 4) as usize;
        let raw = data.get(pos + 36..pos + 36 + len)?;
        let mut rgba = Vec::with_capacity(len);
        for c in raw.chunks_exact(4) {
            rgba.extend_from_slice(&[c[2], c[1], c[0], c[3]]);
        }
        frames.push((rgba, w, h, rd(pos + 24)?, rd(pos + 28)?, rd(pos + 32)?));
    }
    if frames.is_empty() {
        None
    } else {
        Some((best, frames))
    }
}

/// Encodes Xcursor images: `(nominal size, premultiplied RGBA px×px, xhot, yhot, delay)`.
fn encode_xcursor(images: &[(u32, Vec<u8>, u32, u32, u32, u32)]) -> Vec<u8> {
    let ntoc = images.len() as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"Xcur");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&0x0001_0000u32.to_le_bytes());
    out.extend_from_slice(&ntoc.to_le_bytes());
    let mut pos = 16 + 12 * ntoc;
    for (nominal, _, px, ..) in images {
        out.extend_from_slice(&XCURSOR_IMAGE_TYPE.to_le_bytes());
        out.extend_from_slice(&nominal.to_le_bytes());
        out.extend_from_slice(&pos.to_le_bytes());
        pos += 36 + px * px * 4;
    }
    for (nominal, rgba, px, xhot, yhot, delay) in images {
        for v in [36u32, XCURSOR_IMAGE_TYPE, *nominal, 1, *px, *px, *xhot, *yhot, *delay] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for c in rgba.chunks_exact(4) {
            out.extend_from_slice(&[c[2], c[1], c[0], c[3]]);
        }
    }
    out
}

/// Regenerates `~/.local/share/icons/okay-active-cursors` for `look` on a background thread and
/// points `XCURSOR_THEME` / `XCURSOR_SIZE` (and GNOME's cursor settings) at it.
pub fn export_client_theme(look: CursorLook) {
    let Some(icons) = data_home().map(|d| d.join("icons")) else {
        return;
    };
    let packs = discover_packs();
    let Some(info) = packs.iter().find(|p| p.name.eq_ignore_ascii_case(&look.pack)).or_else(|| packs.iter().find(|p| p.name == BUILTIN_PACK)).cloned() else {
        return;
    };
    std::env::set_var("XCURSOR_SIZE", look.size.to_string());
    if !info.recolorable {
        // Xcursor theme: clients can use it directly.
        std::env::set_var("XCURSOR_THEME", &info.name);
        set_gnome_cursor(&info.name, look.size);
        return;
    }
    std::env::set_var("XCURSOR_THEME", ACTIVE_THEME);
    std::thread::spawn(move || {
        let Some(pack) = load_pack(&info) else { return };
        let PackKind::Vector { shapes, aliases, fill, outline } = &pack.kind else { return };
        let fill = look.fill.unwrap_or(*fill);
        let theme = icons.join(ACTIVE_THEME);
        let cursors = theme.join("cursors");
        let _ = std::fs::remove_dir_all(&cursors);
        if std::fs::create_dir_all(&cursors).is_err() {
            return;
        }
        let _ = std::fs::write(
            theme.join("index.theme"),
            format!("[Icon Theme]\nName={ACTIVE_THEME}\nComment=Generated by OKay DE from the {} cursor pack\n", pack.name),
        );
        let base = look.size.max(16) as u32;
        let mut nominals: Vec<u32> = [base, base * 4 / 3, base * 3 / 2, base * 2, base * 3].into_iter().collect();
        nominals.sort_unstable();
        nominals.dedup();
        for (name, shape) in shapes {
            let mut images = Vec::new();
            for &nominal in &nominals {
                let px = ((nominal as f32) * DESIGN_GRID / 24.0).round() as u32;
                let k = px as f32 / DESIGN_GRID;
                for i in 0..shape.frames {
                    let svg = instantiate(&shape.svg, fill, *outline, 360.0 * i as f32 / shape.frames as f32);
                    let Some(rgba) = rasterize(&svg, px) else { continue };
                    let hx = ((shape.hotspot.0 * k).round() as u32).min(px - 1);
                    let hy = ((shape.hotspot.1 * k).round() as u32).min(px - 1);
                    images.push((nominal, rgba, px, hx, hy, if shape.frames > 1 { shape.delay_ms } else { 0 }));
                }
            }
            if !images.is_empty() {
                let _ = std::fs::write(cursors.join(name), encode_xcursor(&images));
            }
        }
        // Aliases (CSS ↔ legacy X11 names and hashes) as symlinks.
        let mut links: Vec<(String, String)> = aliases.iter().map(|(a, t)| (a.clone(), t.clone())).collect();
        for (css, legacy) in LEGACY_NAMES {
            if shapes.contains_key(*css) {
                links.extend(legacy.iter().map(|l| (l.to_string(), css.to_string())));
            }
        }
        for (alias, target) in links {
            if alias != target && !shapes.contains_key(&alias) && shapes.contains_key(&target) {
                let _ = std::fs::remove_file(cursors.join(&alias));
                let _ = std::os::unix::fs::symlink(&target, cursors.join(&alias));
            }
        }
        set_gnome_cursor(ACTIVE_THEME, look.size);
        tracing::info!(pack = %pack.name, "Exported client cursor theme");
    });
}

fn set_gnome_cursor(theme: &str, size: i32) {
    let _ = std::process::Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "cursor-theme", theme])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let _ = std::process::Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "cursor-size", &size.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// CSS cursor names → legacy X11 / hashed names that toolkits still request.
const LEGACY_NAMES: &[(&str, &[&str])] = &[
    ("default", &["left_ptr", "arrow", "top_left_arrow", "x-cursor", "X_cursor"]),
    ("pointer", &["hand2", "hand1", "hand", "pointing_hand", "e29285e634086352946a0e7090d73106", "9d800788f1b08800ae810202380a0822"]),
    ("text", &["xterm", "ibeam", "008e7a9e5b2e2f0d3fa6c4b38d5d84fd"]),
    ("vertical-text", &["048008013003cff3c00c801001200000"]),
    ("wait", &["watch", "clock"]),
    ("progress", &["left_ptr_watch", "half-busy", "08e8e1c95fe2fc01f976f1e063a24ccd", "3ecb610c1bf2410f44200f48c40d3599"]),
    ("crosshair", &["cross", "tcross", "diamond_cross", "cross_reverse"]),
    ("grab", &["openhand", "fleur_open", "5aca4d189052212118709018842178c0"]),
    ("grabbing", &["closedhand", "dnd-none", "208530c400c041818281048008011002"]),
    ("not-allowed", &["no-drop", "forbidden", "circle", "crossed_circle", "dnd-no-drop", "03b6e0fcb3499374a867c041f52298f0"]),
    ("help", &["question_arrow", "whats_this", "left_ptr_help", "5c6cd98b3f3ebcb1f9c7f1c204630408", "d9ce0ab605698f320427677b458ad60b"]),
    ("copy", &["dnd-copy", "1081e37283d90000800003c07f3ef6bf", "6407b0e94181790501fd1e167b474872"]),
    ("alias", &["link", "dnd-link", "3085a0e285430894940527032f8b26df", "640fb0e74195791501fd1ed57b41487f"]),
    ("context-menu", &["dnd-ask"]),
    ("move", &["all-scroll", "fleur", "size_all", "dnd-move", "4498f0e0c1937ffe01fd06f973665830", "9081237383d90e509aa00f00170e968f"]),
    ("ew-resize", &["size_hor", "h_double_arrow", "sb_h_double_arrow", "028006030e0e7ebffc7f7070c0600140"]),
    ("ns-resize", &["size_ver", "v_double_arrow", "sb_v_double_arrow", "00008160000006810000408080010102"]),
    ("nwse-resize", &["size_fdiag", "bd_double_arrow", "c7088f0f3e6c8088236ef8e1e3e70000"]),
    ("nesw-resize", &["size_bdiag", "fd_double_arrow", "fcf1c3c7cd4491d801f1e1c78f100000"]),
    ("n-resize", &["top_side"]),
    ("s-resize", &["bottom_side"]),
    ("e-resize", &["right_side"]),
    ("w-resize", &["left_side"]),
    ("ne-resize", &["top_right_corner"]),
    ("nw-resize", &["top_left_corner"]),
    ("se-resize", &["bottom_right_corner"]),
    ("sw-resize", &["bottom_left_corner"]),
    ("col-resize", &["split_h", "14fef782d02440884392942c11205230"]),
    ("row-resize", &["split_v", "2870a09082c103050810ffdffffe0204"]),
    ("cell", &["plus"]),
    ("zoom-in", &["zoom_in"]),
    ("zoom-out", &["zoom_out"]),
];

// ------------------------------------------------------------------------------------------
// Built-in macOS pack (vector templates)
// ------------------------------------------------------------------------------------------

/// Wraps shape geometry into a full SVG with the shared soft drop shadow. `pieces` is drawn
/// twice: first stroked + filled with the outline color (forming a seamless union outline), then
/// filled with the primary fill. `overlay` is drawn on top (details, badges).
fn svg_outlined(pieces: &str, outline_w: f32, overlay: &str) -> String {
    svg_doc(&format!(
        r#"<g fill="{{{{outline}}}}" stroke="{{{{outline}}}}" stroke-width="{outline_w}" stroke-linejoin="round" stroke-linecap="round">{pieces}</g><g fill="{{{{fill}}}}">{pieces}</g>{overlay}"#
    ))
}

/// Stroke-only shapes (I-beam, crosshair): a wide outline stroke under a narrow fill stroke.
fn svg_stroked(path: &str, outline_w: f32, fill_w: f32, extra: &str) -> String {
    svg_doc(&format!(
        r#"<path d="{path}" fill="none" stroke="{{{{outline}}}}" stroke-width="{outline_w}" stroke-linecap="round" stroke-linejoin="round"/><path d="{path}" fill="none" stroke="{{{{fill}}}}" stroke-width="{fill_w}" stroke-linecap="round" stroke-linejoin="round"/>{extra}"#
    ))
}

fn svg_doc(body: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="32" height="32"><defs><filter id="sh" x="-40%" y="-40%" width="180%" height="180%" color-interpolation-filters="sRGB"><feDropShadow dx="0" dy="0.85" stdDeviation="0.8" flood-color="#000000" flood-opacity="0.38"/></filter><radialGradient id="gloss" cx="0.36" cy="0.3" r="0.75"><stop offset="0" stop-color="#ffffff" stop-opacity="0.55"/><stop offset="0.55" stop-color="#ffffff" stop-opacity="0.08"/><stop offset="1" stop-color="#ffffff" stop-opacity="0"/></radialGradient></defs><g filter="url(#sh)">{body}</g></svg>"##
    )
}

const ARROW: &str = r#"<path d="M9 5 L9 25.6 L13.9 21 L17.5 28.8 L20.7 27.4 L17.2 19.8 L23.8 19.8 Z"/>"#;
const ARROW_SMALL: &str = r#"<path d="M7 4 L7 21.5 L11.1 17.6 L14.1 24.2 L16.8 23 L13.9 16.6 L19.5 16.6 Z"/>"#;

fn beach_ball(cx: f32, cy: f32, r: f32, spin: bool) -> String {
    const COLORS: [&str; 6] = ["#ff3b30", "#ff9500", "#ffcc00", "#34c759", "#0a84ff", "#af52de"];
    let mut s = String::new();
    let _ = write!(s, r#"<circle cx="{cx}" cy="{cy}" r="{}" fill="{{{{outline}}}}"/>"#, r + 1.1);
    if spin {
        let _ = write!(s, r#"<g transform="rotate({{{{angle}}}} {cx} {cy})">"#);
    } else {
        s.push_str("<g>");
    }
    for (i, col) in COLORS.iter().enumerate() {
        let a0 = (i as f32 * 60.0 - 90.0).to_radians();
        let a1 = ((i + 1) as f32 * 60.0 - 90.0).to_radians();
        let (x0, y0) = (cx + r * a0.cos(), cy + r * a0.sin());
        let (x1, y1) = (cx + r * a1.cos(), cy + r * a1.sin());
        // Slightly curved (swirled) sector edges like the classic spinning wheel.
        let (mx, my) = (cx + r * 0.55 * (a0 + 0.45).cos(), cy + r * 0.55 * (a0 + 0.45).sin());
        let _ = write!(
            s,
            r#"<path d="M{cx} {cy} Q{mx:.2} {my:.2} {x0:.2} {y0:.2} A{r} {r} 0 0 1 {x1:.2} {y1:.2} Z" fill="{col}"/>"#
        );
    }
    s.push_str("</g>");
    let _ = write!(s, r#"<circle cx="{cx}" cy="{cy}" r="{r}" fill="url(#gloss)"/>"#);
    s
}

fn badge(kind: &str) -> String {
    let (cx, cy, r) = (24.5, 24.5, 5.4);
    let ring = format!(r#"<circle cx="{cx}" cy="{cy}" r="{}" fill="{{{{outline}}}}"/>"#, r + 1.1);
    match kind {
        "copy" => format!(
            r##"{ring}<circle cx="{cx}" cy="{cy}" r="{r}" fill="#30c158"/><path d="M{cx} {} V{} M{} {cy} H{}" stroke="#ffffff" stroke-width="1.7" stroke-linecap="round"/>"##,
            cy - 2.8, cy + 2.8, cx - 2.8, cx + 2.8
        ),
        "help" => format!(
            r##"{ring}<circle cx="{cx}" cy="{cy}" r="{r}" fill="#0a84ff"/><path d="M{} {} Q{} {} {cx} {} Q{} {} {} {} Q{cx} {} {cx} {}" fill="none" stroke="#ffffff" stroke-width="1.5" stroke-linecap="round"/><circle cx="{cx}" cy="{}" r="0.9" fill="#ffffff"/>"##,
            cx - 2.1, cy - 1.6, cx - 2.0, cy - 3.6, cy - 3.6, cx + 2.2, cy - 3.6, cx + 2.0, cy - 1.4, cy - 0.4, cy + 0.9, cy + 3.0
        ),
        "alias" => format!(
            r##"{ring}<circle cx="{cx}" cy="{cy}" r="{r}" fill="#3a3a3c"/><path d="M{} {} Q{} {} {} {} M{} {} L{} {} L{} {}" fill="none" stroke="#ffffff" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"##,
            cx - 2.6, cy + 2.6, cx - 2.6, cy - 2.2, cx + 2.4, cy - 2.2, cx + 0.6, cy - 4.0, cx + 2.6, cy - 2.2, cx + 0.6, cy - 0.4
        ),
        "context-menu" => format!(
            r##"<rect x="{}" y="{}" width="11" height="10" rx="2.2" fill="{{{{outline}}}}"/><rect x="{}" y="{}" width="9" height="8" rx="1.6" fill="#3a3a3c"/><path d="M{} {} H{} M{} {} H{} M{} {} H{}" stroke="#ffffff" stroke-width="1.1" stroke-linecap="round"/>"##,
            cx - 5.5, cy - 5.0, cx - 4.5, cy - 4.0, cx - 2.8, cy - 1.8, cx + 2.8, cx - 2.8, cy, cx + 2.8, cx - 2.8, cy + 1.8, cx + 1.2
        ),
        "progress" => beach_ball(cx, cy, r, true),
        _ => String::new(),
    }
}

fn double_arrow(rot: f32) -> String {
    svg_outlined(
        &format!(r#"<path transform="rotate({rot} 16 16)" d="M4.5 16 L10.5 10 L10.5 13.8 L21.5 13.8 L21.5 10 L27.5 16 L21.5 22 L21.5 18.2 L10.5 18.2 L10.5 22 Z"/>"#),
        2.6,
        "",
    )
}

fn edge_arrow(rot: f32) -> String {
    svg_outlined(
        &format!(
            r#"<g transform="rotate({rot} 16 16)"><path d="M9.4 13.9 L18.6 13.9 L18.6 9.8 L25.4 16 L18.6 22.2 L18.6 18.1 L9.4 18.1 Z"/><rect x="5.6" y="8.6" width="2.7" height="14.8" rx="1.1"/></g>"#
        ),
        2.6,
        "",
    )
}

/// Built-in macOS-style pack: `(shape, svg, hotspot, frames, delay_ms, aliases)`.
fn builtin_shapes() -> Vec<(&'static str, String, (f32, f32), u32, u32)> {
    const IBEAM: &str = "M12.4 6.4 Q15.2 6.4 16 8.3 Q16.8 6.4 19.6 6.4 M16 8.3 V23.7 M12.4 25.6 Q15.2 25.6 16 23.7 Q16.8 25.6 19.6 25.6 M13.9 16 H18.1";
    let hand_point = r#"<rect x="11" y="3" width="4.4" height="15" rx="2.2"/><rect x="15" y="10" width="4.1" height="9" rx="2"/><rect x="18.9" y="11.4" width="3.9" height="8" rx="1.9"/><rect x="22.5" y="13" width="3.5" height="7.5" rx="1.7"/><rect x="11" y="15" width="15" height="11.5" rx="4.6"/><rect x="6.4" y="13.8" width="4" height="9.4" rx="2" transform="rotate(-38 8.4 18.5)"/>"#;
    let hand_point_lines = r#"<path d="M15.2 15.2 V19 M19 15.6 V19.4 M22.6 16.2 V20" fill="none" stroke="{{outline}}" stroke-width="0.85" stroke-linecap="round"/>"#;
    let hand_open = r#"<rect x="10.4" y="6" width="3.7" height="12" rx="1.85"/><rect x="14.3" y="4.4" width="3.7" height="13" rx="1.85"/><rect x="18.2" y="5.6" width="3.7" height="12" rx="1.85"/><rect x="22" y="8.6" width="3.4" height="10" rx="1.7"/><rect x="5.6" y="13" width="3.8" height="9" rx="1.9" transform="rotate(-40 7.5 17.5)"/><rect x="10" y="14" width="15.4" height="12.6" rx="5"/>"#;
    let hand_open_lines = r#"<path d="M14.2 12.5 V17 M18.1 12.5 V17 M21.9 13 V17.4" fill="none" stroke="{{outline}}" stroke-width="0.85" stroke-linecap="round"/>"#;
    let hand_closed = r#"<rect x="10" y="9.6" width="3.8" height="7" rx="1.9"/><rect x="13.8" y="9" width="3.8" height="7" rx="1.9"/><rect x="17.6" y="9.4" width="3.8" height="7" rx="1.9"/><rect x="21.2" y="10.6" width="3.5" height="6.4" rx="1.75"/><rect x="7.2" y="14.6" width="4" height="7" rx="2" transform="rotate(-20 9.2 18)"/><rect x="9.5" y="12.4" width="15.5" height="13.8" rx="5.4"/>"#;
    let hand_closed_lines = r#"<path d="M13.8 12.6 V15.4 M17.6 12.6 V15.4 M21.3 13 V15.6" fill="none" stroke="{{outline}}" stroke-width="0.85" stroke-linecap="round"/>"#;
    let not_allowed = r#"<path fill-rule="evenodd" d="M6 16 A10 10 0 1 1 26 16 A10 10 0 1 1 6 16 Z M9.3 16 A6.7 6.7 0 1 0 22.7 16 A6.7 6.7 0 1 0 9.3 16 Z"/><rect x="14.4" y="7" width="3.2" height="18" transform="rotate(-45 16 16)"/>"#;
    let move4 = r#"<path d="M16 3.5 L21 9 H17.9 V14.1 H23 V11 L28.5 16 L23 21 V17.9 H17.9 V23 H21 L16 28.5 L11 23 H14.1 V17.9 H9 V21 L3.5 16 L9 11 V14.1 H14.1 V9 H11 Z"/>"#;
    let col = r#"<path d="M3.6 16 L9 10.8 V14 H12.6 V18 H9 V21.2 Z"/><path d="M28.4 16 L23 10.8 V14 H19.4 V18 H23 V21.2 Z"/><rect x="14.2" y="6.5" width="3.6" height="19" rx="1.1"/>"#;
    let cell = r#"<path d="M13.2 6 H18.8 V13.2 H26 V18.8 H18.8 V26 H13.2 V18.8 H6 V13.2 H13.2 Z"/>"#;
    let lens = r#"<circle cx="13.5" cy="13.5" r="8.2"/><rect x="18.5" y="17" width="3.6" height="10.5" rx="1.8" transform="rotate(-45 20.3 22.2)"/>"#;
    let zoom = |plus: bool| {
        let mut o = String::from(r#"<circle cx="13.5" cy="13.5" r="5.9" fill="{{outline}}"/>"#);
        o.push_str(r#"<path d="M10.6 13.5 H16.4" stroke="{{fill}}" stroke-width="1.7" stroke-linecap="round"/>"#);
        if plus {
            o.push_str(r#"<path d="M13.5 10.6 V16.4" stroke="{{fill}}" stroke-width="1.7" stroke-linecap="round"/>"#);
        }
        svg_outlined(lens, 2.4, &o)
    };
    let arrow_with = |b: &str| svg_outlined(ARROW_SMALL, 2.5, &badge(b));

    let mut v: Vec<(&'static str, String, (f32, f32), u32, u32)> = vec![
        ("default", svg_outlined(ARROW, 2.6, ""), (9.0, 5.0), 1, 0),
        ("pointer", svg_outlined(hand_point, 2.4, hand_point_lines), (13.2, 3.4), 1, 0),
        ("grab", svg_outlined(hand_open, 2.4, hand_open_lines), (16.0, 15.0), 1, 0),
        ("grabbing", svg_outlined(hand_closed, 2.4, hand_closed_lines), (16.0, 15.0), 1, 0),
        ("text", svg_stroked(IBEAM, 3.9, 1.8, ""), (16.0, 16.0), 1, 0),
        (
            "vertical-text",
            svg_doc(&format!(
                r#"<g transform="rotate(90 16 16)"><path d="{IBEAM}" fill="none" stroke="{{{{outline}}}}" stroke-width="3.9" stroke-linecap="round"/><path d="{IBEAM}" fill="none" stroke="{{{{fill}}}}" stroke-width="1.8" stroke-linecap="round"/></g>"#
            )),
            (16.0, 16.0),
            1,
            0,
        ),
        (
            "crosshair",
            svg_stroked(
                "M16 4.5 V12.6 M16 19.4 V27.5 M4.5 16 H12.6 M19.4 16 H27.5",
                3.8,
                1.7,
                r#"<circle cx="16" cy="16" r="1.4" fill="{{outline}}"/><circle cx="16" cy="16" r="0.85" fill="{{fill}}"/>"#,
            ),
            (16.0, 16.0),
            1,
            0,
        ),
        ("cell", svg_outlined(cell, 2.4, ""), (16.0, 16.0), 1, 0),
        ("wait", svg_doc(&beach_ball(16.0, 16.0, 9.6, true)), (16.0, 16.0), 12, 55),
        ("progress", arrow_with("progress"), (7.0, 4.0), 12, 55),
        ("help", arrow_with("help"), (7.0, 4.0), 1, 0),
        ("copy", arrow_with("copy"), (7.0, 4.0), 1, 0),
        ("alias", arrow_with("alias"), (7.0, 4.0), 1, 0),
        ("context-menu", arrow_with("context-menu"), (7.0, 4.0), 1, 0),
        ("not-allowed", svg_outlined(not_allowed, 2.4, ""), (16.0, 16.0), 1, 0),
        ("move", svg_outlined(move4, 2.6, ""), (16.0, 16.0), 1, 0),
        ("col-resize", svg_outlined(col, 2.6, ""), (16.0, 16.0), 1, 0),
        ("row-resize", svg_outlined(&format!(r#"<g transform="rotate(90 16 16)">{col}</g>"#), 2.6, ""), (16.0, 16.0), 1, 0),
        ("ew-resize", double_arrow(0.0), (16.0, 16.0), 1, 0),
        ("ns-resize", double_arrow(90.0), (16.0, 16.0), 1, 0),
        ("nwse-resize", double_arrow(45.0), (16.0, 16.0), 1, 0),
        ("nesw-resize", double_arrow(-45.0), (16.0, 16.0), 1, 0),
        ("zoom-in", zoom(true), (13.5, 13.5), 1, 0),
        ("zoom-out", zoom(false), (13.5, 13.5), 1, 0),
    ];
    for (name, rot) in [
        ("e-resize", 0.0),
        ("se-resize", 45.0),
        ("s-resize", 90.0),
        ("sw-resize", 135.0),
        ("w-resize", 180.0),
        ("nw-resize", 225.0),
        ("n-resize", 270.0),
        ("ne-resize", 315.0),
    ] {
        v.push((name, edge_arrow(rot), (16.0, 16.0), 1, 0));
    }
    v
}

/// Writes the built-in macOS vector pack to `dir` (SVG templates + `pack.conf`).
pub fn export_builtin_pack(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut conf = String::new();
    conf.push_str("# OKay DE vector cursor pack (generated)\n");
    conf.push_str("# Tokens in the SVGs: {{fill}} = primary fill (recolored by variants), {{outline}}, {{angle}}\n");
    let _ = writeln!(conf, "name {BUILTIN_PACK}");
    let _ = writeln!(conf, "version {BUILTIN_VERSION}");
    conf.push_str("fill #000000\noutline #ffffff\n");
    for (name, svg, (hx, hy), frames, delay) in builtin_shapes() {
        let file = format!("{name}.svg");
        std::fs::write(dir.join(&file), svg)?;
        if frames > 1 {
            let _ = writeln!(conf, "cursor {name} {file} {hx} {hy} {frames} {delay}");
        } else {
            let _ = writeln!(conf, "cursor {name} {file} {hx} {hy}");
        }
    }
    std::fs::write(dir.join("pack.conf"), conf)
}

/// Installs (or upgrades) the built-in macOS pack into the user packs directory.
pub fn ensure_builtin_pack_installed() {
    let Some(dir) = user_packs_dir().map(|d| d.join(BUILTIN_PACK)) else {
        return;
    };
    let current = std::fs::read_to_string(dir.join("pack.conf"))
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("version ").map(|v| v.trim().to_string())));
    if current.as_deref() == Some(BUILTIN_VERSION) {
        return;
    }
    if let Err(err) = export_builtin_pack(&dir) {
        tracing::warn!(?err, "Could not install the built-in cursor pack");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_svgs_render() {
        for (name, svg, ..) in builtin_shapes() {
            let s = instantiate(&svg, [10, 132, 255], [255, 255, 255], 30.0);
            let px = rasterize(&s, 48).unwrap_or_else(|| panic!("{name} failed to parse"));
            assert!(px.chunks_exact(4).any(|p| p[3] > 200), "{name} rendered empty");
        }
    }

    #[test]
    fn recolor_touches_only_fill() {
        let svg = builtin_shapes().into_iter().find(|s| s.0 == "default").unwrap().1;
        let a = rasterize(&instantiate(&svg, [0, 0, 0], [255, 255, 255], 0.0), 64).unwrap();
        let b = rasterize(&instantiate(&svg, [255, 0, 0], [255, 255, 255], 0.0), 64).unwrap();
        // Alpha (silhouette, outline, shadow) is identical; only colors inside the fill differ.
        assert!(a.chunks_exact(4).zip(b.chunks_exact(4)).all(|(x, y)| x[3] == y[3]));
        assert!(a != b);
    }

    #[test]
    fn xcursor_roundtrip() {
        let img = vec![255u8; 32 * 32 * 4];
        let data = encode_xcursor(&[(24, img, 32, 3, 4, 0)]);
        let p = std::env::temp_dir().join(format!("okay-xcur-test-{}", std::process::id()));
        std::fs::write(&p, data).unwrap();
        let (nominal, f) = read_xcursor(&p, 24).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(nominal, 24);
        assert_eq!((f[0].1, f[0].2, f[0].3, f[0].4), (32, 32, 3, 4));
    }
}

#[cfg(test)]
mod sheet {
    /// `OKAY_CURSOR_SHEET=/path/sheet.png cargo test cursor_contact_sheet -- --ignored`
    #[test]
    #[ignore]
    fn cursor_contact_sheet() {
        let Some(out) = std::env::var_os("OKAY_CURSOR_SHEET") else { return };
        let shapes = super::builtin_shapes();
        let (cell, cols) = (72u32, 8u32);
        let fills = [[0, 0, 0], [10, 132, 255], [255, 55, 95]];
        let rows = (shapes.len() as u32).div_ceil(cols) * fills.len() as u32;
        let (w, h) = (cell * cols, cell * rows);
        let mut img = vec![0u8; (w * h * 4) as usize];
        for p in img.chunks_exact_mut(4) {
            p.copy_from_slice(&[150, 156, 168, 255]);
        }
        for (fi, fill) in fills.iter().enumerate() {
            for (i, (_, svg, ..)) in shapes.iter().enumerate() {
                let px = super::rasterize(&super::instantiate(svg, *fill, [255, 255, 255], 20.0), 64).unwrap();
                let base_row = fi as u32 * (shapes.len() as u32).div_ceil(cols);
                let (ox, oy) = ((i as u32 % cols) * cell + 4, (base_row + i as u32 / cols) * cell + 4);
                for y in 0..64 {
                    for x in 0..64 {
                        let s = ((y * 64 + x) * 4) as usize;
                        let d = (((oy + y) * w + ox + x) * 4) as usize;
                        let a = px[s + 3] as u32;
                        for c in 0..3 {
                            img[d + c] = (px[s + c] as u32 + img[d + c] as u32 * (255 - a) / 255) as u8;
                        }
                    }
                }
            }
        }
        let f = std::fs::File::create(out).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&img).unwrap();
    }
}
