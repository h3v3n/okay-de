//! Software canvas for okay-files: premultiplied ARGB8888 pixels, anti-aliased SDF
//! primitives and `fontdue` text. All drawing coordinates are logical pixels; the canvas
//! multiplies by the output scale so the window stays crisp on HiDPI screens.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use fontdue::{Font, FontSettings, Metrics};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Rgba { r, g, b, a: 1.0 }
    }

    pub const fn new(r: u8, g: u8, b: u8, a: f32) -> Self {
        Rgba { r, g, b, a }
    }

    /// Multiplies the current alpha by `k`.
    pub fn alpha(self, k: f32) -> Self {
        Rgba {
            a: (self.a * k).clamp(0.0, 1.0),
            ..self
        }
    }

    pub fn mix(self, other: Rgba, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgba {
            r: l(self.r, other.r),
            g: l(self.g, other.g),
            b: l(self.b, other.b),
            a: self.a + (other.a - self.a) * t,
        }
    }

    pub fn luminance(self) -> f32 {
        (0.2126 * self.r as f32 + 0.7152 * self.g as f32 + 0.0722 * self.b as f32) / 255.0
    }
}

// ============================================================================
// Fonts
// ============================================================================

struct Glyph {
    metrics: Metrics,
    bitmap: Vec<u8>,
}

pub struct Fonts {
    regular: Font,
    bold: Option<Font>,
    fallback: Option<Font>,
    cache: HashMap<(char, u32, bool), Glyph>,
}

fn collect_ttf(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 5 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for item in rd.flatten() {
        let p = item.path();
        if p.is_dir() {
            collect_ttf(&p, depth + 1, out);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
        {
            out.push(p);
        }
    }
}

fn load_font(path: &Path) -> Option<Font> {
    let data = std::fs::read(path).ok()?;
    Font::from_bytes(data, FontSettings::default()).ok()
}

impl Fonts {
    pub fn load() -> Result<Fonts, String> {
        let mut files = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            collect_ttf(&home.join(".local/share/fonts"), 0, &mut files);
            collect_ttf(&home.join(".fonts"), 0, &mut files);
        }
        collect_ttf(Path::new("/usr/local/share/fonts"), 0, &mut files);
        collect_ttf(Path::new("/usr/share/fonts"), 0, &mut files);

        let find = |name: &str| -> Option<&PathBuf> {
            files.iter().find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
        };

        let families = [
            ("NotoSans-Regular.ttf", "NotoSans-Bold.ttf"),
            ("Inter-Regular.ttf", "Inter-Bold.ttf"),
            ("DejaVuSans.ttf", "DejaVuSans-Bold.ttf"),
            ("LiberationSans-Regular.ttf", "LiberationSans-Bold.ttf"),
        ];
        let mut regular = None;
        let mut bold = None;
        for (r, b) in families {
            if let Some(font) = find(r).and_then(|p| load_font(p)) {
                regular = Some(font);
                bold = find(b).and_then(|p| load_font(p));
                break;
            }
        }
        if regular.is_none() {
            regular = files.iter().find_map(|p| load_font(p));
        }
        let regular = regular.ok_or_else(|| "no usable TrueType font found".to_string())?;
        // DejaVu covers arrows, ellipsis and most symbols that UI fonts may lack.
        let fallback = find("DejaVuSans.ttf").and_then(|p| load_font(p));

        Ok(Fonts {
            regular,
            bold,
            fallback,
            cache: HashMap::new(),
        })
    }

    fn face(&self, c: char, bold: bool) -> &Font {
        let primary = if bold {
            self.bold.as_ref().unwrap_or(&self.regular)
        } else {
            &self.regular
        };
        if primary.lookup_glyph_index(c) != 0 {
            return primary;
        }
        match &self.fallback {
            Some(f) if f.lookup_glyph_index(c) != 0 => f,
            _ => primary,
        }
    }

    fn glyph(&mut self, c: char, px: f32, bold: bool) -> &Glyph {
        let key = (c, (px * 4.0).round() as u32, bold);
        if !self.cache.contains_key(&key) {
            let (metrics, bitmap) = self.face(c, bold).rasterize(c, px);
            self.cache.insert(key, Glyph { metrics, bitmap });
        }
        &self.cache[&key]
    }

    /// Width of `text` in pixels at pixel size `px` (no scaling applied).
    pub fn width_px(&self, text: &str, px: f32, bold: bool) -> f32 {
        text.chars()
            .map(|c| self.face(c, bold).metrics(c, px).advance_width)
            .sum()
    }

    pub fn has_glyph(&self, c: char) -> bool {
        self.regular.lookup_glyph_index(c) != 0
            || self
                .fallback
                .as_ref()
                .is_some_and(|f| f.lookup_glyph_index(c) != 0)
    }
}

