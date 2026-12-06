//! Image thumbnails for okay-files: PNG / JPEG / WebP decoding on worker threads, an
//! in-memory cache keyed by path + mtime, and the shared FreeDesktop thumbnail cache
//! (`$XDG_CACHE_HOME/thumbnails/large`, 256 px, `Thumb::URI` / `Thumb::MTime` tags).

use std::collections::HashMap;
use std::fs;
use std::io::{self, Cursor};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::app::OpMsg;
use crate::fsops::{self, Entry, FileKind};

/// Edge length of the FreeDesktop "large" thumbnail flavour.
pub const THUMB_MAX: u32 = 256;
/// Sources above this size are not worth decoding for a preview.
const MAX_SOURCE_BYTES: u64 = 96 * 1024 * 1024;
/// Upper bound for decoded pixels (guards against decompression bombs).
const MAX_SOURCE_PIXELS: u64 = 120_000_000;
const WORKERS: usize = 2;
/// Cached thumbnails kept in memory before the oldest directory's are dropped.
const MEMORY_LIMIT: usize = 1500;

/// A decoded thumbnail in the canvas' native premultiplied ARGB format.
pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u32>,
    /// Dimensions of the original image.
    pub src_w: u32,
    pub src_h: u32,
}

enum Slot {
    Pending(i64),
    Ready(i64, Arc<Thumb>),
    Failed(i64),
}

struct Request {
    path: PathBuf,
    mtime: i64,
}

type Queue = Arc<(Mutex<Vec<Request>>, Condvar)>;

pub struct Thumbnailer {
    queue: Queue,
    slots: HashMap<PathBuf, Slot>,
}

/// `true` for entries okay-files can render a picture preview for.
pub fn supported(e: &Entry) -> bool {
    if e.is_dir || e.kind != FileKind::Image || e.size == 0 || e.size > MAX_SOURCE_BYTES {
        return false;
    }
    matches!(ext_of(&e.path).as_str(), "png" | "jpg" | "jpeg" | "webp")
}

fn ext_of(path: &Path) -> String {
    path.extension()
        .map(|x| x.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

impl Thumbnailer {
    pub fn new(tx: Sender<OpMsg>) -> Thumbnailer {
        let queue: Queue = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        for _ in 0..WORKERS {
            let queue = queue.clone();
            let tx = tx.clone();
            std::thread::spawn(move || worker(queue, tx));
        }
        Thumbnailer {
            queue,
            slots: HashMap::new(),
        }
    }

    /// The thumbnail for `e`, if it has been generated for the entry's current mtime.
    pub fn get(&self, e: &Entry) -> Option<&Arc<Thumb>> {
        match self.slots.get(&e.path) {
            Some(Slot::Ready(m, t)) if *m == e.mtime => Some(t),
            _ => None,
        }
    }

    /// Queues `e` for decoding unless it is cached, in flight or known to fail.
    /// Later requests are served first, so the most recently drawn items win.
    pub fn request(&mut self, e: &Entry) {
        if !supported(e) {
            return;
        }
        let fresh = match self.slots.get(&e.path) {
            Some(Slot::Pending(m)) | Some(Slot::Ready(m, _)) | Some(Slot::Failed(m)) => {
                *m == e.mtime
            }
            None => false,
        };
        if fresh {
            return;
        }
        if self.slots.len() >= MEMORY_LIMIT {
            self.slots.retain(|_, s| matches!(s, Slot::Pending(_)));
        }
        self.slots.insert(e.path.clone(), Slot::Pending(e.mtime));
        let (lock, cv) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            q.push(Request {
                path: e.path.clone(),
                mtime: e.mtime,
            });
            cv.notify_one();
        }
    }

    /// Drops queued work (e.g. after leaving a folder) so new requests start right away.
    pub fn cancel_queued(&mut self) {
        let (lock, _) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            for r in q.drain(..) {
                if matches!(self.slots.get(&r.path), Some(Slot::Pending(_))) {
                    self.slots.remove(&r.path);
                }
            }
        }
    }

    pub fn finish(&mut self, path: PathBuf, mtime: i64, thumb: Option<Arc<Thumb>>) {
        // Ignore results for a version of the file we no longer want.
        if !matches!(self.slots.get(&path), Some(Slot::Pending(m)) if *m == mtime) {
            return;
        }
        let slot = match thumb {
            Some(t) => Slot::Ready(mtime, t),
            None => Slot::Failed(mtime),
        };
        self.slots.insert(path, slot);
    }
}

