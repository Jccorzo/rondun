//! Previews of pictures in project files (`rules::project_media`): two JPEGs per version, made
//! by a machine that has the picture's bytes and sent to the file storage; and the previews of
//! files not on this machine, fetched when asked and kept in a cache.
//!
//! Decoding is the `image` crate with only the five kinds of `PREVIEW_SOURCES` built in. It runs
//! on a blocking thread, never on the core's async threads, after the picture's size in pixels
//! was read from its header and passed `may_make_previews`, and with the decoder's own limits
//! set to the same bounds. A picture that can't be decoded, or is over the bounds, gets
//! `made: false`; a file that can't be read now (gone, busy, a read error) is tried again later.
//!
//! The cache is `<data>/files/previews/<sha256 of the version, first 2>/<sha256>.<size>.jpg`. It
//! holds at most [`CACHE_MAX_BYTES`]: past that, the files used longest ago go first. It holds
//! the previews this machine made, and the large previews of pictures not on this machine,
//! fetched by the core a few per pass while the cache is under three quarters full, so the app
//! and the look tool (which has no network) can show them.

use super::bucket;
use crate::net::{Reply, Server};
use api::project::ProjectFileVersionView;
use api::project_media::{
    FileFacts, PreviewSend, ProjectFileLink, ProjectFilePreviews, ProjectFilePreviewsBegin,
    ProjectFilePreviewsCommit,
};
use api::requests::One;
use rules::project_media::{
    self as pm, PREVIEW_JPEG_QUALITY, PREVIEW_MEDIA_TYPE, PREVIEW_SOURCE_MAX_PIXELS, PreviewSize,
};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The most the preview cache keeps on disk.
pub const CACHE_MAX_BYTES: u64 = 256 * 1_048_576;

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A picture's width and height in pixels, read from its header only. `None`: not a picture
/// this build reads.
pub fn picture_size(path: &Path) -> Option<(u32, u32)> {
    image::ImageReader::open(platform::long_path(path))
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// Previews made, largest first, and the picture's width and height.
pub type Made = (Vec<(PreviewSize, Vec<u8>)>, (u32, u32));

/// Why previews weren't made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unmade {
    /// The picture can't give previews: not a picture this build decodes, over the bounds,
    /// broken, or a preview over its most bytes. The server is told (`made: false`).
    Cannot,
    /// Not now: the file couldn't be read (gone, busy, a read error). Tried again later; the
    /// server is told nothing.
    NotNow,
}

/// An error of the `image` crate: a read that failed is passing; bytes that end too soon or
/// make no sense, and anything else, are the picture's.
fn unmade(e: &image::ImageError) -> Unmade {
    match e {
        image::ImageError::IoError(io)
            if !matches!(
                io.kind(),
                std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData
            ) =>
        {
            Unmade::NotNow
        }
        _ => Unmade::Cannot,
    }
}

/// The two previews of the picture at `path` (`size` bytes), largest first, and its size in
/// pixels. Blocking: call it from a blocking thread.
pub fn make(path: &Path, size: i64) -> Result<Made, Unmade> {
    let open = || {
        image::ImageReader::open(platform::long_path(path))
            .map_err(|_| Unmade::NotNow)?
            .with_guessed_format()
            .map_err(|_| Unmade::NotNow)
    };
    let (w, h) = open()?.into_dimensions().map_err(|e| unmade(&e))?;
    if !pm::may_make_previews(i64::from(w), i64::from(h), size) {
        return Err(Unmade::Cannot);
    }
    let mut reader = open()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(w);
    limits.max_image_height = Some(h);
    // About 4 bytes a pixel, with room for the decoder's own buffers.
    limits.max_alloc = Some(PREVIEW_SOURCE_MAX_PIXELS as u64 * 5);
    reader.limits(limits);
    let picture = reader.decode().map_err(|e| unmade(&e))?;
    let mut out = Vec::new();
    for &which in &[PreviewSize::Large, PreviewSize::Small] {
        let (pw, ph) = pm::preview_dimensions(picture.width(), picture.height(), which);
        let small = picture.resize_exact(pw, ph, image::imageops::FilterType::Triangle);
        // Transparency is laid on white.
        let rgba = small.to_rgba8();
        let mut rgb = image::RgbImage::new(pw, ph);
        for (x, y, p) in rgba.enumerate_pixels() {
            let a = u16::from(p[3]);
            let mix = |c: u8| ((u16::from(c) * a + 255 * (255 - a)) / 255) as u8;
            rgb.put_pixel(x, y, image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, PREVIEW_JPEG_QUALITY)
            .encode_image(&image::DynamicImage::ImageRgb8(rgb))
            .map_err(|_| Unmade::Cannot)?;
        if jpeg.len() as i64 > which.max_bytes() {
            return Err(Unmade::Cannot);
        }
        out.push((which, jpeg));
    }
    Ok((out, (w, h)))
}

/// How sending one version's previews ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewsSent {
    /// The server has them now (or had them already): the version as it answered.
    Made(Box<ProjectFileVersionView>),
    /// They couldn't be made: the server was told (`made: false`).
    Failed(Box<ProjectFileVersionView>),
    /// No answer, a refusal, or the file couldn't be read now: tried again in a later pass.
    Later,
    /// The server refused it for good for this version (`not_allowed`: this machine may not
    /// write the file): not tried again for it.
    NotAllowed,
}

