//! Why a store call failed.

use rules::Refusal;
use std::fmt;

#[derive(Debug)]
pub enum StoreError {
    /// `rules` refused the move: 409, 404, 400 and so on, with the sentence for the person.
    Refused(Refusal),
    /// The write lock wasn't free within [`crate::LOCK_WAIT`]. A hook spools its event.
    Busy,
    /// The file was written by a newer rondun, whose schema this one doesn't know.
    NewerSchema(i64),
    /// The file's schema has the number of one this rondun knows, and other tables: a build that
    /// was never released made it ([`crate::schema::RELEASED`]).
    OtherBuild(i64),
    /// A word in the file that this version doesn't know.
    UnknownWord(rules::UnknownWord),
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
}

impl StoreError {
    /// The refusal's code, when `rules` refused.
    pub fn code(&self) -> Option<rules::Code> {
        match self {
            StoreError::Refused(r) => Some(r.code),
            _ => None,
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Refused(r) => write!(f, "{}", r.message),
            StoreError::Busy => f.write_str("the local store is busy"),
            StoreError::NewerSchema(v) => write!(
                f,
                "the local store was written by a newer rondun (schema {v}); update rondun"
            ),
            StoreError::OtherBuild(v) => write!(
                f,
                "the local store was made by a test build of rondun (its schema {v} has other \
                 tables), so it is left as it is. Stop rondun, then put the newest copy from the \
                 {} folder beside it in its place, or move it away",
                crate::copies::FOLDER
            ),
            StoreError::UnknownWord(w) => write!(f, "local store: {w}"),
            StoreError::Sql(e) => write!(f, "local store: {e}"),
            StoreError::Io(e) => write!(f, "local store: {e}"),
            StoreError::Json(e) => write!(f, "local store: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<Refusal> for StoreError {
    fn from(r: Refusal) -> Self {
        StoreError::Refused(r)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                StoreError::Busy
            }
            _ => StoreError::Sql(e),
        }
    }
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Json(e)
    }
}

impl From<rules::UnknownWord> for StoreError {
    fn from(w: rules::UnknownWord) -> Self {
        StoreError::UnknownWord(w)
    }
}

/// Reads a word column into its `rules` type.
pub(crate) fn word<T: rules::ClosedList + std::str::FromStr<Err = rules::UnknownWord>>(
    text: &str,
) -> Result<T, StoreError> {
    Ok(text.parse::<T>()?)
}
