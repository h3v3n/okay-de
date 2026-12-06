use std::{
    collections::HashMap,
    fs::File,
    io::BufReader,
    path::PathBuf,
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
    utils::{Physical, Point, Scale, Size, Transform},
};

use crate::render::OkayRenderElements;

#[derive(Debug)]
struct RawWallpaper {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Built-in procedural wallpapers, rendered at each output's native resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinWallpaper {
    Aurora,
    Lagoon,
    Graphite,
    Dune,
    Mist,
    Bloom,
}

impl BuiltinWallpaper {
    pub const ALL: [BuiltinWallpaper; 6] = [
        BuiltinWallpaper::Aurora,
        BuiltinWallpaper::Lagoon,
        BuiltinWallpaper::Graphite,
        BuiltinWallpaper::Dune,
        BuiltinWallpaper::Mist,
        BuiltinWallpaper::Bloom,
    ];

    /// Value stored as `wallpaper = "..."` in `config.toml`.
    pub fn key(self) -> &'static str {
        match self {
            BuiltinWallpaper::Aurora => "aurora",
            BuiltinWallpaper::Lagoon => "lagoon",
            BuiltinWallpaper::Graphite => "graphite",
            BuiltinWallpaper::Dune => "dune",
            BuiltinWallpaper::Mist => "mist",
            BuiltinWallpaper::Bloom => "bloom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BuiltinWallpaper::Aurora => "Aurora",
            BuiltinWallpaper::Lagoon => "Lagoon",
            BuiltinWallpaper::Graphite => "Graphite",
            BuiltinWallpaper::Dune => "Dune",
            BuiltinWallpaper::Mist => "Mist",
            BuiltinWallpaper::Bloom => "Bloom",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|w| w.key() == key)
    }

    /// Renders the wallpaper as RGBA. Large outputs render at half resolution and are upscaled
    /// bilinearly: the artwork is smooth gradients, so this is visually lossless and 4x cheaper.
    pub fn render(self, w: u32, h: u32) -> Vec<u8> {
        let (w, h) = (w.max(1), h.max(1));
        if w * h > 2_100_000 {
            let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
            let half = self.render_exact(hw, hh);
            return upscale_bilinear_rgba(&half, hw, hh, w, h);
        }
        self.render_exact(w, h)
    }

    fn render_exact(self, w: u32, h: u32) -> Vec<u8> {
        match self {
            BuiltinWallpaper::Aurora => generate_dark_gradient_rgba(w, h),
            BuiltinWallpaper::Lagoon => render_wave_mesh(&LAGOON, w, h),
            BuiltinWallpaper::Graphite => render_wave_mesh(&GRAPHITE, w, h),
            BuiltinWallpaper::Dune => render_wave_mesh(&DUNE, w, h),
            BuiltinWallpaper::Mist => render_wave_mesh(&MIST, w, h),
            BuiltinWallpaper::Bloom => render_wave_mesh(&BLOOM, w, h),
        }
    }
}

/// Path of the user's custom wallpaper (`~/.config/okay-de/wallpaper.png`).
pub fn custom_wallpaper_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/okay-de/wallpaper.png"))
}

thread_local! {
    static THUMBNAILS: std::cell::RefCell<HashMap<(String, i32, i32), Option<Vec<u8>>>> =
        std::cell::RefCell::new(HashMap::new());
}

/// Cached RGBA thumbnail for a wallpaper selection key (`"custom"` = `wallpaper.png`).
/// Returns `None` if the custom image is missing or unreadable.
pub fn wallpaper_thumbnail(key: &str, w: i32, h: i32) -> Option<Vec<u8>> {
    THUMBNAILS.with(|cache| {
        cache
            .borrow_mut()
            .entry((key.to_string(), w, h))
            .or_insert_with(|| {
                if let Some(builtin) = BuiltinWallpaper::from_key(key) {
                    // Render larger then downsample so thumbnails keep the full composition.
                    let (rw, rh) = (w as u32 * 4, h as u32 * 4);
                    let big = builtin.render_exact(rw, rh);
                    let raw = RawWallpaper { width: rw, height: rh, rgba: big };
                    Some(scale_cover_rgba(&raw, w as u32, h as u32))
                } else {
                    let path = custom_wallpaper_path()?;
                    let raw = load_png_rgba(&path).ok()?;
                    Some(scale_cover_rgba(&raw, w as u32, h as u32))
                }
            })
            .clone()
    })
}

