//! macOS: the Keychain and the hardware id.

use crate::secrets::{Place, SecretError, Secrets};
use std::io;

/// `IOPlatformUUID`, as `ioreg` prints it.
pub(crate) fn hardware_id() -> io::Result<String> {
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    crate::machine::quoted_value(&text, "IOPlatformUUID")
        .ok_or_else(|| io::Error::other("ioreg printed no IOPlatformUUID"))
}

/// Generic passwords in the login Keychain, service `rondun`, account = the secret's name.
pub(crate) struct SystemSecrets;

/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;
/// `errSecUserCanceled` and `errSecAuthFailed`: the person chose Deny, or closed the question.
const REFUSED: [i32; 2] = [-128, -25293];

fn failed(e: security_framework::base::Error) -> SecretError {
    let text = format!("Keychain: {e}");
    if REFUSED.contains(&e.code()) {
        SecretError::Refused(text)
    } else {
        SecretError::Store(text)
    }
}

impl Secrets for SystemSecrets {
    fn place(&self) -> Place {
        Place::Keychain
    }

    fn get(&self, name: &str) -> Result<Option<String>, SecretError> {
        crate::secrets::check_name(name)?;
        match security_framework::passwords::get_generic_password(crate::APP_FOLDER, name) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| SecretError::Store("Keychain: the secret is not text".into())),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(failed(e)),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        crate::secrets::check_name(name)?;
        security_framework::passwords::set_generic_password(
            crate::APP_FOLDER,
            name,
            value.as_bytes(),
        )
        .map_err(failed)
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        crate::secrets::check_name(name)?;
        match security_framework::passwords::delete_generic_password(crate::APP_FOLDER, name) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == NOT_FOUND => Ok(false),
            Err(e) => Err(failed(e)),
        }
    }
}

/// The Keychain is always there on macOS.
pub(crate) fn system_secrets() -> Option<Box<dyn Secrets + Send + Sync>> {
    Some(Box::new(SystemSecrets))
}

/// `proc_bsdinfo` from `<sys/proc_info.h>`: only the fields read here are named.
#[repr(C)]
struct ProcBsdInfo {
    flags: u32,
    status: u32,
    xstatus: u32,
    pid: u32,
    ppid: u32,
    ids: [u32; 6],
    rfu: u32,
    comm: [u8; 16],
    name: [u8; 32],
    nfiles: u32,
    pgid: u32,
    pjobc: u32,
    e_tdev: u32,
    e_tpgid: u32,
    nice: i32,
    start_tvsec: u64,
    start_tvusec: u64,
}

const PROC_PIDTBSDINFO: i32 = 3;
/// In [`ProcBsdInfo::flags`]: the process has a controlling terminal.
const PROC_FLAG_CTTY: u32 = 0x40;

#[allow(unsafe_code)] // libproc has no safe binding; one call, checked below.
unsafe extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut ProcBsdInfo, size: i32) -> i32;
}

/// A process's parent, start time (microseconds since 1970) and name, from libproc.
#[allow(unsafe_code)]
pub(crate) fn process_info(pid: u32) -> Option<crate::process::ProcessInfo> {
    let mut info = std::mem::MaybeUninit::<ProcBsdInfo>::zeroed();
    let size = std::mem::size_of::<ProcBsdInfo>() as i32;
    // SAFETY: the buffer is a zeroed `proc_bsdinfo` of the size passed; libproc writes at most
    // that many bytes and returns how many it wrote.
    let n = unsafe { proc_pidinfo(pid as i32, PROC_PIDTBSDINFO, 0, info.as_mut_ptr(), size) };
    if n != size {
        return None;
    }
    // SAFETY: libproc filled all of it (n == size), and every field is plain data.
    let info = unsafe { info.assume_init() };
    let name = info.comm.split(|b| *b == 0).next().unwrap_or_default();
    Some(crate::process::ProcessInfo {
        pid,
        parent: info.ppid,
        started: info.start_tvsec * 1_000_000 + info.start_tvusec,
        name: String::from_utf8_lossy(name).into_owned(),
        session: crate::sys::system_session_of(pid).map(|id| crate::process::SystemSession {
            id,
            group: info.pgid,
            terminal: info.flags & PROC_FLAG_CTTY != 0,
        }),
    })
}

/// Swaps the names of two files or folders in one call (`renamex_np` with `RENAME_SWAP`).
/// `Ok(false)` when the disk can't (not APFS): the caller renames in two steps.
#[allow(unsafe_code)]
pub(crate) fn exchange(a: &std::path::Path, b: &std::path::Path) -> io::Result<bool> {
    use std::os::unix::ffi::OsStrExt as _;
    let ca = std::ffi::CString::new(a.as_os_str().as_bytes())?;
    let cb = std::ffi::CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: two NUL-terminated paths that live across the call.
    let r = unsafe { libc::renamex_np(ca.as_ptr(), cb.as_ptr(), libc::RENAME_SWAP) };
    if r == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::ENOTSUP | libc::EINVAL | libc::EXDEV) => Ok(false),
        _ => Err(e),
    }
}

/// Waits (at most a minute) for `pid` to end, then opens the app at `bundle` as a new copy,
/// with `env` set: a detached `sh` that outlives this process.
pub(crate) fn relaunch_after_exit(
    bundle: &std::path::Path,
    pid: u32,
    env: &[(String, String)],
) -> io::Result<()> {
    let script = r#"pid=$1; shift
i=0
while kill -0 "$pid" 2>/dev/null; do
  i=$((i + 1)); [ $i -le 300 ] || exit 1
  sleep 0.2
done
exec /usr/bin/open -n "$@""#;
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.arg("-c").arg(script).arg("sh").arg(pid.to_string());
    for (k, v) in env {
        cmd.arg("--env").arg(format!("{k}={v}"));
    }
    cmd.arg(bundle);
    crate::spawn_detached(&mut cmd).map(|_| ())
}
