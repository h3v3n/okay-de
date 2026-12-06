use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

use crate::panel::Canvas;

#[derive(Debug, Clone)]
pub struct DecodedIcon {
    pub width: i32,
    pub height: i32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIconKind {
    Home,
    Terminal,
    Files,
    Browser,
    Settings,
    SystemMonitor,
    Screenshot,
    TextEditor,
    Calculator,
    Calendar,
    Clock,
    Camera,
    AudioPlayer,
    Folder,
    GenericApp,
}

impl VectorIconKind {
    pub fn from_hint(name: &str, exec: &str, is_dir: bool) -> Self {
        if is_dir {
            return Self::Folder;
        }
        let s = format!("{} {}", name.to_lowercase(), exec.to_lowercase());
        if s.contains("terminal") || s.contains("foot") || s.contains("kitty") || s.contains("alacritty") || s.contains("wezterm") || s.contains("konsole") || s.contains("xterm") {
            Self::Terminal
        } else if s.contains("firefox") || s.contains("chrom") || s.contains("brave") || s.contains("browser") || s.contains("floorp") || s.contains("zen") {
            Self::Browser
        } else if s.contains("thunar") || s.contains("dolphin") || s.contains("nautilus") || s.contains("nemo") || s.contains("pcmanfm") || s.contains("files") {
            Self::Files
        } else if s.contains("settings") || s.contains("control") || s.contains("preferences") {
            Self::Settings
        } else if s.contains("monitor") || s.contains("btop") || s.contains("htop") || s.contains("system") {
            Self::SystemMonitor
        } else if s.contains("calculator") || s.contains("kcalc") || s.contains("qalculate") || s.contains("galculator") {
            Self::Calculator
        } else if s.contains("calendar") || s.contains("kalendar") {
            Self::Calendar
        } else if s.contains("clock") || s.contains("timer") {
            Self::Clock
        } else if s.contains("camera") || s.contains("snapshot") || s.contains("cheese") || s.contains("kamoso") {
            Self::Camera
        } else if s.contains("audio") || s.contains("music") || s.contains("decibels") || s.contains("rhythmbox") || s.contains("audacious") || s.contains("spotify") || s.contains("vlc") || s.contains("mpv") {
            Self::AudioPlayer
        } else if s.contains("screenshot") || s.contains("grim") {
            Self::Screenshot
        } else if s.contains("edit") || s.contains("code") || s.contains("vim") || s.contains("gedit") || s.contains("kate") || s.contains("mousepad") {
            Self::TextEditor
        } else if s == "home" {
            Self::Home
        } else {
            Self::GenericApp
        }
    }
}

#[derive(Debug, Clone)]
enum IconCacheEntry {
    Loading,
    Ready(DecodedIcon),
    Missing,
}

static ICON_CACHE: OnceLock<Mutex<HashMap<String, IconCacheEntry>>> = OnceLock::new();
const CANONICAL_ICON_SIZE: i32 = 96;

/// Non-blocking icon lookup: returns cached high-res RGBA icon if ready, or schedules background
/// decoding (PNG / SVG via `rsvg-convert`) at `CANONICAL_ICON_SIZE` so dynamic Dock zoom never misses cache.
pub fn load_system_icon(icon_name: &str, _target_size: i32) -> Option<DecodedIcon> {
    let trimmed = icon_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = cache.lock() {
        match guard.get(trimmed) {
            Some(IconCacheEntry::Ready(icon)) => return Some(icon.clone()),
            Some(IconCacheEntry::Loading) | Some(IconCacheEntry::Missing) => return None,
            None => {
                guard.insert(trimmed.to_string(), IconCacheEntry::Loading);
            }
        }
    }

    crate::worker::dispatch(crate::worker::WorkerRequest::LoadIcon {
        name: trimmed.to_string(),
        target_size: CANONICAL_ICON_SIZE,
    });
    None
}

/// Synchronous icon loader executed on the background worker thread.
pub fn load_system_icon_sync(icon_name: &str, target_size: i32) {
    let trimmed = icon_name.trim();
    if trimmed.is_empty() {
        return;
    }
    let decode_sz = target_size.max(CANONICAL_ICON_SIZE);
    let loaded = find_icon_path(trimmed).and_then(|p| decode_icon_file(&p, decode_sz));
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = cache.lock() {
        match loaded {
            Some(icon) => {
                guard.insert(trimmed.to_string(), IconCacheEntry::Ready(icon));
            }
            None => {
                guard.insert(trimmed.to_string(), IconCacheEntry::Missing);
            }
        }
    }
}

static ICON_THEME_CHAIN: OnceLock<Vec<String>> = OnceLock::new();

fn read_ini_icon_theme(path: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(key) {
            if let Some(val) = rest.trim().strip_prefix('=') {
                let theme = val.trim().trim_matches('"').trim_matches('\'');
                if !theme.is_empty() {
                    return Some(theme.to_string());
                }
            }
        }
    }
    None
}

fn read_theme_inherits(theme_name: &str, roots: &[PathBuf]) -> Vec<String> {
    for root in roots {
        let idx_path = root.join(theme_name).join("index.theme");
        if let Ok(text) = fs::read_to_string(idx_path) {
            for line in text.lines() {
                if let Some(rest) = line.trim().strip_prefix("Inherits=") {
                    return rest
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
        }
    }
    Vec::new()
}

fn icon_theme_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        roots.push(h.join(".local/share/icons"));
        roots.push(h.join(".icons"));
        roots.push(h.join(".local/share/flatpak/exports/share/icons"));
    }
    roots.push(PathBuf::from("/var/lib/flatpak/exports/share/icons"));
    roots.push(PathBuf::from("/usr/local/share/icons"));
    roots.push(PathBuf::from("/usr/share/icons"));
    roots
}

fn active_icon_theme_chain() -> &'static Vec<String> {
    ICON_THEME_CHAIN.get_or_init(|| {
        let roots = icon_theme_roots();
        let mut seeds: Vec<String> = Vec::new();
        for env_key in ["OKAY_ICON_THEME", "GTK_ICON_THEME"] {
            if let Ok(val) = std::env::var(env_key) {
                if !val.trim().is_empty() {
                    seeds.push(val.trim().to_string());
                }
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            for (cfg, key) in [
                (h.join(".config/gtk-4.0/settings.ini"), "gtk-icon-theme-name"),
                (h.join(".config/gtk-3.0/settings.ini"), "gtk-icon-theme-name"),
                (h.join(".config/kdeglobals"), "Theme"),
            ] {
                if let Some(t) = read_ini_icon_theme(&cfg, key) {
                    seeds.push(t);
                }
            }
        }
        for builtin in [
            "okay-icons",
            "Papirus",
            "Papirus-Dark",
            "Adwaita",
            "breeze",
            "breeze-dark",
            "Tela",
            "Colloid",
            "WhiteSur",
            "hicolor",
        ] {
            seeds.push(builtin.to_string());
        }

        let mut chain: Vec<String> = Vec::new();
        let mut queue = seeds;
        while let Some(theme) = queue.first().cloned() {
            queue.remove(0);
            if chain.iter().any(|t| t == &theme) {
                continue;
            }
            let parents = read_theme_inherits(&theme, &roots);
            chain.push(theme);
            for p in parents {
                if !chain.iter().any(|t| t == &p) {
                    queue.push(p);
                }
            }
        }

        // Also include any other installed themes under /usr/share/icons or ~/.local/share/icons
        for root in &roots {
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() && p.join("index.theme").is_file() {
                        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                            if !chain.iter().any(|t| t == name) {
                                chain.push(name.to_string());
                            }
                        }
                    }
                }
            }
        }
        chain
    })
}

fn strip_known_icon_ext(icon_name: &str) -> &str {
    for ext in [".png", ".svg", ".xpm", ".ico", ".PNG", ".SVG"] {
        if let Some(stripped) = icon_name.strip_suffix(ext) {
            return stripped;
        }
    }
    icon_name
}