fn worker(queue: Queue, tx: Sender<OpMsg>) {
    let (lock, cv) = &*queue;
    loop {
        let req = {
            let Ok(mut q) = lock.lock() else { return };
            loop {
                if let Some(r) = q.pop() {
                    break r;
                }
                q = match cv.wait(q) {
                    Ok(q) => q,
                    Err(_) => return,
                };
            }
        };
        let thumb = load_thumbnail(&req.path, req.mtime).map(Arc::new);
        if tx
            .send(OpMsg::Thumb {
                path: req.path,
                mtime: req.mtime,
                thumb,
            })
            .is_err()
        {
            return;
        }
    }
}

// ============================================================================
// FreeDesktop thumbnail cache
// ============================================================================

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| fsops::home_dir().join(".cache"))
        .join("thumbnails")
}

fn file_uri(path: &Path) -> String {
    format!("file://{}", fsops::percent_encode_path(path))
}

fn load_thumbnail(path: &Path, mtime: i64) -> Option<Thumb> {
    let root = cache_dir();
    // Never thumbnail the thumbnail cache itself (spec requirement).
    let cacheable = !path.starts_with(&root);
    let uri = file_uri(path);
    let cached = root
        .join("large")
        .join(format!("{}.png", md5_hex(uri.as_bytes())));
    if cacheable {
        if let Some(t) = read_cached(&cached, &uri, mtime) {
            return Some(t);
        }
    }
    let (rgba, w, h) = decode_image(path)?;
    let (tw, th) = fit(w, h, THUMB_MAX);
    let small = downscale(&rgba, w, h, tw, th);
    if cacheable {
        let _ = write_cached(&cached, &small, tw, th, &uri, mtime, (w, h));
    }
    Some(to_thumb(&small, tw, th, w, h))
}

