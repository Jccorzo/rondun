//! The file storage (bucket) of big project files, as this machine reaches it: a piece of a file
//! sent by its link as a stream, a version's bytes read by their link in ranges into a part file,
//! and a file's SHA-256 read as a stream. A big file is never held whole in memory: what goes
//! out is read from disk in chunks while it is sent, what comes in is written to disk as it
//! comes.

use crate::net::Server;
use api::project_media::LinkHeader;
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::AsyncSeekExt as _;
use tokio::sync::mpsc;

/// How much of a file is read and sent at a time.
const CHUNK: usize = 256 * 1024;

/// How long one piece or one range may take. A piece is at most
/// `rules::project_upload::ONE_REQUEST_MAX_BYTES`; this lets 64 MiB go at about 120 kB/s.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(9 * 60);

/// Why a request to the file storage did not go through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BucketError {
    /// 403: the link ran out (`rules::project_upload::LINK_LIFE`) or its signature was refused:
    /// ask the server for fresh links.
    LinkRefused,
    /// Another answer that is not "not now": the piece or the object is not there.
    Answered(u16),
    /// No answer, a connection broken mid-way, or a 5xx: try again later.
    NoAnswer(String),
    /// The file on this machine changed or went away while it was read.
    FileChanged,
    /// The disk refused.
    Io(String),
    /// The caller asked to stop (a Cancel).
    Stopped,
    /// The time given to this transfer ran out: it goes on later from where it is.
    Late,
}

impl std::fmt::Display for BucketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BucketError::LinkRefused => write!(f, "the file storage refused the link"),
            BucketError::Answered(s) => write!(f, "the file storage answered {s}"),
            BucketError::NoAnswer(why) => write!(f, "the file storage didn't answer: {why}"),
            BucketError::FileChanged => write!(f, "the file changed while it was read"),
            BucketError::Io(why) => write!(f, "{why}"),
            BucketError::Stopped => write!(f, "stopped"),
            BucketError::Late => write!(f, "its time in this pass ran out"),
        }
    }
}

fn sorted(status: u16) -> BucketError {
    match status {
        403 => BucketError::LinkRefused,
        s if crate::net::try_later(s) => BucketError::NoAnswer(format!("it answered {s}")),
        s => BucketError::Answered(s),
    }
}

fn describe(e: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        s.push_str(": ");
        s.push_str(&inner.to_string());
        src = inner.source();
    }
    s
}

/// The SHA-256 of a file, read as a stream, and its size. `None`: the file's size or time
/// changed while it was read (`size` and `mtime_ns` are what it should keep), or it went away.
pub fn hash_file(path: &Path, size: u64, mtime_ns: i64) -> io::Result<Option<String>> {
    hash_file_until(path, size, mtime_ns, None)
}

/// [`hash_file`] that gives up at `until` (`None` too): a hash cut short starts again later.
pub fn hash_file_until(
    path: &Path,
    size: u64,
    mtime_ns: i64,
    until: Option<std::time::Instant>,
) -> io::Result<Option<String>> {
    let path = platform::long_path(path);
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut read = 0u64;
    loop {
        if until.is_some_and(|t| std::time::Instant::now() >= t) {
            return Ok(None);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        read += n as u64;
        hasher.update(&buf[..n]);
    }
    let after = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let same = after.is_file()
        && after.len() == size
        && read == size
        && super::scan::mtime_ns(&after) == mtime_ns;
    Ok(same.then(|| {
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }))
}

/// Whether the file at `path` still has this size and time.
pub fn still(path: &Path, size: i64, mtime_ns: i64) -> bool {
    std::fs::symlink_metadata(platform::long_path(path)).is_ok_and(|m| {
        m.is_file() && m.len() as i64 == size && super::scan::mtime_ns(&m) == mtime_ns
    })
}

/// A range of a file as a request body of known length (the bucket needs `Content-Length`),
/// read from disk in chunks by a blocking task while it is sent.
struct RangeBody {
    rx: mpsc::Receiver<io::Result<Bytes>>,
    left: u64,
}

impl http_body::Body for RangeBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, io::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(Ok(b))) => {
                self.left = self.left.saturating_sub(b.len() as u64);
                Poll::Ready(Some(Ok(http_body::Frame::data(b))))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
            Poll::Ready(None) if self.left > 0 => Poll::Ready(Some(Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the file got shorter while it was sent",
            )))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0 && self.rx.is_closed()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.left)
    }
}

fn range_body(path: PathBuf, start: u64, end: u64) -> RangeBody {
    let (tx, rx) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let read = || -> io::Result<()> {
            let mut file = std::fs::File::open(platform::long_path(&path))?;
            file.seek(SeekFrom::Start(start))?;
            let mut left = end - start;
            while left > 0 {
                let mut buf = vec![0u8; (left as usize).min(CHUNK)];
                file.read_exact(&mut buf)?;
                left -= buf.len() as u64;
                if tx.blocking_send(Ok(Bytes::from(buf))).is_err() {
                    return Ok(());
                }
            }
            Ok(())
        };
        if let Err(e) = read() {
            let _ = tx.blocking_send(Err(e));
        }
    });
    RangeBody {
        rx,
        left: end - start,
    }
}