fn find_icon_path(icon_name: &str) -> Option<PathBuf> {
    let cleaned = icon_name.trim().trim_matches('"');
    let cleaned = cleaned.strip_prefix("file://").unwrap_or(cleaned);
    let direct = PathBuf::from(cleaned);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct);
    }

    // Preserve reverse-DNS dots like `org.gnome.Calculator`; only strip real image extensions.
    let base_name = strip_known_icon_ext(cleaned);
    let lower_name = base_name.to_lowercase();
    let roots = icon_theme_roots();
    let themes = active_icon_theme_chain();

    const SUBDIRS: &[&str] = &[
        "scalable/apps",
        "256x256/apps",
        "128x128/apps",
        "96x96/apps",
        "64x64/apps",
        "48x48/apps",
        "32x32/apps",
        "512x512/apps",
        "apps/scalable",
        "apps/128",
        "apps/64",
        "apps/48",
        "apps/32",
        "scalable/categories",
        "48x48/categories",
        "64x64/categories",
        "scalable/places",
        "48x48/places",
        "64x64/places",
        "scalable/devices",
        "48x48/devices",
        "64x64/devices",
        "scalable/mimetypes",
        "48x48/mimetypes",
        "64x64/mimetypes",
        "scalable/status",
        "48x48/status",
        "symbolic/apps",
        "symbolic/categories",
        "symbolic/devices",
        "symbolic/places",
    ];

    for theme in themes {
        for root in &roots {
            let theme_dir = root.join(theme);
            if !theme_dir.is_dir() {
                continue;
            }
            for sub in SUBDIRS {
                let dir = theme_dir.join(sub);
                if !dir.is_dir() {
                    continue;
                }
                for candidate_stem in [base_name, lower_name.as_str()] {
                    for ext in ["png", "svg"] {
                        let candidate = dir.join(format!("{}.{}", candidate_stem, ext));
                        if candidate.is_file() {
                            return Some(candidate);
                        }
                    }
                    let sym = dir.join(format!("{}-symbolic.svg", candidate_stem));
                    if sym.is_file() {
                        return Some(sym);
                    }
                }
            }
        }
    }

    let pixmaps = Path::new("/usr/share/pixmaps");
    if pixmaps.is_dir() {
        for candidate_stem in [base_name, lower_name.as_str()] {
            for ext in ["png", "svg"] {
                let candidate = pixmaps.join(format!("{}.{}", candidate_stem, ext));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn rasterize_svg_resvg(svg_bytes: &[u8], target_size: i32, is_symbolic: bool) -> Option<DecodedIcon> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(svg_bytes, &opt).ok()?;
    let size = target_size.max(16) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let tree_size = tree.size();
    let sx = size as f32 / tree_size.width().max(1.0);
    let sy = size as f32 / tree_size.height().max(1.0);
    let scale = sx.min(sy);
    let dx = (size as f32 - tree_size.width() * scale) * 0.5;
    let dy = (size as f32 - tree_size.height() * scale) * 0.5;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let raw = pixmap.data();
    let mut rgba = Vec::with_capacity(raw.len());
    for px in raw.chunks_exact(4) {
        let a = px[3];
        if a == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let (mut r, mut g, mut b) = if a == 255 {
                (px[0], px[1], px[2])
            } else {
                (
                    ((px[0] as u16 * 255) / a as u16).min(255) as u8,
                    ((px[1] as u16 * 255) / a as u16).min(255) as u8,
                    ((px[2] as u16 * 255) / a as u16).min(255) as u8,
                )
            };
            if is_symbolic && r.max(g).max(b) < 95 {
                r = 238;
                g = 242;
                b = 252;
            }
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some(DecodedIcon {
        width: size as i32,
        height: size as i32,
        rgba,
    })
}

fn decode_icon_file(path: &Path, target_size: i32) -> Option<DecodedIcon> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let is_symbolic = path.to_string_lossy().contains("-symbolic");

    let raw_png_bytes = if ext == "svg" {
        if let Ok(svg_bytes) = fs::read(path) {
            if let Some(icon) = rasterize_svg_resvg(&svg_bytes, target_size, is_symbolic) {
                return Some(icon);
            }
        }
        let sz_str = target_size.max(32).to_string();
        let out = Command::new("rsvg-convert")
            .args(["-w", &sz_str, "-h", &sz_str])
            .arg(path)
            .output()
            .ok()?;
        if !out.status.success() || out.stdout.is_empty() {
            return None;
        }
        out.stdout
    } else if ext == "png" {
        fs::read(path).ok()?
    } else {
        return None;
    };

    let mut decoder = png::Decoder::new(raw_png_bytes.as_slice());
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.width == 0 || info.height == 0 || info.width > 4096 || info.height > 4096 {
        return None;
    }
    let raw = &buf[..info.buffer_size()];

    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };

    if info.width == target_size as u32 && info.height == target_size as u32 {
        return Some(DecodedIcon {
            width: target_size,
            height: target_size,
            rgba,
        });
    }

    Some(scale_icon_bilinear(
        &rgba,
        info.width as i32,
        info.height as i32,
        target_size,
        target_size,
    ))
}

fn scale_icon_bilinear(src: &[u8], sw: i32, sh: i32, dw: i32, dh: i32) -> DecodedIcon {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
        return DecodedIcon {
            width: dw,
            height: dh,
            rgba: out,
        };
    }
    for y in 0..dh {
        let fy = (y as f32 + 0.5) * (sh as f32 / dh as f32) - 0.5;
        let y0 = (fy.floor() as i32).clamp(0, sh - 1);
        let y1 = (y0 + 1).clamp(0, sh - 1);
        let wy = (fy - y0 as f32).clamp(0.0, 1.0);
        for x in 0..dw {
            let fx = (x as f32 + 0.5) * (sw as f32 / dw as f32) - 0.5;
            let x0 = (fx.floor() as i32).clamp(0, sw - 1);
            let x1 = (x0 + 1).clamp(0, sw - 1);
            let wx = (fx - x0 as f32).clamp(0.0, 1.0);

            let i00 = ((y0 * sw + x0) * 4) as usize;
            let i10 = ((y0 * sw + x1) * 4) as usize;
            let i01 = ((y1 * sw + x0) * 4) as usize;
            let i11 = ((y1 * sw + x1) * 4) as usize;
            let di = ((y * dw + x) * 4) as usize;

            for c in 0..4 {
                let top = src[i00 + c] as f32 * (1.0 - wx) + src[i10 + c] as f32 * wx;
                let bot = src[i01 + c] as f32 * (1.0 - wx) + src[i11 + c] as f32 * wx;
                out[di + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    DecodedIcon {
        width: dw,
        height: dh,
        rgba: out,
    }
}

/// Blits a decoded RGBA icon onto `canvas` at `(dx, dy)` scaled to `(dw, dh)` with bilinear alpha-weighted filtering.
pub fn blit_icon_to_canvas(canvas: &mut Canvas, dx: i32, dy: i32, dw: i32, dh: i32, icon: &DecodedIcon) {
    if icon.width <= 0 || icon.height <= 0 || dw <= 0 || dh <= 0 {
        return;
    }
    let sw = icon.width;
    let sh = icon.height;
    let src = &icon.rgba;
    if sw == dw && sh == dh {
        for py in 0..dh {
            for px in 0..dw {
                let idx = ((py * sw + px) * 4) as usize;
                let a = src[idx + 3];
                if a > 2 {
                    canvas.blend_pixel(dx + px, dy + py, [src[idx], src[idx + 1], src[idx + 2], a]);
                }
            }
        }
        return;
    }

    for py in 0..dh {
        let fy = (py as f32 + 0.5) * (sh as f32 / dh as f32) - 0.5;
        let y0 = (fy.floor() as i32).clamp(0, sh - 1);
        let y1 = (y0 + 1).clamp(0, sh - 1);
        let wy = (fy - y0 as f32).clamp(0.0, 1.0);
        for px in 0..dw {
            let fx = (px as f32 + 0.5) * (sw as f32 / dw as f32) - 0.5;
            let x0 = (fx.floor() as i32).clamp(0, sw - 1);
            let x1 = (x0 + 1).clamp(0, sw - 1);
            let wx = (fx - x0 as f32).clamp(0.0, 1.0);

            let i00 = ((y0 * sw + x0) * 4) as usize;
            let i10 = ((y0 * sw + x1) * 4) as usize;
            let i01 = ((y1 * sw + x0) * 4) as usize;
            let i11 = ((y1 * sw + x1) * 4) as usize;

            let w00 = (1.0 - wx) * (1.0 - wy);
            let w10 = wx * (1.0 - wy);
            let w01 = (1.0 - wx) * wy;
            let w11 = wx * wy;

            let a00 = src[i00 + 3] as f32 * w00;
            let a10 = src[i10 + 3] as f32 * w10;
            let a01 = src[i01 + 3] as f32 * w01;
            let a11 = src[i11 + 3] as f32 * w11;
            let a_sum = a00 + a10 + a01 + a11;
            if a_sum > 2.0 {
                let r = ((src[i00] as f32 * a00 + src[i10] as f32 * a10 + src[i01] as f32 * a01 + src[i11] as f32 * a11) / a_sum).round().clamp(0.0, 255.0) as u8;
                let g = ((src[i00 + 1] as f32 * a00 + src[i10 + 1] as f32 * a10 + src[i01 + 1] as f32 * a01 + src[i11 + 1] as f32 * a11) / a_sum).round().clamp(0.0, 255.0) as u8;
                let b = ((src[i00 + 2] as f32 * a00 + src[i10 + 2] as f32 * a10 + src[i01 + 2] as f32 * a01 + src[i11 + 2] as f32 * a11) / a_sum).round().clamp(0.0, 255.0) as u8;
                let a = a_sum.round().clamp(0.0, 255.0) as u8;
                canvas.blend_pixel(dx + px, dy + py, [r, g, b, a]);
            }
        }
    }
}

/// Draws either a resolved real system icon (from `/usr/share/icons/...`) or a rich
/// multi-layered vector squircle icon (zero plain two-letter text boxes!).
pub fn draw_app_icon(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    size: i32,
    icon_name: Option<&str>,
    fallback_kind: VectorIconKind,
) {
    if let Some(name) = icon_name {
        if let Some(decoded) = load_system_icon(name, size.max(32)) {
            blit_icon_to_canvas(canvas, x, y, size, size, &decoded);
            return;
        }
    }
    draw_vector_squircle_icon(canvas, x, y, size, fallback_kind);
}

/// Renders a colorful, multi-layered macOS-style vector squircle icon with custom symbols.
pub fn draw_vector_squircle_icon(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    size: i32,
    kind: VectorIconKind,
) {
    let s = size.max(18);
    let (top_rgb, bot_rgb) = match kind {
        VectorIconKind::Home => ([72, 178, 255], [32, 114, 224]),
        VectorIconKind::Terminal => ([46, 52, 68], [22, 26, 36]),
        VectorIconKind::Files | VectorIconKind::Folder => ([78, 184, 255], [34, 122, 228]),
        VectorIconKind::Browser => ([66, 176, 252], [44, 96, 232]),
        VectorIconKind::Settings => ([146, 152, 170], [82, 88, 106]),
        VectorIconKind::SystemMonitor => ([136, 104, 242], [78, 52, 186]),
        VectorIconKind::Screenshot => ([238, 112, 158], [176, 58, 116]),
        VectorIconKind::TextEditor => ([246, 186, 84], [216, 128, 38]),
        VectorIconKind::Calculator => ([248, 152, 56], [214, 96, 28]),
        VectorIconKind::Calendar => ([242, 88, 96], [192, 42, 56]),
        VectorIconKind::Clock => ([54, 62, 82], [28, 32, 46]),
        VectorIconKind::Camera => ([116, 132, 156], [62, 74, 96]),
        VectorIconKind::AudioPlayer => ([236, 78, 138], [164, 42, 116]),
        VectorIconKind::GenericApp => ([96, 148, 246], [54, 92, 202]),
    };

    canvas.fill_squircle_gradient(x, y, s, top_rgb, bot_rgb);

    let cx = x as f32 + s as f32 * 0.5;
    let cy = y as f32 + s as f32 * 0.5;
    let sc = s as f32 / 48.0;

    match kind {
        VectorIconKind::Terminal => {
            // Inner dark screen bezel
            let pad = (6.0 * sc).round() as i32;
            canvas.fill_rounded_rect_aa(x + pad, y + pad, s - pad * 2, s - pad * 2, (5.0 * sc) as i32, [14, 18, 24, 235]);
            // Prompt chevron `>`
            draw_thick_line(canvas, cx - 10.0 * sc, cy - 5.0 * sc, cx - 3.0 * sc, cy, 2.0 * sc, [110, 244, 178, 255]);
            draw_thick_line(canvas, cx - 3.0 * sc, cy, cx - 10.0 * sc, cy + 5.0 * sc, 2.0 * sc, [110, 244, 178, 255]);
            // Prompt cursor `_`
            canvas.fill_rounded_rect_aa(
                (cx + 1.0 * sc).round() as i32,
                (cy + 3.0 * sc).round() as i32,
                (9.0 * sc).round().max(3.0) as i32,
                (2.5 * sc).round().max(2.0) as i32,
                1,
                [240, 246, 255, 240],
            );
        }
        VectorIconKind::Files | VectorIconKind::Folder => {
            // Folder tab + crisp layered body
            let fw = (28.0 * sc).round() as i32;
            let fh = (18.0 * sc).round() as i32;
            let fx = (cx - fw as f32 * 0.5).round() as i32;
            let fy = (cy - fh as f32 * 0.42).round() as i32;
            canvas.fill_rounded_rect_aa(fx, fy - (4.0 * sc).round() as i32, (13.0 * sc).round() as i32, (8.0 * sc).round() as i32, (3.0 * sc) as i32, [215, 238, 255, 245]);
            canvas.fill_rounded_rect_aa(fx, fy, fw, fh, (4.0 * sc) as i32, [242, 248, 255, 245]);
            canvas.fill_rect_blend(fx + 2, fy + 2, fw - 4, (2.0 * sc).round().max(1.0) as i32, [140, 200, 255, 140]);
        }
        VectorIconKind::Browser => {
            // Outer white compass ring + red/white needle
            canvas.fill_circle_aa(cx, cy, 13.5 * sc, [248, 252, 255, 240]);
            canvas.fill_circle_aa(cx, cy, 10.5 * sc, [42, 118, 232, 255]);
            draw_thick_line(canvas, cx - 5.5 * sc, cy + 5.5 * sc, cx + 6.0 * sc, cy - 6.0 * sc, 2.4 * sc, [255, 96, 88, 255]);
            draw_thick_line(canvas, cx - 5.5 * sc, cy + 5.5 * sc, cx, cy, 2.2 * sc, [248, 250, 255, 255]);
            canvas.fill_circle_aa(cx, cy, 2.2 * sc, [255, 255, 255, 255]);
        }
        VectorIconKind::Settings => {
            // 8-tooth gear + inner dark hub
            for k in 0..8 {
                let ang = k as f32 * std::f32::consts::FRAC_PI_4;
                let tx = cx + ang.cos() * 11.0 * sc;
                let ty = cy + ang.sin() * 11.0 * sc;
                canvas.fill_circle_aa(tx, ty, 3.0 * sc, [242, 245, 252, 245]);
            }
            canvas.fill_circle_aa(cx, cy, 10.0 * sc, [232, 236, 246, 255]);
            canvas.fill_circle_aa(cx, cy, 4.6 * sc, [68, 74, 92, 255]);
        }
        VectorIconKind::SystemMonitor => {
            // Dark display + glowing ECG pulse waveform
            let pad = (6.0 * sc).round() as i32;
            canvas.fill_rounded_rect_aa(x + pad, y + pad, s - pad * 2, s - pad * 2, (5.0 * sc) as i32, [28, 22, 54, 220]);
            let pts = [
                (cx - 12.0 * sc, cy + 2.0 * sc),
                (cx - 6.0 * sc, cy + 2.0 * sc),
                (cx - 2.5 * sc, cy - 8.5 * sc),
                (cx + 2.5 * sc, cy + 8.5 * sc),
                (cx + 6.0 * sc, cy - 2.0 * sc),
                (cx + 12.0 * sc, cy - 2.0 * sc),
            ];
            for w in pts.windows(2) {
                draw_thick_line(canvas, w[0].0, w[0].1, w[1].0, w[1].1, 2.0 * sc, [120, 248, 196, 255]);
            }
        }
        VectorIconKind::Screenshot => {
            // Camera body + lens ring + shutter dot
            let cw = (26.0 * sc).round() as i32;
            let ch = (18.0 * sc).round() as i32;
            canvas.fill_rounded_rect_aa((cx - cw as f32 * 0.5).round() as i32, (cy - ch as f32 * 0.45).round() as i32, cw, ch, (4.5 * sc) as i32, [250, 248, 255, 245]);
            canvas.fill_circle_aa(cx, cy + 1.0 * sc, 5.5 * sc, [176, 58, 116, 255]);
            canvas.fill_circle_aa(cx, cy + 1.0 * sc, 2.6 * sc, [242, 232, 250, 255]);
        }
        VectorIconKind::TextEditor => {
            // Document page + ruled lines
            let pw = (22.0 * sc).round() as i32;
            let ph = (26.0 * sc).round() as i32;
            let px = (cx - pw as f32 * 0.5).round() as i32;
            let py = (cy - ph as f32 * 0.5).round() as i32;
            canvas.fill_rounded_rect_aa(px, py, pw, ph, (4.0 * sc) as i32, [252, 250, 246, 248]);
            for row in 0..3 {
                let ly = py + (7.0 * sc).round() as i32 + row * (5.5 * sc).round().max(3.0) as i32;
                canvas.fill_rounded_rect_aa(px + 4, ly, pw - 8 - if row == 2 { 5 } else { 0 }, 2, 1, [196, 130, 48, 220]);
            }
        }
        VectorIconKind::Home => {
            // House roof + body
            draw_thick_line(canvas, cx, cy - 10.0 * sc, cx - 11.0 * sc, cy, 2.6 * sc, [250, 252, 255, 255]);
            draw_thick_line(canvas, cx, cy - 10.0 * sc, cx + 11.0 * sc, cy, 2.6 * sc, [250, 252, 255, 255]);
            let bw = (16.0 * sc).round() as i32;
            let bh = (12.0 * sc).round() as i32;
            canvas.fill_rounded_rect_aa((cx - bw as f32 * 0.5).round() as i32, cy.round() as i32, bw, bh, (2.5 * sc) as i32, [248, 252, 255, 245]);
            canvas.fill_rounded_rect_aa((cx - 2.5 * sc).round() as i32, (cy + 4.0 * sc).round() as i32, (5.0 * sc).round().max(2.0) as i32, (8.0 * sc).round().max(3.0) as i32, 1, [36, 118, 224, 255]);
        }
        VectorIconKind::Calculator => {
            let cw = (24.0 * sc).round() as i32;
            let ch = (28.0 * sc).round() as i32;
            let bx = (cx - cw as f32 * 0.5).round() as i32;
            let by = (cy - ch as f32 * 0.5).round() as i32;
            canvas.fill_rounded_rect_aa(bx, by, cw, ch, (4.0 * sc) as i32, [28, 32, 44, 235]);
            canvas.fill_rounded_rect_aa(bx + 3, by + 3, cw - 6, (7.0 * sc).round().max(3.0) as i32, 2, [146, 226, 180, 235]);
            for r in 0..2 {
                for c in 0..3 {
                    let gx = bx + 4 + c * (6.5 * sc).round().max(3.0) as i32;
                    let gy = by + (13.0 * sc).round() as i32 + r * (6.0 * sc).round().max(3.0) as i32;
                    let col = if c == 2 { [248, 158, 62, 255] } else { [224, 230, 244, 235] };
                    canvas.fill_circle_aa(gx as f32 + 2.0 * sc, gy as f32 + 2.0 * sc, 2.0 * sc, col);
                }
            }
        }
        VectorIconKind::Calendar => {
            let cw = (26.0 * sc).round() as i32;
            let ch = (26.0 * sc).round() as i32;
            let bx = (cx - cw as f32 * 0.5).round() as i32;
            let by = (cy - ch as f32 * 0.5).round() as i32;
            canvas.fill_rounded_rect_aa(bx, by, cw, ch, (4.5 * sc) as i32, [248, 250, 255, 248]);
            canvas.fill_rounded_rect_aa(bx, by, cw, (8.0 * sc).round().max(4.0) as i32, (4.0 * sc) as i32, [218, 52, 66, 255]);
            for r in 0..2 {
                for c in 0..3 {
                    canvas.fill_circle_aa(
                        bx as f32 + (6.5 + c as f32 * 6.5) * sc,
                        by as f32 + (14.5 + r as f32 * 6.0) * sc,
                        1.7 * sc,
                        [64, 72, 92, 220],
                    );
                }
            }
        }
        VectorIconKind::Clock => {
            canvas.fill_circle_aa(cx, cy, 13.5 * sc, [246, 248, 255, 248]);
            canvas.fill_circle_aa(cx, cy, 11.0 * sc, [34, 40, 56, 255]);
            draw_thick_line(canvas, cx, cy, cx, cy - 7.5 * sc, 1.6 * sc, [248, 250, 255, 255]);
            draw_thick_line(canvas, cx, cy, cx + 5.5 * sc, cy + 2.5 * sc, 1.5 * sc, [255, 116, 92, 255]);
            canvas.fill_circle_aa(cx, cy, 1.8 * sc, [255, 255, 255, 255]);
        }
        VectorIconKind::Camera => {
            let cw = (26.0 * sc).round() as i32;
            let ch = (19.0 * sc).round() as i32;
            canvas.fill_rounded_rect_aa((cx - cw as f32 * 0.5).round() as i32, (cy - ch as f32 * 0.45).round() as i32, cw, ch, (4.5 * sc) as i32, [244, 248, 255, 245]);
            canvas.fill_circle_aa(cx, cy + 1.0 * sc, 6.2 * sc, [42, 52, 72, 255]);
            canvas.fill_circle_aa(cx, cy + 1.0 * sc, 3.2 * sc, [96, 178, 255, 255]);
        }
        VectorIconKind::AudioPlayer => {
            canvas.fill_circle_aa(cx - 4.5 * sc, cy + 6.5 * sc, 4.0 * sc, [248, 250, 255, 250]);
            canvas.fill_circle_aa(cx + 6.5 * sc, cy + 4.0 * sc, 4.0 * sc, [248, 250, 255, 250]);
            draw_thick_line(canvas, cx - 1.5 * sc, cy + 6.0 * sc, cx - 1.5 * sc, cy - 8.5 * sc, 1.6 * sc, [248, 250, 255, 250]);
            draw_thick_line(canvas, cx + 9.5 * sc, cy + 3.5 * sc, cx + 9.5 * sc, cy - 10.5 * sc, 1.6 * sc, [248, 250, 255, 250]);
            draw_thick_line(canvas, cx - 1.5 * sc, cy - 8.5 * sc, cx + 9.5 * sc, cy - 10.5 * sc, 2.0 * sc, [248, 250, 255, 250]);
        }
        VectorIconKind::GenericApp => {
            // Layered mini app window card
            let ww = (26.0 * sc).round() as i32;
            let wh = (22.0 * sc).round() as i32;
            let wx = (cx - ww as f32 * 0.5).round() as i32;
            let wy = (cy - wh as f32 * 0.5).round() as i32;
            canvas.fill_rounded_rect_aa(wx, wy, ww, wh, (4.5 * sc) as i32, [246, 248, 255, 242]);
            canvas.fill_rect_blend(wx + 2, wy + (6.0 * sc).round().max(3.0) as i32, ww - 4, 1, [90, 120, 200, 140]);
            canvas.fill_circle_aa(wx as f32 + 5.0 * sc, wy as f32 + 3.5 * sc, 1.4 * sc, [255, 95, 87, 255]);
            canvas.fill_circle_aa(wx as f32 + 9.0 * sc, wy as f32 + 3.5 * sc, 1.4 * sc, [254, 188, 46, 255]);
            canvas.fill_circle_aa(wx as f32 + 13.0 * sc, wy as f32 + 3.5 * sc, 1.4 * sc, [40, 200, 64, 255]);
        }
    }
}

pub fn draw_thick_line(canvas: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32, color: [u8; 4]) {
    let steps = ((x1 - x0).hypot(y1 - y0) * 1.5).ceil().max(2.0) as i32;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        canvas.fill_circle_aa(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, radius.max(0.9), color);
    }
}

fn draw_arc_aa(canvas: &mut Canvas, cx: f32, cy: f32, radius: f32, start_deg: f32, end_deg: f32, thickness: f32, color: [u8; 4]) {
    let steps = ((end_deg - start_deg).abs() * 0.45).ceil().max(6.0) as i32;
    for i in 0..=steps {
        let deg = start_deg + (end_deg - start_deg) * (i as f32 / steps as f32);
        let rad = deg.to_radians();
        canvas.fill_circle_aa(cx + rad.cos() * radius, cy + rad.sin() * radius, thickness, color);
    }
}

/// Crisp vector Wi-Fi signal fan centered horizontally at `cx`, base dot at `cy`.
pub fn draw_wifi_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    canvas.fill_circle_aa(cx, cy, 1.5 * scale, color);
    draw_arc_aa(canvas, cx, cy, 4.2 * scale, -135.0, -45.0, 0.95 * scale, color);
    draw_arc_aa(canvas, cx, cy, 7.6 * scale, -135.0, -45.0, 0.95 * scale, color);
    draw_arc_aa(canvas, cx, cy, 11.0 * scale, -135.0, -45.0, 0.95 * scale, color);
}

/// Crisp vector Bluetooth rune centered at `(cx, cy)`.
pub fn draw_bluetooth_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let r = 0.9 * scale;
    draw_thick_line(canvas, cx, cy - 6.5 * scale, cx, cy + 6.5 * scale, r, color);
    draw_thick_line(canvas, cx, cy - 6.5 * scale, cx + 4.2 * scale, cy - 3.0 * scale, r, color);
    draw_thick_line(canvas, cx + 4.2 * scale, cy - 3.0 * scale, cx - 3.8 * scale, cy + 3.2 * scale, r, color);
    draw_thick_line(canvas, cx, cy + 6.5 * scale, cx + 4.2 * scale, cy + 3.0 * scale, r, color);
    draw_thick_line(canvas, cx + 4.2 * scale, cy + 3.0 * scale, cx - 3.8 * scale, cy - 3.2 * scale, r, color);
}

/// Crisp vector Master-Stack tiling layout glyph centered at `(cx, cy)`.
pub fn draw_tiling_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let left_x = (cx - 6.0 * scale).round() as i32;
    let top_y = (cy - 5.5 * scale).round() as i32;
    let mw = (5.0 * scale).round().max(3.0) as i32;
    let mh = (11.0 * scale).round().max(6.0) as i32;
    let rw = (5.5 * scale).round().max(3.0) as i32;
    let rh = (4.5 * scale).round().max(2.0) as i32;
    let rx = (cx + 1.0 * scale).round() as i32;
    canvas.fill_rounded_rect_aa(left_x, top_y, mw, mh, 1, color);
    canvas.fill_rounded_rect_aa(rx, top_y, rw, rh, 1, color);
    canvas.fill_rounded_rect_aa(rx, top_y + mh - rh, rw, rh, 1, color);
}

