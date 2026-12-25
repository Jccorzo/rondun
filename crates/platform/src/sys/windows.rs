//! Windows: renames of busy files, the user's SID, Credential Manager, the registry's machine
//! id, processes with no window, and the named pipe open to this user only.
//!
//! Nothing here was run on Windows yet: it is checked with
//! `cargo check -p platform --target x86_64-pc-windows-msvc` and tested by
//! `platform-test-windows` in CI.
#![allow(unsafe_code)]

use crate::secrets::{Place, SecretError, Secrets};
use std::ffi::{OsStr, c_void};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NOT_FOUND, GetLastError, HANDLE, HANDLE_FLAG_INHERIT,
    HLOCAL, LocalFree, SetHandleInformation,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW,
    RegGetValueW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, GetCurrentProcess,
    OpenProcessToken,
};

pub(crate) fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// Reads a NUL-terminated UTF-16 string.
///
/// # Safety
/// `p` points to a NUL-terminated UTF-16 string.
unsafe fn from_wide(p: *const u16) -> String {
    let mut len = 0;
    // SAFETY: the caller promises a NUL-terminated string.
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

pub(crate) fn private_file_options(_: &mut OpenOptions, _private: bool) {
    // Files under the user's profile inherit an access list for the user, SYSTEM and
    // administrators (plan 05, 9.1). It isn't changed.
}

pub(crate) fn copy_mode(file: &File, meta: &Metadata) -> io::Result<()> {
    file.set_permissions(meta.permissions())
}

/// Any file can be started on Windows; its name says it is a program.
pub(crate) fn make_runnable(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Windows gives no stable volume number without unstable APIs; a mount point inside a folder
/// is a reparse point, which the walk already treats as a link.
pub(crate) fn device_of(_: &Metadata) -> Option<u64> {
    None
}

pub(crate) fn file_number(_: &Metadata) -> Option<u64> {
    None
}

pub(crate) fn changed_at_ns(_: &Metadata) -> Option<i64> {
    None
}

pub(crate) fn is_executable(_: &Metadata) -> Option<bool> {
    None
}

pub(crate) fn set_executable(_: &Path, _on: bool) -> io::Result<()> {
    Ok(())
}

/// Needs Developer Mode or the right to make links; without it this fails, as Windows does.
pub(crate) fn make_link(target: &Path, link: &Path) -> io::Result<()> {
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// A rename over a read-only file fails on Windows, so the old file's read-only flag is cleared
/// first. The new file already has it ([`copy_mode`]), so the replaced file stays read-only.
pub(crate) fn before_replace(path: &Path) -> io::Result<()> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.permissions().readonly() => {
            let mut p = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            std::fs::set_permissions(path, p)
        }
        _ => Ok(()),
    }
}

/// Access denied (5), sharing violation (32) and lock violation (33): another program has the
/// file open for a moment.
pub(crate) fn rename_may_succeed_later(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Windows can't open a folder to flush it with the standard library; a rename is recorded by
/// NTFS's journal.
pub(crate) fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

pub(crate) fn make_private(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Whether the access list lets in only this user, SYSTEM and Administrators.
pub(crate) fn is_private(path: &Path) -> io::Result<Option<bool>> {
    super::windows_acl::path_is_private(path).map(Some)
}

/// The user's SID, such as `S-1-5-21-…-1001`.
pub(crate) fn user_id() -> io::Result<String> {
    // SAFETY: each pointer passed is valid for the call; the token is closed and the string
    // freed on every path.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
        let err = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(err);
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let sid = from_wide(text);
        LocalFree(text as HLOCAL);
        Ok(sid)
    }
}

/// `HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid`, from the 64-bit view.
pub(crate) fn hardware_id() -> io::Result<String> {
    let key = wide(r"SOFTWARE\Microsoft\Cryptography");
    let value = wide("MachineGuid");
    let mut buf = [0u16; 128];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: the buffer and its size in bytes are valid for the call.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..len]))
}

