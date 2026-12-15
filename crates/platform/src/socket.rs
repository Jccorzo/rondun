//! The core's private connection (plan 01, 4.3): a Unix socket, mode `0600`, on macOS and Linux;
//! a named pipe open to this user only on Windows. No TCP port, so no web page can reach it.
//!
//! Both carry the same `api` JSON, one object per line. [`CoreListener`] and [`CoreStream`] need
//! a tokio runtime; [`connect_blocking`] is the client for a program without one.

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
    /// A fresh launch may bind a unique name without holding the daemon lock.
    /// Never unlink an existing file or change the parent directory.
    pub fn bind_new(path: &std::path::Path) -> io::Result<Self> {
        crate::sys::socket::bind_new(path).map(Self)
    }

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

/// Connects to the core without tokio, for the desktop app: a reader and a writer that work
/// from two threads at once. On Windows the pipe is opened for overlapped I/O, so a read that
/// waits for the core doesn't hold up a write; and a pipe that another user made, or that lets
/// others in, is refused. Dropping the writer ends the connection, and a read waiting in another
/// thread returns 0. Fails at once when no core listens.
pub fn connect_blocking(address: &CoreAddress) -> io::Result<(CoreReader, CoreWriter)> {
    let (r, w) = match address {
        CoreAddress::Socket(path) => crate::sys::socket::connect_blocking(path),
        CoreAddress::Pipe(name) => crate::sys::socket::connect_pipe_blocking(name),
    }?;
    Ok((CoreReader(r), CoreWriter(w)))
}

/// The reading end of [`connect_blocking`].
pub struct CoreReader(crate::sys::socket::Blocking);

impl std::io::Read for CoreReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

/// The writing end of [`connect_blocking`]. Dropping it ends the connection.
pub struct CoreWriter(crate::sys::socket::Blocking);

impl std::io::Write for CoreWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Drop for CoreWriter {
    fn drop(&mut self) {
        self.0.shutdown();
    }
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

/// A sweep may only remove an abandoned socket. The CLI can still be serving one.
pub fn stale_socket(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::{fs::FileTypeExt, net::UnixStream};
        path.symlink_metadata()
            .is_ok_and(|m| m.file_type().is_socket())
            && UnixStream::connect(path)
                .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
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
                rondun_home: Some(dir.path().to_owned()),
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

    /// The core in a thread of its own: answers each line with "re:" and the line. Returns the
    /// address and a way to stop it.
    fn echo_core(dir: &TestDir) -> (CoreAddress, std::thread::JoinHandle<()>) {
        let f = folders(dir);
        let addr = f.core_address().clone();
        let (ready_tx, ready) = std::sync::mpsc::channel();
        let core = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let lock = CoreLock::try_acquire(&f).unwrap().unwrap();
                let mut listener = CoreListener::bind(f.core_address(), &lock).unwrap();
                ready_tx.send(()).unwrap();
                let stream = listener.accept().await.unwrap();
                let (r, mut w) = tokio::io::split(stream);
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    w.write_all(format!("re:{line}\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
        });
        ready.recv().unwrap();
        (addr, core)
    }

    /// A read waits in one thread while another thread writes: with a pipe opened for
    /// synchronous I/O on Windows the write waits for the read, and this hangs.
    #[test]
    fn a_waiting_read_does_not_hold_up_a_write() {
        use std::io::{BufRead as _, Write as _};
        let dir = TestDir::new("block");
        let (addr, core) = echo_core(&dir);
        let (r, mut w) = connect_blocking(&addr).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut r = std::io::BufReader::new(r);
            for _ in 0..50 {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                tx.send(line).unwrap();
            }
            r
        });
        // The reader is waiting before anything is written.
        std::thread::sleep(std::time::Duration::from_millis(100));
        for i in 0..50 {
            w.write_all(format!("{i}\n").as_bytes()).unwrap();
            w.flush().unwrap();
            let got = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the answer arrives while the reader waits");
            assert_eq!(got, format!("re:{i}\n"));
        }
        let mut r = reader.join().unwrap();
        // Dropping the writer ends the connection: the reader sees the end, the core too.
        drop(w);
        let mut rest = String::new();
        assert_eq!(r.read_line(&mut rest).unwrap(), 0);
        // On Windows the core sees the end when the last end's handle closes.
        drop(r);
        core.join().unwrap();
    }

    /// Dropping the writer wakes a read that waits in another thread.
    #[test]
    fn dropping_the_writer_ends_a_waiting_read() {
        use std::io::Read as _;
        let dir = TestDir::new("drop");
        let (addr, core) = echo_core(&dir);
        let (mut r, w) = connect_blocking(&addr).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 16];
            tx.send(r.read(&mut buf).map_err(|e| e.kind())).unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(w);
        let read = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the waiting read returns");
        assert_eq!(read, Ok(0));
        core.join().unwrap();
    }

    #[test]
    fn no_core_fails_at_once() {
        let dir = TestDir::new("none");
        let f = folders(&dir);
        assert!(connect_blocking(f.core_address()).is_err());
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