/// Helper: blends a single subpixel-antialiased pixel onto `canvas`.
#[inline]
fn blend_aa_px(canvas: &mut Canvas, px: i32, py: i32, cov: f32, color: [u8; 4]) {
    if cov <= 0.01 || px < 0 || py < 0 || px >= canvas.width || py >= canvas.height {
        return;
    }
    let a = ((color[3] as f32) * cov.clamp(0.0, 1.0)).round() as u8;
    if a > 0 {
        canvas.fill_rect_blend(px, py, 1, 1, [color[0], color[1], color[2], a]);
    }
}

/// Crisp anti-aliased vector Notification Bell centered at `(cx, cy)`.
pub fn draw_bell_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.7, 2.0);
    // Top knob
    canvas.fill_circle_aa(cx, cy - 5.2 * s, 1.3 * s, color);
    // Bell dome + flared skirt with smooth subpixel AA coverage
    let top_f = cy - 4.3 * s;
    let bot_f = cy + 2.9 * s;
    let y0 = (top_f - 1.0).floor() as i32;
    let y1 = (bot_f + 1.0).ceil() as i32;
    let x0 = (cx - 6.8 * s - 1.0).floor() as i32;
    let x1 = (cx + 6.8 * s + 1.0).ceil() as i32;
    let h = (bot_f - top_f).max(1.0);
    for py in y0..=y1 {
        let fy = py as f32 + 0.5;
        let v_cov = (fy - top_f + 0.5).clamp(0.0, 1.0).min((bot_f - fy + 0.5).clamp(0.0, 1.0));
        if v_cov <= 0.0 {
            continue;
        }
        let t = ((fy - top_f) / h).clamp(0.0, 1.0);
        let half_w = if t < 0.55 {
            (4.2 * s) * (1.0 - (1.0 - t / 0.55).powi(2)).sqrt()
        } else if t < 0.82 {
            4.2 * s
        } else {
            4.2 * s + ((t - 0.82) / 0.18) * 1.8 * s
        };
        for px in x0..=x1 {
            let fx = px as f32 + 0.5;
            let h_cov = (half_w - (fx - cx).abs() + 0.5).clamp(0.0, 1.0);
            blend_aa_px(canvas, px, py, h_cov * v_cov, color);
        }
    }
    // Bottom clapper
    canvas.fill_circle_aa(cx, cy + 4.4 * s, 1.45 * s, color);
}