/// Manages desktop background surfaces (wallpaper image or procedural artwork) per output.
#[derive(Debug)]
pub struct DesktopState {
    /// Selected wallpaper key: a [`BuiltinWallpaper::key`], `"custom"`, or empty (= custom
    /// `wallpaper.png` if present, otherwise Aurora).
    selection: String,
    builtin: BuiltinWallpaper,
    wallpaper: Option<RawWallpaper>,
    extracted_accent: Option<[u8; 3]>,
    attempted_load: bool,
    cached_buffers: HashMap<String, (Size<i32, Physical>, MemoryRenderBuffer)>,
    pub revision: u64,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            selection: String::new(),
            builtin: BuiltinWallpaper::Aurora,
            wallpaper: None,
            extracted_accent: None,
            attempted_load: false,
            cached_buffers: HashMap::new(),
            revision: 1,
        }
    }
}

impl DesktopState {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_wallpaper_loaded(&mut self) {
        if self.attempted_load {
            return;
        }
        self.attempted_load = true;

        let builtin = BuiltinWallpaper::from_key(&self.selection);
        if let Some(kind) = builtin {
            self.use_builtin(kind);
            return;
        }

        // "custom" (or no explicit choice): ~/.config/okay-de/wallpaper.png, else the default artwork.
        let Some(path) = custom_wallpaper_path().filter(|p| p.is_file()) else {
            self.use_builtin(BuiltinWallpaper::Aurora);
            return;
        };
        match load_png_rgba(&path) {
            Ok(wp) => {
                tracing::info!(?path, width = wp.width, height = wp.height, "Loaded desktop wallpaper");
                self.extracted_accent = Some(extract_dominant_accent_from_rgba(&wp.rgba));
                self.wallpaper = Some(wp);
            }
            Err(err) => {
                tracing::warn!(?path, ?err, "Failed to decode wallpaper.png, using built-in wallpaper");
                self.use_builtin(BuiltinWallpaper::Aurora);
            }
        }
    }

    fn use_builtin(&mut self, kind: BuiltinWallpaper) {
        self.builtin = kind;
        self.wallpaper = None;
        self.extracted_accent = Some(extract_dominant_accent_from_rgba(&kind.render_exact(64, 36)));
        tracing::info!(wallpaper = kind.key(), "Using built-in wallpaper");
    }

    /// Applies the wallpaper choice from the config (`wallpaper = "..."`); reloads only on change.
    pub fn set_selection(&mut self, key: &str) {
        if self.selection != key {
            self.selection = key.to_string();
            self.reload();
        }
    }

    /// Reloads `~/.config/okay-de/wallpaper.png` and invalidates cached per-output buffers.
    pub fn reload(&mut self) {
        self.attempted_load = false;
        self.wallpaper = None;
        self.extracted_accent = None;
        self.cached_buffers.clear();
        self.revision = self.revision.wrapping_add(1);
        // The custom image may have been replaced on disk; built-in thumbnails stay valid.
        THUMBNAILS.with(|cache| cache.borrow_mut().retain(|(key, _, _), _| key != "custom"));
        tracing::info!("Reloaded desktop wallpaper configuration");
    }

    /// Returns the Material You dominant seed accent extracted from the active wallpaper.
    pub fn dominant_accent(&mut self) -> Option<[u8; 3]> {
        self.ensure_wallpaper_loaded();
        self.extracted_accent
    }

    /// Returns a cached `MemoryRenderBufferRenderElement` covering the given `output`.
    pub fn background_element(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        scale: Scale<f64>,
    ) -> Option<OkayRenderElements> {
        self.ensure_wallpaper_loaded();

        let mode = output.current_mode()?;
        let phys_size: Size<i32, Physical> = mode.size;
        if phys_size.w <= 0 || phys_size.h <= 0 {
            return None;
        }

        let logical_size = phys_size.to_f64().to_logical(scale).to_i32_round();
        let output_name = output.name();

        let needs_rebuild = match self.cached_buffers.get(&output_name) {
            Some((cached_sz, _)) => *cached_sz != phys_size,
            None => true,
        };

        if needs_rebuild {
            let pixels = if let Some(ref wp) = self.wallpaper {
                scale_cover_rgba(wp, phys_size.w as u32, phys_size.h as u32)
            } else {
                self.builtin.render(phys_size.w as u32, phys_size.h as u32)
            };

            let buf = MemoryRenderBuffer::from_slice(
                &pixels,
                Fourcc::Abgr8888,
                (phys_size.w, phys_size.h),
                1,
                Transform::Normal,
                None,
            );
            self.cached_buffers.insert(output_name.clone(), (phys_size, buf));
        }

        let (_, buf) = self.cached_buffers.get(&output_name)?;
        match MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((0.0, 0.0)),
            buf,
            None,
            None,
            Some(logical_size),
            Kind::Unspecified,
        ) {
            Ok(elem) => Some(OkayRenderElements::Memory(elem)),
            Err(err) => {
                tracing::warn!(?err, "Failed to import desktop background buffer");
                None
            }
        }
    }
}