fn read_cached(file: &Path, uri: &str, mtime: i64) -> Option<Thumb> {
    let data = fs::read(file).ok()?;
    let mut dec = png::Decoder::new(Cursor::new(data));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let (mut src_w, mut src_h) = (0, 0);
    let mut uri_ok = false;
    let mut mtime_ok = false;
    for chunk in &reader.info().uncompressed_latin1_text {
        match chunk.keyword.as_str() {
            "Thumb::URI" => uri_ok = chunk.text == uri,
            "Thumb::MTime" => mtime_ok = chunk.text.trim().parse::<i64>().ok() == Some(mtime),
            "Thumb::Image::Width" => src_w = chunk.text.trim().parse().unwrap_or(0),
            "Thumb::Image::Height" => src_h = chunk.text.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    if !uri_ok || !mtime_ok {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buf).ok()?;
    let rgba = to_rgba(&buf[..frame.buffer_size()], frame.color_type)?;
    let (w, h) = (frame.width, frame.height);
    if src_w == 0 || src_h == 0 {
        (src_w, src_h) = (w, h);
    }
    Some(to_thumb(&rgba, w, h, src_w, src_h))
}

fn write_cached(
    file: &Path,
    rgba: &[u8],
    w: u32,
    h: u32,
    uri: &str,
    mtime: i64,
    src: (u32, u32),
) -> io::Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    let tmp = dir.join(format!(
        ".okay-files-{}-{}.png",
        std::process::id(),
        md5_hex(uri.as_bytes())
    ));
    let to_io = |e: png::EncodingError| io::Error::new(io::ErrorKind::Other, e);
    {
        let f = fs::File::create(&tmp)?;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        let mut enc = png::Encoder::new(io::BufWriter::new(f), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.add_text_chunk("Thumb::URI".into(), uri.into()).map_err(to_io)?;
        enc.add_text_chunk("Thumb::MTime".into(), mtime.to_string()).map_err(to_io)?;
        enc.add_text_chunk("Thumb::Image::Width".into(), src.0.to_string())
            .map_err(to_io)?;
        enc.add_text_chunk("Thumb::Image::Height".into(), src.1.to_string())
            .map_err(to_io)?;
        enc.add_text_chunk("Software".into(), "okay-files".into()).map_err(to_io)?;
        enc.write_header()
            .and_then(|mut wr| wr.write_image_data(rgba))
            .map_err(to_io)?;
    }
    fs::rename(&tmp, file).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

// ============================================================================
// Decoding & scaling
// ============================================================================

/// Decodes `path` to straight RGBA8.
fn decode_image(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let data = fs::read(path).ok()?;
    let guard = |w: u32, h: u32| w > 0 && h > 0 && (w as u64) * (h as u64) <= MAX_SOURCE_PIXELS;
    if data.starts_with(b"\x89PNG") {
        let mut dec = png::Decoder::new(Cursor::new(&data[..]));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = dec.read_info().ok()?;
        let (w, h) = (reader.info().width, reader.info().height);
        if !guard(w, h) {
            return None;
        }
        let mut buf = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut buf).ok()?;
        let rgba = to_rgba(&buf[..frame.buffer_size()], frame.color_type)?;
        return Some((rgba, frame.width, frame.height));
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
        let opts = DecoderOptions::default()
            .jpeg_set_out_colorspace(ColorSpace::RGB)
            .set_max_width(1 << 15)
            .set_max_height(1 << 15);
        let mut dec = zune_jpeg::JpegDecoder::new_with_options(&data[..], opts);
        dec.decode_headers().ok()?;
        let info = dec.info()?;
        let (w, h) = (info.width as u32, info.height as u32);
        if !guard(w, h) {
            return None;
        }
        let rgb = dec.decode().ok()?;
        if rgb.len() < (w * h * 3) as usize {
            return None;
        }
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for p in rgb.chunks_exact(3) {
            rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
        return Some(apply_orientation(rgba, w, h, exif_orientation(&data)));
    }
    if data.len() > 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        let mut dec = image_webp::WebPDecoder::new(Cursor::new(&data[..])).ok()?;
        let (w, h) = dec.dimensions();
        if !guard(w, h) {
            return None;
        }
        let alpha = dec.has_alpha();
        let mut buf = vec![0; dec.output_buffer_size()?];
        dec.read_image(&mut buf).ok()?;
        let rgba = if alpha {
            buf
        } else {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for p in buf.chunks_exact(3) {
                out.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
            out
        };
        return Some((rgba, w, h));
    }
    None
}

fn to_rgba(buf: &[u8], color: png::ColorType) -> Option<Vec<u8>> {
    Some(match color {
        png::ColorType::Rgba => buf.to_vec(),
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    })
}

/// Reads the EXIF orientation tag (1–8) from a JPEG's APP1 segment.
fn exif_orientation(jpeg: &[u8]) -> u16 {
    let mut i = 2;
    while i + 4 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            return 1;
        }
        let marker = jpeg[i + 1];
        let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        if marker == 0xDA || len < 2 {
            return 1;
        }
        let seg = jpeg.get(i + 4..i + 2 + len).unwrap_or(&[]);
        if marker == 0xE1 && seg.starts_with(b"Exif\0\0") {
            return tiff_orientation(&seg[6..]).unwrap_or(1);
        }
        i += 2 + len;
    }
    1
}

fn tiff_orientation(t: &[u8]) -> Option<u16> {
    let le = match t.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b = t.get(o..o + 2)?;
        Some(if le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b = t.get(o..o + 4)?;
        Some(if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    for n in 0..count.min(64) {
        let e = ifd + 2 + n * 12;
        if u16_at(e)? == 0x0112 {
            return u16_at(e + 8).filter(|o| (1..=8).contains(o));
        }
    }
    None
}

/// Rotates / mirrors decoded pixels so they appear upright.
fn apply_orientation(rgba: Vec<u8>, w: u32, h: u32, o: u16) -> (Vec<u8>, u32, u32) {
    if o <= 1 || o > 8 {
        return (rgba, w, h);
    }
    let swap = o >= 5;
    let (ow, oh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; rgba.len()];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                _ => (y, w - 1 - x),
            };
            let s = ((y * w + x) * 4) as usize;
            let d = ((ny * ow + nx) * 4) as usize;
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    (out, ow, oh)
}

fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w <= max && h <= max {
        return (w.max(1), h.max(1));
    }
    let k = max as f64 / w.max(h) as f64;
    (
        ((w as f64 * k).round() as u32).max(1),
        ((h as f64 * k).round() as u32).max(1),
    )
}

/// Area-averaging (box) downscale with alpha weighting, straight RGBA in and out.
fn downscale(src: &[u8], sw: u32, sh: u32, tw: u32, th: u32) -> Vec<u8> {
    if (sw, sh) == (tw, th) {
        return src.to_vec();
    }
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th {
        let y0 = (ty as u64 * sh as u64 / th as u64) as u32;
        let y1 = (((ty + 1) as u64 * sh as u64).div_ceil(th as u64) as u32).clamp(y0 + 1, sh);
        for tx in 0..tw {
            let x0 = (tx as u64 * sw as u64 / tw as u64) as u32;
            let x1 = (((tx + 1) as u64 * sw as u64).div_ceil(tw as u64) as u32).clamp(x0 + 1, sw);
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for y in y0..y1 {
                let row = (y * sw) as usize;
                for x in x0..x1 {
                    let p = &src[(row + x as usize) * 4..][..4];
                    let pa = p[3] as u64;
                    r += p[0] as u64 * pa;
                    g += p[1] as u64 * pa;
                    b += p[2] as u64 * pa;
                    a += pa;
                    n += 1;
                }
            }
            let o = ((ty * tw + tx) * 4) as usize;
            if a > 0 {
                out[o] = (r / a) as u8;
                out[o + 1] = (g / a) as u8;
                out[o + 2] = (b / a) as u8;
                out[o + 3] = (a / n.max(1)) as u8;
            }
        }
    }
    out
}

fn to_thumb(rgba: &[u8], w: u32, h: u32, src_w: u32, src_h: u32) -> Thumb {
    let px = rgba
        .chunks_exact(4)
        .map(|p| {
            let a = p[3] as u32;
            let pm = |c: u8| (c as u32 * a + 127) / 255;
            a << 24 | pm(p[0]) << 16 | pm(p[1]) << 8 | pm(p[2])
        })
        .collect();
    Thumb {
        w,
        h,
        px,
        src_w,
        src_h,
    }
}

// ============================================================================
// MD5 (thumbnail file names are md5(uri) per the FreeDesktop spec)
// ============================================================================

pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32)
        .collect();
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    let mut h: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    for chunk in msg.chunks_exact(64) {
        let m: Vec<u32> = chunk
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
    }
    h.iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
        // Spec example: file:///home/jens/photos/me.png
        assert_eq!(
            md5_hex(b"file:///home/jens/photos/me.png"),
            "c6ee772d9e49320e97ec29a7eb5b1697"
        );
    }

    #[test]
    fn orientation_and_scaling() {
        // 2x1 red|blue rotated 90° clockwise (orientation 6) becomes 1x2 red over blue.
        let px = vec![255, 0, 0, 255, 0, 0, 255, 255];
        let (out, w, h) = apply_orientation(px, 2, 1, 6);
        assert_eq!((w, h), (1, 2));
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(&out[4..8], &[0, 0, 255, 255]);
        assert_eq!(fit(1024, 512, 256), (256, 128));
        let small = downscale(&[10, 20, 30, 255].repeat(16), 4, 4, 2, 2);
        assert_eq!(&small[0..4], &[10, 20, 30, 255]);
    }
}
