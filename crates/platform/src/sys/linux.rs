//! Linux (and other Unix systems): the Secret Service and the machine id.

use crate::secrets::{Place, SecretError, Secrets};
use secret_service::EncryptionType;
use secret_service::blocking::SecretService;
use std::collections::HashMap;
use std::io;

/// `/etc/machine-id`, else D-Bus's copy.
pub(crate) fn hardware_id() -> io::Result<String> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            let id = text.trim();
            if !id.is_empty() {
                return Ok(id.to_owned());
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "this machine has no /etc/machine-id",
    ))
}

/// Items in the default collection with the attributes `application = rondun` and
/// `name = <the secret's name>`.
pub(crate) struct SystemSecrets;

fn failed(e: secret_service::Error) -> SecretError {
    let text = format!("Secret Service: {e}");
    match e {
        // The person closed the question.
        secret_service::Error::Prompt => SecretError::Refused(text),
        _ => SecretError::Store(text),
    }
}

fn attributes(name: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", crate::APP_FOLDER), ("name", name)])
}

impl Secrets for SystemSecrets {
    fn place(&self) -> Place {
        Place::SecretService
    }

    fn get(&self, name: &str) -> Result<Option<String>, SecretError> {
        crate::secrets::check_name(name)?;
        let ss = SecretService::connect(EncryptionType::Dh).map_err(failed)?;
        let found = ss.search_items(attributes(name)).map_err(failed)?;
        let item = match (found.unlocked.first(), found.locked.first()) {
            (Some(item), _) => item,
            (None, Some(item)) => {
                item.unlock().map_err(failed)?;
                item
            }
            (None, None) => return Ok(None),
        };
        let bytes = item.get_secret().map_err(failed)?;
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| SecretError::Store("Secret Service: the secret is not text".into()))
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        crate::secrets::check_name(name)?;
        let ss = SecretService::connect(EncryptionType::Dh).map_err(failed)?;
        let collection = ss.get_default_collection().map_err(failed)?;
        collection.ensure_unlocked().map_err(failed)?;
        collection
            .create_item(
                &format!("rondun {name}"),
                attributes(name),
                value.as_bytes(),
                true,
                "text/plain",
            )
            .map_err(failed)?;
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        crate::secrets::check_name(name)?;
        let ss = SecretService::connect(EncryptionType::Dh).map_err(failed)?;
        let found = ss.search_items(attributes(name)).map_err(failed)?;
        let mut any = false;
        for item in found.unlocked.iter().chain(found.locked.iter()) {
            item.delete().map_err(failed)?;
            any = true;
        }
        Ok(any)
    }
}

/// The Secret Service when one answers on D-Bus; servers and WSL often have none.
pub(crate) fn system_secrets() -> Option<Box<dyn Secrets + Send + Sync>> {
    let ss = SecretService::connect(EncryptionType::Dh).ok()?;
    ss.get_default_collection().ok()?;
    Some(Box::new(SystemSecrets))
}

/// A process's parent, start time and name, from `/proc/<pid>/stat`. The start time is in
/// clock ticks since boot: it only has to tell two processes with one id apart.
pub(crate) fn process_info(pid: u32) -> Option<crate::process::ProcessInfo> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (name) state ppid …`: the name may hold spaces and parentheses.
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_owned();
    let rest: Vec<&str> = stat.get(close + 2..)?.split_whitespace().collect();
    // After the name: state (0), ppid (1), pgrp (2), session (3), tty_nr (4), … starttime (19).
    Some(crate::process::ProcessInfo {
        pid,
        parent: rest.get(1)?.parse().ok()?,
        started: rest.get(19)?.parse().ok()?,
        name,
        session: Some(crate::process::SystemSession {
            id: rest.get(3)?.parse().ok()?,
            group: rest.get(2)?.parse().ok()?,
            terminal: *rest.get(4)? != "0",
        }),
    })
}

/// Swaps the names of two files or folders in one call (`renameat2` with `RENAME_EXCHANGE`).
/// `Ok(false)` when the disk or the system can't.
#[allow(unsafe_code)]
pub(crate) fn exchange(a: &std::path::Path, b: &std::path::Path) -> io::Result<bool> {
    use std::os::unix::ffi::OsStrExt as _;
    let ca = std::ffi::CString::new(a.as_os_str().as_bytes())?;
    let cb = std::ffi::CString::new(b.as_os_str().as_bytes())?;
    // By its number: not every musl has a function for it.
    // SAFETY: two NUL-terminated paths that live across the call.
    let r = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            ca.as_ptr(),
            libc::AT_FDCWD,
            cb.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if r == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        // A sandbox may answer EPERM to a call it doesn't know.
        Some(libc::ENOSYS | libc::EINVAL | libc::EXDEV | libc::EPERM | libc::EOPNOTSUPP) => {
            Ok(false)
        }
        _ => Err(e),
    }
}

/// The app is opened again only on macOS.
pub(crate) fn relaunch_after_exit(
    _bundle: &std::path::Path,
    _pid: u32,
    _env: &[(String, String)],
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the app is opened again only on macOS",
    ))
}
