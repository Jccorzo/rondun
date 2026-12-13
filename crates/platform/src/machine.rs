//! The machine's own id (plan 01, "Cloned laptops"; plan 05, 9.1): stored beside the machine id,
//! so a database copied to a new machine is noticed at start. macOS: `IOPlatformUUID`. Windows:
//! `MachineGuid` from the registry. Linux: `/etc/machine-id`.

use std::io;

/// This machine's hardware id.
pub fn hardware_id() -> io::Result<String> {
    crate::sys::hardware_id()
}

/// The text in quotes after `"key" = ` in `ioreg`'s output.
#[allow(dead_code)]
pub(crate) fn quoted_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\" = \"");
    let start = text.find(&needle)? + needle.len();
    let end = text[start..].find('"')?;
    Some(text[start..start + end].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioreg_output_is_read() {
        let out =
            "  | \"IOPlatformSerialNumber\" = \"C02\"\n  | \"IOPlatformUUID\" = \"0A1B-2C\"\n";
        assert_eq!(
            quoted_value(out, "IOPlatformUUID").as_deref(),
            Some("0A1B-2C")
        );
        assert_eq!(quoted_value(out, "Nope"), None);
    }

    #[test]
    fn this_machine_has_an_id_and_it_is_stable() {
        let a = hardware_id().unwrap();
        assert!(!a.is_empty());
        assert_eq!(a, hardware_id().unwrap());
    }
}