/// A console without a window, a process group of its own, and out of the hook's job object when
/// the job allows it, or the process would end with the hook. Not `DETACHED_PROCESS`: a process
/// with no console gives each program it starts, such as git, a new one with a window.
pub(crate) fn detach(cmd: &mut Command) -> io::Result<std::process::Child> {
    keep_own_output();
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
    match cmd.spawn() {
        // A job that doesn't allow breaking away refuses with "access denied".
        Err(e) if e.raw_os_error() == Some(5) => {
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
            cmd.spawn()
        }
        other => other,
    }
}

/// Keeps this process's own input and output out of the processes it starts. Windows hands on
/// every handle that may be inherited, whatever the child's own output is, and who started this
/// process waits until nobody has its output open any more. A child that is meant to have them
/// still gets them: std makes a copy for it.
fn keep_own_output() {
    use std::os::windows::io::AsRawHandle as _;
    let own = [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ];
    for handle in own {
        // SAFETY: a handle of this process, or none, which the call refuses.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// The local zone's offset from UTC at `at` (seconds since the epoch): the moment as UTC, turned
/// into the current zone's wall clock by the system, with that year's summer time rules
/// (`GetTimeZoneInformationForYear` with the current zone). The one-call
/// `SystemTimeToTzSpecificLocalTimeEx` does the same, but Wine doesn't have it, and a call
/// there ends the process.
pub(crate) fn utc_offset_seconds(at: i64) -> io::Result<i32> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, GetTimeZoneInformationForYear, SystemTimeToFileTime,
        SystemTimeToTzSpecificLocalTime, TIME_ZONE_INFORMATION,
    };
    // FILETIME counts 100 ns from 1601-01-01.
    let ticks = at
        .checked_add(11_644_473_600)
        .and_then(|s| s.checked_mul(10_000_000))
        .filter(|t| *t >= 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the moment is out of range"))?;
    let file_time = |t: i64| FILETIME {
        dwLowDateTime: t as u32,
        dwHighDateTime: (t >> 32) as u32,
    };
    let utc_file = file_time(ticks);
    // SAFETY: every pointer is to a local of the right type; a NULL dynamic zone means the
    // current one.
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&utc_file, &mut utc) == 0 {
            return Err(io::Error::last_os_error());
        }
        let local_in = |year: u16| -> io::Result<SYSTEMTIME> {
            let mut zone: TIME_ZONE_INFORMATION = std::mem::zeroed();
            if GetTimeZoneInformationForYear(year, std::ptr::null(), &mut zone) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut local: SYSTEMTIME = std::mem::zeroed();
            if SystemTimeToTzSpecificLocalTime(&zone, &utc, &mut local) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(local)
        };
        // The rules are the local year's: near New Year that can be the next or the last one.
        let mut local = local_in(utc.wYear)?;
        if local.wYear != utc.wYear {
            local = local_in(local.wYear)?;
        }
        let mut local_file: FILETIME = std::mem::zeroed();
        if SystemTimeToFileTime(&local, &mut local_file) == 0 {
            return Err(io::Error::last_os_error());
        }
        let local_ticks =
            (i64::from(local_file.dwHighDateTime) << 32) | i64::from(local_file.dwLowDateTime);
        i32::try_from((local_ticks - ticks) / 10_000_000).map_err(io::Error::other)
    }
}

/// A text value under a key of `HKEY_CURRENT_USER`; `None` when the key or the value is missing.
pub(crate) fn user_registry_get(key: &str, value: &str) -> io::Result<Option<String>> {
    let k = wide(key);
    let v = wide(value);
    let mut size = 0u32;
    // SAFETY: the names are NUL-terminated; the first call only asks for the size.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: the buffer and its size in bytes are valid for the call.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(Some(String::from_utf16_lossy(&buf[..len])))
}

