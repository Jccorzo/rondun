//! The core's private connection (plan 01, 4.3): a Unix socket, mode `0600`, on macOS and Linux;
//! a named pipe open to this user only on Windows. No TCP port, so no web page can reach it.
//!
//! Both carry the same `api` JSON, one object per line. [`CoreListener`] and [`CoreStream`] need
//! a tokio runtime.

use crate::CoreLock;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Where the core listens ([`crate::Folders::core_address`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoreAddress {
    /// A Unix socket's path.
    Socket(PathBuf),
    /// A named pipe's name, `\\.\pipe\…`.
    Pipe(String),
}

impl std::fmt::Display for CoreAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CoreAddress::Socket(p) => write!(f, "{}", p.display()),
            CoreAddress::Pipe(n) => f.write_str(n),
        }
    }
}

/// The core's end: accepts one client after another.
pub struct CoreListener(crate::sys::socket::Listener);

impl CoreListener {
    /// Starts listening at `address`. Only the core that holds the [`CoreLock`] may: so a socket
    /// file left at the path belongs to a core that died, and is replaced.
    pub fn bind(address: &CoreAddress, _held: &CoreLock) -> io::Result<CoreListener> {
        match address {
            CoreAddress::Socket(path) => crate::sys::socket::bind(path),
            CoreAddress::Pipe(name) => crate::sys::socket::bind_pipe(name),
        }
        .map(CoreListener)
    }

    /// The next client.
    pub async fn accept(&mut self) -> io::Result<CoreStream> {
        self.0.accept().await.map(CoreStream)
    }
}

/// Connects to the core. Fails at once when no core listens.
pub async fn connect(address: &CoreAddress) -> io::Result<CoreStream> {
    match address {
        CoreAddress::Socket(path) => crate::sys::socket::connect(path).await,
        CoreAddress::Pipe(name) => crate::sys::socket::connect_pipe(name).await,
    }
    .map(CoreStream)
}

/// One connection, either end. Reads and writes bytes.
pub struct CoreStream(crate::sys::socket::Stream);

impl AsyncRead for CoreStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

impl AsyncWrite for CoreStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use crate::{Folders, Os, Vars};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn folders(dir: &TestDir) -> Folders {
        Folders::resolve(
            Os::current(),
            &Vars {
                agent_sync_home: Some(dir.path().to_owned()),
                user_id: Some(if cfg!(windows) {
                    crate::sys::user_id().unwrap()
                } else {
                    String::new()
                }),
                ..Vars::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn a_client_and_the_core_exchange_lines() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = TestDir::new("sock");
        let f = folders(&dir);
        rt.block_on(async {
            assert!(connect(f.core_address()).await.is_err(), "no core yet");
            let lock = CoreLock::try_acquire(&f).unwrap().unwrap();
            let mut listener = CoreListener::bind(f.core_address(), &lock).unwrap();
            let addr = f.core_address().clone();
            let client = tokio::spawn(async move {
                let mut s = connect(&addr).await.unwrap();
                s.write_all(b"{\"hello\":1}\n").await.unwrap();
                let mut line = String::new();
                BufReader::new(s).read_line(&mut line).await.unwrap();
                line
            });
            let server = listener.accept().await.unwrap();
            let mut reader = BufReader::new(server);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(line, "{\"hello\":1}\n");
            reader.get_mut().write_all(b"ok\n").await.unwrap();
            assert_eq!(client.await.unwrap(), "ok\n");
        });
    }

    #[cfg(unix)]
    #[test]
    fn the_socket_is_private_and_a_dead_cores_file_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = TestDir::new("sockmode");
        let f = folders(&dir);
        let CoreAddress::Socket(path) = f.core_address().clone() else {
            unreachable!()
        };
        crate::make_private_dir(f.run()).unwrap();
        std::fs::write(&path, b"left by a crash").unwrap();
        rt.block_on(async {
            let lock = CoreLock::try_acquire(&f).unwrap().unwrap();
            let _l = CoreListener::bind(f.core_address(), &lock).unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            assert_eq!(crate::is_private(f.run()).unwrap(), Some(true));
        });
    }
}
