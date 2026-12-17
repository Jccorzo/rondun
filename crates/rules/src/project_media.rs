//! What a project file is, read from its first bytes, and how people and agents see it without
//! its bytes: its kind and media type ([`sniff`]), how a browser is given it ([`serve`]), the
//! facts a sender claims about it ([`Facts`], [`check_facts`]), and its previews
//! ([`PreviewSize`], [`PreviewState`]).
//!
//! A kind is never guessed from a file's name. The server reads it from the first bytes: at a
//! write for a file in the database, at an upload's commit for a file in the bucket. A preview is
//! made by a machine or a browser that has the file; in this build only pictures get one.

use crate::project_file::size_words;
use crate::refusal::{Code, Refusal, refuse};
use crate::{ClosedList, Millis, closed_list};

closed_list! {
    /// What a file is, read from its first bytes by [`sniff`].
    pub enum FileKind("project_file_kind") {
        /// UTF-8 text without a NUL byte: notes, code, Markdown, HTML.
        Text = "text", "Text",
        /// A picture: PNG, JPEG, GIF, WebP, HEIC, AVIF, BMP, TIFF, and SVG (which is text, but
        /// is never shown inline: [`serve`]).
        Picture = "picture", "Picture",
        Video = "video", "Video",
        Sound = "sound", "Sound",
        Pdf = "pdf", "PDF",
        /// ZIP, gzip, tar, 7z, RAR, bzip2, xz, zstd.
        Archive = "archive", "Archive",
        /// Anything else: a program, a database, a format this version doesn't know.
        Other = "other", "Other",
    }
}

/// How many first bytes [`sniff`] reads. Fewer is fine for a shorter file; a longer one is read
/// only this far.
pub const SNIFF_BYTES: usize = 4_096;

/// A file's kind and media type, from [`sniff`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sniffed {
    pub kind: FileKind,
    /// The media type, such as `image/png`; `application/octet-stream` when not known.
    pub media_type: &'static str,
}

/// The media type of text that isn't HTML or SVG.
pub const TEXT_MEDIA_TYPE: &str = "text/plain; charset=utf-8";
/// The media type of bytes nobody knows.
pub const UNKNOWN_MEDIA_TYPE: &str = "application/octet-stream";

fn sniffed(kind: FileKind, media_type: &'static str) -> Sniffed {
    Sniffed { kind, media_type }
}

fn at(b: &[u8], offset: usize, magic: &[u8]) -> bool {
    b.get(offset..offset + magic.len()) == Some(magic)
}

fn contains(b: &[u8], needle: &[u8]) -> bool {
    b.windows(needle.len()).any(|w| w == needle)
}

/// A file's kind and media type from its first bytes ([`SNIFF_BYTES`] of them, or the whole file
/// when it is shorter), by their magic numbers. Pure: the same bytes give the same answer on the
/// server, a machine and a browser's own copy of the table.
pub fn sniff(first: &[u8]) -> Sniffed {
    use FileKind as K;
    let b = &first[..first.len().min(SNIFF_BYTES)];
    // Pictures.
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return sniffed(K::Picture, "image/png");
    }
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return sniffed(K::Picture, "image/jpeg");
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return sniffed(K::Picture, "image/gif");
    }
    if b.starts_with(b"RIFF") {
        if at(b, 8, b"WEBP") {
            return sniffed(K::Picture, "image/webp");
        }
        if at(b, 8, b"WAVE") {
            return sniffed(K::Sound, "audio/wav");
        }
        if at(b, 8, b"AVI ") {
            return sniffed(K::Video, "video/x-msvideo");
        }
    }
    if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") {
        return sniffed(K::Picture, "image/tiff");
    }
    if is_bmp(b) {
        return sniffed(K::Picture, "image/bmp");
    }
    if at(b, 4, b"ftyp") {
        return iso_media(b);
    }
    // Video and sound.
    if b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return if contains(b, b"webm") {
            sniffed(K::Video, "video/webm")
        } else {
            sniffed(K::Video, "video/x-matroska")
        };
    }
    if b.starts_with(b"OggS") {
        return if contains(b, b"\x80theora") {
            sniffed(K::Video, "video/ogg")
        } else {
            sniffed(K::Sound, "audio/ogg")
        };
    }
    if b.starts_with(b"fLaC") {
        return sniffed(K::Sound, "audio/flac");
    }
    if b.starts_with(b"ID3") {
        return sniffed(K::Sound, "audio/mpeg");
    }
    if b.starts_with(b"FORM") && (at(b, 8, b"AIFF") || at(b, 8, b"AIFC")) {
        return sniffed(K::Sound, "audio/aiff");
    }
    if b.starts_with(b"MThd") {
        return sniffed(K::Sound, "audio/midi");
    }
    if b.len() >= 4 && b[0] == 0xFF && (b[1] & 0xF6) == 0xF0 {
        // AAC in ADTS frames: twelve sync bits, layer 0.
        return sniffed(K::Sound, "audio/aac");
    }
    if b.len() >= 4 && b[0] == 0xFF && (b[1] & 0xE0) == 0xE0 && (b[1] & 0x06) != 0 {
        // An MPEG audio frame (MP3 without a tag): eleven sync bits, a layer that isn't 0.
        return sniffed(K::Sound, "audio/mpeg");
    }
    if b.starts_with(&[0, 0, 1, 0xBA]) || b.starts_with(&[0, 0, 1, 0xB3]) {
        return sniffed(K::Video, "video/mpeg");
    }
    // Documents and archives.
    if b.starts_with(b"%PDF-") {
        return sniffed(K::Pdf, "application/pdf");
    }
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") || b.starts_with(b"PK\x07\x08")
    {
        return sniffed(K::Archive, "application/zip");
    }
    if b.starts_with(&[0x1F, 0x8B, 0x08]) {
        return sniffed(K::Archive, "application/gzip");
    }
    if b.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return sniffed(K::Archive, "application/x-7z-compressed");
    }
    if b.starts_with(b"Rar!\x1A\x07") {
        return sniffed(K::Archive, "application/vnd.rar");
    }
    if b.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
        return sniffed(K::Archive, "application/x-xz");
    }
    if b.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return sniffed(K::Archive, "application/zstd");
    }
    if b.starts_with(b"BZh") && b.get(3).is_some_and(|d| (b'1'..=b'9').contains(d)) {
        return sniffed(K::Archive, "application/x-bzip2");
    }
    if at(b, 257, b"ustar") {
        return sniffed(K::Archive, "application/x-tar");
    }
    // Text, last: it is what is left that reads as UTF-8.
    if is_text(b, first.len() > SNIFF_BYTES || b.len() == SNIFF_BYTES) {
        return text_kind(b);
    }
    sniffed(K::Other, UNKNOWN_MEDIA_TYPE)
}

