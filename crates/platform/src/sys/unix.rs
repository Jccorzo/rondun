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

pub(crate) fn make_runnable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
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
