//! Everything that differs by operating system, and nothing else (06, section 2.1).
//!
//! This is the only crate outside `desktop/` that may use `cfg(target_os = …)`, `cfg(windows)`
//! or `cfg(unix)`; `cargo xtask scopes --check` refuses them anywhere else. That keeps a pass of
//! the other crates on one system valid for all three.
//!
//! To come (milestone M1 and later, plan 01 section 4.3 and 05 section 9.1): the store folder,
//! the command's folder, the core's address (Unix socket or named pipe), the one-core lock,
//! `replace_file` with the Windows retry, secrets (Keychain, Credential Manager, Secret
//! Service), the machine's hardware id, and starting a detached process.

/// The folder name agent-sync uses under each system's data folder.
pub const APP_FOLDER: &str = "agent-sync";

#[cfg(test)]
mod tests {
    #[test]
    fn the_folder_name_is_the_product_name() {
        assert_eq!(super::APP_FOLDER, "agent-sync");
    }
}