/// Sets a text value under a key of `HKEY_CURRENT_USER`, making the key when it is missing.
pub(crate) fn user_registry_set(key: &str, value: &str, text: &str) -> io::Result<()> {
    let k = wide(key);
    let v = wide(value);
    let data = wide(text);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: the names are NUL-terminated; the key is closed on every path.
    unsafe {
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        );
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let rc = RegSetValueExW(
            hkey,
            v.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        );
        RegCloseKey(hkey);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
    }
    Ok(())
}

/// Deletes a value under a key of `HKEY_CURRENT_USER`. Already gone is fine.
pub(crate) fn user_registry_delete(key: &str, value: &str) -> io::Result<()> {
    let k = wide(key);
    let v = wide(value);
    // SAFETY: the names are NUL-terminated.
    let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr()) };
    if rc == 0 || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}

/// Deletes a key of `HKEY_CURRENT_USER` and everything under it (tests' own keys only).
#[cfg(test)]
pub(crate) fn user_registry_delete_tree(key: &str) -> io::Result<()> {
    use windows_sys::Win32::System::Registry::RegDeleteTreeW;
    let k = wide(key);
    // SAFETY: the name is NUL-terminated.
    let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
    if rc == 0 || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}

/// Generic credentials named `rondun:<name>`, kept for this user on this machine.
pub(crate) struct SystemSecrets;

fn target(name: &str) -> Vec<u16> {
    wide(format!("{}:{name}", crate::APP_FOLDER))
}

fn failed(what: &str) -> SecretError {
    SecretError::Store(format!(
        "Credential Manager: {what}: {}",
        io::Error::last_os_error()
    ))
}

impl Secrets for SystemSecrets {
    fn place(&self) -> Place {
        Place::CredentialManager
    }