/// A BMP: `BM`, four reserved zero bytes, and a known header size.
fn is_bmp(b: &[u8]) -> bool {
    b.starts_with(b"BM")
        && b.len() >= 18
        && b[6..10] == [0, 0, 0, 0]
        && matches!(
            u32::from_le_bytes([b[14], b[15], b[16], b[17]]),
            12 | 40 | 52 | 56 | 64 | 108 | 124
        )
}

/// An ISO media file (`ftyp` at byte 4): HEIC, AVIF, MP4, MOV, M4A, 3GP, by its brands.
fn iso_media(b: &[u8]) -> Sniffed {
    use FileKind as K;
    let major = b.get(8..12).unwrap_or_default();
    let size = b
        .get(0..4)
        .map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize);
    let brands_end = size.clamp(16, b.len().max(16)).min(b.len());
    let compatible: Vec<&[u8]> = b
        .get(16..brands_end)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| c.as_slice())
        .collect();
    let has = |brand: &[u8]| major == brand || compatible.contains(&brand);
    match major {
        b"avif" | b"avis" => sniffed(K::Picture, "image/avif"),
        b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" => {
            sniffed(K::Picture, "image/heic")
        }
        b"mif1" | b"msf1" if has(b"avif") => sniffed(K::Picture, "image/avif"),
        b"mif1" | b"msf1" if has(b"heic") => sniffed(K::Picture, "image/heic"),
        b"mif1" | b"msf1" => sniffed(K::Picture, "image/heif"),
        b"qt  " => sniffed(K::Video, "video/quicktime"),
        b"M4A " | b"M4B " | b"M4P " => sniffed(K::Sound, "audio/mp4"),
        m if m.starts_with(b"3g2") => sniffed(K::Video, "video/3gpp2"),
        m if m.starts_with(b"3gp") => sniffed(K::Video, "video/3gpp"),
        _ => sniffed(K::Video, "video/mp4"),
    }
}

/// UTF-8 without a NUL byte. `cut`: the bytes are the start of a longer file, so a character
/// cut at the end is fine.
fn is_text(b: &[u8], cut: bool) -> bool {
    if b.contains(&0) {
        return false;
    }
    match std::str::from_utf8(b) {
        Ok(_) => true,
        Err(e) => cut && e.error_len().is_none() && b.len() - e.valid_up_to() < 4,
    }
}

/// Text: SVG, HTML or plain, from how it starts.
fn text_kind(b: &[u8]) -> Sniffed {
    let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b);
    let start = b
        .iter()
        .position(|c| !c.is_ascii_whitespace())
        .unwrap_or(b.len());
    let lower: Vec<u8> = b[start..].iter().map(u8::to_ascii_lowercase).collect();
    if lower.starts_with(b"<svg") || (lower.starts_with(b"<?xml") && contains(&lower, b"<svg")) {
        return sniffed(FileKind::Picture, SVG_MEDIA_TYPE);
    }
    if lower.starts_with(b"<!doctype html") || lower.starts_with(b"<html") {
        return sniffed(FileKind::Text, HTML_MEDIA_TYPE);
    }
    sniffed(FileKind::Text, TEXT_MEDIA_TYPE)
}

/// The media type of SVG: a picture, never shown inline.
pub const SVG_MEDIA_TYPE: &str = "image/svg+xml";
/// The media type of HTML: text, never shown inline.
pub const HTML_MEDIA_TYPE: &str = "text/html";

// ---- Giving a file to a browser ----

