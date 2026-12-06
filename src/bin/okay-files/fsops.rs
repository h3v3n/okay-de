//! Filesystem layer for okay-files: directory listing, metadata formatting, mounts,
//! FreeDesktop Trash, recursive copy/move, the shared file clipboard and process spawning.

use std::cmp::Ordering;
use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

// ============================================================================
// Directory entries
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Folder,
    Image,
    Audio,
    Video,
    Pdf,
    Text,
    Code,
    Archive,
    Document,
    Spreadsheet,
    Presentation,
    Executable,
    DiskImage,
    Other,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: i64,
    pub kind: FileKind,
    pub kind_label: String,
}

impl Entry {
    pub fn is_hidden(&self) -> bool {
        self.name.starts_with('.')
    }
}

fn extension_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn classify(name: &str, is_dir: bool, executable: bool) -> (FileKind, String) {
    if is_dir {
        return (FileKind::Folder, "Folder".to_string());
    }
    let ext = extension_of(name);
    let (kind, label): (FileKind, &str) = match ext.as_str() {
        "png" => (FileKind::Image, "PNG Image"),
        "jpg" | "jpeg" => (FileKind::Image, "JPEG Image"),
        "gif" => (FileKind::Image, "GIF Image"),
        "webp" => (FileKind::Image, "WebP Image"),
        "svg" => (FileKind::Image, "SVG Image"),
        "bmp" | "tif" | "tiff" | "ico" | "heic" | "avif" | "xcf" | "psd" => {
            (FileKind::Image, "Image")
        }
        "mp3" => (FileKind::Audio, "MP3 Audio"),
        "flac" => (FileKind::Audio, "FLAC Audio"),
        "wav" | "ogg" | "opus" | "m4a" | "aac" | "wma" => (FileKind::Audio, "Audio"),
        "mp4" => (FileKind::Video, "MPEG-4 Movie"),
        "mkv" => (FileKind::Video, "Matroska Video"),
        "webm" | "avi" | "mov" | "wmv" | "flv" | "m4v" => (FileKind::Video, "Video"),
        "pdf" => (FileKind::Pdf, "PDF Document"),
        "txt" | "log" | "nfo" => (FileKind::Text, "Plain Text"),
        "md" | "markdown" => (FileKind::Text, "Markdown Document"),
        "conf" | "cfg" | "ini" | "toml" | "yaml" | "yml" | "json" | "xml" | "csv" => {
            (FileKind::Text, "Text Document")
        }
        "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "py" | "js" | "ts" | "go" | "java" | "kt"
        | "sh" | "bash" | "zsh" | "fish" | "lua" | "rb" | "php" | "html" | "css" | "glsl"
        | "frag" | "vert" | "zig" | "swift" | "cs" => (FileKind::Code, "Source Code"),
        "zip" => (FileKind::Archive, "ZIP Archive"),
        "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "7z" | "rar" | "lz4" => {
            (FileKind::Archive, "Archive")
        }
        "deb" | "rpm" | "xbps" | "pkg" => (FileKind::Archive, "Package"),
        "doc" | "docx" | "odt" | "rtf" => (FileKind::Document, "Word Document"),
        "xls" | "xlsx" | "ods" => (FileKind::Spreadsheet, "Spreadsheet"),
        "ppt" | "pptx" | "odp" => (FileKind::Presentation, "Presentation"),
        "iso" | "img" | "qcow2" | "vdi" | "vmdk" => (FileKind::DiskImage, "Disk Image"),
        "appimage" | "exe" | "bin" | "run" => (FileKind::Executable, "Application"),
        "desktop" => (FileKind::Executable, "Desktop Entry"),
        _ if executable => (FileKind::Executable, "Executable"),
        "" => (FileKind::Other, "Document"),
        _ => (FileKind::Other, ""),
    };
    if label.is_empty() {
        (kind, format!("{} File", ext.to_ascii_uppercase()))
    } else {
        (kind, label.to_string())
    }
}