/// Crisp anti-aliased vector Speaker icon with sound waves (or mute cross) centered vertically at `cy`.
pub fn draw_speaker_glyph(canvas: &mut Canvas, left_x: f32, cy: f32, muted: bool, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.7, 2.0);
    let x_start = left_x;
    let x_mid = left_x + 3.2 * s;
    let x_end = left_x + 7.2 * s;
    let px0 = (x_start - 1.0).floor() as i32;
    let px1 = (x_end + 1.0).ceil() as i32;
    let py0 = (cy - 5.6 * s - 1.0).floor() as i32;
    let py1 = (cy + 5.6 * s + 1.0).ceil() as i32;
    for px in px0..=px1 {
        let fx = px as f32 + 0.5;
        let h_cov = (fx - x_start + 0.5).clamp(0.0, 1.0).min((x_end - fx + 0.5).clamp(0.0, 1.0));
        if h_cov <= 0.0 {
            continue;
        }
        let half_h = if fx <= x_mid {
            2.2 * s
        } else {
            let t = ((fx - x_mid) / (x_end - x_mid).max(0.5)).clamp(0.0, 1.0);
            2.2 * s + t * 3.0 * s
        };
        for py in py0..=py1 {
            let fy = py as f32 + 0.5;
            let v_cov = (half_h - (fy - cy).abs() + 0.5).clamp(0.0, 1.0);
            blend_aa_px(canvas, px, py, h_cov * v_cov, color);
        }
    }
    if muted {
        let xcol = [255, 108, 104, color[3]];
        draw_thick_line(canvas, left_x + 9.2 * s, cy - 2.8 * s, left_x + 13.4 * s, cy + 2.8 * s, 0.9 * s, xcol);
        draw_thick_line(canvas, left_x + 13.4 * s, cy - 2.8 * s, left_x + 9.2 * s, cy + 2.8 * s, 0.9 * s, xcol);
    } else {
        draw_arc_aa(canvas, left_x + 6.4 * s, cy, 3.8 * s, -44.0, 44.0, 0.8 * s, color);
        draw_arc_aa(canvas, left_x + 6.4 * s, cy, 6.4 * s, -48.0, 48.0, 0.8 * s, color);
    }
}

