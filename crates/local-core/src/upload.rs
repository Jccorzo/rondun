//! Uploading a checkpoint to the team, encrypted, and reading a teammate's back (plan 01, 3.7
//! and 6).
//!
//! 1. `PUT …/sessions/{session}/checkpoints/{seq}` with the manifest's hash, the facts and each
//!    file's name, size and hash; the answer has an upload link per file and the data key.
//! 2. Each file is encrypted with that key (`checkpoint::crypt`) and sent to its link.
//! 3. `POST …/commit`: the server checks each file is there with its size; the checkpoint is
//!    `stored`.
//!
//! Every step can be repeated: the same manifest gets the same answer, and the same file
//! encrypts to the same bytes (the nonce comes from the name and the content). So a crash or a
//! lost connection at any step is mended by running the whole upload again.

use crate::net::{Reply, Server};
use api::requests::{
    CheckpointBegin, CheckpointBeginAnswer, CheckpointCommit, CheckpointFile, ItemCheckpointAnswer,
    One,
};
use api::views::CheckpointView;
use api::{ErrorBody, ItemId, SessionId, Word};
use checkpoint::crypt::{self, DataKey};
use rules::checkpoint::CheckpointMode;
use sha2::Digest;

/// The bytes `checkpoint::crypt::encrypt` adds to a file: a 4-byte mark, a 12-byte nonce and a
/// 16-byte tag. The sizes sent at the begin are of the encrypted files, which is what the
/// server finds in its bucket.
pub const SEALED_OVERHEAD: i64 = 32;

/// One file of a checkpoint, before encryption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// A checkpoint to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub session: SessionId,
    pub seq: i64,
    pub item: Option<ItemId>,
    pub mode: CheckpointMode,
    pub base_sha: String,
    pub facts: serde_json::Value,
    pub files: Vec<PlainFile>,
}

/// Why an upload or a download stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum TransferError {
    /// The server refused (`session_over`, `id_reused`, a commit with missing files).
    Refused(Box<ErrorBody>),
    /// No answer, a failed upload, or a file that can't be read: run it again later.
    NoAnswer(String),
    /// A downloaded file doesn't open with the key: it was changed or belongs elsewhere.
    Damaged(String),
}

fn sha256_hex(bytes: &[u8]) -> String {
    checkpoint::capture::hex(&sha2::Sha256::digest(bytes))
}

/// The manifest: each file's name, size and SHA-256 before encryption, sorted by name, one per
/// line. Its hash names the checkpoint's content: the same files give the same hash.
pub fn manifest(files: &[PlainFile]) -> String {
    let mut lines: Vec<String> = files
        .iter()
        .map(|f| format!("{} {} {}", sha256_hex(&f.bytes), f.bytes.len(), f.name))
        .collect();
    lines.sort_by(|a, b| a.split(' ').nth(2).cmp(&b.split(' ').nth(2)));
    lines.join("\n")
}

fn refusal<T>(reply: Reply<T>) -> TransferError {
    match reply {
        Reply::Refused { body, .. } | Reply::NotMember(body) | Reply::UpdateRequired(body) => {
            TransferError::Refused(Box::new(body))
        }
        Reply::SignedOut => TransferError::NoAnswer("signed out".into()),
        Reply::NoAnswer(why) => TransferError::NoAnswer(why),
        Reply::Done { .. } => TransferError::NoAnswer("unexpected answer".into()),
    }
}

/// Sends a checkpoint: begin, encrypted files, commit. Returns the stored checkpoint.
pub async fn upload(
    server: &Server,
    team: &str,
    repository: &str,
    c: &Outgoing,
) -> Result<CheckpointView, TransferError> {
    let manifest_sha256 = sha256_hex(manifest(&c.files).as_bytes());
    let begin = CheckpointBegin {
        item: c.item.clone(),
        manifest_sha256: manifest_sha256.clone(),
        mode: Word(c.mode),
        base_sha: c.base_sha.clone(),
        facts: c.facts.clone(),
        files: c
            .files
            .iter()
            .map(|f| CheckpointFile {
                name: f.name.clone(),
                size: f.bytes.len() as i64 + SEALED_OVERHEAD,
                sha256: sha256_hex(&f.bytes),
            })
            .collect(),
    };
    let seq = c.seq.to_string();
    let params = [team, repository, c.session.as_str(), seq.as_str()];
    let begun: CheckpointBeginAnswer = match server
        .route("checkpoint_begin", &params, None, Some(&begin))
        .await
    {
        Reply::Done { answer, .. } => answer,
        other => return Err(refusal(other)),
    };
    let key = DataKey::from_base64(&begun.data_key)
        .map_err(|e| TransferError::NoAnswer(format!("data key: {e}")))?;
    for link in &begun.uploads {
        let Some(file) = c.files.iter().find(|f| f.name == link.name) else {
            return Err(TransferError::NoAnswer(format!(
                "the server asked for {}, which isn't in this checkpoint",
                link.name
            )));
        };
        let sealed = crypt::encrypt(&key, &file.name, &file.bytes);
        server
            .put_bytes(&link.url, sealed)
            .await
            .map_err(TransferError::NoAnswer)?;
    }
    let commit = CheckpointCommit { manifest_sha256 };
    match server
        .route::<_, One<CheckpointView>>("checkpoint_commit", &params, None, Some(&commit))
        .await
    {
        Reply::Done { answer, .. } => Ok(answer.view),
        other => Err(refusal(other)),
    }
}

/// A teammate's checkpoint, opened.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub checkpoint: CheckpointView,
    pub facts: serde_json::Value,
    pub files: Vec<PlainFile>,
}

/// Reads the newest readable checkpoint of an item and opens its files. `None`: there is none.
pub async fn download(
    server: &Server,
    team: &str,
    repository: &str,
    item: &ItemId,
) -> Result<Option<Incoming>, TransferError> {
    let answer: ItemCheckpointAnswer = match server
        .route::<(), _>(
            "item_checkpoint",
            &[team, repository, item.as_str()],
            None,
            None,
        )
        .await
    {
        Reply::Done { answer, .. } => answer,
        other => return Err(refusal(other)),
    };
    let (Some(checkpoint), Some(key)) = (answer.checkpoint, answer.data_key) else {
        return Ok(None);
    };
    let key = DataKey::from_base64(&key)
        .map_err(|e| TransferError::NoAnswer(format!("data key: {e}")))?;
    let mut files = Vec::new();
    for link in &answer.downloads {
        let sealed = server
            .get_bytes(&link.url)
            .await
            .map_err(TransferError::NoAnswer)?;
        let bytes = crypt::decrypt(&key, &link.name, &sealed)
            .map_err(|e| TransferError::Damaged(format!("{}: {e}", link.name)))?;
        files.push(PlainFile {
            name: link.name.clone(),
            bytes,
        });
    }
    Ok(Some(Incoming {
        checkpoint,
        facts: answer.facts.unwrap_or(serde_json::Value::Null),
        files,
    }))
}