/// How a link gives a file to a browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Serve {
    /// Shown in the page (`Content-Disposition: inline`); else downloaded (`attachment`).
    pub inline: bool,
    /// The `Content-Type` the link sets: the media type when inline, else
    /// [`UNKNOWN_MEDIA_TYPE`].
    pub content_type: String,
}

/// The one rule for showing a file in a browser. Only pictures (never SVG), video, sound and
/// PDF are inline, and only with a media type of their own kind; everything else, and SVG and
/// HTML always, is a download. Files are served from the bucket's address, never the app's, and
/// every link says which ([`content_disposition`]).
pub fn serve(kind: FileKind, media_type: &str) -> Serve {
    let media = media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let own = match kind {
        FileKind::Picture => media.starts_with("image/") && media != SVG_MEDIA_TYPE,
        FileKind::Video => media.starts_with("video/"),
        FileKind::Sound => media.starts_with("audio/"),
        FileKind::Pdf => media == "application/pdf",
        FileKind::Text | FileKind::Archive | FileKind::Other => false,
    };
    let inline = own && !media.contains("svg") && !media.contains("html") && !media.contains("xml");
    Serve {
        inline,
        content_type: if inline {
            media
        } else {
            UNKNOWN_MEDIA_TYPE.to_owned()
        },
    }
}

/// The `Content-Disposition` a link sets: `inline`, or `attachment` with the file's name (the
/// last part of its path), plain ASCII in `filename` and the whole name in `filename*`.
pub fn content_disposition(inline: bool, path: &str) -> String {
    if inline {
        return "inline".to_owned();
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

// ---- Facts ----

/// What a sender says about a file, beyond its kind: a picture's or a video's size in pixels,
/// a video's or a sound's length, a PDF's pages. Claimed by the machine or browser that saves
/// it (or that makes its previews), checked by [`check_facts`], and kept with the version. A
/// reader uses them to describe a file; nothing trusts them for safety.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub pages: Option<i64>,
}

/// The widest or tallest picture or video a fact may claim, in pixels.
pub const FACT_MAX_SIDE: i64 = 1_000_000;
/// The longest video or sound a fact may claim.
pub const FACT_MAX_DURATION: Millis = Millis::days(31);
/// The most pages a PDF may claim.
pub const FACT_MAX_PAGES: i64 = 100_000;

fn bad_facts(why: &str) -> Refusal {
    Refusal::with_message(
        Code::BadInput,
        format!("These facts can't be right: {why}."),
    )
}

/// The guard of claimed facts: each only for the kinds that have it, and in range. Width and
/// height for a picture or a video, both or neither, 1 to [`FACT_MAX_SIDE`]; a length for a
/// video or a sound, 0 to [`FACT_MAX_DURATION`]; pages for a PDF, 1 to [`FACT_MAX_PAGES`].
pub fn check_facts(kind: FileKind, f: &Facts) -> Result<(), Refusal> {
    let sized = matches!(kind, FileKind::Picture | FileKind::Video);
    let timed = matches!(kind, FileKind::Video | FileKind::Sound);
    if (f.width.is_some() || f.height.is_some()) && !sized {
        return Err(bad_facts(
            "only a picture or a video has a width and a height",
        ));
    }
    if f.width.is_some() != f.height.is_some() {
        return Err(bad_facts("a width needs a height"));
    }
    for side in [f.width, f.height].into_iter().flatten() {
        if !(1..=FACT_MAX_SIDE).contains(&side) {
            return Err(bad_facts("a side is 1 to 1,000,000 pixels"));
        }
    }
    if let Some(d) = f.duration_ms {
        if !timed {
            return Err(bad_facts("only a video or a sound has a length"));
        }
        if !(0..=FACT_MAX_DURATION.0).contains(&d) {
            return Err(bad_facts("a length is 0 to 31 days"));
        }
    }
    if let Some(p) = f.pages {
        if kind != FileKind::Pdf {
            return Err(bad_facts("only a PDF has pages"));
        }
        if !(1..=FACT_MAX_PAGES).contains(&p) {
            return Err(bad_facts("a PDF has 1 to 100,000 pages"));
        }
    }
    Ok(())
}

/// A length as people read it: "12 s", "3 min 12 s", "1 h 05 min".
pub fn duration_words(ms: i64) -> String {
    let secs = ms.max(0) / 1_000;
    if secs < 60 {
        return format!("{secs} s");
    }
    if secs < 3_600 {
        return format!("{} min {:02} s", secs / 60, secs % 60);
    }
    format!("{} h {:02} min", secs / 3_600, (secs % 3_600) / 60)
}

/// One line about a file, for lists and agents: "Picture, image/png, 1200 × 800 pixels, 2.3
/// MiB." Facts it doesn't have are left out.
pub fn facts_line(kind: FileKind, media_type: &str, size: i64, f: &Facts) -> String {
    let mut parts = vec![kind.label().to_owned()];
    let media = media_type.split(';').next().unwrap_or_default().trim();
    if !media.is_empty() {
        parts.push(media.to_owned());
    }
    if let (Some(w), Some(h)) = (f.width, f.height) {
        parts.push(format!("{w} × {h} pixels"));
    }
    if let Some(d) = f.duration_ms {
        parts.push(duration_words(d));
    }
    if let Some(p) = f.pages {
        parts.push(if p == 1 {
            "1 page".to_owned()
        } else {
            format!("{p} pages")
        });
    }
    parts.push(size_words(size));
    format!("{}.", parts.join(", "))
}

/// What `sync_file_read` says of a file that isn't text, in place of its text: its facts, and
/// the tool that shows it.
pub fn not_text_line(kind: FileKind, media_type: &str, size: i64, f: &Facts) -> String {
    format!(
        "This file isn't text: {} Use sync_file_look to see it.",
        facts_line(kind, media_type, size, f)
    )
}

// ---- Previews ----

closed_list! {
    /// One preview of a version: a JPEG no longer than its size on its long side
    /// ([`PreviewSize::long_side`]).
    pub enum PreviewSize("project_file_preview_size") {
        /// 1568 px on the long side: what a model reads whole, and the picture on a file's page.
        Large = "large", "Large",
        /// 256 px on the long side: for lists.
        Small = "small", "Small",
    }
}

impl PreviewSize {
    /// The long side, in pixels.
    pub fn long_side(self) -> u32 {
        match self {
            PreviewSize::Large => 1_568,
            PreviewSize::Small => 256,
        }
    }

    /// The most bytes one preview of this size may have.
    pub fn max_bytes(self) -> i64 {
        match self {
            PreviewSize::Large => 1_048_576,
            PreviewSize::Small => 65_536,
        }
    }
}

/// A preview's media type. JPEG: every browser and every model client shows it, a machine makes
/// it with a small library and no outside tool, and a photo is a fraction of its PNG size. WebP
/// would be smaller, but the usual Rust encoder writes only lossless WebP, which is bigger than
/// JPEG for photos. A picture with transparency is laid on white.
pub const PREVIEW_MEDIA_TYPE: &str = "image/jpeg";
/// The JPEG quality a machine or browser uses, 1 to 100.
pub const PREVIEW_JPEG_QUALITY: u8 = 82;

/// The largest picture, in pixels (width × height), a machine or browser decodes to make
/// previews: decoding takes about 4 bytes a pixel, so this is about 200 MB of memory. A bigger
/// picture's previews are `failed`.
pub const PREVIEW_SOURCE_MAX_PIXELS: i64 = 50_000_000;
/// The largest file a machine or browser reads to make previews.
pub const PREVIEW_SOURCE_MAX_BYTES: i64 = 200 * 1_048_576;

/// The picture media types a machine or browser makes previews of in this build: the ones a
/// small library decodes everywhere. HEIC, AVIF, TIFF and SVG get none ([`PreviewState::None`]).
pub const PREVIEW_SOURCES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
];