// ============================================================================
// Canvas
// ============================================================================

pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
    pub s: f32,
    clip: (i32, i32, i32, i32),
    pub fonts: &'a mut Fonts,
}

#[inline]
fn blend(dst: &mut u32, c: Rgba, cov: f32) {
    let a = c.a * cov;
    if a <= 0.001 {
        return;
    }
    if a >= 0.999 {
        *dst = 0xFF00_0000 | (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32;
        return;
    }
    let d = *dst;
    let ia = 1.0 - a;
    let ch = |shift: u32, src: u8| -> u32 {
        let dv = ((d >> shift) & 0xFF) as f32;
        (src as f32 * a + dv * ia).round().min(255.0) as u32
    };
    let out_a = (255.0 * a + ((d >> 24) & 0xFF) as f32 * ia)
        .round()
        .min(255.0) as u32;
    *dst = out_a << 24 | ch(16, c.r) << 16 | ch(8, c.g) << 8 | ch(0, c.b);
}

/// Signed distance to a rounded rectangle (negative inside).
#[inline]
pub fn sd_rrect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let qx = (px - (x + w * 0.5)).abs() - (w * 0.5 - r);
    let qy = (py - (y + h * 0.5)).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (pax, pay) = (px - ax, py - ay);
    let (bax, bay) = (bx - ax, by - ay);
    let len2 = bax * bax + bay * bay;
    let h = if len2 > 0.0 {
        ((pax * bax + pay * bay) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: i32, h: i32, s: f32, fonts: &'a mut Fonts) -> Self {
        Canvas {
            px,
            w,
            h,
            s,
            clip: (0, 0, w, h),
            fonts,
        }
    }

    pub fn clear(&mut self, c: Rgba) {
        let a = c.a.clamp(0.0, 1.0);
        let v = ((a * 255.0).round() as u32) << 24
            | ((c.r as f32 * a).round() as u32) << 16
            | ((c.g as f32 * a).round() as u32) << 8
            | (c.b as f32 * a).round() as u32;
        self.px.fill(v);
    }

    pub fn set_clip(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let s = self.s;
        self.clip = (
            ((x * s).floor() as i32).clamp(0, self.w),
            ((y * s).floor() as i32).clamp(0, self.h),
            (((x + w) * s).ceil() as i32).clamp(0, self.w),
            (((y + h) * s).ceil() as i32).clamp(0, self.h),
        );
    }

    pub fn reset_clip(&mut self) {
        self.clip = (0, 0, self.w, self.h);
    }

    pub fn clip_state(&self) -> (i32, i32, i32, i32) {
        self.clip
    }

    pub fn restore_clip(&mut self, clip: (i32, i32, i32, i32)) {
        self.clip = clip;
    }

    /// Core rasteriser: evaluates `f(x, y) -> (coverage, color)` at each pixel centre
    /// inside the logical bounding box.
    fn shade_with(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        f: impl Fn(f32, f32) -> (f32, Rgba),
    ) {
        let s = self.s;
        let px0 = ((x0 * s).floor() as i32).max(self.clip.0);
        let py0 = ((y0 * s).floor() as i32).max(self.clip.1);
        let px1 = ((x1 * s).ceil() as i32).min(self.clip.2);
        let py1 = ((y1 * s).ceil() as i32).min(self.clip.3);
        if px0 >= px1 || py0 >= py1 {
            return;
        }
        let stride = self.w as usize;
        for py in py0..py1 {
            let ly = (py as f32 + 0.5) / s;
            let row = py as usize * stride;
            for px in px0..px1 {
                let lx = (px as f32 + 0.5) / s;
                let (cov, color) = f(lx, ly);
                if cov > 0.0 {
                    blend(&mut self.px[row + px as usize], color, cov.min(1.0));
                }
            }
        }
    }

    fn shade(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgba, f: impl Fn(f32, f32) -> f32) {
        self.shade_with(x0, y0, x1, y1, |x, y| (f(x, y), c));
    }

    /// Coverage from a logical signed distance.
    #[inline]
    fn cov(s: f32, d: f32) -> f32 {
        (0.5 - d * s).clamp(0.0, 1.0)
    }

    /// Draws a premultiplied-ARGB image into the logical rect `(x, y, w, h)` with rounded
    /// corners: area-averaged when shrinking, bilinear when enlarging.
    #[allow(clippy::too_many_arguments)]
    pub fn image(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, src: &[u32], sw: u32, sh: u32) {
        if sw == 0 || sh == 0 || w <= 0.0 || h <= 0.0 || src.len() < (sw * sh) as usize {
            return;
        }
        let s = self.s;
        let px0 = ((x * s).floor() as i32).max(self.clip.0);
        let py0 = ((y * s).floor() as i32).max(self.clip.1);
        let px1 = (((x + w) * s).ceil() as i32).min(self.clip.2);
        let py1 = (((y + h) * s).ceil() as i32).min(self.clip.3);
        if px0 >= px1 || py0 >= py1 {
            return;
        }
        let fx = sw as f32 / (w * s);
        let fy = sh as f32 / (h * s);
        let stride = self.w as usize;
        let at = |ix: u32, iy: u32| src[(iy * sw + ix) as usize];
        let chans = |p: u32| -> [f32; 4] {
            [
                (p >> 24) as f32,
                ((p >> 16) & 0xFF) as f32,
                ((p >> 8) & 0xFF) as f32,
                (p & 0xFF) as f32,
            ]
        };
        for py in py0..py1 {
            let ly = (py as f32 + 0.5) / s;
            let dy = py as f32 + 0.5 - y * s;
            for px in px0..px1 {
                let lx = (px as f32 + 0.5) / s;
                let cov = Self::cov(s, sd_rrect(lx, ly, x, y, w, h, r));
                if cov <= 0.0 {
                    continue;
                }
                let dx = px as f32 + 0.5 - x * s;
                let mut acc = [0.0f32; 4];
                if fx > 1.0 || fy > 1.0 {
                    // Box filter over the destination pixel's footprint.
                    let sx0 = ((dx - 0.5) * fx).floor().clamp(0.0, sw as f32 - 1.0) as u32;
                    let sx1 = (((dx + 0.5) * fx).ceil() as u32).clamp(sx0 + 1, sw);
                    let sy0 = ((dy - 0.5) * fy).floor().clamp(0.0, sh as f32 - 1.0) as u32;
                    let sy1 = (((dy + 0.5) * fy).ceil() as u32).clamp(sy0 + 1, sh);
                    for iy in sy0..sy1 {
                        for ix in sx0..sx1 {
                            let c = chans(at(ix, iy));
                            for k in 0..4 {
                                acc[k] += c[k];
                            }
                        }
                    }
                    let n = ((sx1 - sx0) * (sy1 - sy0)) as f32;
                    for v in &mut acc {
                        *v /= n;
                    }
                } else {
                    let sx = (dx * fx - 0.5).clamp(0.0, sw as f32 - 1.0);
                    let sy = (dy * fy - 0.5).clamp(0.0, sh as f32 - 1.0);
                    let (ix, iy) = (sx.floor() as u32, sy.floor() as u32);
                    let (jx, jy) = ((ix + 1).min(sw - 1), (iy + 1).min(sh - 1));
                    let (tx, ty) = (sx - ix as f32, sy - iy as f32);
                    let (a, b, c, d) = (
                        chans(at(ix, iy)),
                        chans(at(jx, iy)),
                        chans(at(ix, jy)),
                        chans(at(jx, jy)),
                    );
                    for k in 0..4 {
                        let top = a[k] + (b[k] - a[k]) * tx;
                        let bot = c[k] + (d[k] - c[k]) * tx;
                        acc[k] = top + (bot - top) * ty;
                    }
                }
                let k = cov.min(1.0);
                let sa = acc[0] * k / 255.0;
                let dst = &mut self.px[py as usize * stride + px as usize];
                let d = chans(*dst);
                let mix = |i: usize| (acc[i] * k + d[i] * (1.0 - sa)).round().clamp(0.0, 255.0) as u32;
                *dst = mix(0) << 24 | mix(1) << 16 | mix(2) << 8 | mix(3);
            }
        }
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
        let s = self.s;
        // Hard edges snapped to device pixels (crisp separators).
        let px0 = ((x * s).round() as i32).max(self.clip.0);
        let py0 = ((y * s).round() as i32).max(self.clip.1);
        let px1 = (((x + w) * s).round() as i32).min(self.clip.2);
        let py1 = (((y + h) * s).round() as i32).min(self.clip.3);
        let stride = self.w as usize;
        for py in py0.max(0)..py1 {
            for px in px0.max(0)..px1 {
                blend(&mut self.px[py as usize * stride + px as usize], c, 1.0);
            }
        }
    }

    /// One-device-pixel horizontal hairline.
    pub fn hline(&mut self, x: f32, y: f32, w: f32, c: Rgba) {
        let t = 1.0 / self.s;
        self.fill_rect(x, y, w, t, c);
    }

    pub fn vline(&mut self, x: f32, y: f32, h: f32, c: Rgba) {
        let t = 1.0 / self.s;
        self.fill_rect(x, y, t, h, c);
    }

    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
        let s = self.s;
        self.shade(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0, c, |px, py| {
            Self::cov(s, sd_rrect(px, py, x, y, w, h, r))
        });
    }

    pub fn fill_rrect_vgrad(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        top: Rgba,
        bottom: Rgba,
    ) {
        let s = self.s;
        self.shade_with(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0, |px, py| {
            let t = ((py - y) / h.max(1.0)).clamp(0.0, 1.0);
            (
                Self::cov(s, sd_rrect(px, py, x, y, w, h, r)),
                top.mix(bottom, t),
            )
        });
    }

    pub fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, c: Rgba) {
        let s = self.s;
        let half = width * 0.5;
        // Stroke centred on the inset edge so it stays inside the rectangle.
        let (ix, iy, iw, ih, ir) = (
            x + half,
            y + half,
            w - width,
            h - width,
            (r - half).max(0.0),
        );
        self.shade(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0, c, |px, py| {
            let d = sd_rrect(px, py, ix, iy, iw, ih, ir).abs() - half;
            Self::cov(s, d)
        });
    }

    /// Soft drop shadow for a rounded rectangle.
    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, blur: f32, c: Rgba) {
        let blur = blur.max(0.5);
        self.shade(
            x - blur,
            y - blur,
            x + w + blur,
            y + h + blur,
            c,
            |px, py| {
                let d = sd_rrect(px, py, x, y, w, h, r);
                let t = (0.5 - d / blur).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            },
        );
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        let s = self.s;
        self.shade(
            cx - r - 1.0,
            cy - r - 1.0,
            cx + r + 1.0,
            cy + r + 1.0,
            c,
            |px, py| {
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
                Self::cov(s, d)
            },
        );
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, width: f32, c: Rgba) {
        let s = self.s;
        let half = width * 0.5;
        self.shade(
            cx - r - half - 1.0,
            cy - r - half - 1.0,
            cx + r + half + 1.0,
            cy + r + half + 1.0,
            c,
            |px, py| {
                let d = (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r).abs() - half;
                Self::cov(s, d)
            },
        );
    }

    /// Round-capped line segment.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Rgba) {
        let s = self.s;
        let half = width * 0.5;
        let pad = half + 1.0;
        self.shade(
            x0.min(x1) - pad,
            y0.min(y1) - pad,
            x0.max(x1) + pad,
            y0.max(y1) + pad,
            c,
            |px, py| Self::cov(s, sd_segment(px, py, x0, y0, x1, y1) - half),
        );
    }

    pub fn polyline(&mut self, pts: &[(f32, f32)], width: f32, c: Rgba) {
        let s = self.s;
        let half = width * 0.5;
        let pad = half + 1.0;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        // Union of segments (min distance) so joints don't double-blend.
        self.shade(x0 - pad, y0 - pad, x1 + pad, y1 + pad, c, |px, py| {
            let d = pts
                .windows(2)
                .map(|p| sd_segment(px, py, p[0].0, p[0].1, p[1].0, p[1].1))
                .fold(f32::MAX, f32::min);
            Self::cov(s, d - half)
        });
    }

    /// Filled convex polygon (points in either winding order).
    pub fn fill_convex(&mut self, pts: &[(f32, f32)], c: Rgba) {
        if pts.len() < 3 {
            return;
        }
        let s = self.s;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let n = pts.len();
        let area: f32 = (0..n)
            .map(|i| {
                let (a, b) = (pts[i], pts[(i + 1) % n]);
                a.0 * b.1 - b.0 * a.1
            })
            .sum();
        let sign = if area >= 0.0 { 1.0 } else { -1.0 };
        self.shade(x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0, c, |px, py| {
            let mut d = f32::MIN;
            for i in 0..n {
                let (a, b) = (pts[i], pts[(i + 1) % n]);
                let (ex, ey) = (b.0 - a.0, b.1 - a.1);
                let len = (ex * ex + ey * ey).sqrt().max(1e-5);
                // Outward normal distance for this edge.
                let dist = -sign * (ex * (py - a.1) - ey * (px - a.0)) / len;
                d = d.max(dist);
            }
            Self::cov(s, d)
        });
    }

    // ------------------------------------------------------------------------
    // Text
    // ------------------------------------------------------------------------

    pub fn text_width(&self, text: &str, size: f32, bold: bool) -> f32 {
        self.fonts.width_px(text, size * self.s, bold) / self.s
    }

    /// Draws text with its baseline at `baseline`; returns the logical advance.
    pub fn text(
        &mut self,
        x: f32,
        baseline: f32,
        text: &str,
        size: f32,
        bold: bool,
        c: Rgba,
    ) -> f32 {
        let s = self.s;
        let px_size = size * s;
        let mut pen = x * s;
        let base = (baseline * s).round();
        let (cx0, cy0, cx1, cy1) = self.clip;
        let stride = self.w as usize;
        for ch in text.chars() {
            let glyph = self.fonts.glyph(ch, px_size, bold);
            let m = glyph.metrics;
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (base - m.height as f32 - m.ymin as f32) as i32;
            for row in 0..m.height as i32 {
                let py = gy + row;
                if py < cy0 || py >= cy1 {
                    continue;
                }
                for col in 0..m.width as i32 {
                    let px = gx + col;
                    if px < cx0 || px >= cx1 {
                        continue;
                    }
                    let cov = glyph.bitmap[row as usize * m.width + col as usize];
                    if cov > 0 {
                        // Slight gamma lift keeps light-on-dark text from looking thin.
                        let f = (cov as f32 / 255.0).powf(0.85);
                        blend(&mut self.px[py as usize * stride + px as usize], c, f);
                    }
                }
            }
            pen += m.advance_width;
        }
        pen / s - x
    }

    /// Draws text vertically centred on `cy`.
    pub fn text_mid(&mut self, x: f32, cy: f32, text: &str, size: f32, bold: bool, c: Rgba) -> f32 {
        self.text(x, cy + size * 0.36, text, size, bold, c)
    }

    /// Draws text horizontally centred on `cx` and vertically on `cy`.
    pub fn text_center(&mut self, cx: f32, cy: f32, text: &str, size: f32, bold: bool, c: Rgba) {
        let w = self.text_width(text, size, bold);
        self.text_mid(cx - w * 0.5, cy, text, size, bold, c);
    }

    /// Shortens `text` with a trailing ellipsis so it fits in `max_w`.
    pub fn ellipsize(&self, text: &str, size: f32, bold: bool, max_w: f32) -> String {
        if self.text_width(text, size, bold) <= max_w {
            return text.to_string();
        }
        let dots = if self.fonts.has_glyph('…') {
            "…"
        } else {
            "..."
        };
        let dots_w = self.text_width(dots, size, bold);
        let mut out = String::new();
        let mut w = 0.0;
        for ch in text.chars() {
            let cw = self.text_width(ch.encode_utf8(&mut [0; 4]), size, bold);
            if w + cw + dots_w > max_w {
                break;
            }
            w += cw;
            out.push(ch);
        }
        out.push_str(dots);
        out
    }

    /// Ellipsis in the middle (`very long na…me.txt`), Finder-style for file names.
    pub fn ellipsize_middle(&self, text: &str, size: f32, bold: bool, max_w: f32) -> String {
        if self.text_width(text, size, bold) <= max_w {
            return text.to_string();
        }
        let dots = if self.fonts.has_glyph('…') {
            "…"
        } else {
            "..."
        };
        let chars: Vec<char> = text.chars().collect();
        let budget = max_w - self.text_width(dots, size, bold);
        let cw = |c: char| self.text_width(c.encode_utf8(&mut [0; 4]), size, bold);
        let (mut head, mut tail) = (0usize, chars.len());
        let mut used = 0.0;
        let mut take_head = true;
        loop {
            if head >= tail {
                break;
            }
            let c = if take_head {
                chars[head]
            } else {
                chars[tail - 1]
            };
            let w = cw(c);
            if used + w > budget {
                break;
            }
            used += w;
            if take_head {
                head += 1;
            } else {
                tail -= 1;
            }
            take_head = !take_head;
        }
        let mut out: String = chars[..head].iter().collect();
        out.push_str(dots);
        out.extend(chars[tail..].iter());
        out
    }

    /// Greedy word wrap; returns lines no wider than `max_w`.
    pub fn wrap(&self, text: &str, size: f32, bold: bool, max_w: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut cur = String::new();
        for word in text.split(' ') {
            let candidate = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{cur} {word}")
            };
            if self.text_width(&candidate, size, bold) <= max_w || cur.is_empty() {
                cur = candidate;
            } else {
                lines.push(std::mem::take(&mut cur));
                cur = word.to_string();
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        lines
    }

    /// Splits a file name over up to two centred lines for icon view.
    pub fn wrap_name(&self, text: &str, size: f32, max_w: f32) -> Vec<String> {
        if self.text_width(text, size, false) <= max_w {
            return vec![text.to_string()];
        }
        let chars: Vec<char> = text.chars().collect();
        let mut first_end = 0;
        let mut last_break = None;
        let mut w = 0.0;
        for (i, &c) in chars.iter().enumerate() {
            let cw = self.text_width(c.encode_utf8(&mut [0; 4]), size, false);
            if w + cw > max_w {
                break;
            }
            w += cw;
            first_end = i + 1;
            if matches!(c, ' ' | '-' | '_' | '.') {
                last_break = Some(i + 1);
            }
        }
        let split = match last_break {
            Some(b) if b > first_end / 2 => b,
            _ => first_end.max(1),
        };
        let first: String = chars[..split].iter().collect();
        let rest: String = chars[split..].iter().collect();
        vec![
            first.trim_end().to_string(),
            self.ellipsize_middle(rest.trim_start(), size, false, max_w),
        ]
    }
}
