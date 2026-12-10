//! Shell detection and the PTY (portable-pty). A reader thread forwards output to the
//! event loop; the main thread owns the writer.

use crate::config::{Config, Rgba};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};
use winit::event_loop::EventLoopProxy;

#[derive(Debug, Clone)]
pub enum UserEvent {
    /// New bytes are waiting in the PTY channel.
    PtyData,
    /// The shell exited / the PTY closed.
    PtyExit,
}

fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return is_executable(&p).then_some(p);
    }
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(name))
        .find(|p| is_executable(p))
}

/// The shell to launch: configured program, then `/usr/bin/fish`, fish on `$PATH`,
/// `$SHELL`, bash and finally `/bin/sh`.
pub fn detect_shell(configured: &str) -> PathBuf {
    let mut candidates: Vec<String> = Vec::new();
    if !configured.trim().is_empty() {
        candidates.push(configured.trim().to_string());
    }
    candidates.push("/usr/bin/fish".into());
    candidates.push("fish".into());
    if let Ok(sh) = std::env::var("SHELL") {
        candidates.push(sh);
    }
    candidates.extend(["bash".into(), "zsh".into(), "/bin/sh".into()]);
    candidates.iter().find_map(|c| which(c)).unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

fn is_fish(shell: &Path) -> bool {
    shell.file_name().and_then(|n| n.to_str()) == Some("fish")
}

fn fish_hex(c: Rgba) -> String {
    let [r, g, b, _] = c.0;
    format!("{r:02x}{g:02x}{b:02x}")
}

/// `fish -C` snippet that makes fish's own highlighter use our semantic colours.
pub fn fish_theme_command(cfg: &Config) -> String {
    let c = &cfg.colors;
    let sel = c.selection;
    [
        format!("set -g fish_color_normal {}", fish_hex(c.text)),
        format!("set -g fish_color_command {}", fish_hex(c.command)),
        format!("set -g fish_color_keyword {}", fish_hex(c.command)),
        format!("set -g fish_color_param {}", fish_hex(c.text)),
        format!("set -g fish_color_option {}", fish_hex(c.flag)),
        format!("set -g fish_color_quote {}", fish_hex(c.string)),
        format!("set -g fish_color_valid_path {} --underline", fish_hex(c.path)),
        format!("set -g fish_color_error {}", fish_hex(c.error)),
        format!("set -g fish_color_redirection {}", fish_hex(c.flag)),
        format!("set -g fish_color_operator {}", fish_hex(c.flag)),
        format!("set -g fish_color_end {}", fish_hex(c.command)),
        format!("set -g fish_color_comment {}", fish_hex(c.text.mix(Rgba::rgb(128, 128, 128), 0.55))),
        format!("set -g fish_color_autosuggestion {}", fish_hex(c.text.mix(cfg.background.tint, 0.55))),
        format!("set -g fish_color_search_match --background={}", fish_hex(sel)),
        format!("set -g fish_color_selection --background={}", fish_hex(sel)),
    ]
    .join("; ")
}

pub struct Pty {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    pub shell: PathBuf,
}

impl Pty {
    /// Spawns the shell (or `command`) and starts the reader thread.
    pub fn spawn(
        cfg: &Config,
        cwd: Option<&Path>,
        command: Option<&[String]>,
        (cols, rows, pw, ph): (u16, u16, u16, u16),
        proxy: EventLoopProxy<UserEvent>,
    ) -> anyhow::Result<(Pty, mpsc::Receiver<Vec<u8>>, Arc<AtomicBool>)> {
        let system = native_pty_system();
        let pair = system.openpty(PtySize { rows, cols, pixel_width: pw, pixel_height: ph })?;

        let shell = detect_shell(&cfg.shell.program);
        let mut cmd = match command {
            Some([prog, args @ ..]) => {
                let mut c = CommandBuilder::new(prog);
                c.args(args);
                c
            }
            _ => {
                let mut c = CommandBuilder::new(&shell);
                if is_fish(&shell) && cfg.shell.theme_fish {
                    c.arg("-C");
                    c.arg(fish_theme_command(cfg));
                }
                c.args(&cfg.shell.args);
                c
            }
        };
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "okay-term");
        cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        cmd.env("SHELL", &shell);
        let dir = cwd
            .map(Path::to_path_buf)
            .filter(|d| d.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(crate::config::home_dir);
        cmd.cwd(dir);

        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        // Coalesce wake-ups: only one PtyData event in flight at a time.
        let pending = Arc::new(AtomicBool::new(false));
        let pending_t = pending.clone();
        std::thread::Builder::new().name("pty-reader".into()).spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            return;
                        }
                        if !pending_t.swap(true, Ordering::AcqRel) && proxy.send_event(UserEvent::PtyData).is_err() {
                            return;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = proxy.send_event(UserEvent::PtyExit);
        })?;

        Ok((Pty { master: pair.master, writer, child, shell }, rx, pending))
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.writer.write_all(bytes).is_ok() {
            let _ = self.writer.flush();
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, pw: u16, ph: u16) {
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: pw, pixel_height: ph });
    }

    /// Working directory of the foreground shell (Linux `/proc`), used for new windows.
    pub fn cwd(&self) -> Option<PathBuf> {
        let pid = self.child.process_id()?;
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_fallback_is_executable() {
        let s = detect_shell("/definitely/not/a/shell");
        assert!(is_executable(&s), "{}", s.display());
        assert_eq!(detect_shell("/bin/sh"), PathBuf::from("/bin/sh"));
    }

    #[test]
    fn fish_theme_snippet() {
        let snip = fish_theme_command(&Config::default());
        assert!(snip.contains("fish_color_command 7ad7a0"));
        assert!(snip.contains("fish_color_option 8fb8ff"));
    }
}