/// `Later`, or `NotAllowed` when the server refused with `not_allowed`.
fn later<T>(reply: &Reply<T>) -> PreviewsSent {
    match reply {
        Reply::Refused { body, .. } if body.error.code.known() == Some(rules::Code::NotAllowed) => {
            PreviewsSent::NotAllowed
        }
        _ => PreviewsSent::Later,
    }
}

/// Makes the previews of the version `version` of a file from its bytes at `path` and sends
/// them, with the picture's size in pixels as its facts.
pub async fn send(
    server: &Server,
    folders: &platform::Folders,
    params: [&str; 3],
    (version, sha256): (i64, &str),
    path: &Path,
    size: i64,
) -> PreviewsSent {
    let at = path.to_owned();
    let made = match tokio::task::spawn_blocking(move || make(&at, size)).await {
        Ok(Ok(made)) => Some(made),
        Ok(Err(Unmade::Cannot)) => None,
        Ok(Err(Unmade::NotNow)) | Err(_) => return PreviewsSent::Later,
    };
    let [team, project, file] = params;
    let v = version.to_string();
    let route = [team, project, file, v.as_str()];
    let commit = |made: bool, facts: Option<FileFacts>| ProjectFilePreviewsCommit {
        made: Some(made),
        facts,
    };
    let Some((previews, (w, h))) = made else {
        let reply: Reply<One<ProjectFileVersionView>> = server
            .route(
                "project_file_previews_commit",
                &route,
                None,
                Some(&commit(false, None)),
            )
            .await;
        return match reply {
            Reply::Done { answer, .. } => PreviewsSent::Failed(Box::new(answer.view)),
            r => later(&r),
        };
    };
    let begin = ProjectFilePreviewsBegin {
        previews: previews
            .iter()
            .map(|(s, b)| PreviewSend {
                size: (*s).into(),
                bytes: b.len() as i64,
                sha256: sha_hex(b),
            })
            .collect(),
    };
    let reply: Reply<One<ProjectFilePreviews>> = server
        .route("project_file_previews", &route, None, Some(&begin))
        .await;
    let answer = match reply {
        Reply::Done { answer, .. } => answer,
        r => return later(&r),
    };
    if answer.view.links.is_empty() {
        // Ready already: another machine sent them.
        return PreviewsSent::Made(Box::new(answer.view.version));
    }
    for link in &answer.view.links {
        let Some((_, bytes)) = previews.iter().find(|(s, _)| Some(*s) == link.size.known()) else {
            return PreviewsSent::Later;
        };
        if bucket::put_bytes(
            server,
            &link.url,
            &link.headers,
            PREVIEW_MEDIA_TYPE,
            bytes.clone(),
        )
        .await
        .is_err()
        {
            return PreviewsSent::Later;
        }
    }
    let facts = FileFacts {
        width: Some(i64::from(w)),
        height: Some(i64::from(h)),
        duration_ms: None,
        pages: None,
    };
    let reply: Reply<One<ProjectFileVersionView>> = server
        .route(
            "project_file_previews_commit",
            &route,
            None,
            Some(&commit(true, Some(facts))),
        )
        .await;
    match reply {
        Reply::Done { answer, .. } => {
            keep(folders, sha256, &previews);
            PreviewsSent::Made(Box::new(answer.view))
        }
        r => later(&r),
    }
}