/// Which previews a version gets: both sizes for a picture of [`PREVIEW_SOURCES`], none for any
/// other file in this build (a video, a PDF, a sound: the facts only).
pub fn previews_for(kind: FileKind, media_type: &str) -> &'static [PreviewSize] {
    let media = media_type.split(';').next().unwrap_or_default().trim();
    if kind == FileKind::Picture && PREVIEW_SOURCES.contains(&media) {
        PreviewSize::ALL
    } else {
        &[]
    }
}

/// Whether a machine or browser should try to make previews of a picture: at most
/// [`PREVIEW_SOURCE_MAX_PIXELS`] and [`PREVIEW_SOURCE_MAX_BYTES`]. Read the size in pixels from
/// the file's header before decoding it.
pub fn may_make_previews(width: i64, height: i64, size: i64) -> bool {
    width > 0
        && height > 0
        && width.saturating_mul(height) <= PREVIEW_SOURCE_MAX_PIXELS
        && size <= PREVIEW_SOURCE_MAX_BYTES
}

/// The size in pixels of a preview of a `width` × `height` picture: the long side brought down
/// to [`PreviewSize::long_side`], never up, the other side in proportion, at least 1.
pub fn preview_dimensions(width: u32, height: u32, size: PreviewSize) -> (u32, u32) {
    let long = width.max(height).max(1);
    let target = size.long_side();
    if long <= target {
        return (width.max(1), height.max(1));
    }
    let scale = |side: u32| -> u32 {
        let scaled = (u64::from(side) * u64::from(target) + u64::from(long) / 2) / u64::from(long);
        u32::try_from(scaled).unwrap_or(target).max(1)
    };
    (scale(width), scale(height))
}

/// The guard of one preview the server is given: 1 to [`PreviewSize::max_bytes`] bytes, and a
/// JPEG by its first bytes.
pub fn check_preview(size: PreviewSize, bytes: i64, first: &[u8]) -> Result<(), Refusal> {
    if !(1..=size.max_bytes()).contains(&bytes) {
        return Err(Refusal::with_message(
            Code::BadInput,
            format!(
                "A {} preview is at most {}.",
                size.as_str(),
                size_words(size.max_bytes())
            ),
        ));
    }
    if sniff(first).media_type != PREVIEW_MEDIA_TYPE {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A preview is a JPEG picture.",
        ));
    }
    Ok(())
}