/// Crisp vector Battery icon with fill level at `(x, cy)`.
pub fn draw_battery_glyph(canvas: &mut Canvas, x: i32, cy: i32, percent: i32, color: [u8; 4]) {
    let bw = 16;
    let bh = 10;
    let by = cy - bh / 2;
    canvas.fill_rounded_rect_aa(x, by, bw, bh, 3, [color[0], color[1], color[2], 64]);
    canvas.fill_rounded_rect_aa(x + bw, by + 3, 2, 4, 1, [color[0], color[1], color[2], 185]);
    let fill_w = ((bw - 4) * percent.clamp(0, 100) / 100).max(2);
    let fill_col = if percent <= 20 { [255, 102, 96, 255] } else { [92, 224, 146, 255] };
    canvas.fill_rounded_rect_aa(x + 2, by + 2, fill_w, bh - 4, 2, fill_col);
}

/// Crisp anti-aliased Material 3 vector Shield icon centered at `(cx, cy)`.
pub fn draw_shield_glyph(canvas: &mut Canvas, cx: f32, cy: f32, active: bool, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.7, 2.0);
    let top_f = cy - 6.0 * s;
    let bot_f = cy + 6.5 * s;
    let h = (bot_f - top_f).max(1.0);
    let y0 = (top_f - 1.0).floor() as i32;
    let y1 = (bot_f + 1.0).ceil() as i32;
    let x0 = (cx - 5.2 * s - 1.0).floor() as i32;
    let x1 = (cx + 5.2 * s + 1.0).ceil() as i32;
    for py in y0..=y1 {
        let fy = py as f32 + 0.5;
        let v_cov = (fy - top_f + 0.5).clamp(0.0, 1.0).min((bot_f - fy + 0.5).clamp(0.0, 1.0));
        if v_cov <= 0.0 {
            continue;
        }
        let t = ((fy - top_f) / h).clamp(0.0, 1.0);
        let half_w = if t < 0.15 {
            (4.8 * s) * (0.65 + 0.35 * (t / 0.15))
        } else if t < 0.45 {
            4.8 * s
        } else {
            let k = (t - 0.45) / 0.55;
            (4.8 * s) * (1.0 - k * k)
        };
        for px in x0..=x1 {
            let fx = px as f32 + 0.5;
            let h_cov = (half_w - (fx - cx).abs() + 0.5).clamp(0.0, 1.0);
            blend_aa_px(canvas, px, py, h_cov * v_cov, color);
        }
    }
    if active {
        // Subtle dark checkmark inside active shield
        let chk_col = [20, 24, 36, 230];
        draw_thick_line(canvas, cx - 2.3 * s, cy + 0.2 * s, cx - 0.5 * s, cy + 2.2 * s, 0.8 * s, chk_col);
        draw_thick_line(canvas, cx - 0.5 * s, cy + 2.2 * s, cx + 2.6 * s, cy - 1.8 * s, 0.8 * s, chk_col);
    }
}