/// How many bytes the cache at `dir` holds.
pub fn cache_bytes(dir: &Path) -> u64 {
    let Ok(heads) = std::fs::read_dir(dir) else {
        return 0;
    };
    heads
        .flatten()
        .filter_map(|h| std::fs::read_dir(h.path()).ok())
        .flat_map(|entries| entries.flatten())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

/// Where the preview cache is.
pub fn cache_dir(folders: &platform::Folders) -> PathBuf {
    cache_dir_beside(&super::blobs::Blobs::new(folders))
}

/// The preview cache beside a blob folder: both are under `<data>/files/`.
pub fn cache_dir_beside(blobs: &super::blobs::Blobs) -> PathBuf {
    blobs.root().with_file_name("previews")
}

/// The cached preview of a version with this SHA-256.
pub fn cache_path(folders: &platform::Folders, sha256: &str, size: PreviewSize) -> PathBuf {
    cache_path_in(&cache_dir(folders), sha256, size)
}

/// [`cache_path`] in the cache at `dir`. A name that isn't a SHA-256 never becomes part of a
/// path: it names a file that is never written.
pub fn cache_path_in(dir: &Path, sha256: &str, size: PreviewSize) -> PathBuf {
    let sha256 = if super::blobs::is_sha256(sha256) {
        sha256
    } else {
        "none"
    };
    let head = sha256.get(..2).unwrap_or("00");
    dir.join(head)
        .join(format!("{sha256}.{}.jpg", rules::ClosedList::as_str(size)))
}

/// The mark, in the cache, of bytes whose previews the team server refused as `not_allowed`:
/// this machine may not write the file. While it is there, no previews of these bytes are made
/// or sent again. It is kept by the bytes' SHA-256, not the file's row, because the team's
/// changes feed can bring the version's `waiting` state back to the row.
pub fn not_allowed_mark(folders: &platform::Folders, sha256: &str) -> PathBuf {
    let sha256 = if super::blobs::is_sha256(sha256) {
        sha256
    } else {
        "none"
    };
    let head = sha256.get(..2).unwrap_or("00");
    cache_dir(folders)
        .join(head)
        .join(format!("{sha256}.not-allowed"))
}

/// A cached preview, if there is one: its path, marked as used now.
pub fn cached(folders: &platform::Folders, sha256: &str, size: PreviewSize) -> Option<PathBuf> {
    let at = cache_path(folders, sha256, size);
    let file = std::fs::OpenOptions::new().write(true).open(&at).ok()?;
    let _ = file.set_modified(std::time::SystemTime::now());
    Some(at)
}

/// Keeps previews this machine made of a version in the cache, so the app and the look tool
/// find them without asking the server.
pub fn keep(folders: &platform::Folders, sha256: &str, made: &[(PreviewSize, Vec<u8>)]) {
    if !super::blobs::is_sha256(sha256) {
        return;
    }
    for (size, bytes) in made {
        let at = cache_path(folders, sha256, *size);
        if let Some(parent) = at.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = platform::replace_file(&at, bytes);
        }
    }
    trim_cache(&cache_dir(folders), CACHE_MAX_BYTES);
}

/// The preview of version `version` of a file (`params`: team, project, file), from the cache
/// or fetched from the file storage into it. `None`: the server has none (yet), or didn't
/// answer.
pub async fn fetch(
    folders: &platform::Folders,
    server: &Server,
    params: [&str; 3],
    version: i64,
    sha256: &str,
    size: PreviewSize,
) -> Option<PathBuf> {
    if let Some(at) = cached(folders, sha256, size) {
        return Some(at);
    }
    if !super::blobs::is_sha256(sha256) {
        return None;
    }
    let query = format!(
        "version={version}&preview={}",
        rules::ClosedList::as_str(size)
    );
    let reply: Reply<One<ProjectFileLink>> = server
        .route::<(), _>("project_file_link", &params, Some(&query), None)
        .await;
    let Reply::Done { answer, .. } = reply else {
        return None;
    };
    let most = usize::try_from(size.max_bytes()).unwrap_or(usize::MAX);
    let bytes = bucket::get_bytes(server, &answer.view.url, most)
        .await
        .ok()?;
    if pm::check_preview(
        size,
        bytes.len() as i64,
        &bytes[..bytes.len().min(pm::SNIFF_BYTES)],
    )
    .is_err()
    {
        return None;
    }
    let at = cache_path(folders, sha256, size);
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    platform::replace_file(&at, &bytes).ok()?;
    trim_cache(&cache_dir(folders), CACHE_MAX_BYTES);
    Some(at)
}

