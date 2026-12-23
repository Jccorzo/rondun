//! Secrets: the machine token and keys (plan 05, 9.1). One trait, [`Secrets`], with the
//! system's store behind it: the Keychain on macOS, Credential Manager on Windows, the Secret
//! Service on Linux. Where the system has none (servers, WSL), and in tests, a folder of `0600`
//! files ([`FileSecrets`]); `doctor` says which is used ([`Secrets::place`]).

use crate::Folders;
use std::fmt;
use std::path::PathBuf;

/// Where secrets are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Keychain,
    CredentialManager,
    SecretService,
    /// Files only this user can read, in the data folder.
    File,
}

/// Why a secret couldn't be read, written or deleted.
#[derive(Debug)]
pub enum SecretError {
    /// Names are 1 to 64 of `a-z 0-9 . _ -`.
    BadName(String),
    /// The person, or the system for them, didn't let rondun have it: asking again shows them the
    /// question again.
    Refused(String),
    /// The store failed; the text says which and why.
    Store(String),
    Io(std::io::Error),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretError::BadName(n) => write!(f, "`{n}` is not a secret's name"),
            SecretError::Refused(s) | SecretError::Store(s) => f.write_str(s),
            SecretError::Io(e) => write!(f, "secret file: {e}"),
        }
    }
}

impl std::error::Error for SecretError {}

impl From<std::io::Error> for SecretError {
    fn from(e: std::io::Error) -> Self {
        SecretError::Io(e)
    }
}

/// A place for secrets, by name.
pub trait Secrets {
    fn place(&self) -> Place;
    /// The secret, or `None` when there is none by that name.
    fn get(&self, name: &str) -> Result<Option<String>, SecretError>;
    /// Stores the secret, replacing one of the same name.
    fn set(&self, name: &str, value: &str) -> Result<(), SecretError>;
    /// Removes the secret. Whether there was one.
    fn delete(&self, name: &str) -> Result<bool, SecretError>;
}

pub(crate) fn check_name(name: &str) -> Result<(), SecretError> {
    let ok = (1..=64).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(SecretError::BadName(name.to_owned()))
    }
}

/// The variable that chooses where secrets are kept. Unset or empty: the system's store.
/// `file`: [`FileSecrets`] in [`Folders::secrets`], `0600` files only this user can read. It is
/// for tests and for a second copy on one machine (with `RONDUN_HOME`), so the two don't
/// share the Keychain's machine token. Any other value is an error.
pub const SECRETS_VARIABLE: &str = "RONDUN_SECRETS";

/// The system's store, or [`FileSecrets`] in [`Folders::secrets`] when it has none or when
/// [`SECRETS_VARIABLE`] is `file`. An unknown value of the variable is an error, never a
/// silent fallback to the other place.
pub fn system(folders: &Folders) -> Result<Box<dyn Secrets + Send + Sync>, SecretError> {
    let choice = std::env::var_os(SECRETS_VARIABLE);
    let choice = match &choice {
        None => None,
        Some(v) => Some(
            v.to_str()
                .ok_or_else(|| SecretError::Store(format!("{SECRETS_VARIABLE} isn't text")))?,
        ),
    };
    choose(choice, folders, crate::sys::system_secrets)
}

/// [`system`]'s decision, given the variable's value and the system's store.
fn choose(
    choice: Option<&str>,
    folders: &Folders,
    system: impl FnOnce() -> Option<Box<dyn Secrets + Send + Sync>>,
) -> Result<Box<dyn Secrets + Send + Sync>, SecretError> {
    match choice {
        None | Some("") => {
            Ok(system().unwrap_or_else(|| Box::new(FileSecrets::new(folders.secrets()))))
        }
        Some("file") => Ok(Box::new(FileSecrets::new(folders.secrets()))),
        Some(other) => Err(SecretError::Store(format!(
            "{SECRETS_VARIABLE}={other:?}: the only value is `file` (or leave it unset)"
        ))),
    }
}

/// One file per secret, mode `0600`, in a `0700` folder, each written whole.
#[derive(Clone, Debug)]
pub struct FileSecrets {
    dir: PathBuf,
}

impl FileSecrets {
    pub fn new(dir: PathBuf) -> FileSecrets {
        FileSecrets { dir }
    }
}

impl Secrets for FileSecrets {
    fn place(&self) -> Place {
        Place::File
    }

    fn get(&self, name: &str) -> Result<Option<String>, SecretError> {
        check_name(name)?;
        match std::fs::read_to_string(self.dir.join(name)) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        check_name(name)?;
        crate::make_private_dir(&self.dir)?;
        crate::replace_private_file(&self.dir.join(name), value.as_bytes())?;
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        check_name(name)?;
        match std::fs::remove_file(self.dir.join(name)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn file_secrets_round_trip() {
        let dir = TestDir::new("secrets");
        let s = FileSecrets::new(dir.path().join("secrets"));
        assert_eq!(s.get("machine-token").unwrap(), None);
        s.set("machine-token", "abc").unwrap();
        s.set("machine-token", "def").unwrap();
        assert_eq!(s.get("machine-token").unwrap().as_deref(), Some("def"));
        assert!(s.delete("machine-token").unwrap());
        assert!(!s.delete("machine-token").unwrap());
        assert_eq!(s.place(), Place::File);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            s.set("k", "v").unwrap();
            let mode = std::fs::metadata(dir.path().join("secrets/k"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn names_that_could_escape_the_folder_are_refused() {
        let dir = TestDir::new("secret-names");
        let s = FileSecrets::new(dir.path().to_owned());
        for bad in ["", "../x", "a/b", ".hidden", "Upper", &"x".repeat(65)] {
            assert!(
                matches!(s.set(bad, "v"), Err(SecretError::BadName(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_variable_picks_files_and_refuses_unknown_values() {
        let dir = TestDir::new("secrets-choice");
        let vars = crate::Vars {
            rondun_home: Some(dir.path().to_owned()),
            home: Some(dir.path().to_owned()),
            // Windows names the core's pipe after the user.
            user_id: Some("S-1-5-21-1-2-3-1001".into()),
            ..crate::Vars::default()
        };
        let folders = Folders::resolve(crate::Os::current(), &vars).unwrap();
        let never = || -> Option<Box<dyn Secrets + Send + Sync>> {
            panic!("the system's store isn't asked when `file` is chosen")
        };
        assert_eq!(
            choose(Some("file"), &folders, never).unwrap().place(),
            Place::File
        );
        // No system store: files.
        assert_eq!(
            choose(None, &folders, || None).unwrap().place(),
            Place::File
        );
        assert_eq!(
            choose(Some(""), &folders, || None).unwrap().place(),
            Place::File
        );
        for bad in ["keychain", "File", "files", "0"] {
            assert!(
                matches!(
                    choose(Some(bad), &folders, || None),
                    Err(SecretError::Store(_))
                ),
                "{bad}"
            );
        }
    }

    /// Writes to the person's real secret store, so it runs only when asked:
    /// `cargo test -p platform -- --ignored system_store`.
    #[test]
    #[ignore = "uses the real Keychain, Credential Manager or Secret Service"]
    fn system_store_round_trip() {
        let Some(s) = crate::sys::system_secrets() else {
            return;
        };
        let name = format!("test-{}", std::process::id());
        s.set(&name, "v1").unwrap();
        assert_eq!(s.get(&name).unwrap().as_deref(), Some("v1"));
        assert!(s.delete(&name).unwrap());
        assert_eq!(s.get(&name).unwrap(), None);
    }
}
