//! macOS: the Keychain and the hardware id.

use crate::secrets::{Place, SecretError, Secrets};
use std::io;

/// `IOPlatformUUID`, as `ioreg` prints it.
pub(crate) fn hardware_id() -> io::Result<String> {
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    crate::machine::quoted_value(&text, "IOPlatformUUID")
        .ok_or_else(|| io::Error::other("ioreg printed no IOPlatformUUID"))
}

/// Generic passwords in the login Keychain, service `agent-sync`, account = the secret's name.
pub(crate) struct SystemSecrets;

/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;

fn failed(e: security_framework::base::Error) -> SecretError {
    SecretError::Store(format!("Keychain: {e}"))
}

impl Secrets for SystemSecrets {
    fn place(&self) -> Place {
        Place::Keychain
    }

    fn get(&self, name: &str) -> Result<Option<String>, SecretError> {
        crate::secrets::check_name(name)?;
        match security_framework::passwords::get_generic_password(crate::APP_FOLDER, name) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| SecretError::Store("Keychain: the secret is not text".into())),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(failed(e)),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        crate::secrets::check_name(name)?;
        security_framework::passwords::set_generic_password(
            crate::APP_FOLDER,
            name,
            value.as_bytes(),
        )
        .map_err(failed)
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        crate::secrets::check_name(name)?;
        match security_framework::passwords::delete_generic_password(crate::APP_FOLDER, name) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == NOT_FOUND => Ok(false),
            Err(e) => Err(failed(e)),
        }
    }
}

/// The Keychain is always there on macOS.
pub(crate) fn system_secrets() -> Option<Box<dyn Secrets + Send + Sync>> {
    Some(Box::new(SystemSecrets))
}