closed_list! {
    /// A version's previews, stored with the version.
    pub enum PreviewState("project_file_preview_state") {
        /// It gets previews, and none was made yet. A machine or browser that has the file
        /// makes them.
        Waiting = "waiting", "Preview not made yet",
        Ready = "ready", "Preview ready",
        /// The machine that tried could not make them (a broken or too big picture). Another
        /// may still try.
        Failed = "failed", "No preview: it could not be made",
        /// This kind of file gets no preview ([`previews_for`]).
        None = "none", "No preview for this kind of file",
    }
}

/// The preview state a new version starts in.
pub fn first_preview_state(kind: FileKind, media_type: &str) -> PreviewState {
    if previews_for(kind, media_type).is_empty() {
        PreviewState::None
    } else {
        PreviewState::Waiting
    }
}

/// A move of a version's previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewMove {
    /// Every preview [`previews_for`] names is in the bucket and passed [`check_preview`].
    Made,
    /// The machine or browser that tried says it can't make them.
    Failed,
}

/// The one function that moves a version's previews. The server puts `from` in its `WHERE`.
/// Previews made once are never replaced; a failure doesn't stop another machine trying.
pub fn preview_step(from: PreviewState, mv: PreviewMove) -> Result<PreviewState, Refusal> {
    use PreviewState as S;
    match (from, mv) {
        (S::Waiting | S::Failed | S::Ready, PreviewMove::Made) => Ok(S::Ready),
        (S::Waiting | S::Failed, PreviewMove::Failed) => Ok(S::Failed),
        (S::Ready, PreviewMove::Failed) => Err(Refusal::with_message(
            Code::WrongState,
            "This version has its previews already.",
        )),
        (S::None, _) => Err(Refusal::with_message(
            Code::WrongState,
            "This kind of file gets no preview.",
        )),
    }
}

/// Whether a machine or browser should make the previews of a version now: they are waiting, or
/// failed on another machine.
pub fn wants_previews(state: PreviewState) -> bool {
    matches!(state, PreviewState::Waiting | PreviewState::Failed)
}

