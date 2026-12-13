//! Windows: renames of busy files, the user's SID, Credential Manager, the registry's machine
//! id, processes with no console, and the named pipe open to this user only.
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
    CloseHandle, ERROR_NOT_FOUND, GetLastError, HANDLE, HLOCAL, LocalFree,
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
    HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, GetCurrentProcess,
    OpenProcessToken,
};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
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

pub(crate) fn make_runnable(_: &Path) -> io::Result<()> {
    Ok(())
}

pub(crate) fn is_private(_: &Path) -> io::Result<Option<bool>> {
    Ok(None)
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

/// No console, a process group of its own, and out of the hook's job object when the job allows
/// it: otherwise a window would flash on every hook, or the process would end with the hook.
pub(crate) fn detach(cmd: &mut Command) -> io::Result<std::process::Child> {
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
    match cmd.spawn() {
        // A job that doesn't allow breaking away refuses with "access denied".
        Err(e) if e.raw_os_error() == Some(5) => {
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
            cmd.spawn()
        }
        other => other,
    }
}

/// Generic credentials named `agent-sync:<name>`, kept for this user on this machine.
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
    //! The named pipe `\\.\pipe\agent-sync-<SID>`: its access list lets in only this user (a
    //! pipe's default one lets everyone read), it refuses remote clients, and it refuses a second
    //! server of the same name.

    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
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
            // D:P = a protected access list (no inherited entries); A;;GA;;;<sid> = allow all
            // to this user.
            let sddl = wide(format!("D:P(A;;GA;;;{})", user_id()?));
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

    pub(crate) async fn connect_pipe(name: &str) -> io::Result<Stream> {
        let mut tries = 0;
        loop {
            match ClientOptions::new().open(name) {
                Ok(client) => return Ok(Stream::Client(client)),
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
}

/// Not read on Windows yet: no ancestry, so a commit made there gets no session trailer.
pub(crate) fn process_info(_pid: u32) -> Option<crate::process::ProcessInfo> {
    None
}
