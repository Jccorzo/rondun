//! Everything that differs by operating system, and nothing else (06, section 2.1).
//!
//! This is the only crate outside `desktop/` that may use `cfg(target_os = …)`, `cfg(windows)`
//! or `cfg(unix)`; `cargo xtask scopes --check` refuses them anywhere else. That keeps a pass of
//! the other crates on one system valid for all three.
//!
//! What it gives (plan 01, section 2 "Storage" and 4.3; plan 05, section 9.1):
//!
//! - [`Folders`]: where the store, the command, the socket and the locks live on each system;
//! - [`replace_file`], [`edit_file`] and [`FileLock`]: files written whole, under a lock, with
//!   the Windows retry for a busy file; [`long_path`] for paths past Windows' old limit;
//! - [`CoreLock`]: one core per person;
//! - [`socket`]: the core's Unix socket, or its named pipe open to this user only;
//! - [`secrets`]: Keychain, Credential Manager or Secret Service, with a file in their place;
//! - [`spawn_detached`]: a short process that outlives the hook that started it, with no window;
//! - [`hardware_id`]: the machine's own id, to notice a cloned disk;
//! - [`login`]: starting the desktop app at login;
//! - [`replace_program`], [`ProgramUpdate`] and [`finish_update`]: a new version of a program
//!   put in place while copies of it run, a running `.exe` included;
//! - [`AppBundle`]: a new copy of the macOS app swapped in whole, never leaving its path empty;
//!   [`relaunch_after_exit`] opens it once the old one has quit; [`stop_core`] asks the core
//!   to stop so a newer command can start;
//! - [`utc_offset_minutes`]: the local wall clock's offset from UTC at a moment.

mod bundle;
pub mod fence;
mod files;
mod folders;
pub mod login;
mod machine;
mod process;
mod program;
pub mod secrets;
pub mod socket;
mod sys;
mod time;

pub use bundle::{AppBundle, Finished, bundle_version, relaunch_after_exit};
pub use files::{
    CoreLock, CoreStop, FileLock, canonical_path, changed_at_ns, device_of, edit_file, file_number,
    is_busy, is_executable, is_private, long_path, make_link, make_private_dir, make_runnable,
    move_file, remove_file_if, remove_tree, rename_letter_case, replace_file, replace_file_if,
    replace_file_with, replace_private_file, set_executable, stop_core,
};
pub use folders::{Folders, Os, Vars};
pub use machine::hardware_id;
pub use process::{
    Above, ProcessInfo, ProcessSignal, StopOutcome, SystemSession, above, ancestors, is_batch_file,
    process_info, program_file_names, spawn_detached, stop_process, tool_process,
};
pub use program::{ProgramUpdate, finish_update, replace_program};
pub use socket::CoreAddress;
pub use time::utc_offset_minutes;

/// The folder name rondun uses under each system's data folder.
pub const APP_FOLDER: &str = "rondun";

/// The variable that moves every folder of rondun under one folder, for tests and for a
/// second copy on one machine. Not for people: the paths of plan 01 are the product's.
pub const HOME_VARIABLE: &str = "RONDUN_HOME";

#[cfg(test)]
pub(crate) mod test_dir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A new empty folder under the system's temporary folder, removed when dropped.
    pub struct TestDir(PathBuf);

    impl TestDir {
        pub fn new(name: &str) -> TestDir {
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            // Short, so a socket path inside stays under the 104-byte limit of macOS.
            let path = std::env::temp_dir().join(format!("as-{name}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TestDir(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_folder_name_is_the_product_name() {
        assert_eq!(super::APP_FOLDER, "rondun");
    }
}
