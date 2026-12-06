//! Native filesystem change notifications (inotify) for okay-files.
//!
//! One inotify instance watches the folder being shown plus a few fixed places (the
//! Trash and the usual mount roots). The fd is polled by calloop; `drain` reports which
//! part of the UI needs refreshing.

use std::collections::HashMap;
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Directory listing changes in the folder being shown.
const DIR_MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CLOSE_WRITE
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF;
/// Entries appearing / disappearing (Trash contents, mount points).
const PLACES_MASK: u32 =
    libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO;

#[derive(Default, Clone, Copy)]
struct Roles {
    cwd: bool,
    places: bool,
}

/// What a batch of events invalidated.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Changes {
    pub dir: bool,
    pub places: bool,
}

pub struct Watcher {
    fd: OwnedFd,
    roles: HashMap<i32, Roles>,
    cwd: Option<(PathBuf, i32)>,
}

impl Watcher {
    pub fn new() -> io::Result<Watcher> {
        // SAFETY: plain syscall; the returned fd is owned below.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Watcher {
            // SAFETY: `raw` is a fresh, valid descriptor that nothing else owns.
            fd: unsafe { OwnedFd::from_raw_fd(raw) },
            roles: HashMap::new(),
            cwd: None,
        })
    }

    /// A duplicate of the inotify fd for the event loop to poll.
    pub fn poll_fd(&self) -> io::Result<OwnedFd> {
        self.fd.try_clone()
    }

    fn add(&mut self, path: &Path, mask: u32) -> Option<i32> {
        let c = CString::new(path.as_os_str().as_bytes()).ok()?;
        // IN_MASK_ADD: the same inode may be both the shown folder and a fixed place.
        // SAFETY: valid fd and NUL-terminated path.
        let wd = unsafe {
            libc::inotify_add_watch(
                self.fd.as_raw_fd(),
                c.as_ptr(),
                mask | libc::IN_MASK_ADD | libc::IN_ONLYDIR,
            )
        };
        (wd >= 0).then_some(wd)
    }

    /// Watches a fixed place whose entries affect the sidebar (Trash, mount roots).
    pub fn watch_place(&mut self, path: &Path) {
        if let Some(wd) = self.add(path, PLACES_MASK) {
            self.roles.entry(wd).or_default().places = true;
        }
    }

    /// Follows the folder being shown; cheap when it did not change.
    pub fn follow(&mut self, dir: &Path) {
        if self.cwd.as_ref().is_some_and(|(p, _)| p == dir) {
            return;
        }
        if let Some((_, old)) = self.cwd.take() {
            let keep = self.roles.get_mut(&old).is_some_and(|r| {
                r.cwd = false;
                r.places
            });
            if !keep {
                self.roles.remove(&old);
                // SAFETY: valid fd; removing an already-gone watch is harmless.
                unsafe { libc::inotify_rm_watch(self.fd.as_raw_fd(), old) };
            }
        }
        if let Some(wd) = self.add(dir, DIR_MASK) {
            self.roles.entry(wd).or_default().cwd = true;
            self.cwd = Some((dir.to_path_buf(), wd));
        } else {
            // Remember the attempt so we don't retry on every event.
            self.cwd = Some((dir.to_path_buf(), -1));
        }
    }

    /// Reads every pending event and reports what changed.
    pub fn drain(&mut self) -> Changes {
        let mut changes = Changes::default();
        // inotify_event is 4-byte aligned.
        let mut buf = [0u32; 1024];
        loop {
            // SAFETY: `buf` is a writable buffer of the given byte length.
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast(),
                    std::mem::size_of_val(&buf),
                )
            };
            if n <= 0 {
                break;
            }
            // SAFETY: the kernel wrote `n` bytes of the u32 buffer.
            let bytes =
                unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n as usize) };
            let header = std::mem::size_of::<libc::inotify_event>();
            let mut off = 0;
            while off + header <= bytes.len() {
                let field = |i: usize| {
                    u32::from_ne_bytes([
                        bytes[off + i],
                        bytes[off + i + 1],
                        bytes[off + i + 2],
                        bytes[off + i + 3],
                    ])
                };
                let wd = field(0) as i32;
                let mask = field(4);
                let len = field(12) as usize;
                off += header + len;
                if mask & libc::IN_Q_OVERFLOW != 0 {
                    changes.dir = true;
                    changes.places = true;
                    continue;
                }
                if let Some(r) = self.roles.get(&wd) {
                    changes.dir |= r.cwd;
                    changes.places |= r.places;
                }
                if mask & libc::IN_IGNORED != 0 {
                    self.roles.remove(&wd);
                    if self.cwd.as_ref().is_some_and(|(_, w)| *w == wd) {
                        // The folder itself went away: force a fresh watch next time.
                        self.cwd = None;
                    }
                }
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_directory_changes() {
        let root = std::env::temp_dir().join(format!("okay-files-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (shown, place) = (root.join("shown"), root.join("place"));
        std::fs::create_dir_all(&shown).unwrap();
        std::fs::create_dir_all(&place).unwrap();
        let mut w = Watcher::new().unwrap();
        w.follow(&shown);
        w.watch_place(&place);
        assert_eq!(w.drain(), Changes::default());

        std::fs::write(shown.join("a.txt"), b"x").unwrap();
        assert_eq!(w.drain(), Changes { dir: true, places: false });
        std::fs::create_dir(place.join("usb")).unwrap();
        assert_eq!(w.drain(), Changes { dir: false, places: true });

        // Following another folder stops reporting the old one.
        w.follow(&place);
        std::fs::write(shown.join("b.txt"), b"x").unwrap();
        assert_eq!(w.drain(), Changes::default());
        std::fs::write(place.join("c.txt"), b"x").unwrap();
        assert_eq!(w.drain(), Changes { dir: true, places: true });

        std::fs::remove_dir_all(&root).unwrap();
    }
}