/// Builds the listing entry for `path` (`None` if it vanished in the meantime).
pub fn entry_for(path: PathBuf, name: String) -> Option<Entry> {
    let lmeta = fs::symlink_metadata(&path).ok()?;
    let is_link = lmeta.file_type().is_symlink();
    // Follow symlinks for type/size, but keep broken links visible.
    let meta = if is_link {
        fs::metadata(&path).unwrap_or(lmeta)
    } else {
        lmeta
    };
    let is_dir = meta.is_dir();
    let executable = !is_dir && meta.permissions().mode() & 0o111 != 0;
    let (kind, kind_label) = classify(&name, is_dir, executable);
    Some(Entry {
        name,
        path,
        is_dir,
        is_link,
        size: if is_dir { 0 } else { meta.len() },
        mtime: meta.mtime(),
        kind,
        kind_label,
    })
}

pub fn read_entries(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        if let Some(e) = entry_for(item.path(), name) {
            out.push(e);
        }
    }
    Ok(out)
}

/// Recursive name search below `root` (breadth-first, stays on one filesystem, never
/// follows directory symlinks). `emit` receives batches of matches and returns `false`
/// to cancel the walk.
pub fn search_tree(
    root: &Path,
    needle: &str,
    show_hidden: bool,
    limit: usize,
    mut emit: impl FnMut(Vec<Entry>) -> bool,
) {
    let needle = needle.to_lowercase();
    let root_dev = device_of(root);
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut batch = Vec::new();
    let mut found = 0usize;
    let mut last_emit = std::time::Instant::now();
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for item in rd.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let path = item.path();
            let is_real_dir = item.file_type().is_ok_and(|t| t.is_dir());
            if is_real_dir && depth < 24 && device_of(&path) == root_dev {
                queue.push_back((path.clone(), depth + 1));
            }
            if name.to_lowercase().contains(&needle) {
                if let Some(e) = entry_for(path, name) {
                    batch.push(e);
                    found += 1;
                }
            }
            if found >= limit {
                emit(std::mem::take(&mut batch));
                return;
            }
        }
        if !batch.is_empty() && (batch.len() >= 200 || last_emit.elapsed().as_millis() > 120) {
            if !emit(std::mem::take(&mut batch)) {
                return;
            }
            last_emit = std::time::Instant::now();
        } else if batch.is_empty() && !emit(Vec::new()) {
            return;
        }
    }
    emit(batch);
}

/// Total size and item count of a folder tree (symlinks counted, never followed).
/// `keep_going` is polled regularly so the walk can be cancelled.
pub fn tree_size(root: &Path, keep_going: impl Fn() -> bool) -> Option<(u64, u64)> {
    let mut bytes = 0u64;
    let mut items = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !keep_going() {
            return None;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for item in rd.flatten() {
            let Ok(meta) = item.metadata() else { continue };
            items += 1;
            if meta.is_dir() {
                stack.push(item.path());
            } else {
                bytes += meta.len();
            }
        }
    }
    Some((bytes, items))
}

/// MIME type from the extension, falling back to a few magic numbers.
pub fn mime_type(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "inode/directory".to_string();
    }
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let by_ext = match extension_of(&name).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/vnd.microsoft.icon",
        "heic" => "image/heic",
        "avif" => "image/avif",
        "psd" => "image/vnd.adobe.photoshop",
        "xcf" => "image/x-xcf",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "wav" => "audio/x-wav",
        "ogg" => "audio/ogg",
        "opus" => "audio/ogg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "txt" | "log" | "nfo" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "toml" => "application/toml",
        "json" => "application/json",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "csv" => "text/csv",
        "ini" | "conf" | "cfg" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" => "text/javascript",
        "ts" => "text/x-typescript",
        "rs" => "text/rust",
        "c" | "h" => "text/x-csrc",
        "cpp" | "hpp" | "cc" => "text/x-c++src",
        "py" => "text/x-python",
        "sh" | "bash" | "zsh" => "application/x-shellscript",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" | "tgz" => "application/gzip",
        "xz" => "application/x-xz",
        "bz2" => "application/x-bzip2",
        "zst" => "application/zstd",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "deb" => "application/vnd.debian.binary-package",
        "rpm" => "application/x-rpm",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt" => "application/vnd.oasis.opendocument.text",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "iso" => "application/x-cd-image",
        "desktop" => "application/x-desktop",
        "appimage" => "application/vnd.appimage",
        _ => "",
    };
    if !by_ext.is_empty() {
        return by_ext.to_string();
    }
    let mut head = [0u8; 64];
    let n = fs::File::open(path)
        .and_then(|mut f| io::Read::read(&mut f, &mut head))
        .unwrap_or(0);
    let head = &head[..n];
    let magic = if head.starts_with(b"\x89PNG") {
        "image/png"
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if head.starts_with(b"%PDF") {
        "application/pdf"
    } else if head.starts_with(b"\x7fELF") {
        "application/x-executable"
    } else if head.starts_with(b"PK\x03\x04") {
        "application/zip"
    } else if head.starts_with(b"#!") {
        "application/x-shellscript"
    } else if n == 0 {
        "application/x-zerosize"
    } else if std::str::from_utf8(head).is_ok() || head.iter().all(|b| b.is_ascii()) {
        "text/plain"
    } else {
        "application/octet-stream"
    };
    magic.to_string()
}