fn load_png_rgba(path: &PathBuf) -> Result<RawWallpaper, Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    if info.width == 0 || info.height == 0 || info.width > 16384 || info.height > 16384 {
        return Err("Invalid wallpaper dimensions".into());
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
        png::ColorType::Indexed => return Err("Unsupported indexed PNG".into()),
    };

    Ok(RawWallpaper {
        width: info.width,
        height: info.height,
        rgba,
    })
}

/// Extracts a vibrant Material You seed accent `[r, g, b]` from wallpaper RGBA pixels
/// using 24-bin hue histogram voting weighted by saturation and mid-luminance.
fn extract_dominant_accent_from_rgba(rgba: &[u8]) -> [u8; 3] {
    let mut bucket_weight = [0.0f32; 24];
    let mut bucket_r = [0.0f32; 24];
    let mut bucket_g = [0.0f32; 24];
    let mut bucket_b = [0.0f32; 24];

    let pixel_count = rgba.len() / 4;
    let step = (pixel_count / 4096).max(1);
    for idx in (0..pixel_count).step_by(step) {
        let off = idx * 4;
        let r = rgba[off] as f32 / 255.0;
        let g = rgba[off + 1] as f32 / 255.0;
        let b = rgba[off + 2] as f32 / 255.0;

        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let delta = max_c - min_c;
        if max_c < 0.14 || delta < 0.08 {
            continue;
        }
        let sat = delta / max_c.max(0.001);
        if sat < 0.18 {
            continue;
        }

        let mut hue = if (max_c - r).abs() < 1e-5 {
            ((g - b) / delta) % 6.0
        } else if (max_c - g).abs() < 1e-5 {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        if hue < 0.0 {
            hue += 6.0;
        }
        let bin = ((hue / 6.0) * 24.0).floor().clamp(0.0, 23.0) as usize;
        let lum_score = 1.0 - ((max_c - 0.62).abs() * 1.1).min(0.7);
        let w = sat * sat * lum_score.max(0.2);

        bucket_weight[bin] += w;
        bucket_r[bin] += r * w;
        bucket_g[bin] += g * w;
        bucket_b[bin] += b * w;
    }

    let Some((best_bin, &best_w)) = bucket_weight
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
    else {
        return [110, 162, 250];
    };
    if best_w <= 0.01 {
        return [110, 162, 250];
    }

    let r = bucket_r[best_bin] / best_w;
    let g = bucket_g[best_bin] / best_w;
    let b = bucket_b[best_bin] / best_w;

    // Lift brightness/vibrancy so dark wallpapers still yield crisp Material You UI accents
    let peak = r.max(g).max(b).max(0.01);
    let boost = (0.86 / peak).clamp(1.0, 2.2);
    let lift = |c: f32| -> u8 { ((c * boost).clamp(0.22, 0.96) * 255.0).round() as u8 };
    [lift(r), lift(g), lift(b)]
}

/// Scales a source RGBA image to cover `(dst_w, dst_h)` with aspect-ratio preservation.
fn scale_cover_rgba(wp: &RawWallpaper, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    if wp.width == 0 || wp.height == 0 {
        return out;
    }

    let scale_x = dst_w as f64 / wp.width as f64;
    let scale_y = dst_h as f64 / wp.height as f64;
    let scale = scale_x.max(scale_y);

    let scaled_w = wp.width as f64 * scale;
    let scaled_h = wp.height as f64 * scale;
    let offset_x = (scaled_w - dst_w as f64) * 0.5;
    let offset_y = (scaled_h - dst_h as f64) * 0.5;

    for y in 0..dst_h {
        let sy = (((y as f64 + offset_y) / scale) as u32).min(wp.height - 1);
        let row_src = (sy * wp.width) as usize;
        let row_dst = (y * dst_w) as usize;
        for x in 0..dst_w {
            let sx = (((x as f64 + offset_x) / scale) as u32).min(wp.width - 1);
            let s_idx = (row_src + sx as usize) * 4;
            let d_idx = (row_dst + x as usize) * 4;
            out[d_idx..d_idx + 4].copy_from_slice(&wp.rgba[s_idx..s_idx + 4]);
        }
    }
    out
}

/// Generates a macOS Sonoma/Sequoia-inspired multi-stop aurora gradient with subtle dithering.
fn generate_dark_gradient_rgba(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    let wf = w.max(1) as f32;
    let hf = h.max(1) as f32;

    for y in 0..h {
        let ny = y as f32 / hf;
        for x in 0..w {
            let nx = x as f32 / wf;

            // Deep midnight base gradient (top-left obsidian to bottom-right deep indigo)
            let base_t = 0.55 * ny + 0.45 * nx;
            let mut r = 11.0 + 14.0 * base_t;
            let mut g = 14.0 + 12.0 * base_t;
            let mut b = 26.0 + 28.0 * base_t;

            // Primary Sonoma/Sequoia sweeping teal-blue aurora wave
            let wave_y = 0.46 + 0.12 * (nx * 4.2 - 0.8).sin() + 0.05 * (nx * 8.5).cos();
            let d_wave = ((ny - wave_y) * 3.1).abs();
            let teal_band = (-d_wave * d_wave * 3.8).exp() * (0.45 + 0.55 * (1.0 - nx * 0.4));
            r += 14.0 * teal_band;
            g += 68.0 * teal_band;
            b += 108.0 * teal_band;

            // Warm magenta-rose & violet aurora ribbon
            let rose_y = 0.34 - 0.10 * (nx * 3.4 + 0.6).cos();
            let d_rose = ((ny - rose_y) * 3.5).abs();
            let rose_band = (-d_rose * d_rose * 4.2).exp() * (0.35 + 0.65 * nx);
            r += 96.0 * rose_band;
            g += 28.0 * rose_band;
            b += 86.0 * rose_band;

            // Soft horizon amber/coral glow near lower-left
            let dx_a = nx - 0.22;
            let dy_a = ny - 0.78;
            let warm_glow = (-(dx_a * dx_a * 3.2 + dy_a * dy_a * 5.0)).exp();
            r += 48.0 * warm_glow;
            g += 24.0 * warm_glow;
            b += 36.0 * warm_glow;

            // Subtle ordered dither to prevent 8-bit gradient banding
            let dither = (((x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263)) & 3) as f32 - 1.5) * 0.45;

            let idx = ((y * w + x) * 4) as usize;
            out[idx] = (r + dither).clamp(0.0, 255.0) as u8;
            out[idx + 1] = (g + dither).clamp(0.0, 255.0) as u8;
            out[idx + 2] = (b + dither).clamp(0.0, 255.0) as u8;
            out[idx + 3] = 255;
        }
    }
    out
}

