//! Session integration: exports the Wayland session environment to D-Bus/systemd activation
//! (so xdg-desktop-portal, file choosers and Flatpak work) and starts a polkit authentication
//! agent (so password prompts appear).
//!
//! It also keeps GTK apps in sync with the OKay theme: dark/light goes to GSettings
//! (`color-scheme`, read by GTK4/libadwaita and the settings portal) and the accent color into a
//! managed block of `~/.config/gtk-{3,4}.0/gtk.css`.
//!
//! Environment overrides:
//! - `OKAY_DE_POLKIT_AGENT=/path/to/agent` - use this agent; `none` disables auto-start.
//! - `OKAY_DE_GTK_SYNC=0|1` - force GTK theme sync off/on (default: on, off in nested sessions
//!   so a test compositor does not restyle the host desktop).

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

/// Matches `DesktopNames=` in `okay-de.desktop`; xdg-desktop-portal reads `okayde-portals.conf`.
pub const DESKTOP_NAME: &str = "OKayDE";

/// Variables exported to the D-Bus / systemd user activation environment.
const EXPORTED_VARS: &[&str] = &[
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_SESSION_DESKTOP",
    "XCURSOR_THEME",
    "XCURSOR_SIZE",
    "QT_QPA_PLATFORMTHEME",
];

/// Known polkit agents: absolute paths (distro libexec dirs) first, then names looked up in PATH.
const POLKIT_AGENTS: &[&str] = &[
    // KDE (Arch, Fedora, Debian/Ubuntu, openSUSE)
    "/usr/lib/polkit-kde-authentication-agent-1",
    "/usr/libexec/polkit-kde-authentication-agent-1",
    "/usr/libexec/kf6/polkit-kde-authentication-agent-1",
    "/usr/lib/x86_64-linux-gnu/libexec/polkit-kde-authentication-agent-1",
    "/usr/lib64/libexec/polkit-kde-authentication-agent-1",
    // GNOME
    "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1",
    "/usr/libexec/polkit-gnome-authentication-agent-1",
    "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1",
    // MATE / Hyprland
    "/usr/lib/mate-polkit/polkit-mate-authentication-agent-1",
    "/usr/libexec/polkit-mate-authentication-agent-1",
    "/usr/lib/hyprpolkitagent/hyprpolkitagent",
    "/usr/libexec/hyprpolkitagent",
    // PATH lookups
    "lxqt-policykit-agent",
    "polkit-kde-authentication-agent-1",
    "polkit-gnome-authentication-agent-1",
    "hyprpolkitagent",
];

/// Sets the session variables and, on a real (DRM) session, exports them to D-Bus/systemd and
/// starts the polkit agent on a background thread. Must run after `WAYLAND_DISPLAY` is set.
///
/// Nested (winit) sessions only set the variables for OKay's own children: exporting them would
/// redirect the host session's portals and activation to the nested compositor.
pub fn start_session_services(nested: bool) {
    set_default_env("XDG_CURRENT_DESKTOP", DESKTOP_NAME);
    set_default_env("XDG_SESSION_DESKTOP", DESKTOP_NAME);
    let gtk_sync = match std::env::var("OKAY_DE_GTK_SYNC").as_deref() {
        Ok("0") | Ok("false") => false,
        Ok("1") | Ok("true") => true,
        _ => !nested,
    };
    GTK_SYNC_ENABLED.store(gtk_sync, Ordering::Relaxed);
    if !nested {
        std::env::set_var("XDG_SESSION_TYPE", "wayland");
    }
    if nested {
        tracing::info!("Nested session: skipping D-Bus activation environment and polkit agent");
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("okay-session".into())
        .spawn(|| {
            // Export first: the polkit agent and portals must see WAYLAND_DISPLAY.
            update_activation_environment();
            run_polkit_agent();
        });
    if let Err(err) = spawned {
        tracing::warn!(?err, "Failed to start session services thread");
    }
}

fn set_default_env(key: &str, value: &str) {
    if std::env::var_os(key).map_or(true, |v| v.is_empty()) {
        std::env::set_var(key, value);
    }
}

fn exported_vars() -> Vec<&'static str> {
    EXPORTED_VARS
        .iter()
        .copied()
        .filter(|k| std::env::var_os(k).is_some())
        .collect()
}

/// `dbus-update-activation-environment --systemd VAR...` (values come from our environment),
/// falling back to `systemctl --user import-environment` when the D-Bus tool is missing.
fn update_activation_environment() {
    let vars = exported_vars();
    match run_quiet("dbus-update-activation-environment", &["--systemd"], &vars) {
        Ok(true) => {
            tracing::info!(?vars, "Exported session environment to D-Bus/systemd");
            return;
        }
        Ok(false) => tracing::warn!("dbus-update-activation-environment failed"),
        Err(err) => tracing::warn!(?err, "dbus-update-activation-environment unavailable"),
    }
    match run_quiet("systemctl", &["--user", "import-environment"], &vars) {
        Ok(true) => tracing::info!(?vars, "Exported session environment to systemd --user"),
        Ok(false) => tracing::warn!("systemctl --user import-environment failed"),
        Err(err) => tracing::warn!(?err, "systemctl unavailable; portals may not find the session"),
    }
}