    fn get(&self, name: &str) -> Result<Option<String>, SecretError> {
        crate::secrets::check_name(name)?;
        let target = target(name);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is NUL-terminated; the credential is freed with CredFree.
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) == 0 {
                if GetLastError() == ERROR_NOT_FOUND {
                    return Ok(None);
                }
                return Err(failed("read"));
            }
            let c = &*cred;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
                .to_vec();
            CredFree(cred as *const c_void);
            String::from_utf8(bytes).map(Some).map_err(|_| {
                SecretError::Store("Credential Manager: the secret is not text".into())
            })
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        crate::secrets::check_name(name)?;
        let mut target = target(name);
        let mut user = wide(crate::APP_FOLDER);
        let mut blob = value.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` lives until the call returns.
        if unsafe { CredWriteW(&cred, 0) } == 0 {
            return Err(failed("write"));
        }
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        crate::secrets::check_name(name)?;
        let target = target(name);
        // SAFETY: `target` is NUL-terminated.
        unsafe {
            if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) == 0 {
                if GetLastError() == ERROR_NOT_FOUND {
                    return Ok(false);
                }
                return Err(failed("delete"));
            }
        }
        Ok(true)
    }
}

/// Credential Manager is always there on Windows.
pub(crate) fn system_secrets() -> Option<Box<dyn Secrets + Send + Sync>> {
    Some(Box::new(SystemSecrets))
}

pub(crate) mod socket {
    //! The named pipe `\\.\pipe\rondun-<SID>`: its access list lets in only this user (a
    //! pipe's default one lets everyone read), it refuses remote clients, and it refuses a second
    //! server of the same name.

    use super::*;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context, Poll};
    use std::time::Duration;
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_NOT_CONNECTED,
        GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    };

    /// ERROR_PIPE_BUSY: every instance is taken; the server makes a new one at once.
    const PIPE_BUSY: i32 = 231;

    pub(crate) enum Stream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    impl AsyncRead for Stream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_read(cx, buf),
                Stream::Client(c) => Pin::new(c).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for Stream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_write(cx, buf),
                Stream::Client(c) => Pin::new(c).poll_write(cx, buf),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_flush(cx),
                Stream::Client(c) => Pin::new(c).poll_flush(cx),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Server(s) => Pin::new(s).poll_shutdown(cx),
                Stream::Client(c) => Pin::new(c).poll_shutdown(cx),
            }
        }
    }

    /// A security descriptor that grants everything to this user and nothing to anyone else.
    struct OnlyThisUser(PSECURITY_DESCRIPTOR);

    impl OnlyThisUser {
        fn new() -> io::Result<OnlyThisUser> {
            // O:<sid> = owned by this user, named so the owner doesn't depend on the token's
            // default (Administrators in an elevated process, or a group); D:P = a protected
            // access list (no inherited entries); A;;GA;;;<sid> = allow all to this user.
            let me = user_id()?;
            let sddl = wide(format!("O:{me}D:P(A;;GA;;;{me})"));
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: `sddl` is NUL-terminated; `sd` is freed in Drop.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(OnlyThisUser(sd))
        }
    }

    impl Drop for OnlyThisUser {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe {
                LocalFree(self.0 as HLOCAL);
            }
        }
    }

    fn create(name: &str, first: bool) -> io::Result<NamedPipeServer> {
        let sd = OnlyThisUser::new()?;
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        // SAFETY: `attrs` and the descriptor it points to live until the call returns.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    name,
                    (&mut attrs as *mut SECURITY_ATTRIBUTES).cast(),
                )
        }
    }

    pub(crate) struct Listener {
        name: String,
        next: NamedPipeServer,
    }

    pub(crate) fn bind_pipe(name: &str) -> io::Result<Listener> {
        Ok(Listener {
            name: name.to_owned(),
            next: create(name, true)?,
        })
    }

    pub(crate) fn bind_new(path: &Path) -> io::Result<Listener> {
        bind(path)
    }

    pub(crate) fn bind(path: &Path) -> io::Result<Listener> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{}: the core listens on a named pipe on Windows",
                path.display()
            ),
        ))
    }

    impl Listener {
        pub(crate) async fn accept(&mut self) -> io::Result<Stream> {
            self.next.connect().await?;
            let fresh = create(&self.name, false)?;
            let connected = std::mem::replace(&mut self.next, fresh);
            Ok(Stream::Server(connected))
        }
    }

    /// A pipe of this name that another user made, or that lets others in, isn't the core's.
    fn refuse_unless_private(handle: HANDLE, name: &str) -> io::Result<()> {
        if super::super::windows_acl::handle_is_private(handle)? {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{name} is open to other users, so it isn't rondun's; not using it"),
            ))
        }
    }

    pub(crate) async fn connect_pipe(name: &str) -> io::Result<Stream> {
        use std::os::windows::io::AsRawHandle;
        let mut tries = 0;
        loop {
            match ClientOptions::new().open(name) {
                Ok(client) => {
                    refuse_unless_private(client.as_raw_handle() as HANDLE, name)?;
                    return Ok(Stream::Client(client));
                }
                Err(e) if e.raw_os_error() == Some(PIPE_BUSY) && tries < 50 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) async fn connect(path: &Path) -> io::Result<Stream> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{}: the core listens on a named pipe on Windows",
                path.display()
            ),
        ))
    }

    pub(crate) fn connect_blocking(path: &Path) -> io::Result<(Blocking, Blocking)> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{}: the core listens on a named pipe on Windows",
                path.display()
            ),
        ))
    }

    /// A kernel handle, closed when dropped.
    struct Owned(HANDLE);

    // SAFETY: a kernel handle may be used and closed from any thread.
    unsafe impl Send for Owned {}
    // SAFETY: as above; every call made through it here is thread-safe.
    unsafe impl Sync for Owned {}

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle is open and owned here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    /// A manual-reset event, not signalled at first.
    fn event() -> io::Result<Owned> {
        // SAFETY: no attributes and no name.
        let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Owned(h))
    }

    /// One connection's pipe handle and its "closed" event, shared by the reader and the writer.
    struct Shared {
        pipe: Owned,
        closed: Owned,
    }

    /// One end of a blocking connection: the shared pipe and this end's own event for its
    /// overlapped calls. The pipe is opened with `FILE_FLAG_OVERLAPPED`, so a read waiting in one
    /// thread doesn't hold up a write in another, which a pipe opened for synchronous I/O does.
    pub(crate) struct Blocking {
        shared: Arc<Shared>,
        done: Owned,
    }

    /// Opens the core's pipe for a program without tokio.
    pub(crate) fn connect_pipe_blocking(name: &str) -> io::Result<(Blocking, Blocking)> {
        let w = wide(name);
        let mut tries = 0;
        let pipe = loop {
            // SAFETY: `w` is NUL-terminated; the handle is owned by `Owned` from here on.
            let h = unsafe {
                CreateFileW(
                    w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    // Overlapped, and the core may only identify us, never act as us.
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                break Owned(h);
            }
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(PIPE_BUSY) && tries < 50 {
                tries += 1;
                // SAFETY: `w` is NUL-terminated.
                unsafe { WaitNamedPipeW(w.as_ptr(), 20) };
                continue;
            }
            return Err(e);
        };
        refuse_unless_private(pipe.0, name)?;
        let shared = Arc::new(Shared {
            pipe,
            closed: event()?,
        });
        Ok((
            Blocking {
                shared: shared.clone(),
                done: event()?,
            },
            Blocking {
                shared,
                done: event()?,
            },
        ))
    }

    impl Blocking {
        /// One overlapped read or write, waited for. Ends early, with the call cancelled, once
        /// the connection is shut down.
        fn transfer(&self, read: bool, ptr: *mut u8, len: usize) -> io::Result<usize> {
            let pipe = self.shared.pipe.0;
            let closed = self.shared.closed.0;
            // SAFETY: `closed` is a valid event.
            if unsafe { WaitForSingleObject(closed, 0) } == WAIT_OBJECT_0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let len = u32::try_from(len).unwrap_or(u32::MAX);
            // SAFETY: `ov` and the buffer outlive the call: whether it completes, fails or is
            // cancelled, GetOverlappedResult waits for it to finish before they go away.
            unsafe {
                ResetEvent(self.done.0);
                let mut ov: OVERLAPPED = std::mem::zeroed();
                ov.hEvent = self.done.0;
                let started = if read {
                    ReadFile(pipe, ptr, len, std::ptr::null_mut(), &mut ov)
                } else {
                    WriteFile(pipe, ptr, len, std::ptr::null_mut(), &mut ov)
                };
                if started == 0 {
                    let e = GetLastError();
                    if e != ERROR_IO_PENDING {
                        return Err(io::Error::from_raw_os_error(e as i32));
                    }
                    let waits = [self.done.0, closed];
                    if WaitForMultipleObjects(2, waits.as_ptr(), 0, INFINITE) != WAIT_OBJECT_0 {
                        CancelIoEx(pipe, &ov);
                    }
                }
                let mut n = 0u32;
                if GetOverlappedResult(pipe, &ov, &mut n, 1) == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(n as usize)
            }
        }

        /// Ends the connection for both ends: a read or write waiting in another thread
        /// returns.
        pub(crate) fn shutdown(&self) {
            // SAFETY: a valid event.
            unsafe {
                SetEvent(self.shared.closed.0);
            }
        }
    }

    /// The other end closed, or this one was shut down: the end of the stream.
    fn is_end(e: &io::Error) -> bool {
        matches!(
            e.raw_os_error().map(|c| c as u32),
            Some(ERROR_BROKEN_PIPE | ERROR_OPERATION_ABORTED | ERROR_PIPE_NOT_CONNECTED)
        ) || e.kind() == io::ErrorKind::BrokenPipe
    }

    impl std::io::Read for Blocking {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.transfer(true, buf.as_mut_ptr(), buf.len()) {
                Err(e) if is_end(&e) => Ok(0),
                other => other,
            }
        }
    }

    impl std::io::Write for Blocking {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            // WriteFile only reads from the buffer.
            self.transfer(false, buf.as_ptr().cast_mut(), buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{Read, Write};

        fn runtime() -> tokio::runtime::Runtime {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        }

        fn unique(name: &str) -> String {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            format!(r"\\.\pipe\rondun-test-{name}-{}-{n}", std::process::id())
        }

        #[test]
        fn a_pipe_others_may_open_is_refused() {
            let rt = runtime();
            let name = unique("open");
            let _guard = rt.enter();
            // The default access list of a pipe lets Everyone read.
            let _server = ServerOptions::new().create(&name).unwrap();
            let err = connect_pipe_blocking(&name).err().expect("refused");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        }

        #[test]
        fn the_cores_pipe_is_private() {
            let rt = runtime();
            let name = unique("private");
            let _guard = rt.enter();
            let _listener = bind_pipe(&name).unwrap();
            let (mut r, mut w) = connect_pipe_blocking(&name).unwrap();
            assert!(super::super::super::windows_acl::handle_is_private(r.shared.pipe.0).unwrap());
            w.shutdown();
            let mut buf = [0u8; 4];
            assert_eq!(r.read(&mut buf).unwrap(), 0, "shut down reads as the end");
            assert!(w.write(b"x").is_err());
        }
    }
}

/// A process's parent and program name from a ToolHelp snapshot, and its creation time
/// (`GetProcessTimes`, 100 ns units since 1601) as its start. `None` when it is gone, or when
/// this user may not query it (a process of another user, or an elevated one).
///
/// Windows doesn't give an orphan a new parent: its parent id may name a later process that
/// reused the id. [`crate::process::ancestors`] stops at a parent that started after its child.
pub(crate) fn process_info(pid: u32) -> Option<crate::process::ProcessInfo> {
    use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the snapshot and the process handle are closed on every path; the entry's size
    // is set before the first call, as ToolHelp requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            if entry.th32ProcessID == pid {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                found = Some((
                    entry.th32ParentProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..len]),
                ));
                break;
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        let (parent, exe) = found?;
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut created: FILETIME = std::mem::zeroed();
        let mut unused: [FILETIME; 3] = std::mem::zeroed();
        let [exited, kernel, user] = &mut unused;
        let ok = GetProcessTimes(process, &mut created, exited, kernel, user);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        // `claude.exe` is `claude`, as macOS and Linux name it.
        let name = match exe.len().checked_sub(4) {
            Some(cut) if exe.is_char_boundary(cut) && exe[cut..].eq_ignore_ascii_case(".exe") => {
                exe[..cut].to_owned()
            }
            _ => exe,
        };
        Some(crate::process::ProcessInfo {
            pid,
            parent,
            started: (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
            name,
            session: None,
        })
    }
}

/// Windows has no sessions of this kind.
pub(crate) fn system_session_of(_pid: u32) -> Option<u32> {
    None
}

/// Windows doesn't swap two names in one call.
pub(crate) fn exchange(_a: &Path, _b: &Path) -> io::Result<bool> {
    Ok(false)
}

/// The app is opened again only on macOS.
pub(crate) fn relaunch_after_exit(
    _bundle: &Path,
    _pid: u32,
    _env: &[(String, String)],
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the app is opened again only on macOS",
    ))
}

/// Stopping the core from another process isn't built on Windows.
pub(crate) fn interrupt(_pid: u32) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "stopping the core isn't built on Windows",
    ))
}

/// Stopping another process by signal isn't built on Windows.
pub(crate) fn terminate(_pid: u32) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "stopping processes isn't built on Windows",
    ))
}