// ============================================================================
// Procedural "wave mesh" wallpapers
// ============================================================================

/// Soft colour field ("mesh gradient" control point).
struct Blob {
    x: f32,
    y: f32,
    r: f32,
    color: [f32; 3],
    strength: f32,
}

/// Filled wave layer below a gently undulating curve (macOS Sonoma-style hills).
struct WaveLayer {
    y0: f32,
    amp: f32,
    freq: f32,
    phase: f32,
    color: [f32; 3],
}

struct WaveMeshSpec {
    top: [f32; 3],
    bottom: [f32; 3],
    /// How much the base gradient runs diagonally (0 = vertical, 1 = horizontal).
    diag: f32,
    blobs: &'static [Blob],
    layers: &'static [WaveLayer],
}

const LAGOON: WaveMeshSpec = WaveMeshSpec {
    top: [6.0, 16.0, 34.0],
    bottom: [6.0, 44.0, 70.0],
    diag: 0.25,
    blobs: &[
        Blob { x: 0.78, y: 0.18, r: 0.35, color: [40.0, 90.0, 170.0], strength: 0.55 },
        Blob { x: 0.15, y: 0.35, r: 0.30, color: [20.0, 120.0, 140.0], strength: 0.35 },
    ],
    layers: &[
        WaveLayer { y0: 0.52, amp: 0.050, freq: 0.8, phase: 0.4, color: [10.0, 62.0, 104.0] },
        WaveLayer { y0: 0.64, amp: 0.045, freq: 1.1, phase: 2.1, color: [12.0, 92.0, 132.0] },
        WaveLayer { y0: 0.78, amp: 0.040, freq: 0.9, phase: 4.0, color: [18.0, 124.0, 150.0] },
        WaveLayer { y0: 0.90, amp: 0.030, freq: 1.3, phase: 1.0, color: [28.0, 150.0, 160.0] },
    ],
};