fn run_quiet(program: &str, args: &[&str], vars: &[&str]) -> std::io::Result<bool> {
    Ok(Command::new(program)
        .args(args)
        .args(vars)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| is_executable(p))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn resolve(candidate: &str) -> Option<PathBuf> {
    if candidate.contains('/') {
        let p = PathBuf::from(candidate);
        is_executable(&p).then_some(p)
    } else {
        find_in_path(candidate)
    }
}

fn find_polkit_agent() -> Option<PathBuf> {
    match std::env::var("OKAY_DE_POLKIT_AGENT") {
        Ok(v) if v.eq_ignore_ascii_case("none") => return None,
        Ok(v) if !v.trim().is_empty() => {
            let found = resolve(v.trim());
            if found.is_none() {
                tracing::warn!(agent = %v, "OKAY_DE_POLKIT_AGENT is not executable; auto-detecting");
            } else {
                return found;
            }
        }
        _ => {}
    }
    POLKIT_AGENTS.iter().find_map(|c| resolve(c))
}

/// Starts the polkit agent and keeps it running for the session (restarting it a few times if it
/// crashes). Runs on the session thread, so waiting on the child also reaps it.
fn run_polkit_agent() {
    let Some(agent) = find_polkit_agent() else {
        tracing::warn!(
            "No polkit authentication agent found (install polkit-gnome or polkit-kde-agent); \
             password prompts will not appear"
        );
        return;
    };
    let mut restarts = 0;
    loop {
        tracing::info!(?agent, "Starting polkit authentication agent");
        let started = Instant::now();
        let status = Command::new(&agent)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .and_then(|mut child| child.wait());
        match status {
            Ok(st) => tracing::warn!(?agent, ?st, "polkit agent exited"),
            Err(err) => {
                tracing::warn!(?agent, ?err, "Failed to start polkit agent");
                return;
            }
        }
        // Another agent already registered for this session, or the agent keeps crashing.
        if started.elapsed() < Duration::from_secs(10) {
            restarts += 1;
        }
        if restarts >= 3 {
            tracing::warn!("polkit agent keeps exiting; giving up");
            return;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

// ---------------------------------------------------------------------------------------------
// GTK theme sync
// ---------------------------------------------------------------------------------------------

static GTK_SYNC_ENABLED: AtomicBool = AtomicBool::new(false);
/// Last `(light, accent)` pushed to GTK; `sync_gtk_theme` is cheap to call every frame.
static GTK_LAST: Mutex<Option<(bool, [u8; 3])>> = Mutex::new(None);
/// Serializes the background writers so a fast dark/light toggle can't interleave file writes.
static GTK_WRITE_LOCK: Mutex<()> = Mutex::new(());

const GTK_CSS_BEGIN: &str = "/* >>> OKay DE accent (managed by OKay DE; edits inside this block are overwritten) >>> */";
const GTK_CSS_END: &str = "/* <<< OKay DE accent <<< */";

/// Pushes the theme to GTK apps when `(light, accent)` changed since the last call.
/// Called once per event-loop iteration (covers session start and every live change from
/// Settings, Control Center or a wallpaper-derived accent) and directly by Settings actions.
pub fn sync_gtk_theme(light: bool, accent: [u8; 3]) {
    if !GTK_SYNC_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    {
        let mut last = GTK_LAST.lock().unwrap_or_else(|e| e.into_inner());
        if *last == Some((light, accent)) {
            return;
        }
        *last = Some((light, accent));
    }
    let spawned = std::thread::Builder::new()
        .name("okay-gtk-sync".into())
        .spawn(move || {
            let _guard = GTK_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            apply_gsettings(light, accent);
            write_gtk_css(accent);
        });
    if let Err(err) = spawned {
        tracing::warn!(?err, "Failed to start GTK sync thread");
    }
}

fn gsettings_set(key: &str, value: &str) -> bool {
    Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", key, value])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn gsettings_get(key: &str) -> Option<String> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", key])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string())
}

fn apply_gsettings(light: bool, accent: [u8; 3]) {
    let scheme = if light { "default" } else { "prefer-dark" };
    if !gsettings_set("color-scheme", scheme) {
        tracing::debug!("gsettings unavailable; GTK dark/light preference not synced");
        return;
    }
    // GTK3 ignores `color-scheme`; switch Adwaita <-> Adwaita-dark, but never replace a theme
    // the user picked themselves.
    if let Some(theme) = gsettings_get("gtk-theme") {
        if matches!(theme.as_str(), "" | "Adwaita" | "Adwaita-dark") {
            gsettings_set("gtk-theme", if light { "Adwaita" } else { "Adwaita-dark" });
        }
    }
    // libadwaita >= 1.6 named accent (schema key exists on GNOME 47+; failure is harmless).
    gsettings_set("accent-color", nearest_named_accent(accent));
    tracing::info!(light, accent = %crate::ui::to_hex_rgb(accent), "Synced GTK color scheme");
}

/// Maps an RGB accent to the closest libadwaita named accent.
fn nearest_named_accent(rgb: [u8; 3]) -> &'static str {
    let [r, g, b] = rgb.map(|c| c as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    if max <= 0.0 || d / max < 0.18 {
        return "slate";
    }
    let hue = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    const NAMED: [(&str, f32); 8] = [
        ("red", 355.0),
        ("orange", 28.0),
        ("yellow", 48.0),
        ("green", 140.0),
        ("teal", 180.0),
        ("blue", 215.0),
        ("purple", 270.0),
        ("pink", 325.0),
    ];
    NAMED
        .iter()
        .min_by(|a, b| {
            let da = (a.1 - hue).abs().min(360.0 - (a.1 - hue).abs());
            let db = (b.1 - hue).abs().min(360.0 - (b.1 - hue).abs());
            da.total_cmp(&db)
        })
        .map(|n| n.0)
        .unwrap_or("blue")
}

/// The managed CSS block: GTK3 themes use `theme_selected_*`, libadwaita `accent_*`.
fn gtk_css_block(accent: [u8; 3]) -> String {
    let hex = crate::ui::to_hex_rgb(accent);
    let fg = crate::panel::contrast_fg(accent);
    let fg_hex = crate::ui::to_hex_rgb([fg[0], fg[1], fg[2]]);
    format!(
        "{GTK_CSS_BEGIN}\n\
         @define-color accent_color {hex};\n\
         @define-color accent_bg_color {hex};\n\
         @define-color accent_fg_color {fg_hex};\n\
         @define-color theme_selected_bg_color {hex};\n\
         @define-color theme_selected_fg_color {fg_hex};\n\
         {GTK_CSS_END}\n"
    )
}

/// Replaces the managed block in `existing` (or appends it), keeping the user's own CSS.
fn merge_gtk_css(existing: &str, block: &str) -> String {
    let mut out = String::with_capacity(existing.len() + block.len());
    let mut rest = existing;
    while let Some(start) = rest.find(GTK_CSS_BEGIN) {
        out.push_str(&rest[..start]);
        match rest[start..].find(GTK_CSS_END) {
            Some(end) => {
                rest = &rest[start + end + GTK_CSS_END.len()..];
                rest = rest.strip_prefix('\n').unwrap_or(rest);
            }
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    // The block goes first so the user's own rules below can still override it.
    format!("{block}{out}")
}

fn write_gtk_css(accent: [u8; 3]) {
    let Some(config) = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    else {
        return;
    };
    let block = gtk_css_block(accent);
    for dir in ["gtk-3.0", "gtk-4.0"] {
        let path = config.join(dir).join("gtk.css");
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        let merged = merge_gtk_css(&existing, &block);
        if merged == existing {
            continue;
        }
        let res = std::fs::create_dir_all(config.join(dir)).and_then(|_| std::fs::write(&path, merged));
        if let Err(err) = res {
            tracing::warn!(?err, ?path, "Failed to write GTK accent CSS");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gtk_css_block_is_replaced_not_duplicated() {
        let user = "window { padding: 2px; }\n";
        let once = merge_gtk_css(user, &gtk_css_block([0x3d, 0xdc, 0x84]));
        assert!(once.contains("@define-color accent_bg_color #3ddc84;"));
        assert!(once.ends_with(user));
        let twice = merge_gtk_css(&once, &gtk_css_block([0x4a, 0x90, 0xe8]));
        assert_eq!(twice.matches(GTK_CSS_BEGIN).count(), 1);
        assert!(twice.contains("#4a90e8") && !twice.contains("#3ddc84"));
        assert!(twice.ends_with(user));
    }

    #[test]
    fn named_accent_mapping() {
        assert_eq!(nearest_named_accent([0x3d, 0xdc, 0x84]), "green");
        assert_eq!(nearest_named_accent([0x4a, 0x90, 0xe8]), "blue");
        assert_eq!(nearest_named_accent([0x8e, 0x8e, 0x96]), "slate");
        assert_eq!(nearest_named_accent([0xe5, 0x53, 0x5f]), "red");
    }
}