// ============================================================================
// Monochrome status glyphs (Top Bar, Control Center, Settings sidebar)
// All glyphs are centered at `(cx, cy)` and designed on a ~16px grid scaled by `scale`.
// ============================================================================

/// Processor chip: outlined die with a solid core and pins on every side.
pub fn draw_cpu_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let half = 4.6 * s;
    let x = (cx - half).round() as i32;
    let y = (cy - half).round() as i32;
    let d = (half * 2.0).round() as i32;
    let r = (2.0 * s).round() as i32;
    canvas.stroke_rounded_rect_aa(x, y, d, d, r, color);
    canvas.stroke_rounded_rect_aa(x + 1, y + 1, d - 2, d - 2, (r - 1).max(1), color);
    let core = (3.6 * s).round().max(2.0) as i32;
    canvas.fill_rounded_rect_aa(
        (cx - core as f32 * 0.5).round() as i32,
        (cy - core as f32 * 0.5).round() as i32,
        core,
        core,
        1,
        color,
    );
    for k in [-2.4f32, 0.0, 2.4] {
        let o = k * s;
        draw_thick_line(canvas, cx + o, cy - half - 2.2 * s, cx + o, cy - half, 0.55 * s, color);
        draw_thick_line(canvas, cx + o, cy + half, cx + o, cy + half + 2.2 * s, 0.55 * s, color);
        draw_thick_line(canvas, cx - half - 2.2 * s, cy + o, cx - half, cy + o, 0.55 * s, color);
        draw_thick_line(canvas, cx + half, cy + o, cx + half + 2.2 * s, cy + o, 0.55 * s, color);
    }
}

/// Memory module: horizontal stick with contact notches.
pub fn draw_memory_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let w = (14.0 * s).round() as i32;
    let h = (7.0 * s).round().max(4.0) as i32;
    let x = (cx - w as f32 * 0.5).round() as i32;
    let y = (cy - h as f32 * 0.5 - 1.0 * s).round() as i32;
    canvas.fill_rounded_rect_aa(x, y, w, h, (1.6 * s).round() as i32, color);
    for k in 0..4 {
        let px = cx - 5.4 * s + k as f32 * 3.6 * s;
        draw_thick_line(canvas, px, cy + h as f32 * 0.5, px, cy + h as f32 * 0.5 + 2.0 * s, 0.6 * s, color);
    }
}

/// Eyedropper / pipette pointing down-left.
pub fn draw_pipette_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    // Squeeze bulb (top-right)
    canvas.fill_circle_aa(cx + 4.2 * s, cy - 4.2 * s, 2.6 * s, color);
    // Collar
    draw_thick_line(canvas, cx + 0.8 * s, cy - 4.6 * s, cx + 4.6 * s, cy - 0.8 * s, 1.0 * s, color);
    // Glass tube toward the tip
    draw_thick_line(canvas, cx + 2.4 * s, cy - 2.4 * s, cx - 4.4 * s, cy + 4.4 * s, 0.95 * s, color);
    // Tip drop
    canvas.fill_circle_aa(cx - 5.4 * s, cy + 5.4 * s, 0.9 * s, color);
}

/// Coffee cup with handle and steam (Caffeine / keep-awake).
pub fn draw_cup_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, filled: bool, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let w = (9.0 * s).round() as i32;
    let h = (7.0 * s).round() as i32;
    let x = (cx - 6.0 * s).round() as i32;
    let y = (cy - 1.5 * s).round() as i32;
    if filled {
        canvas.fill_rounded_rect_aa(x, y, w, h, (2.2 * s).round() as i32, color);
    } else {
        canvas.stroke_rounded_rect_aa(x, y, w, h, (2.2 * s).round() as i32, color);
        canvas.stroke_rounded_rect_aa(x + 1, y + 1, w - 2, h - 2, (1.6 * s).round() as i32, [color[0], color[1], color[2], color[3] / 2]);
    }
    // Handle
    draw_arc_aa(canvas, cx + 3.4 * s, cy + 2.0 * s, 2.0 * s, -80.0, 80.0, 0.6 * s, color);
    // Steam
    for k in [-3.4f32, -0.6] {
        let sx = cx + k * s;
        draw_thick_line(canvas, sx, cy - 3.0 * s, sx + 0.8 * s, cy - 4.6 * s, 0.5 * s, color);
        draw_thick_line(canvas, sx + 0.8 * s, cy - 4.6 * s, sx, cy - 6.2 * s, 0.5 * s, color);
    }
}