/// `rwxr-xr-x (755)`-style permission summary.
pub fn permissions_label(mode: u32) -> String {
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    let s: String = bits
        .iter()
        .map(|&(b, c)| if mode & b != 0 { c } else { '-' })
        .collect();
    format!("{s} ({:o})", mode & 0o7777)
}

/// Login name for `uid` (numeric fallback).
pub fn user_name(uid: u32) -> String {
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: all pointers reference live, correctly sized buffers owned by this frame.
    let rc = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc == 0 && !out.is_null() && !pwd.pw_name.is_null() {
        // SAFETY: getpwuid_r succeeded, so pw_name is a NUL-terminated string inside `buf`.
        unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }
            .to_string_lossy()
            .into_owned()
    } else {
        uid.to_string()
    }
}

/// Group name for `gid` (numeric fallback).
pub fn group_name(gid: u32) -> String {
    let mut grp: libc::group = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut out: *mut libc::group = std::ptr::null_mut();
    // SAFETY: all pointers reference live, correctly sized buffers owned by this frame.
    let rc = unsafe { libc::getgrgid_r(gid, &mut grp, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc == 0 && !out.is_null() && !grp.gr_name.is_null() {
        // SAFETY: getgrgid_r succeeded, so gr_name is a NUL-terminated string inside `buf`.
        unsafe { std::ffi::CStr::from_ptr(grp.gr_name) }
            .to_string_lossy()
            .into_owned()
    } else {
        gid.to_string()
    }
}

/// Case-insensitive "natural" ordering (`file2` < `file10`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    bi.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                let la = ca.to_lowercase().next().unwrap_or(ca);
                let lb = cb.to_lowercase().next().unwrap_or(cb);
                if la != lb {
                    return la.cmp(&lb);
                }
                ai.next();
                bi.next();
            }
        }
    }
}

// ============================================================================
// Formatting
// ============================================================================

/// `1,234,567 bytes` (Finder's exact size in Get Info).
pub fn format_bytes_exact(bytes: u64) -> String {
    let digits = bytes.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{out} {}", if bytes == 1 { "byte" } else { "bytes" })
}

/// Decimal (SI) sizes, as shown by Finder.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return if bytes == 1 {
            "1 byte".to_string()
        } else {
            format!("{bytes} bytes")
        };
    }
    let mut v = bytes as f64 / 1000.0;
    let mut unit = 0;
    while v >= 1000.0 && unit + 1 < UNITS.len() {
        v /= 1000.0;
        unit += 1;
    }
    if v < 10.0 && unit > 0 {
        format!("{v:.1} {}", UNITS[unit])
    } else {
        format!("{:.0} {}", v, UNITS[unit])
    }
}

fn local_tm(t: i64) -> libc::tm {
    // SAFETY: `localtime_r` only writes into the provided, zero-initialised `tm`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let tt = t as libc::time_t;
        libc::localtime_r(&tt, &mut tm);
        tm
    }
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn format_date(t: i64) -> String {
    let tm = local_tm(t);
    let now = local_tm(now_secs());
    let time = format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
    let same_year = tm.tm_year == now.tm_year;
    if same_year && tm.tm_yday == now.tm_yday {
        return format!("Today at {time}");
    }
    if (same_year && tm.tm_yday + 1 == now.tm_yday)
        || (tm.tm_year + 1 == now.tm_year
            && now.tm_yday == 0
            && tm.tm_mon == 11
            && tm.tm_mday == 31)
    {
        return format!("Yesterday at {time}");
    }
    let month = MONTHS[tm.tm_mon.clamp(0, 11) as usize];
    format!("{} {} {} at {}", tm.tm_mday, month, tm.tm_year + 1900, time)
}

