//! macOS and Linux: modes, renames, directories, the socket, detached processes.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::Command;

pub(crate) fn private_file_options(options: &mut OpenOptions, private: bool) {
    if private {
        options.mode(0o600);
    }
}

pub(crate) fn copy_mode(file: &File, meta: &Metadata) -> io::Result<()> {
    file.set_permissions(fs::Permissions::from_mode(
        meta.permissions().mode() & 0o7777,
    ))
}

/// Lets everyone run the file and only its owner change it: `0755`.
pub(crate) fn make_runnable(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

pub(crate) fn device_of(meta: &Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.dev())
}

pub(crate) fn file_number(meta: &Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.ino())
}

pub(crate) fn changed_at_ns(meta: &Metadata) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    let whole = meta.ctime().checked_mul(1_000_000_000)?;
    whole.checked_add(meta.ctime_nsec())
}

pub(crate) fn is_executable(meta: &Metadata) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode() & 0o111 != 0)
}

pub(crate) fn set_executable(path: &Path, on: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode() & 0o7777;
    // Run bits where there are read bits: 0644 becomes 0755, 0600 becomes 0700.
    let new = if on {
        mode | ((mode & 0o444) >> 2)
    } else {
        mode & !0o111
    };
    if new != mode {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(new))?;
    }
    Ok(())
}

pub(crate) fn make_link(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// A rename on Unix replaces a read-only file: only the folder's mode counts.
pub(crate) fn before_replace(_: &Path) -> io::Result<()> {
    Ok(())
}

/// A rename on Unix doesn't fail because another program has the file open.
pub(crate) fn rename_may_succeed_later(_: &io::Error) -> bool {
    false
}

/// Flushes the folder, so the rename inside it survives a power cut.
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    File::open(dir)?.sync_all()
}

pub(crate) fn make_private(dir: &Path) -> io::Result<()> {
    let mode = fs::metadata(dir)?.permissions().mode() & 0o777;
    if mode != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn is_private(path: &Path) -> io::Result<Option<bool>> {
    Ok(Some(fs::metadata(path)?.permissions().mode() & 0o077 == 0))
}

/// The Unix user id is not used in any name; this exists so both systems have the function.
#[allow(dead_code)]
pub(crate) fn user_id() -> io::Result<String> {
    Ok(String::new())
}

/// A process group of its own, so that a signal to the hook's group doesn't reach it.
pub(crate) fn detach(cmd: &mut Command) -> io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt as _;
    cmd.process_group(0);
    cmd.spawn()
}

/// The session a process is in, by its first process, also of a process that can't be read
/// otherwise. `None`: it is gone.
#[allow(unsafe_code)]
pub(crate) fn system_session_of(pid: u32) -> Option<u32> {
    // 0 would ask about this process.
    let pid = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 0)?;
    // SAFETY: getsid(2) with a pid; no memory is passed.
    u32::try_from(unsafe { libc::getsid(pid) }).ok()
}

/// The local zone's offset from UTC at `at` (seconds since the epoch), from the system's zone
/// files. `tzset` first, so a zone changed while the program runs is read again.
#[allow(unsafe_code)]
mod tz {
    // POSIX; the libc crate declares it only for Windows.
    unsafe extern "C" {
        pub(super) fn tzset();
    }
}

#[allow(unsafe_code)]
pub(crate) fn utc_offset_seconds(at: i64) -> io::Result<i32> {
    let t = libc::time_t::try_from(at)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the moment is out of range"))?;
    // SAFETY: `tzset` has no arguments; `localtime_r` writes only into `tm`, which lives on this
    // stack, and is given a valid `time_t`.
    unsafe {
        tz::tzset();
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return Err(io::Error::last_os_error());
        }
        i32::try_from(tm.tm_gmtoff).map_err(io::Error::other)
    }
}

fn no_registry() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "the registry exists only on Windows",
    )
}

pub(crate) fn user_registry_get(_key: &str, _value: &str) -> io::Result<Option<String>> {
    Err(no_registry())
}

pub(crate) fn user_registry_set(_key: &str, _value: &str, _text: &str) -> io::Result<()> {
    Err(no_registry())
}

pub(crate) fn user_registry_delete(_key: &str, _value: &str) -> io::Result<()> {
    Err(no_registry())
}

#[cfg(test)]
pub(crate) fn user_registry_delete_tree(_key: &str) -> io::Result<()> {
    Err(no_registry())
}

pub(crate) mod socket {
    //! The Unix socket, mode `0600`, in a `0700` folder.

    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use tokio::net::{UnixListener, UnixStream};

    pub(crate) type Stream = UnixStream;

    pub(crate) struct Listener(UnixListener);

    /// Binds the socket. The caller holds the core lock, so a file left at the path is from a
    /// core that died, and is removed.
    pub(crate) fn bind(path: &Path) -> io::Result<Listener> {
        if let Some(parent) = path.parent() {
            crate::make_private_dir(parent)?;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        bind_new(path)
    }

    pub(crate) fn bind_new(path: &Path) -> io::Result<Listener> {
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Listener(listener))
    }

    impl Listener {
        pub(crate) async fn accept(&mut self) -> io::Result<Stream> {
            Ok(self.0.accept().await?.0)
        }
    }

    pub(crate) async fn connect(path: &Path) -> io::Result<Stream> {
        UnixStream::connect(path).await
    }

    /// One end of a blocking connection. The socket's two directions are independent, so a
    /// read waiting in one thread never holds up a write in another.
    pub(crate) struct Blocking(std::os::unix::net::UnixStream);

    pub(crate) fn connect_blocking(path: &Path) -> io::Result<(Blocking, Blocking)> {
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        Ok((Blocking(stream.try_clone()?), Blocking(stream)))
    }

    pub(crate) fn connect_pipe_blocking(name: &str) -> io::Result<(Blocking, Blocking)> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{name}: named pipes exist only on Windows"),
        ))
    }

    impl Blocking {
        /// Ends the connection for both ends: a read waiting in another thread returns 0.
        pub(crate) fn shutdown(&self) {
            let _ = self.0.shutdown(std::net::Shutdown::Both);
        }
    }

    impl std::io::Read for Blocking {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match (&self.0).read(buf) {
                // After our own shutdown some systems say "not connected" rather than 0.
                Err(e) if e.kind() == io::ErrorKind::NotConnected => Ok(0),
                other => other,
            }
        }
    }

    impl std::io::Write for Blocking {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&self.0).write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            (&self.0).flush()
        }
    }

    pub(crate) async fn connect_pipe(name: &str) -> io::Result<Stream> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{name}: named pipes exist only on Windows"),
        ))
    }

    pub(crate) fn bind_pipe(name: &str) -> io::Result<Listener> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{name}: named pipes exist only on Windows"),
        ))
    }
}

/// Asks `pid` to stop as Ctrl-C would (`SIGINT`).
#[allow(unsafe_code)]
pub(crate) fn interrupt(pid: u32) -> io::Result<()> {
    signal_pid(pid, libc::SIGINT)
}

/// Asks `pid` to terminate (`SIGTERM`).
#[allow(unsafe_code)]
pub(crate) fn terminate(pid: u32) -> io::Result<()> {
    signal_pid(pid, libc::SIGTERM)
}

#[allow(unsafe_code)]
fn signal_pid(pid: u32, sig: libc::c_int) -> io::Result<()> {
    let pid = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: kill(2) with a positive pid and a signal number; no memory is passed.
    if unsafe { libc::kill(pid, sig) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