/// Removes the files used longest ago until the cache holds at most `max` bytes.
pub fn trim_cache(dir: &Path, max: u64) {
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    let Ok(heads) = std::fs::read_dir(dir) else {
        return;
    };
    for head in heads.flatten() {
        let Ok(entries) = std::fs::read_dir(head.path()) else {
            continue;
        };
        for e in entries.flatten() {
            if let Ok(m) = e.metadata()
                && m.is_file()
            {
                let used = m.modified().unwrap_or(std::time::UNIX_EPOCH);
                files.push((used, m.len(), e.path()));
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= max {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("as-previews-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([
                (x % 256) as u8,
                (y % 256) as u8,
                90,
                if x < w / 2 { 255 } else { 0 },
            ])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_picture_gets_two_jpegs_no_bigger_than_their_size() {
        let dir = temp("make");
        let at = dir.join("wide.png");
        std::fs::write(&at, png(2000, 1000)).unwrap();
        let size = std::fs::metadata(&at).unwrap().len() as i64;
        let (made, dims) = make(&at, size).expect("previews");
        // A file that can't be read now is tried again; a broken one gets no previews.
        assert_eq!(
            make(&dir.join("gone.png"), size).err(),
            Some(Unmade::NotNow)
        );
        std::fs::write(dir.join("broken.png"), b"\x89PNG\r\n\x1a\nnot a picture").unwrap();
        assert_eq!(
            make(&dir.join("broken.png"), size).err(),
            Some(Unmade::Cannot)
        );
        assert_eq!(dims, (2000, 1000));
        assert_eq!(made.len(), 2);
        for (which, jpeg) in &made {
            assert_eq!(pm::sniff(jpeg).media_type, PREVIEW_MEDIA_TYPE);
            assert!(jpeg.len() as i64 <= which.max_bytes());
            let back = image::load_from_memory(jpeg).unwrap();
            assert_eq!(
                (back.width(), back.height()),
                pm::preview_dimensions(2000, 1000, *which)
            );
        }
    }

    #[test]
    fn a_broken_or_too_big_picture_gets_none() {
        let dir = temp("broken");
        let at = dir.join("broken.png");
        let mut bytes = png(64, 64);
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&at, &bytes).unwrap();
        assert_eq!(make(&at, bytes.len() as i64).err(), Some(Unmade::Cannot));
        let text = dir.join("notes.png");
        std::fs::write(&text, b"not a picture").unwrap();
        assert_eq!(make(&text, 13).err(), Some(Unmade::Cannot));
        // Over the bytes a machine reads to make previews.
        let ok = dir.join("ok.png");
        std::fs::write(&ok, png(8, 8)).unwrap();
        assert_eq!(
            make(&ok, pm::PREVIEW_SOURCE_MAX_BYTES + 1).err(),
            Some(Unmade::Cannot)
        );
    }

    #[test]
    fn the_cache_keeps_the_previews_used_last() {
        let dir = temp("cache");
        let root = dir.join("previews");
        for (i, name) in ["aa.large.jpg", "bb.large.jpg", "cc.large.jpg"]
            .iter()
            .enumerate()
        {
            let sub = root.join(&name[..2]);
            std::fs::create_dir_all(&sub).unwrap();
            let f = sub.join(name);
            std::fs::write(&f, vec![0u8; 100]).unwrap();
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000 + i as u64);
            std::fs::File::options()
                .write(true)
                .open(&f)
                .unwrap()
                .set_modified(at)
                .unwrap();
        }
        trim_cache(&root, 200);
        assert!(!root.join("aa").join("aa.large.jpg").exists());
        assert!(root.join("bb").join("bb.large.jpg").exists());
        assert!(root.join("cc").join("cc.large.jpg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