fn iso_local(t: i64) -> String {
    let tm = local_tm(t);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

// ============================================================================
// Well-known places & mounts
// ============================================================================

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Resolves an XDG user directory (`DESKTOP`, `DOCUMENTS`, ...) from `user-dirs.dirs`.
pub fn xdg_user_dir(key: &str, fallback: &str) -> PathBuf {
    let home = home_dir();
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    if let Ok(text) = fs::read_to_string(cfg.join("user-dirs.dirs")) {
        let wanted = format!("XDG_{key}_DIR=");
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix(&wanted) {
                let value = rest.trim_matches('"');
                let path = if let Some(tail) = value.strip_prefix("$HOME") {
                    home.join(tail.trim_start_matches('/'))
                } else {
                    PathBuf::from(value)
                };
                if path != home {
                    return path;
                }
            }
        }
    }
    home.join(fallback)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    pub name: String,
    pub path: PathBuf,
    pub device: String,
    pub removable: bool,
}

fn unescape_mount_field(s: &str) -> String {
    // /proc/mounts escapes space, tab, newline and backslash as \ooo octal.
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 4 <= bytes.len() {
            if let Ok(v) = std::str::from_utf8(&bytes[i + 1..i + 4])
                .ok()
                .and_then(|o| u8::from_str_radix(o, 8).ok())
                .ok_or(())
            {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// User-visible volumes: the root filesystem plus anything mounted under the usual
/// removable/manual mount roots.
pub fn list_mounts() -> Vec<Mount> {
    let mut out = vec![Mount {
        name: "File System".to_string(),
        path: PathBuf::from("/"),
        device: String::new(),
        removable: false,
    }];
    let Ok(text) = fs::read_to_string("/proc/self/mounts") else {
        return out;
    };
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(dev), Some(mp), Some(fstype)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let mp = unescape_mount_field(mp);
        let removable = mp.starts_with("/run/media/") || mp.starts_with("/media/");
        let manual = mp.starts_with("/mnt/") || mp == "/mnt";
        if !(removable || manual) || matches!(fstype, "autofs" | "tmpfs" | "proc" | "sysfs") {
            continue;
        }
        let path = PathBuf::from(&mp);
        if out.iter().any(|m| m.path == path) {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| mp.clone());
        out.push(Mount {
            name,
            path,
            device: dev.to_string(),
            removable,
        });
    }
    out
}

/// Returns `(available, total)` bytes for the filesystem containing `path`.
pub fn free_space(path: &Path) -> Option<(u64, u64)> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` writes into the zero-initialised struct; the path is NUL-terminated.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        let frsize = st.f_frsize as u64;
        Some((st.f_bavail as u64 * frsize, st.f_blocks as u64 * frsize))
    }
}

// ============================================================================
// Naming helpers
// ============================================================================

fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// Finder-style unique destination: `name`, `name copy`, `name copy 2`, ...
pub fn unique_copy_name(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let candidate = dir.join(name);
    if fs::symlink_metadata(&candidate).is_err() {
        return candidate;
    }
    let (stem, ext) = if is_dir { (name, "") } else { split_name(name) };
    for n in 1.. {
        let next = if n == 1 {
            format!("{stem} copy{ext}")
        } else {
            format!("{stem} copy {n}{ext}")
        };
        let p = dir.join(next);
        if fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
    unreachable!()
}

/// `base`, `base 2`, `base 3`, ... (used for new folders).
pub fn unique_numbered(dir: &Path, base: &str) -> PathBuf {
    let first = dir.join(base);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    for n in 2.. {
        let p = dir.join(format!("{base} {n}"));
        if fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
    unreachable!()
}

pub fn validate_new_name(dir: &Path, old: Option<&str>, new: &str) -> Result<(), String> {
    let trimmed = new.trim();
    if trimmed.is_empty() {
        return Err("Please enter a name.".to_string());
    }
    if new.contains('/') || new.contains('\0') {
        return Err("Names can't contain “/”.".to_string());
    }
    if new == "." || new == ".." {
        return Err(format!("The name “{new}” is reserved."));
    }
    if Some(new) != old && fs::symlink_metadata(dir.join(new)).is_ok() {
        return Err(format!(
            "The name “{new}” is already taken. Please choose a different name."
        ));
    }
    Ok(())
}

// ============================================================================
// Copy / move / delete
// ============================================================================

pub fn copy_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)?;
    } else if ft.is_dir() {
        if dst.starts_with(src) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "can't copy a folder into itself",
            ));
        }
        fs::create_dir(dst)?;
        for item in fs::read_dir(src)? {
            let item = item?;
            copy_recursive(&item.path(), &dst.join(item.file_name()))?;
        }
        let _ = fs::set_permissions(dst, meta.permissions());
    } else {
        fs::copy(src, dst)?;
    }
    Ok(())
}

pub fn remove_any(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub fn move_path(src: &Path, dst: &Path) -> io::Result<()> {
    if dst.starts_with(src) && src != dst {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "can't move a folder into itself",
        ));
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            copy_recursive(src, dst)?;
            remove_any(src)
        }
        Err(e) => Err(e),
    }
}

// ============================================================================
// FreeDesktop Trash (https://specifications.freedesktop.org/trash-spec/)
// ============================================================================

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"))
}

pub fn home_trash() -> PathBuf {
    data_home().join("Trash")
}

pub fn trash_files_dir() -> PathBuf {
    home_trash().join("files")
}

pub fn percent_encode_path(path: &Path) -> String {
    let mut out = String::new();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn percent_decode(s: &str) -> OsString {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 3 <= bytes.len() {
            if let Ok(v) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or(())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    OsString::from_vec(out)
}

fn device_of(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path).ok().map(|m| m.dev())
}

/// Walks up from `path` while staying on the same device, returning the mount point.
fn mount_root(path: &Path) -> PathBuf {
    let Some(dev) = device_of(path) else {
        return PathBuf::from("/");
    };
    let mut cur = path.to_path_buf();
    while let Some(parent) = cur.parent() {
        if device_of(parent) != Some(dev) {
            break;
        }
        cur = parent.to_path_buf();
    }
    cur
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    Ok(())
}

/// Picks the trash directory for `path`: the home trash on the same device, otherwise
/// `$topdir/.Trash-$uid`.
fn trash_dir_for(path: &Path) -> io::Result<PathBuf> {
    let home_trash = home_trash();
    ensure_private_dir(&home_trash)?;
    let parent = path.parent().unwrap_or(Path::new("/"));
    if device_of(parent) == device_of(&home_trash) {
        return Ok(home_trash);
    }
    // SAFETY: getuid has no failure modes.
    let uid = unsafe { libc::getuid() };
    let top = mount_root(parent).join(format!(".Trash-{uid}"));
    ensure_private_dir(&top)?;
    Ok(top)
}

pub fn move_to_trash(path: &Path) -> io::Result<()> {
    let trash = trash_dir_for(path)?;
    let files = trash.join("files");
    let info = trash.join("info");
    ensure_private_dir(&files)?;
    ensure_private_dir(&info)?;

    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid path"))?
        .to_string_lossy()
        .into_owned();
    let (stem, ext) = split_name(&name);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let body = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode_path(&abs),
        iso_local(now_secs())
    );

    for n in 1..10_000u32 {
        let trashed = if n == 1 {
            name.clone()
        } else {
            format!("{stem}.{n}{ext}")
        };
        let info_path = info.join(format!("{trashed}.trashinfo"));
        // Reserve the name atomically by creating the .trashinfo first (spec requirement).
        let mut f = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if fs::symlink_metadata(files.join(&trashed)).is_ok() {
            drop(f);
            let _ = fs::remove_file(&info_path);
            continue;
        }
        f.write_all(body.as_bytes())?;
        drop(f);
        return match move_path(path, &files.join(&trashed)) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = fs::remove_file(&info_path);
                Err(e)
            }
        };
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "trash is full of name conflicts",
    ))
}

fn info_file_for(trashed: &Path) -> Option<PathBuf> {
    let files_dir = trashed.parent()?;
    let trash = files_dir.parent()?;
    let name = trashed.file_name()?;
    let mut info_name = name.to_os_string();
    info_name.push(".trashinfo");
    Some(trash.join("info").join(info_name))
}

pub fn is_in_trash(path: &Path) -> bool {
    path.parent() == Some(trash_files_dir().as_path())
}

/// Places whose contents affect the sidebar: the home Trash and the usual mount roots.
pub fn watched_places() -> Vec<PathBuf> {
    let trash = trash_files_dir();
    let _ = fs::create_dir_all(&trash);
    let mut out = vec![trash];
    let user = std::env::var("USER").unwrap_or_default();
    if !user.is_empty() {
        out.push(Path::new("/run/media").join(user));
    }
    out.extend(["/run/media", "/media", "/mnt"].map(PathBuf::from));
    out.into_iter().filter(|p| p.is_dir()).collect()
}

/// Drops the `.trashinfo` of an item that was dragged out of the Trash by hand.
pub fn forget_trash_info(trashed: &Path) {
    if let Some(info) = info_file_for(trashed) {
        let _ = fs::remove_file(info);
    }
}

/// Restores an item from the home trash to its original location; returns where it went.
pub fn restore_from_trash(trashed: &Path) -> io::Result<PathBuf> {
    let info = info_file_for(trashed)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no trash info"))?;
    let text = fs::read_to_string(&info)?;
    let original = text
        .lines()
        .find_map(|l| l.strip_prefix("Path="))
        .map(|p| PathBuf::from(percent_decode(p.trim())))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Path= in trash info"))?;
    let parent = original.parent().unwrap_or(Path::new("/")).to_path_buf();
    fs::create_dir_all(&parent)?;
    let name = original
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dest = if fs::symlink_metadata(&original).is_ok() {
        unique_copy_name(&parent, &name, trashed.is_dir())
    } else {
        original
    };
    move_path(trashed, &dest)?;
    let _ = fs::remove_file(info);
    Ok(dest)
}

pub fn delete_permanently(path: &Path) -> io::Result<()> {
    remove_any(path)?;
    if is_in_trash(path) {
        if let Some(info) = info_file_for(path) {
            let _ = fs::remove_file(info);
        }
    }
    Ok(())
}

pub fn empty_trash() -> io::Result<()> {
    let trash = home_trash();
    for sub in ["files", "info"] {
        let dir = trash.join(sub);
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for item in rd.flatten() {
            remove_any(&item.path())?;
        }
    }
    let _ = fs::remove_file(trash.join("directorysizes"));
    Ok(())
}

pub fn trash_is_empty() -> bool {
    fs::read_dir(trash_files_dir())
        .map(|mut rd| rd.next().is_none())
        .unwrap_or(true)
}

// ============================================================================
// Shared clipboard (between okay-files windows)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipMode {
    Copy,
    Cut,
}

fn clipboard_file() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("okay-files-clipboard")
}

pub fn clipboard_write(mode: ClipMode, paths: &[PathBuf]) -> io::Result<()> {
    let mut body = Vec::new();
    body.extend_from_slice(if mode == ClipMode::Copy {
        b"copy\n"
    } else {
        b"cut\n"
    });
    for p in paths {
        body.extend_from_slice(p.as_os_str().as_bytes());
        body.push(b'\n');
    }
    fs::write(clipboard_file(), body)?;
    // Also expose the paths as text to other apps when wl-copy is around.
    let text: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let _ = copy_text_to_system_clipboard(&text.join("\n"));
    Ok(())
}

pub fn clipboard_read() -> Option<(ClipMode, Vec<PathBuf>)> {
    let data = fs::read(clipboard_file()).ok()?;
    let mut lines = data.split(|&b| b == b'\n');
    let mode = match lines.next()? {
        b"copy" => ClipMode::Copy,
        b"cut" => ClipMode::Cut,
        _ => return None,
    };
    let paths: Vec<PathBuf> = lines
        .filter(|l| !l.is_empty())
        .map(|l| PathBuf::from(OsStr::from_bytes(l)))
        .collect();
    if paths.is_empty() {
        None
    } else {
        Some((mode, paths))
    }
}

pub fn clipboard_clear() {
    let _ = fs::remove_file(clipboard_file());
}

pub fn copy_text_to_system_clipboard(text: &str) -> io::Result<()> {
    let mut child = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// ============================================================================
// Launching
// ============================================================================

pub fn spawn_detached(program: &OsStr, args: &[&OsStr]) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn open_with_default_app(path: &Path) -> io::Result<()> {
    spawn_detached(OsStr::new("xdg-open"), &[path.as_os_str()])
}

/// Opens `dir` in a new okay-files window (same binary).
pub fn open_new_window(dir: &Path) -> io::Result<()> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("okay-files"));
    spawn_detached(exe.as_os_str(), &[dir.as_os_str()])
}

/// Unmounts a removable volume through udisks.
pub fn eject(mount: &Mount) -> io::Result<()> {
    let status = Command::new("udisksctl")
        .args(["unmount", "-b", &mount.device])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "udisksctl failed to unmount {}",
            mount.device
        )))
    }
}

/// Parses a command-line location: plain paths, `~/...` and `file://` URIs.
pub fn parse_location(arg: &str) -> PathBuf {
    if let Some(rest) = arg.strip_prefix("file://") {
        // Skip an optional host part (`file://localhost/...`).
        let path = rest.find('/').map(|i| &rest[i..]).unwrap_or(rest);
        return PathBuf::from(percent_decode(path));
    }
    if arg == "~" {
        return home_dir();
    }
    if let Some(rest) = arg.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    let p = PathBuf::from(arg);
    if p.is_absolute() {
        p
    } else {
        std::env::current_dir().map(|c| c.join(&p)).unwrap_or(p)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Serialises tests that point `XDG_DATA_HOME` at a temporary trash.
    pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn natural_order_and_sizes() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("Apple", "banana"), Ordering::Less);
        assert_eq!(format_size(999), "999 bytes");
        assert_eq!(format_size(1_500), "2 KB");
        assert_eq!(format_size(1_500_000), "1.5 MB");
        assert_eq!(format_size(12_300_000), "12 MB");
    }

    #[test]
    fn trash_roundtrip_and_copy_names() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("okay-files-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let work = root.join("work dir");
        fs::create_dir_all(&work).unwrap();
        std::env::set_var("XDG_DATA_HOME", root.join("data"));

        let file = work.join("note 1.txt");
        fs::write(&file, b"hello").unwrap();
        assert_eq!(
            unique_copy_name(&work, "note 1.txt", false),
            work.join("note 1 copy.txt")
        );
        copy_recursive(&file, &unique_copy_name(&work, "note 1.txt", false)).unwrap();
        assert_eq!(
            unique_copy_name(&work, "note 1.txt", false),
            work.join("note 1 copy 2.txt")
        );

        move_to_trash(&file).unwrap();
        assert!(!file.exists());
        let trashed = trash_files_dir().join("note 1.txt");
        assert!(trashed.exists());
        let info = fs::read_to_string(home_trash().join("info/note 1.txt.trashinfo")).unwrap();
        assert!(
            info.contains("Path=") && info.contains("work%20dir/note%201.txt"),
            "{info}"
        );
        assert!(info.contains("DeletionDate="));

        // Second item with the same name gets a distinct trash name.
        fs::write(&file, b"again").unwrap();
        move_to_trash(&file).unwrap();
        assert!(trash_files_dir().join("note 1.2.txt").exists());

        assert_eq!(restore_from_trash(&trashed).unwrap(), file);
        assert_eq!(fs::read(&file).unwrap(), b"hello");
        assert!(!home_trash().join("info/note 1.txt.trashinfo").exists());

        empty_trash().unwrap();
        assert!(trash_is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn locations() {
        assert_eq!(
            parse_location("file:///tmp/a%20b"),
            PathBuf::from("/tmp/a b")
        );
        assert_eq!(
            unescape_mount_field("/run/media/u/My\\040Disk"),
            "/run/media/u/My Disk"
        );
    }
}
