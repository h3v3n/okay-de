//! Shared freedesktop "Open With" support (used by the compositor's desktop menus and by
//! okay-files): MIME type detection, `.desktop` application discovery with `MimeType=`
//! associations, the user's default handler and `Exec=` field-code expansion.

use std::{
    cell::RefCell,
    collections::HashSet,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct MimeApp {
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    /// Desktop file id, e.g. `org.gnome.TextEditor.desktop`.
    pub id: String,
    pub mimes: Vec<String>,
}

fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    match std::env::var_os("XDG_DATA_HOME") {
        Some(d) if !d.is_empty() => dirs.push(PathBuf::from(d).join("applications")),
        _ => {
            if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
                dirs.push(h.join(".local/share/applications"));
            }
        }
    }
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(h.join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for d in data_dirs.split(':').filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(d).join("applications"));
    }
    dirs
}

fn scan() -> Vec<MimeApp> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in application_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let id = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let (mut name, mut exec, mut icon, mut mimes, mut hidden, mut in_entry) = (None, None, None, Vec::new(), false, false);
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    in_entry = line == "[Desktop Entry]";
                    continue;
                }
                if !in_entry {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    match k.trim() {
                        "Name" => name = Some(v.trim().to_string()),
                        "Exec" => exec = Some(v.trim().to_string()),
                        "Icon" => icon = Some(v.trim().to_string()),
                        "MimeType" => mimes = v.split(';').map(str::trim).filter(|m| !m.is_empty()).map(String::from).collect(),
                        "NoDisplay" | "Hidden" => hidden |= v.trim() == "true",
                        _ => {}
                    }
                }
            }
            if let (Some(name), Some(exec), false) = (name, exec, hidden) {
                if !mimes.is_empty() {
                    out.push(MimeApp { name, exec, icon, id, mimes });
                }
            }
        }
    }
    out
}

/// All MIME-capable applications (cached for 30 s).
fn all_apps() -> Vec<MimeApp> {
    thread_local! {
        static CACHE: RefCell<Option<(Instant, Vec<MimeApp>)>> = const { RefCell::new(None) };
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref().map(|(t, _)| t.elapsed().as_secs() > 30).unwrap_or(true) {
            *c = Some((Instant::now(), scan()));
        }
        c.as_ref().map(|(_, a)| a.clone()).unwrap_or_default()
    })
}

/// MIME type of `path` (`xdg-mime`, falling back to the extension).
pub fn mime_of(path: &Path) -> String {
    if path.is_dir() {
        return "inode/directory".into();
    }
    if let Ok(out) = Command::new("xdg-mime").args(["query", "filetype"]).arg(path).stderr(Stdio::null()).output() {
        let m = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && m.contains('/') {
            return m;
        }
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "desktop" => "application/x-desktop",
        "sh" => "application/x-shellscript",
        "rs" => "text/rust",
        "md" => "text/markdown",
        _ => "text/plain",
    }
    .into()
}

fn default_app_id(mime: &str) -> Option<String> {
    let out = Command::new("xdg-mime").args(["query", "default", mime]).stderr(Stdio::null()).output().ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!id.is_empty()).then_some(id)
}

/// Applications able to open `path`: `(mime, apps with the default handler first, default id)`.
pub fn apps_for(path: &Path) -> (String, Vec<MimeApp>, Option<String>) {
    let mime = mime_of(path);
    let family = format!("{}/*", mime.split('/').next().unwrap_or(""));
    let default_id = default_app_id(&mime);
    let mut apps: Vec<MimeApp> = all_apps()
        .into_iter()
        .filter(|a| a.mimes.iter().any(|m| *m == mime || *m == family || (mime.starts_with("text/") && m == "text/plain")))
        .collect();
    apps.sort_by_key(|a| (Some(&a.id) != default_id.as_ref(), a.name.to_lowercase()));
    (mime, apps, default_id)
}

/// Expands an `Exec=` line for one file (`%f %F` → path, `%u %U` → file URL, other codes dropped).
pub fn expand_exec(exec: &str, path: &Path) -> Vec<String> {
    let p = path.to_string_lossy().into_owned();
    let url = format!("file://{p}");
    let mut args = Vec::new();
    let mut had_file = false;
    for tok in shell_split(exec) {
        match tok.as_str() {
            "%f" | "%F" => {
                args.push(p.clone());
                had_file = true;
            }
            "%u" | "%U" => {
                args.push(url.clone());
                had_file = true;
            }
            t if t.len() == 2 && t.starts_with('%') => {}
            t => args.push(t.replace("%%", "%")),
        }
    }
    if !had_file {
        args.push(p);
    }
    args
}

/// Launches `exec` (a `.desktop` Exec line) for `path`, detached.
pub fn launch(exec: &str, path: &Path, wayland_display: Option<&OsStr>) -> io::Result<()> {
    let args = expand_exec(exec, path);
    let (prog, rest) = args.split_first().ok_or_else(|| io::Error::other("empty Exec line"))?;
    let mut cmd = Command::new(prog);
    cmd.args(rest).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = wayland_display {
        cmd.env("WAYLAND_DISPLAY", d);
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Minimal shell-like word splitting with single/double quotes (enough for `Exec=` lines).
pub fn shell_split(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '"') | (None, '\'') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Opens a terminal emulator in `dir`: `okay-term` first, then common terminals.
pub fn open_terminal_in(dir: &Path, wayland_display: Option<&OsStr>) -> io::Result<()> {
    let mut candidates: Vec<(PathBuf, Vec<String>)> = Vec::new();
    if let Some(sib) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("okay-term"))).filter(|p| p.is_file()) {
        candidates.push((sib, vec!["--working-directory".into()]));
    }
    for (t, flag) in [
        ("okay-term", "--working-directory"),
        ("foot", "--working-directory"),
        ("kitty", "--directory"),
        ("alacritty", "--working-directory"),
        ("wezterm", "start --cwd"),
        ("gnome-terminal", "--working-directory"),
        ("konsole", "--workdir"),
    ] {
        candidates.push((PathBuf::from(t), flag.split(' ').map(String::from).collect()));
    }
    let mut last = io::Error::other("no terminal emulator found");
    for (prog, flag) in candidates {
        let mut cmd = Command::new(&prog);
        cmd.args(&flag).arg(dir).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(d) = wayland_display {
            cmd.env("WAYLAND_DISPLAY", d);
        }
        match cmd.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_expansion() {
        let p = Path::new("/tmp/a b.txt");
        assert_eq!(expand_exec("gedit %U", p), vec!["gedit", "file:///tmp/a b.txt"]);
        assert_eq!(expand_exec("\"/opt/My App/app\" --new %f", p), vec!["/opt/My App/app", "--new", "/tmp/a b.txt"]);
        assert_eq!(expand_exec("viewer", p), vec!["viewer", "/tmp/a b.txt"]);
        assert_eq!(expand_exec("app %i %c %f", p), vec!["app", "/tmp/a b.txt"]);
    }
}