const GRAPHITE: WaveMeshSpec = WaveMeshSpec {
    top: [24.0, 25.0, 30.0],
    bottom: [12.0, 12.0, 15.0],
    diag: 0.3,
    blobs: &[Blob { x: 0.70, y: 0.20, r: 0.40, color: [64.0, 66.0, 80.0], strength: 0.35 }],
    layers: &[
        WaveLayer { y0: 0.55, amp: 0.060, freq: 0.7, phase: 1.3, color: [34.0, 35.0, 42.0] },
        WaveLayer { y0: 0.68, amp: 0.050, freq: 1.0, phase: 3.3, color: [44.0, 46.0, 55.0] },
        WaveLayer { y0: 0.82, amp: 0.040, freq: 0.8, phase: 0.2, color: [56.0, 58.0, 68.0] },
        WaveLayer { y0: 0.93, amp: 0.025, freq: 1.4, phase: 2.2, color: [70.0, 72.0, 84.0] },
    ],
};

const DUNE: WaveMeshSpec = WaveMeshSpec {
    top: [252.0, 226.0, 198.0],
    bottom: [246.0, 186.0, 150.0],
    diag: 0.2,
    blobs: &[Blob { x: 0.78, y: 0.22, r: 0.22, color: [255.0, 246.0, 228.0], strength: 0.9 }],
    layers: &[
        WaveLayer { y0: 0.56, amp: 0.050, freq: 0.7, phase: 0.6, color: [240.0, 166.0, 128.0] },
        WaveLayer { y0: 0.68, amp: 0.045, freq: 1.0, phase: 2.4, color: [226.0, 136.0, 108.0] },
        WaveLayer { y0: 0.80, amp: 0.040, freq: 0.85, phase: 4.4, color: [204.0, 108.0, 96.0] },
        WaveLayer { y0: 0.92, amp: 0.030, freq: 1.2, phase: 1.3, color: [176.0, 86.0, 90.0] },
    ],
};

const MIST: WaveMeshSpec = WaveMeshSpec {
    top: [236.0, 240.0, 252.0],
    bottom: [246.0, 238.0, 250.0],
    diag: 0.4,
    blobs: &[
        Blob { x: 0.12, y: 0.18, r: 0.42, color: [176.0, 204.0, 255.0], strength: 0.75 },
        Blob { x: 0.88, y: 0.30, r: 0.40, color: [216.0, 192.0, 255.0], strength: 0.70 },
        Blob { x: 0.40, y: 0.92, r: 0.45, color: [184.0, 232.0, 240.0], strength: 0.70 },
        Blob { x: 0.75, y: 0.78, r: 0.32, color: [255.0, 212.0, 228.0], strength: 0.60 },
    ],
    layers: &[],
};

const BLOOM: WaveMeshSpec = WaveMeshSpec {
    top: [36.0, 18.0, 64.0],
    bottom: [70.0, 22.0, 84.0],
    diag: 0.4,
    blobs: &[
        Blob { x: 0.18, y: 0.25, r: 0.45, color: [255.0, 110.0, 150.0], strength: 0.80 },
        Blob { x: 0.82, y: 0.22, r: 0.42, color: [110.0, 90.0, 255.0], strength: 0.80 },
        Blob { x: 0.48, y: 0.88, r: 0.45, color: [255.0, 168.0, 80.0], strength: 0.75 },
        Blob { x: 0.92, y: 0.86, r: 0.35, color: [236.0, 72.0, 160.0], strength: 0.70 },
        Blob { x: 0.50, y: 0.50, r: 0.30, color: [255.0, 200.0, 220.0], strength: 0.25 },
    ],
    layers: &[],
};

