//! Password verification for the built-in lock screen.
//!
//! Primary path: PAM (`libpam.so.0`, loaded at runtime with `dlopen`, so neither PAM headers nor
//! the `libpam.so` dev symlink are needed at build time). Service: `/etc/pam.d/okay-de` (installed
//! by `install.sh`), falling back to the distro's `system-auth` / `common-auth` stacks.
//! Fallback when PAM itself is unusable: the setuid `unix_chkpwd` helper (local shadow passwords).
//!
//! Checks run on a background thread; PAM failure delays (~2 s) never block the compositor.

use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
};

/// Password bytes that are wiped from memory on drop.
pub struct Secret(Vec<u8>);

impl Secret {
    pub fn new(s: &str) -> Self {
        Secret(s.as_bytes().to_vec())
    }
    fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites a buffer with zeros in a way the optimizer may not elide.
pub fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Wipes and clears a `String` (used for the lock-screen input buffer).
pub fn wipe_string(s: &mut String) {
    // SAFETY: zero bytes are valid UTF-8; the string is cleared right after.
    unsafe { wipe(s.as_bytes_mut()) };
    s.clear();
}

/// Constant-time comparison (PIN check must not leak the matching prefix length via timing).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug)]
pub enum AuthOutcome {
    Success,
    /// Wrong password; carries the last PAM message (e.g. pam_faillock's lockout notice).
    Failure(Option<String>),
    /// Neither PAM nor unix_chkpwd could be used.
    Unavailable(String),
}

/// Name of the user running the compositor (from the real uid, not `$USER`).
pub fn current_username() -> Option<String> {
    let uid = unsafe { libc::getuid() };
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as c_char; 4096];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result) };
    if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(pwd.pw_name) }.to_str().ok().map(str::to_owned)
}

/// Starts verifying `password` for the current user on a background thread.
pub fn spawn_check(password: Secret) -> mpsc::Receiver<AuthOutcome> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("okay-auth".into())
        .spawn(move || {
            let outcome = match current_username() {
                Some(user) => verify(&user, &password),
                None => AuthOutcome::Unavailable("cannot resolve current user".into()),
            };
            let _ = tx.send(outcome);
        });
    if let Err(err) = spawned {
        tracing::error!(?err, "Failed to start authentication thread");
    }
    rx
}

fn verify(user: &str, password: &Secret) -> AuthOutcome {
    match pam::authenticate(user, password) {
        Ok(true) => AuthOutcome::Success,
        Ok(false) => AuthOutcome::Failure(pam::take_last_message()),
        Err(err) => {
            tracing::warn!(%err, "PAM unavailable; falling back to unix_chkpwd");
            match unix_chkpwd(user, password) {
                Ok(true) => AuthOutcome::Success,
                Ok(false) => AuthOutcome::Failure(None),
                Err(err2) => AuthOutcome::Unavailable(format!("PAM: {err}; unix_chkpwd: {err2}")),
            }
        }
    }
}