/// Sun with rays (brightness / light appearance).
pub fn draw_sun_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    canvas.fill_circle_aa(cx, cy, 3.0 * s, color);
    for k in 0..8 {
        let ang = k as f32 * std::f32::consts::FRAC_PI_4;
        let (sn, cs) = ang.sin_cos();
        draw_thick_line(canvas, cx + cs * 5.0 * s, cy + sn * 5.0 * s, cx + cs * 6.8 * s, cy + sn * 6.8 * s, 0.6 * s, color);
    }
}

/// Crescent moon (dark appearance), rasterized as `circle A minus circle B` coverage so it works
/// on any (including translucent) background.
pub fn draw_moon_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let ra = 5.6 * s;
    let (bx, by, rb) = (cx + 2.8 * s, cy - 2.2 * s, 4.6 * s);
    let x0 = (cx - ra - 1.0).floor() as i32;
    let x1 = (cx + ra + 1.0).ceil() as i32;
    let y0 = (cy - ra - 1.0).floor() as i32;
    let y1 = (cy + ra + 1.0).ceil() as i32;
    for py in y0..=y1 {
        for px in x0..=x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let cov_a = (ra - ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() + 0.5).clamp(0.0, 1.0);
            let cov_b = (rb - ((fx - bx).powi(2) + (fy - by).powi(2)).sqrt() + 0.5).clamp(0.0, 1.0);
            blend_aa_px(canvas, px, py, cov_a * (1.0 - cov_b), color);
        }
    }
}

/// 3x3 grid of rounded dots (Applications / Launchpad).
pub fn draw_grid_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 4.0);
    for r in -1..=1 {
        for c in -1..=1 {
            let d = (3.2 * s).round().max(2.0) as i32;
            let x = (cx + c as f32 * 4.8 * s - d as f32 * 0.5).round() as i32;
            let y = (cy + r as f32 * 4.8 * s - d as f32 * 0.5).round() as i32;
            canvas.fill_rounded_rect_aa(x, y, d, d, (1.0 * s).round().max(1.0) as i32, color);
        }
    }
}

/// Two sparkle stars (animation / effects).
pub fn draw_sparkle_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let star = |canvas: &mut Canvas, x: f32, y: f32, r: f32| {
        draw_thick_line(canvas, x, y - r, x, y + r, 0.55 * s, color);
        draw_thick_line(canvas, x - r, y, x + r, y, 0.55 * s, color);
        canvas.fill_circle_aa(x, y, r * 0.32, color);
    };
    star(canvas, cx - 1.6 * s, cy + 1.0 * s, 5.0 * s);
    star(canvas, cx + 4.2 * s, cy - 4.0 * s, 2.6 * s);
}

/// Gear with a see-through hub (Settings shortcut glyph), coverage-based for any background.
pub fn draw_gear_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let body = 4.8 * s;
    let hole = 2.0 * s;
    let teeth: Vec<(f32, f32)> = (0..8)
        .map(|k| {
            let ang = k as f32 * std::f32::consts::FRAC_PI_4;
            (cx + ang.cos() * 5.2 * s, cy + ang.sin() * 5.2 * s)
        })
        .collect();
    let tooth_r = 1.6 * s;
    let ext = 5.2 * s + tooth_r + 1.0;
    for py in (cy - ext).floor() as i32..=(cy + ext).ceil() as i32 {
        for px in (cx - ext).floor() as i32..=(cx + ext).ceil() as i32 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let dc = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let mut cov = (body - dc + 0.5).clamp(0.0, 1.0);
            for (tx, ty) in &teeth {
                let dt = ((fx - tx).powi(2) + (fy - ty).powi(2)).sqrt();
                cov = cov.max((tooth_r - dt + 0.5).clamp(0.0, 1.0));
            }
            let cut = (hole - dc + 0.5).clamp(0.0, 1.0);
            blend_aa_px(canvas, px, py, cov * (1.0 - cut), color);
        }
    }
}

/// Monitor / display outline.
pub fn draw_display_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4], hole: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let w = (14.0 * s).round() as i32;
    let h = (9.5 * s).round() as i32;
    let x = (cx - w as f32 * 0.5).round() as i32;
    let y = (cy - 6.0 * s).round() as i32;
    canvas.fill_rounded_rect_aa(x, y, w, h, (1.8 * s).round() as i32, color);
    let b = (1.6 * s).round().max(1.0) as i32;
    canvas.fill_rounded_rect_aa(x + b, y + b, w - b * 2, h - b * 2, 1, hole);
    draw_thick_line(canvas, cx, y as f32 + h as f32, cx, cy + 5.0 * s, 0.7 * s, color);
    draw_thick_line(canvas, cx - 3.2 * s, cy + 5.4 * s, cx + 3.2 * s, cy + 5.4 * s, 0.7 * s, color);
}

/// Computer mouse outline with wheel.
pub fn draw_mouse_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4], hole: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let w = (9.0 * s).round() as i32;
    let h = (13.0 * s).round() as i32;
    let x = (cx - w as f32 * 0.5).round() as i32;
    let y = (cy - h as f32 * 0.5).round() as i32;
    canvas.fill_rounded_rect_aa(x, y, w, h, w / 2, color);
    let b = (1.4 * s).round().max(1.0) as i32;
    canvas.fill_rounded_rect_aa(x + b, y + b, w - b * 2, h - b * 2, (w - b * 2) / 2, hole);
    draw_thick_line(canvas, cx, cy - 4.0 * s, cx, cy - 1.6 * s, 0.6 * s, color);
}

/// Keyboard key-cap grid.
pub fn draw_keyboard_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4], hole: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    let w = (15.0 * s).round() as i32;
    let h = (10.0 * s).round() as i32;
    let x = (cx - w as f32 * 0.5).round() as i32;
    let y = (cy - h as f32 * 0.5).round() as i32;
    canvas.fill_rounded_rect_aa(x, y, w, h, (2.0 * s).round() as i32, color);
    for r in 0..2 {
        for c in 0..4 {
            canvas.fill_circle_aa(
                cx - 4.8 * s + c as f32 * 3.2 * s,
                cy - 1.8 * s + r as f32 * 3.0 * s,
                0.8 * s,
                hole,
            );
        }
    }
    canvas.fill_rounded_rect_aa(
        (cx - 3.5 * s).round() as i32,
        (cy + 2.6 * s).round() as i32,
        (7.0 * s).round() as i32,
        (1.4 * s).round().max(1.0) as i32,
        1,
        hole,
    );
}

/// Info "i" inside a ring.
pub fn draw_info_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4], hole: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    canvas.fill_circle_aa(cx, cy, 6.6 * s, color);
    canvas.fill_circle_aa(cx, cy - 3.0 * s, 1.0 * s, hole);
    draw_thick_line(canvas, cx, cy - 0.6 * s, cx, cy + 3.6 * s, 0.85 * s, hole);
}

/// Wrench / slider "tweaks" glyph: three horizontal sliders with knobs.
pub fn draw_sliders_glyph(canvas: &mut Canvas, cx: f32, cy: f32, scale: f32, color: [u8; 4]) {
    let s = scale.clamp(0.6, 2.5);
    for (row, knob) in [(-4.0f32, 2.6f32), (0.0, -2.8), (4.0, 0.8)] {
        draw_thick_line(canvas, cx - 6.0 * s, cy + row * s, cx + 6.0 * s, cy + row * s, 0.5 * s, color);
        canvas.fill_circle_aa(cx + knob * s, cy + row * s, 1.7 * s, color);
    }
}

/// Category glyph kinds used by the macOS-style System Settings sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsGlyph {
    Appearance,
    Displays,
    Network,
    Bluetooth,
    Sound,
    MouseKeyboard,
    Apps,
    About,
    Keyboard,
    Privacy,
    Tweaks,
}