/// The guard of sending previews: refused for a kind that gets none, and nothing to send when
/// they are ready (the answer is the version as it is).
pub fn may_send_previews(state: PreviewState) -> Result<bool, Refusal> {
    match state {
        PreviewState::None => refuse(Code::WrongState),
        PreviewState::Ready => Ok(false),
        PreviewState::Waiting | PreviewState::Failed => Ok(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    fn kind_of(b: &[u8]) -> (FileKind, &'static str) {
        let s = sniff(b);
        (s.kind, s.media_type)
    }

    fn ftyp(major: &[u8], compatible: &[&[u8]]) -> Vec<u8> {
        let size = 16 + 4 * compatible.len();
        let mut b = (size as u32).to_be_bytes().to_vec();
        b.extend_from_slice(b"ftyp");
        b.extend_from_slice(major);
        b.extend_from_slice(&[0, 0, 0, 0]);
        for c in compatible {
            b.extend_from_slice(c);
        }
        b.extend_from_slice(&[0, 0, 0, 8, b'm', b'd', b'a', b't']);
        b
    }

    #[test]
    fn pictures_by_their_magic_numbers() {
        use FileKind::Picture as P;
        assert_eq!(kind_of(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"), (P, "image/png"));
        assert_eq!(
            kind_of(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F']),
            (P, "image/jpeg")
        );
        assert_eq!(kind_of(b"GIF89a\x01\0\x01\0"), (P, "image/gif"));
        assert_eq!(kind_of(b"GIF87a\x01\0\x01\0"), (P, "image/gif"));
        assert_eq!(kind_of(b"RIFF\x24\0\0\0WEBPVP8 "), (P, "image/webp"));
        assert_eq!(kind_of(b"II*\0\x08\0\0\0"), (P, "image/tiff"));
        assert_eq!(kind_of(b"MM\0*\0\0\0\x08"), (P, "image/tiff"));
        let mut bmp = b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0".to_vec();
        bmp.extend_from_slice(&40u32.to_le_bytes());
        assert_eq!(kind_of(&bmp), (P, "image/bmp"));
        assert_eq!(
            kind_of(&ftyp(b"heic", &[b"mif1", b"heic"])),
            (P, "image/heic")
        );
        assert_eq!(
            kind_of(&ftyp(b"avif", &[b"mif1", b"avif"])),
            (P, "image/avif")
        );
        assert_eq!(
            kind_of(&ftyp(b"mif1", &[b"mif1", b"avif"])),
            (P, "image/avif")
        );
        assert_eq!(
            kind_of(&ftyp(b"mif1", &[b"mif1", b"heic"])),
            (P, "image/heic")
        );
        assert_eq!(kind_of(&ftyp(b"mif1", &[b"mif1"])), (P, "image/heif"));
        // SVG is a picture, by its text.
        assert_eq!(
            kind_of(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            (P, SVG_MEDIA_TYPE)
        );
        assert_eq!(
            kind_of(b"\xEF\xBB\xBF  <?xml version=\"1.0\"?>\n<SVG width=\"1\"/>"),
            (P, SVG_MEDIA_TYPE)
        );
    }

    #[test]
    fn video_and_sound_by_their_magic_numbers() {
        use FileKind::{Sound as S, Video as V};
        assert_eq!(
            kind_of(&ftyp(b"isom", &[b"isom", b"avc1"])),
            (V, "video/mp4")
        );
        assert_eq!(kind_of(&ftyp(b"mp42", &[b"mp42"])), (V, "video/mp4"));
        assert_eq!(kind_of(&ftyp(b"qt  ", &[b"qt  "])), (V, "video/quicktime"));
        assert_eq!(
            kind_of(&ftyp(b"M4A ", &[b"M4A ", b"mp42"])),
            (S, "audio/mp4")
        );
        assert_eq!(kind_of(&ftyp(b"3gp5", &[b"3gp5"])), (V, "video/3gpp"));
        assert_eq!(kind_of(&ftyp(b"3g2a", &[b"3g2a"])), (V, "video/3gpp2"));
        let ebml = |doc: &[u8]| {
            let mut b = vec![0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x82, 0x84];
            b.extend_from_slice(doc);
            b
        };
        assert_eq!(kind_of(&ebml(b"webm")), (V, "video/webm"));
        assert_eq!(kind_of(&ebml(b"matroska")), (V, "video/x-matroska"));
        assert_eq!(kind_of(b"RIFF\x24\0\0\0AVI LIST"), (V, "video/x-msvideo"));
        assert_eq!(kind_of(&[0, 0, 1, 0xBA, 0x44]), (V, "video/mpeg"));
        assert_eq!(kind_of(b"RIFF\x24\0\0\0WAVEfmt "), (S, "audio/wav"));
        assert_eq!(kind_of(b"ID3\x04\0\0\0\0\0\0"), (S, "audio/mpeg"));
        assert_eq!(kind_of(&[0xFF, 0xFB, 0x90, 0x64]), (S, "audio/mpeg"));
        assert_eq!(kind_of(&[0xFF, 0xF3, 0x90, 0x64]), (S, "audio/mpeg"));
        assert_eq!(kind_of(&[0xFF, 0xF1, 0x50, 0x80]), (S, "audio/aac"));
        assert_eq!(
            kind_of(b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x1eOpusHead"),
            (S, "audio/ogg")
        );
        assert_eq!(
            kind_of(b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x1e\x01vorbis"),
            (S, "audio/ogg")
        );
        assert_eq!(
            kind_of(b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x2a\x80theora"),
            (V, "video/ogg")
        );
        assert_eq!(kind_of(b"fLaC\0\0\0\x22"), (S, "audio/flac"));
        assert_eq!(kind_of(b"FORM\0\0\0\x20AIFFCOMM"), (S, "audio/aiff"));
        assert_eq!(kind_of(b"MThd\0\0\0\x06"), (S, "audio/midi"));
    }

    #[test]
    fn documents_archives_and_the_rest() {
        use FileKind::{Archive as A, Other as O, Pdf, Text as T};
        assert_eq!(kind_of(b"%PDF-1.7\n%\xE2\xE3"), (Pdf, "application/pdf"));
        assert_eq!(kind_of(b"PK\x03\x04\x14\0\0\0"), (A, "application/zip"));
        assert_eq!(kind_of(b"PK\x05\x06\0\0\0\0"), (A, "application/zip"));
        assert_eq!(
            kind_of(&[0x1F, 0x8B, 0x08, 0, 0, 0]),
            (A, "application/gzip")
        );
        assert_eq!(
            kind_of(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4]),
            (A, "application/x-7z-compressed")
        );
        assert_eq!(kind_of(b"Rar!\x1A\x07\x01\0"), (A, "application/vnd.rar"));
        assert_eq!(
            kind_of(&[0xFD, b'7', b'z', b'X', b'Z', 0]),
            (A, "application/x-xz")
        );
        assert_eq!(
            kind_of(&[0x28, 0xB5, 0x2F, 0xFD, 0]),
            (A, "application/zstd")
        );
        assert_eq!(kind_of(b"BZh91AY&SY"), (A, "application/x-bzip2"));
        let mut tar = vec![0u8; 512];
        tar[..8].copy_from_slice(b"file.txt");
        tar[257..263].copy_from_slice(b"ustar\0");
        assert_eq!(kind_of(&tar), (A, "application/x-tar"));
        // Text: UTF-8 without NUL, HTML by its start; never by a name.
        assert_eq!(kind_of(b"# Rollout\n\nShip it."), (T, TEXT_MEDIA_TYPE));
        assert_eq!(kind_of(b""), (T, TEXT_MEDIA_TYPE));
        assert_eq!(kind_of("Ünïcode ✓".as_bytes()), (T, TEXT_MEDIA_TYPE));
        assert_eq!(kind_of(b"<!DOCTYPE html><html>"), (T, HTML_MEDIA_TYPE));
        assert_eq!(kind_of(b"\n <html lang=en>"), (T, HTML_MEDIA_TYPE));
        // "BM" and "BZh" at the start of text are still text.
        assert_eq!(kind_of(b"BM is a name."), (T, TEXT_MEDIA_TYPE));
        assert_eq!(kind_of(b"BZh no digit"), (T, TEXT_MEDIA_TYPE));
        // Binary: a NUL, or bytes that aren't UTF-8.
        assert_eq!(kind_of(b"\x7fELF\x02\x01\x01\0"), (O, UNKNOWN_MEDIA_TYPE));
        assert_eq!(kind_of(b"abc\0def"), (O, UNKNOWN_MEDIA_TYPE));
        assert_eq!(kind_of(&[0xC3, 0x28, b'a']), (O, UNKNOWN_MEDIA_TYPE));
    }

    #[test]
    fn sniffing_reads_only_its_first_bytes() {
        // A character cut at the end of the window is still text; the same cut in a whole
        // short file is not.
        let mut long = vec![b'a'; SNIFF_BYTES - 1];
        long.extend_from_slice("é".as_bytes());
        long.extend_from_slice(&[0; 100]);
        assert_eq!(sniff(&long).kind, FileKind::Text);
        let short = [b'a', 0xC3];
        assert_eq!(sniff(&short).kind, FileKind::Other);
        // Only the first SNIFF_BYTES count: a NUL after them doesn't make text binary.
        let mut text = vec![b'x'; SNIFF_BYTES];
        text.push(0);
        assert_eq!(sniff(&text).kind, FileKind::Text);
        const { assert!(SNIFF_BYTES >= 262, "tar needs 262 bytes") };
    }

    #[test]
    fn only_pictures_video_sound_and_pdf_are_inline() {
        let inline = |k, m| serve(k, m).inline;
        assert!(inline(FileKind::Picture, "image/png"));
        assert!(inline(FileKind::Video, "video/mp4"));
        assert!(inline(FileKind::Sound, "audio/mpeg"));
        assert!(inline(FileKind::Pdf, "application/pdf"));
        assert_eq!(
            serve(FileKind::Picture, "image/png").content_type,
            "image/png"
        );
        // SVG and HTML: always a download, whatever the kind says.
        assert!(!inline(FileKind::Picture, SVG_MEDIA_TYPE));
        assert!(!inline(FileKind::Text, HTML_MEDIA_TYPE));
        assert!(!inline(FileKind::Picture, "text/html"));
        assert!(!inline(FileKind::Video, "video/svg+xml"));
        // A media type of another kind is a download.
        assert!(!inline(FileKind::Picture, "application/pdf"));
        assert!(!inline(FileKind::Pdf, "image/png"));
        for kind in [FileKind::Text, FileKind::Archive, FileKind::Other] {
            let s = serve(kind, TEXT_MEDIA_TYPE);
            assert!(!s.inline);
            assert_eq!(s.content_type, UNKNOWN_MEDIA_TYPE);
        }
        assert_eq!(content_disposition(true, "a/b.png"), "inline");
        assert_eq!(
            content_disposition(false, "design/logo final.svg"),
            "attachment; filename=\"logo final.svg\"; filename*=UTF-8''logo%20final.svg"
        );
        assert_eq!(
            content_disposition(false, "Ünï\"x.zip"),
            "attachment; filename=\"_n__x.zip\"; filename*=UTF-8''%C3%9Cn%C3%AF%22x.zip"
        );
    }

    #[test]
    fn facts_are_bounded_by_kind() {
        let ok = |k, f: Facts| check_facts(k, &f).is_ok();
        let pic = Facts {
            width: Some(1_200),
            height: Some(800),
            ..Facts::default()
        };
        assert!(ok(FileKind::Picture, pic));
        assert!(ok(FileKind::Video, pic));
        assert!(!ok(FileKind::Pdf, pic));
        assert!(ok(FileKind::Other, Facts::default()));
        assert!(!ok(
            FileKind::Picture,
            Facts {
                height: None,
                ..pic
            }
        ));
        assert!(!ok(
            FileKind::Picture,
            Facts {
                width: Some(0),
                ..pic
            }
        ));
        assert!(ok(
            FileKind::Picture,
            Facts {
                width: Some(FACT_MAX_SIDE),
                ..pic
            }
        ));
        assert!(!ok(
            FileKind::Picture,
            Facts {
                width: Some(FACT_MAX_SIDE + 1),
                ..pic
            }
        ));
        let long = |d| Facts {
            duration_ms: Some(d),
            ..Facts::default()
        };
        assert!(ok(FileKind::Sound, long(0)));
        assert!(ok(FileKind::Video, long(FACT_MAX_DURATION.0)));
        assert!(!ok(FileKind::Sound, long(FACT_MAX_DURATION.0 + 1)));
        assert!(!ok(FileKind::Sound, long(-1)));
        assert!(!ok(FileKind::Picture, long(10)));
        let pages = |p| Facts {
            pages: Some(p),
            ..Facts::default()
        };
        assert!(ok(FileKind::Pdf, pages(1)));
        assert!(ok(FileKind::Pdf, pages(FACT_MAX_PAGES)));
        assert!(!ok(FileKind::Pdf, pages(0)));
        assert!(!ok(FileKind::Pdf, pages(FACT_MAX_PAGES + 1)));
        assert!(!ok(FileKind::Text, pages(3)));
        assert_eq!(
            check_facts(FileKind::Text, &pages(3)).unwrap_err().code,
            Code::BadInput
        );
    }

    #[test]
    fn facts_read_as_one_line() {
        let pic = Facts {
            width: Some(1_200),
            height: Some(800),
            ..Facts::default()
        };
        assert_eq!(
            facts_line(FileKind::Picture, "image/png", 2_411_725, &pic),
            "Picture, image/png, 1200 × 800 pixels, 2.3 MiB."
        );
        let video = Facts {
            duration_ms: Some(192_000),
            ..pic
        };
        assert_eq!(
            facts_line(FileKind::Video, "video/mp4", 430_000_000, &video),
            "Video, video/mp4, 1200 × 800 pixels, 3 min 12 s, 410 MiB."
        );
        let pdf = Facts {
            pages: Some(1),
            ..Facts::default()
        };
        assert_eq!(
            facts_line(FileKind::Pdf, "application/pdf", 900, &pdf),
            "PDF, application/pdf, 1 page, 900 bytes."
        );
        assert_eq!(duration_words(12_400), "12 s");
        assert_eq!(duration_words(3_725_000), "1 h 02 min");
        assert_eq!(
            not_text_line(
                FileKind::Archive,
                "application/zip",
                2_048,
                &Facts::default()
            ),
            "This file isn't text: Archive, application/zip, 2.0 KiB. Use sync_file_look to see it."
        );
    }

    #[test]
    fn previews_of_pictures_only_in_this_build() {
        assert_eq!(PreviewSize::Large.long_side(), 1_568);
        assert_eq!(PreviewSize::Small.long_side(), 256);
        for m in PREVIEW_SOURCES {
            assert_eq!(previews_for(FileKind::Picture, m), PreviewSize::ALL);
            assert_eq!(
                first_preview_state(FileKind::Picture, m),
                PreviewState::Waiting
            );
        }
        assert_eq!(previews_for(FileKind::Picture, "image/png; x=1").len(), 2);
        for (k, m) in [
            (FileKind::Picture, SVG_MEDIA_TYPE),
            (FileKind::Picture, "image/heic"),
            (FileKind::Video, "video/mp4"),
            (FileKind::Pdf, "application/pdf"),
            (FileKind::Sound, "audio/mpeg"),
            (FileKind::Text, TEXT_MEDIA_TYPE),
        ] {
            assert!(previews_for(k, m).is_empty(), "{m}");
            assert_eq!(first_preview_state(k, m), PreviewState::None);
        }
        assert_eq!(
            preview_dimensions(4_000, 3_000, PreviewSize::Large),
            (1_568, 1_176)
        );
        assert_eq!(
            preview_dimensions(3_000, 4_000, PreviewSize::Small),
            (192, 256)
        );
        assert_eq!(preview_dimensions(100, 50, PreviewSize::Large), (100, 50));
        assert_eq!(preview_dimensions(100_000, 1, PreviewSize::Small), (256, 1));
        assert!(may_make_previews(8_000, 6_000, 30_000_000));
        assert!(!may_make_previews(20_000, 20_000, 30_000_000));
        assert!(!may_make_previews(100, 100, PREVIEW_SOURCE_MAX_BYTES + 1));
        assert!(!may_make_previews(0, 100, 10));
    }

    #[test]
    fn a_preview_is_a_small_jpeg() {
        let jpeg = [0xFF, 0xD8, 0xFF, 0xDB];
        assert!(check_preview(PreviewSize::Large, 300_000, &jpeg).is_ok());
        assert!(check_preview(PreviewSize::Small, 65_536, &jpeg).is_ok());
        assert!(check_preview(PreviewSize::Small, 65_537, &jpeg).is_err());
        assert!(check_preview(PreviewSize::Large, 0, &jpeg).is_err());
        assert_eq!(
            check_preview(PreviewSize::Large, 10, b"\x89PNG\r\n\x1a\n")
                .unwrap_err()
                .code,
            Code::BadInput
        );
        assert_eq!(sniff(&jpeg).media_type, PREVIEW_MEDIA_TYPE);
    }

    #[test]
    fn every_state_and_move_of_previews_is_decided() {
        use PreviewState as S;
        for &from in S::ALL {
            for mv in [PreviewMove::Made, PreviewMove::Failed] {
                let got = preview_step(from, mv);
                let want = match (from, mv) {
                    (S::None, _) => None,
                    (_, PreviewMove::Made) => Some(S::Ready),
                    (S::Ready, PreviewMove::Failed) => None,
                    (_, PreviewMove::Failed) => Some(S::Failed),
                };
                match want {
                    Some(s) => assert_eq!(got, Ok(s), "{from} {mv:?}"),
                    None => assert_eq!(got.unwrap_err().code, Code::WrongState, "{from} {mv:?}"),
                }
            }
            assert_eq!(wants_previews(from), matches!(from, S::Waiting | S::Failed));
        }
        assert_eq!(may_send_previews(S::Waiting), Ok(true));
        assert_eq!(may_send_previews(S::Failed), Ok(true));
        assert_eq!(may_send_previews(S::Ready), Ok(false));
        assert!(may_send_previews(S::None).is_err());
    }
}