/// `unix_chkpwd <user> nullok`, password + NUL on stdin; exit code 0 = valid.
fn unix_chkpwd(user: &str, password: &Secret) -> Result<bool, String> {
    let helper = ["/usr/bin/unix_chkpwd", "/usr/sbin/unix_chkpwd", "/sbin/unix_chkpwd"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .ok_or("unix_chkpwd not found")?;
    let mut child = Command::new(helper)
        .args([user, "nullok"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let mut payload = password.as_bytes().to_vec();
        payload.push(0);
        let res = stdin.write_all(&payload);
        wipe(&mut payload);
        res.map_err(|e| e.to_string())?;
    }
    Ok(child.wait().map_err(|e| e.to_string())?.success())
}

mod pam {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    const PAM_SUCCESS: c_int = 0;
    const PAM_BUF_ERR: c_int = 5;
    const PAM_PERM_DENIED: c_int = 6;
    const PAM_AUTH_ERR: c_int = 7;
    const PAM_CRED_INSUFFICIENT: c_int = 8;
    const PAM_AUTHINFO_UNAVAIL: c_int = 9;
    const PAM_USER_UNKNOWN: c_int = 10;
    const PAM_MAXTRIES: c_int = 11;
    const PAM_CONV_ERR: c_int = 19;

    const PAM_PROMPT_ECHO_OFF: c_int = 1;
    const PAM_PROMPT_ECHO_ON: c_int = 2;
    const PAM_ERROR_MSG: c_int = 3;
    const PAM_TEXT_INFO: c_int = 4;

    #[repr(C)]
    struct PamMessage {
        msg_style: c_int,
        msg: *const c_char,
    }

    #[repr(C)]
    struct PamResponse {
        resp: *mut c_char,
        resp_retcode: c_int,
    }

    type ConvFn = extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int;

    #[repr(C)]
    struct PamConv {
        conv: ConvFn,
        appdata_ptr: *mut c_void,
    }

    type PamStart = unsafe extern "C" fn(*const c_char, *const c_char, *const PamConv, *mut *mut c_void) -> c_int;
    type PamAuthenticate = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type PamEnd = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

    struct Lib {
        start: PamStart,
        authenticate: PamAuthenticate,
        end: PamEnd,
    }

    fn lib() -> Result<&'static Lib, String> {
        static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
        LIB.get_or_init(|| unsafe {
            let handle = libc::dlopen(c"libpam.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if handle.is_null() {
                return Err("libpam.so.0 not found".into());
            }
            let sym = |name: &CStr| {
                let p = libc::dlsym(handle, name.as_ptr());
                if p.is_null() {
                    Err(format!("missing symbol {}", name.to_string_lossy()))
                } else {
                    Ok(p)
                }
            };
            Ok(Lib {
                start: std::mem::transmute::<*mut c_void, PamStart>(sym(c"pam_start")?),
                authenticate: std::mem::transmute::<*mut c_void, PamAuthenticate>(sym(c"pam_authenticate")?),
                end: std::mem::transmute::<*mut c_void, PamEnd>(sym(c"pam_end")?),
            })
        })
        .as_ref()
        .map_err(Clone::clone)
    }

    /// PAM service: our own file if installed, otherwise the distro's generic auth stack.
    /// (`login` is avoided: it often requires pam_securetty, which fails without a TTY.)
    fn service() -> Option<&'static CStr> {
        let exists = |name: &str| {
            ["/etc/pam.d", "/usr/lib/pam.d", "/usr/etc/pam.d"]
                .iter()
                .any(|d| Path::new(d).join(name).is_file())
        };
        [(c"okay-de", "okay-de"), (c"system-auth", "system-auth"), (c"common-auth", "common-auth")]
            .into_iter()
            .find(|(_, name)| exists(name))
            .map(|(c, _)| c)
    }

    /// Last informational / error message PAM sent during the conversation.
    static LAST_MESSAGE: Mutex<Option<String>> = Mutex::new(None);

    pub fn take_last_message() -> Option<String> {
        LAST_MESSAGE.lock().ok().and_then(|mut m| m.take())
    }

    struct ConvData<'a> {
        user: &'a CStr,
        password: &'a CStr,
    }

    extern "C" fn conversation(
        num_msg: c_int,
        msg: *mut *const PamMessage,
        resp: *mut *mut PamResponse,
        appdata: *mut c_void,
    ) -> c_int {
        if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata.is_null() {
            return PAM_CONV_ERR;
        }
        let n = num_msg as usize;
        // PAM frees the array and every `resp` string with free(), so they must come from malloc.
        let replies = unsafe { libc::calloc(n, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
        if replies.is_null() {
            return PAM_BUF_ERR;
        }
        let data = unsafe { &*(appdata as *const ConvData) };
        for i in 0..n {
            // Linux-PAM layout: `msg` points to an array of `n` message pointers.
            let m = unsafe { &**msg.add(i) };
            let reply = unsafe { &mut *replies.add(i) };
            match m.msg_style {
                PAM_PROMPT_ECHO_OFF => reply.resp = unsafe { libc::strdup(data.password.as_ptr()) },
                PAM_PROMPT_ECHO_ON => reply.resp = unsafe { libc::strdup(data.user.as_ptr()) },
                PAM_ERROR_MSG | PAM_TEXT_INFO => {
                    if !m.msg.is_null() {
                        let text = unsafe { CStr::from_ptr(m.msg) }.to_string_lossy().trim().to_string();
                        if !text.is_empty() {
                            if let Ok(mut last) = LAST_MESSAGE.lock() {
                                *last = Some(text);
                            }
                        }
                    }
                }
                _ => {}
            }
            if matches!(m.msg_style, PAM_PROMPT_ECHO_OFF | PAM_PROMPT_ECHO_ON) && reply.resp.is_null() {
                for j in 0..=i {
                    let r = unsafe { &mut *replies.add(j) };
                    if !r.resp.is_null() {
                        unsafe { libc::free(r.resp as *mut c_void) };
                    }
                }
                unsafe { libc::free(replies as *mut c_void) };
                return PAM_BUF_ERR;
            }
        }
        unsafe { *resp = replies };
        PAM_SUCCESS
    }

    /// `Ok(true)` valid, `Ok(false)` rejected, `Err` PAM could not be used at all.
    pub fn authenticate(user: &str, password: &Secret) -> Result<bool, String> {
        let lib = lib()?;
        let service = service().ok_or("no usable PAM service (okay-de / system-auth / common-auth)")?;
        let user_c = CString::new(user).map_err(|_| "invalid user name")?;
        let mut pw_bytes = password.as_bytes().to_vec();
        if pw_bytes.contains(&0) {
            wipe(&mut pw_bytes);
            return Ok(false);
        }
        pw_bytes.push(0);
        let pw_c = CStr::from_bytes_with_nul(&pw_bytes).map_err(|_| "invalid password buffer")?;
        if let Ok(mut last) = LAST_MESSAGE.lock() {
            *last = None;
        }

        let data = ConvData { user: &user_c, password: pw_c };
        let conv = PamConv {
            conv: conversation,
            appdata_ptr: &data as *const ConvData as *mut c_void,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { (lib.start)(service.as_ptr(), user_c.as_ptr(), &conv, &mut handle) };
        let result = if rc != PAM_SUCCESS || handle.is_null() {
            Err(format!("pam_start failed ({rc})"))
        } else {
            let rc = unsafe { (lib.authenticate)(handle, 0) };
            unsafe { (lib.end)(handle, rc) };
            match rc {
                PAM_SUCCESS => Ok(true),
                PAM_AUTH_ERR | PAM_PERM_DENIED | PAM_CRED_INSUFFICIENT | PAM_USER_UNKNOWN | PAM_MAXTRIES => {
                    Ok(false)
                }
                // AUTHINFO_UNAVAIL: e.g. pam_unix cannot read shadow -> let unix_chkpwd try.
                PAM_AUTHINFO_UNAVAIL => Err("PAM authentication info unavailable".into()),
                other => Err(format!("pam_authenticate error {other}")),
            }
        };
        drop(data);
        wipe(&mut pw_bytes);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"1234", b"1234"));
        assert!(!constant_time_eq(b"1234", b"1235"));
        assert!(!constant_time_eq(b"123", b"1234"));
    }

    #[test]
    fn wipe_string_clears() {
        let mut s = String::from("hunter2");
        wipe_string(&mut s);
        assert!(s.is_empty());
    }

    #[test]
    fn resolves_current_user() {
        assert!(current_username().is_some_and(|u| !u.is_empty()));
    }

    /// Wrong password must be rejected (never accepted) by the real PAM / unix_chkpwd stack.
    #[test]
    fn rejects_wrong_password() {
        let rx = spawn_check(Secret::new("definitely-not-the-password-\u{1F512}"));
        let outcome = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("auth thread");
        assert!(!matches!(outcome, AuthOutcome::Success), "{outcome:?}");
    }
}