fn render_wave_mesh(spec: &WaveMeshSpec, w: u32, h: u32) -> Vec<u8> {
    use std::f32::consts::TAU;
    let mut out = vec![0u8; (w * h * 4) as usize];
    let wf = w.max(1) as f32;
    let hf = h.max(1) as f32;
    let aspect = wf / hf;
    let edge_soft = 1.5 / hf;
    let lerp = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
    };

    for y in 0..h {
        let ny = (y as f32 + 0.5) / hf;
        for x in 0..w {
            let nx = (x as f32 + 0.5) / wf;
            let mut c = lerp(spec.top, spec.bottom, (ny * (1.0 - spec.diag) + nx * spec.diag).clamp(0.0, 1.0));

            for b in spec.blobs {
                let dx = (nx - b.x) * aspect;
                let dy = ny - b.y;
                let wgt = ((-(dx * dx + dy * dy) / (b.r * b.r)).exp() * b.strength).min(1.0);
                c = lerp(c, b.color, wgt);
            }

            // Back-to-front wave layers: each casts a soft shadow onto what lies behind it,
            // darkens slightly with depth and catches a faint highlight along its crest.
            for l in spec.layers {
                let curve = l.y0
                    + l.amp * (TAU * l.freq * nx + l.phase).sin()
                    + 0.35 * l.amp * (TAU * l.freq * 2.3 * nx + l.phase * 1.7).sin();
                let dy = ny - curve;
                if dy < 0.0 {
                    let shadow = (dy / 0.035).exp() * 0.22;
                    c = [c[0] * (1.0 - shadow), c[1] * (1.0 - shadow), c[2] * (1.0 - shadow)];
                } else {
                    let depth = 1.0 - 0.16 * (dy / 0.25).min(1.0);
                    let mut lc = [l.color[0] * depth, l.color[1] * depth, l.color[2] * depth];
                    let rim = (-(dy / 0.006).powi(2)).exp() * 0.10;
                    lc = lerp(lc, [255.0, 255.0, 255.0], rim);
                    c = lerp(c, lc, (dy / edge_soft).min(1.0));
                }
            }

            // Ordered dither prevents 8-bit banding in the long gradients.
            let dither = (((x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263)) & 3) as f32 - 1.5) * 0.45;
            let idx = ((y * w + x) * 4) as usize;
            out[idx] = (c[0] + dither).clamp(0.0, 255.0) as u8;
            out[idx + 1] = (c[1] + dither).clamp(0.0, 255.0) as u8;
            out[idx + 2] = (c[2] + dither).clamp(0.0, 255.0) as u8;
            out[idx + 3] = 255;
        }
    }
    out
}

fn upscale_bilinear_rgba(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let fx = sw as f32 / dw as f32;
    let fy = sh as f32 / dh as f32;
    for y in 0..dh {
        let sy = ((y as f32 + 0.5) * fy - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = sy - y0 as f32;
        for x in 0..dw {
            let sx = ((x as f32 + 0.5) * fx - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = sx - x0 as f32;
            let px = |xx: u32, yy: u32, ch: usize| src[((yy * sw + xx) * 4) as usize + ch] as f32;
            let d = ((y * dw + x) * 4) as usize;
            for ch in 0..4 {
                let top = px(x0, y0, ch) * (1.0 - tx) + px(x1, y0, ch) * tx;
                let bot = px(x0, y1, ch) * (1.0 - tx) + px(x1, y1, ch) * tx;
                out[d + ch] = (top * (1.0 - ty) + bot * ty).round() as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_wallpapers_render() {
        let preview_dir = std::env::var_os("OKAY_DE_WALLPAPER_PREVIEWS").map(PathBuf::from);
        for kind in BuiltinWallpaper::ALL {
            assert_eq!(BuiltinWallpaper::from_key(kind.key()), Some(kind));
            let (w, h) = (480u32, 270u32);
            let px = kind.render(w, h);
            assert_eq!(px.len(), (w * h * 4) as usize);
            assert!(px.chunks_exact(4).all(|p| p[3] == 255), "{} must be opaque", kind.key());
            // Upscaled path (> 2.1 Mpx) keeps the exact output size.
            assert_eq!(kind.render(1921, 1101).len(), 1921 * 1101 * 4);
            assert_eq!(wallpaper_thumbnail(kind.key(), 60, 38).map(|t| t.len()), Some(60 * 38 * 4));
            if let Some(dir) = &preview_dir {
                let file = std::fs::File::create(dir.join(format!("wp-{}.png", kind.key()))).unwrap();
                let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header().unwrap().write_image_data(&px).unwrap();
            }
        }
    }
}
