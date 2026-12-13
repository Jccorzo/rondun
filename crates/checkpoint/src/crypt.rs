//! Encrypting a checkpoint's files before the core uploads them (plan 01, section 6,
//! "Encryption"). Written new for the client; nothing comes from the server's code.
//!
//! The server makes one data key per checkpoint and gives it to the machine. Each file is
//! encrypted with ChaCha20-Poly1305 under that key, with the file's name as associated data, so
//! a file can't be passed off as another of the same checkpoint.
//!
//! The nonce is derived from the file's name and the SHA-256 of its content. A key never sees
//! two different contents under one nonce, and a retried upload of the same file gives the same
//! bytes, so no random source is needed. The server can read the files, since it holds the keys:
//! this is not end-to-end encryption.
//!
//! Format: `ASC1` (4 bytes), the 12-byte nonce, then the ciphertext with its 16-byte tag.

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use sha2::Digest;

const MAGIC: &[u8; 4] = b"ASC1";

/// A checkpoint's data key: 32 bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct DataKey([u8; 32]);

impl std::fmt::Debug for DataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DataKey(…)")
    }
}

/// Encryption or decryption failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CryptError {
    /// The key isn't 32 bytes of base64.
    BadKey,
    /// The data isn't in this format, or was changed, or belongs to another name or key.
    Refused,
}

impl std::fmt::Display for CryptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CryptError::BadKey => "the data key is not 32 bytes of base64",
            CryptError::Refused => "the file can't be opened with this key and name",
        })
    }
}

impl std::error::Error for CryptError {}

impl DataKey {
    pub fn from_bytes(bytes: [u8; 32]) -> DataKey {
        DataKey(bytes)
    }

    /// The key as the server sends it (`CheckpointBeginAnswer`'s data key, base64).
    pub fn from_base64(text: &str) -> Result<DataKey, CryptError> {
        let bytes = base64_decode(text.trim()).ok_or(CryptError::BadKey)?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| CryptError::BadKey)?;
        Ok(DataKey(arr))
    }

    fn cipher(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new(&self.0.into())
    }
}

fn nonce(name: &str, plaintext: &[u8]) -> [u8; 12] {
    let content = sha2::Sha256::digest(plaintext);
    let mut h = sha2::Sha256::new();
    h.update(b"agent-sync checkpoint nonce\0");
    h.update(name.as_bytes());
    h.update([0]);
    h.update(content);
    let d = h.finalize();
    let mut n = [0u8; 12];
    n.copy_from_slice(&d[..12]);
    n
}

/// Encrypts one file of a checkpoint. `name` is its name in the manifest.
pub fn encrypt(key: &DataKey, name: &str, plaintext: &[u8]) -> Vec<u8> {
    let n = nonce(name, plaintext);
    let sealed = key
        .cipher()
        .encrypt(
            &n.into(),
            Payload {
                msg: plaintext,
                aad: name.as_bytes(),
            },
        )
        .expect("ChaCha20-Poly1305 encrypts any length a file here has");
    let mut out = Vec::with_capacity(4 + 12 + sealed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&n);
    out.extend_from_slice(&sealed);
    out
}

/// Decrypts one file of a checkpoint.
pub fn decrypt(key: &DataKey, name: &str, data: &[u8]) -> Result<Vec<u8>, CryptError> {
    if data.len() < 4 + 12 + 16 || &data[..4] != MAGIC {
        return Err(CryptError::Refused);
    }
    let mut n = [0u8; 12];
    n.copy_from_slice(&data[4..16]);
    key.cipher()
        .decrypt(
            &n.into(),
            Payload {
                msg: &data[16..],
                aad: name.as_bytes(),
            },
        )
        .map_err(|_| CryptError::Refused)
}

/// Standard base64, with or without padding.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: u8) -> DataKey {
        DataKey::from_bytes([b; 32])
    }

    #[test]
    fn a_file_opens_only_with_its_key_and_name() {
        let k = key(7);
        let data = encrypt(&k, "code.bundle", b"some code");
        assert_eq!(decrypt(&k, "code.bundle", &data).unwrap(), b"some code");
        assert_eq!(
            decrypt(&key(8), "code.bundle", &data),
            Err(CryptError::Refused)
        );
        assert_eq!(
            decrypt(&k, "conversation.md", &data),
            Err(CryptError::Refused)
        );
        let mut changed = data.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        assert_eq!(
            decrypt(&k, "code.bundle", &changed),
            Err(CryptError::Refused)
        );
        assert!(!data.windows(9).any(|w| w == b"some code"));
    }

    #[test]
    fn a_retry_gives_the_same_bytes_and_other_content_another_nonce() {
        let k = key(1);
        assert_eq!(encrypt(&k, "a", b"x"), encrypt(&k, "a", b"x"));
        assert_ne!(encrypt(&k, "a", b"x")[4..16], encrypt(&k, "a", b"y")[4..16]);
    }

    #[test]
    fn keys_come_as_base64() {
        // 32 bytes of 0xff.
        let text = "//////////////////////////////////////////8=";
        assert_eq!(DataKey::from_base64(text).unwrap(), key(0xff));
        assert_eq!(DataKey::from_base64("abc"), Err(CryptError::BadKey));
        assert_eq!(DataKey::from_base64("a b"), Err(CryptError::BadKey));
    }
}
