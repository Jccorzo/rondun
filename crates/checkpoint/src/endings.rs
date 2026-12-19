//! A restored file has the bytes that were saved, whatever the machine's git settings.
//!
//! A checkpoint's blobs are what `git add` makes of the files, so they compare well with the
//! base commit: with `core.autocrlf=true` (Git for Windows' default) a file saved with CRLF is
//! stored with LF. A checkout turns LF into CRLF again on such a machine, which also changes a
//! file that was saved with LF, as agents often write them. So the checkpoint's commit lists,
//! for each changed file, how its saved bytes come from its blob:
//!
//! - `eol stored <path>`: the saved bytes are the blob's;
//! - `eol crlf <path>`: the saved bytes are the blob with every LF written as CRLF.
//!
//! A file whose saved bytes are neither (a filter such as Git LFS, an encoding, mixed line
//! endings) isn't listed and comes back as the machine's checkout writes it.
//!
//! After a restore writes the checkpoint's files, [`put_back`] writes each listed file's saved
//! bytes, then keeps them only where this machine's git reads them as the same blob
//! (`git hash-object`). So the same machine, or one with the same settings, gets the bytes that
//! were saved, and git shows nothing more changed than before; a machine whose git would read
//! them as different content (a teammate's without `core.autocrlf`, given CRLF) keeps git's own
//! checkout of the blob. The person's config and files are never changed.

use crate::capture::{CaptureError, FILE_LIMIT};
use crate::git::{Env, Repo};
use std::io::Read;

const STORED: &str = "eol stored ";
const CRLF: &str = "eol crlf ";

/// The lines for the checkpoint commit's message, one per file of `paths` (changed, not deleted)
/// whose saved bytes are its blob, or its blob with CRLF.
pub(crate) fn lines(repo: &Repo, env: &Env, paths: &[&str]) -> Result<String, CaptureError> {
    let paths: Vec<&str> = paths
        .iter()
        .copied()
        .filter(|p| !p.contains('\n') && !p.is_empty())
        .filter(|p| {
            std::fs::symlink_metadata(repo.top.join(p))
                .is_ok_and(|m| m.is_file() && m.len() <= FILE_LIMIT)
        })
        .collect();
    let names: Vec<String> = paths.iter().map(|p| format!(":{p}")).collect();
    let blobs = blobs(repo, env, &names)?;
    let mut out = String::new();
    for (path, blob) in paths.iter().zip(blobs) {
        let Some((_, blob)) = blob else { continue };
        let Ok(saved) = std::fs::read(repo.top.join(path)) else {
            continue;
        };
        if saved == blob {
            out.push_str(&format!("{STORED}{path}\n"));
        } else if all_crlf(&saved) && lf_of(&saved) == blob {
            out.push_str(&format!("{CRLF}{path}\n"));
        }
    }
    Ok(out)
}

/// Writes back the saved bytes of the files the checkpoint `commit` lists, in `repo`'s work tree,
/// just after a restore wrote its files; see the module's words.
pub(crate) fn put_back(repo: &Repo, commit: &str) -> Result<(), CaptureError> {
    let env = Env::default();
    let raw = repo.git(&env, &["cat-file", "commit", commit])?;
    let raw = String::from_utf8_lossy(&raw);
    let message = raw.split_once("\n\n").map(|(_, m)| m).unwrap_or("");
    let listed: Vec<(bool, &str)> = message
        .lines()
        .filter_map(|l| {
            l.strip_prefix(CRLF)
                .map(|p| (true, p))
                .or_else(|| l.strip_prefix(STORED).map(|p| (false, p)))
        })
        .collect();
    if listed.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = listed
        .iter()
        .map(|(_, p)| format!("{commit}:{p}"))
        .collect();
    let blobs = blobs(repo, &env, &names)?;
    // (path, the bytes git wrote, the blob's id)
    let mut written: Vec<(&str, Vec<u8>, String)> = Vec::new();
    for ((crlf, path), blob) in listed.iter().zip(blobs) {
        let Some((oid, blob)) = blob else { continue };
        let file = repo.top.join(path);
        if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let saved = if *crlf { crlf_of(&blob) } else { blob };
        let now = std::fs::read(&file)?;
        if now == saved {
            continue;
        }
        platform::replace_file(&file, &saved)?;
        written.push((path, now, oid));
    }
    if written.is_empty() {
        return Ok(());
    }
    let input: String = written.iter().map(|(p, _, _)| format!("{p}\n")).collect();
    let read = repo.git_input(&env, &["hash-object", "--stdin-paths"], input.as_bytes())?;
    let read = String::from_utf8_lossy(&read);
    let mut ids = read.lines();
    for (path, before, oid) in &written {
        if ids.next().map(str::trim) != Some(oid.as_str()) {
            // This machine's git reads the saved bytes as other content: keep its checkout.
            platform::replace_file(&repo.top.join(path), before)?;
        }
    }
    Ok(())
}

/// A blob's id and bytes.
type Blob = (String, Vec<u8>);

/// Each object of `names` (`cat-file --batch` names), with its id, or `None` when it is missing
/// or isn't a blob.
fn blobs(repo: &Repo, env: &Env, names: &[String]) -> Result<Vec<Option<Blob>>, CaptureError> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let input: String = names.iter().map(|n| format!("{n}\n")).collect();
    let data = repo.git_input(env, &["cat-file", "--batch"], input.as_bytes())?;
    let mut cursor = std::io::Cursor::new(data);
    let mut out = Vec::with_capacity(names.len());
    for _ in names {
        let mut header = Vec::new();
        let mut b = [0u8; 1];
        while cursor.read(&mut b)? == 1 && b[0] != b'\n' {
            header.push(b[0]);
        }
        let header = String::from_utf8_lossy(&header);
        let mut fields = header.split(' ');
        let (oid, kind, size) = (fields.next(), fields.next(), fields.next());
        let Some(size) = size.and_then(|s| s.parse::<usize>().ok()) else {
            // `<name> missing` (or `ambiguous`): nothing follows.
            out.push(None);
            continue;
        };
        let mut content = vec![0u8; size + 1];
        cursor.read_exact(&mut content)?;
        content.pop();
        out.push((kind == Some("blob")).then(|| (oid.unwrap_or_default().to_owned(), content)));
    }
    Ok(out)
}

/// Whether every LF of `bytes` follows a CR, and there is at least one.
fn all_crlf(bytes: &[u8]) -> bool {
    let mut any = false;
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            if i == 0 || bytes[i - 1] != b'\r' {
                return false;
            }
            any = true;
        }
    }
    any
}

/// `bytes` with each CRLF written as LF.
fn lf_of(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            continue;
        }
        out.push(*b);
    }
    out
}

/// `bytes` with each LF written as CRLF.
fn crlf_of(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 16);
    for b in bytes {
        if *b == b'\n' {
            out.push(b'\r');
        }
        out.push(*b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_endings_are_read_and_written() {
        assert!(all_crlf(b"a\r\nb\r\n"));
        assert!(!all_crlf(b"a\r\nb\n"));
        assert!(!all_crlf(b"no line"));
        assert!(!all_crlf(b"\n"));
        assert_eq!(lf_of(b"a\r\nb\r\n\r"), b"a\nb\n\r");
        assert_eq!(crlf_of(b"a\nb\n"), b"a\r\nb\r\n");
        assert_eq!(crlf_of(&lf_of(b"x\r\ny\r\n")), b"x\r\ny\r\n");
    }
}
