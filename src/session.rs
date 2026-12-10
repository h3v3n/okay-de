//! Session integration: exports the Wayland session environment to D-Bus/systemd activation
//! (so xdg-desktop-portal, file choosers and Flatpak work) and starts a polkit authentication
//! agent (so password prompts appear).
//!
//! Environment overrides:
//! - `OKAY_DE_POLKIT_AGENT=/path/to/agent` - use this agent; `none` disables auto-start.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