/// Sends bytes `start..end` of the file at `path` to a piece's link, with the headers the link
/// needs. The file must keep `size` and `mtime_ns` until the piece is sent. Returns the tag the
/// bucket answered (its `ETag`).
pub async fn put_range(
    server: &Server,
    url: &str,
    headers: &[LinkHeader],
    path: &Path,
    range: std::ops::Range<u64>,
    (size, mtime_ns): (i64, i64),
) -> Result<String, BucketError> {
    if !still(path, size, mtime_ns) {
        return Err(BucketError::FileChanged);
    }
    let mut req = server
        .http()
        .put(url)
        .timeout(TRANSFER_TIMEOUT)
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .body(reqwest::Body::wrap(range_body(
            path.to_owned(),
            range.start,
            range.end,
        )));
    for h in headers {
        req = req.header(h.name.as_str(), h.value.as_str());
    }
    let resp = req.send().await;
    // Read after the bytes went: a change while they were read makes them another file's.
    if !still(path, size, mtime_ns) {
        return Err(BucketError::FileChanged);
    }
    let resp = resp.map_err(|e| BucketError::NoAnswer(describe(&e)))?;
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        return Err(sorted(status));
    }
    let tag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_default();
    Ok(tag)
}

/// Sends a small thing, such as a preview, whole to its link.
pub async fn put_bytes(
    server: &Server,
    url: &str,
    headers: &[LinkHeader],
    content_type: &str,
    bytes: Vec<u8>,
) -> Result<(), BucketError> {
    let mut req = server
        .http()
        .put(url)
        .timeout(TRANSFER_TIMEOUT)
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .body(bytes);
    for h in headers {
        req = req.header(h.name.as_str(), h.value.as_str());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| BucketError::NoAnswer(describe(&e)))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(sorted(resp.status().as_u16()))
    }
}

/// Reads a small thing, such as a preview, whole from its link, refusing more than `most` bytes.
pub async fn get_bytes(server: &Server, url: &str, most: usize) -> Result<Vec<u8>, BucketError> {
    let mut resp = server
        .http()
        .get(url)
        .timeout(TRANSFER_TIMEOUT)
        .send()
        .await
        .map_err(|e| BucketError::NoAnswer(describe(&e)))?;
    if !resp.status().is_success() {
        return Err(sorted(resp.status().as_u16()));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| BucketError::NoAnswer(describe(&e)))?
    {
        if out.len() + chunk.len() > most {
            return Err(BucketError::Answered(413));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Reads a version's bytes from `from` to the end into the part file at `part` (made if
/// missing, cut to `from` bytes first), calling `progress` with the bytes it holds now as they
/// come; `progress` answering `false` stops it ([`BucketError::Stopped`]). At `until` it stops
/// too, keeping what came ([`BucketError::Late`]): the next call goes on from there. Returns how
/// many bytes the part file holds at the end.
pub async fn get_range_into(
    server: &Server,
    url: &str,
    part: &Path,
    (from, total): (u64, u64),
    until: std::time::Instant,
    mut progress: impl FnMut(u64) -> bool,
) -> Result<u64, BucketError> {
    use tokio::io::AsyncWriteExt as _;
    let io = |e: io::Error| BucketError::Io(format!("{}: {e}", part.display()));
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(platform::long_path(part))
        .await
        .map_err(io)?;
    file.set_len(from).await.map_err(io)?;
    file.seek(SeekFrom::Start(from)).await.map_err(io)?;
    if from >= total {
        return Ok(from);
    }
    let mut req = server.http().get(url).timeout(TRANSFER_TIMEOUT);
    if from > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
    }
    let until = tokio::time::Instant::from_std(until);
    let mut resp = tokio::time::timeout_at(until, req.send())
        .await
        .map_err(|_| BucketError::Late)?
        .map_err(|e| BucketError::NoAnswer(describe(&e)))?;
    let status = resp.status().as_u16();
    // A bucket that ignores the range answers the whole object: start the part again.
    let mut held = match status {
        206 => from,
        200 => {
            file.set_len(0).await.map_err(io)?;
            file.seek(SeekFrom::Start(0)).await.map_err(io)?;
            0
        }
        s => return Err(sorted(s)),
    };
    let mut last_told = held;
    loop {
        let chunk = match tokio::time::timeout_at(until, resp.chunk()).await {
            Ok(Ok(Some(c))) => c,
            Ok(Ok(None)) => break,
            Ok(Err(e)) => {
                file.flush().await.map_err(io)?;
                return Err(BucketError::NoAnswer(describe(&e)));
            }
            Err(_) => {
                file.flush().await.map_err(io)?;
                let _ = progress(held);
                return Err(BucketError::Late);
            }
        };
        if held + chunk.len() as u64 > total {
            return Err(BucketError::Answered(416));
        }
        file.write_all(&chunk).await.map_err(io)?;
        held += chunk.len() as u64;
        if held < total && tokio::time::Instant::now() >= until {
            file.flush().await.map_err(io)?;
            let _ = progress(held);
            return Err(BucketError::Late);
        }
        if held - last_told >= 4 * 1024 * 1024 {
            last_told = held;
            if !progress(held) {
                file.flush().await.map_err(io)?;
                return Err(BucketError::Stopped);
            }
        }
    }
    file.flush().await.map_err(io)?;
    file.sync_all().await.map_err(io)?;
    if !progress(held) {
        return Err(BucketError::Stopped);
    }
    Ok(held)
}