/// Draws a macOS System Settings-style category badge: a tinted rounded square with a white glyph.
pub fn draw_settings_badge(canvas: &mut Canvas, x: i32, y: i32, size: i32, glyph: SettingsGlyph) {
    let tint: [u8; 3] = match glyph {
        SettingsGlyph::Appearance => [64, 64, 72],
        SettingsGlyph::Displays => [52, 120, 246],
        SettingsGlyph::Network => [52, 120, 246],
        SettingsGlyph::Bluetooth => [52, 120, 246],
        SettingsGlyph::Sound => [236, 72, 96],
        SettingsGlyph::MouseKeyboard => [128, 132, 146],
        SettingsGlyph::Apps => [88, 86, 214],
        SettingsGlyph::About => [128, 132, 146],
        SettingsGlyph::Keyboard => [128, 132, 146],
        SettingsGlyph::Privacy => [48, 176, 96],
        SettingsGlyph::Tweaks => [242, 140, 40],
    };
    let r = (size as f32 * 0.24).round() as i32;
    canvas.fill_rounded_rect_aa(x, y, size, size, r, [tint[0], tint[1], tint[2], 255]);
    let cx = x as f32 + size as f32 * 0.5;
    let cy = y as f32 + size as f32 * 0.5;
    let sc = size as f32 / 22.0;
    let white = [255, 255, 255, 255];
    let hole = [tint[0], tint[1], tint[2], 255];
    match glyph {
        SettingsGlyph::Appearance => {
            // Half-filled circle (light / dark)
            canvas.fill_circle_aa(cx, cy, 6.0 * sc, white);
            canvas.fill_circle_aa(cx, cy, 4.6 * sc, hole);
            let half_w = (4.6 * sc).round() as i32;
            for py in (cy - 4.6 * sc).floor() as i32..=(cy + 4.6 * sc).ceil() as i32 {
                let dy = py as f32 + 0.5 - cy;
                let span = ((4.6 * sc).powi(2) - dy * dy).max(0.0).sqrt();
                if span > 0.0 {
                    canvas.fill_rect_blend(cx.round() as i32, py, (span.round() as i32).min(half_w), 1, white);
                }
            }
        }
        SettingsGlyph::Displays => draw_display_glyph(canvas, cx, cy, 0.95 * sc, white, hole),
        SettingsGlyph::Network => draw_wifi_glyph(canvas, cx, cy + 4.5 * sc, 0.78 * sc, white),
        SettingsGlyph::Bluetooth => draw_bluetooth_glyph(canvas, cx, cy, 1.0 * sc, white),
        SettingsGlyph::Sound => draw_speaker_glyph(canvas, cx - 5.5 * sc, cy, false, 0.95 * sc, white),
        SettingsGlyph::MouseKeyboard => draw_mouse_glyph(canvas, cx, cy, 0.95 * sc, white, hole),
        SettingsGlyph::Apps => draw_grid_glyph(canvas, cx, cy, 0.75 * sc, white),
        SettingsGlyph::About => draw_info_glyph(canvas, cx, cy, 0.95 * sc, white, hole),
        SettingsGlyph::Keyboard => draw_keyboard_glyph(canvas, cx, cy, 0.95 * sc, white, hole),
        SettingsGlyph::Privacy => draw_shield_glyph(canvas, cx, cy, false, 1.0 * sc, white),
        SettingsGlyph::Tweaks => draw_sliders_glyph(canvas, cx, cy, 0.95 * sc, white),
    }
}

/// Draws the Dock "Applications" (Launchpad) squircle icon: graphite gradient with a 3x3 colored grid.
pub fn draw_applications_icon(canvas: &mut Canvas, x: i32, y: i32, size: i32) {
    let s = size.max(18);
    canvas.fill_squircle_gradient(x, y, s, [96, 100, 116], [44, 46, 58]);
    let tiles: [[u8; 4]; 9] = [
        [255, 95, 87, 255],
        [254, 188, 46, 255],
        [40, 200, 64, 255],
        [72, 178, 255, 255],
        [176, 112, 242, 255],
        [236, 78, 138, 255],
        [86, 214, 200, 255],
        [248, 152, 56, 255],
        [230, 234, 246, 255],
    ];
    let cell = s as f32 / 5.2;
    let gap = cell * 0.32;
    let total = cell * 3.0 + gap * 2.0;
    let ox = x as f32 + (s as f32 - total) * 0.5;
    let oy = y as f32 + (s as f32 - total) * 0.5;
    let d = cell.round().max(3.0) as i32;
    for (i, col) in tiles.iter().enumerate() {
        let r = (i / 3) as f32;
        let c = (i % 3) as f32;
        canvas.fill_rounded_rect_aa(
            (ox + c * (cell + gap)).round() as i32,
            (oy + r * (cell + gap)).round() as i32,
            d,
            d,
            (d as f32 * 0.3).round() as i32,
            *col,
        );
    }
}

/// Distance from `(px, py)` to the segment `a`–`b`.
fn segment_distance(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (abx, aby) = (b.0 - a.0, b.1 - a.1);
    let len2 = abx * abx + aby * aby;
    let t = if len2 > 0.0 { (((px - a.0) * abx + (py - a.1) * aby) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (px - a.0 - abx * t).hypot(py - a.1 - aby * t)
}

/// OKay DE brand mark: a disc with a soft accent gradient, a glassy top sheen and a white
/// "OK" check mark. Fully vector (per-pixel SDF), crisp from 14 px menu-bar size up to About-pane size.
pub fn draw_okay_logo(canvas: &mut Canvas, cx: f32, cy: f32, radius: f32, accent: [u8; 3]) {
    let r = radius.max(5.0);
    let mix = |c: [u8; 3], to: [f32; 3], t: f32| -> [f32; 3] {
        [
            c[0] as f32 + (to[0] - c[0] as f32) * t,
            c[1] as f32 + (to[1] - c[1] as f32) * t,
            c[2] as f32 + (to[2] - c[2] as f32) * t,
        ]
    };
    let top = mix(accent, [255.0, 255.0, 255.0], 0.30);
    let bottom = mix(accent, [26.0, 30.0, 72.0], 0.42);
    let check = [
        (cx - 0.40 * r, cy + 0.02 * r),
        (cx - 0.11 * r, cy + 0.31 * r),
        (cx + 0.43 * r, cy - 0.29 * r),
    ];
    let check_half = (0.085 * r).max(0.9);

    let x0 = (cx - r - 1.0).floor() as i32;
    let x1 = (cx + r + 1.0).ceil() as i32;
    let y0 = (cy - r - 1.0).floor() as i32;
    let y1 = (cy + r + 1.0).ceil() as i32;
    for py in y0..=y1 {
        let fy = py as f32 + 0.5;
        for px in x0..=x1 {
            let fx = px as f32 + 0.5;
            let d = (fx - cx).hypot(fy - cy) - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let t = ((fy - (cy - r)) / (2.0 * r)).clamp(0.0, 1.0);
            let mut col = [
                top[0] + (bottom[0] - top[0]) * t,
                top[1] + (bottom[1] - top[1]) * t,
                top[2] + (bottom[2] - top[2]) * t,
            ];
            // Glassy elliptical sheen over the upper half.
            let gx = (fx - cx) / (r * 0.78);
            let gy = (fy - (cy - r * 0.46)) / (r * 0.50);
            let sheen = ((1.0 - (gx * gx + gy * gy)) * 2.5).clamp(0.0, 1.0) * 0.22;
            // Hairline inner rim keeps the disc defined on light and dark bars alike.
            let rim = (1.0 - (d + 0.9).abs()).clamp(0.0, 1.0) * 0.18;
            let light = (sheen + rim).min(1.0);
            for ch in &mut col {
                *ch += (255.0 - *ch) * light;
            }
            let dc = segment_distance(fx, fy, check[0], check[1])
                .min(segment_distance(fx, fy, check[1], check[2]))
                - check_half;
            let mark = (0.5 - dc).clamp(0.0, 1.0) * 0.97;
            for ch in &mut col {
                *ch += (255.0 - *ch) * mark;
            }
            blend_aa_px(canvas, px, py, cov, [col[0] as u8, col[1] as u8, col[2] as u8, 255]);
        }
    }
}
