//! Where rondun keeps its files on each system (plan 01, section 2 "Storage"; plan 05, 9.1).
//!
//! | | macOS | Linux | Windows |
//! |---|---|---|---|
//! | data (`local.db`, `spool/`, …) | `~/Library/Application Support/rondun` | `$XDG_DATA_HOME/rondun`, else `~/.local/share/rondun` | `%LOCALAPPDATA%\rondun` |
//! | the command | `~/.rondun/bin/rondun` | the same | `%USERPROFILE%\.rondun\bin\rondun.exe` |
//! | run (socket, core lock) | `~/.rondun/run` | `$XDG_RUNTIME_DIR/rondun`, else `~/.rondun/run` | `%LOCALAPPDATA%\rondun\run` |
//! | the core's address | `run/core.sock` | `run/core.sock` | `\\.\pipe\rondun-<user SID>` |
//! | project files (plan 07, 5.1) | `~/rondun/projects` | the same | `%USERPROFILE%\rondun\projects` |
//!
//! The layout is a pure function of the system and its variables ([`Folders::resolve`]), so every
//! system's layout is tested on any of them. With [`crate::HOME_VARIABLE`] set, everything moves
//! under that one folder.

use crate::APP_FOLDER;
use crate::socket::CoreAddress;
use std::io;
use std::path::{Path, PathBuf};

/// The three systems rondun runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Linux,
    Windows,
}

impl Os {
    /// The system this was built for. Other Unix systems are treated as Linux.
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }

    /// The command's file name.
    pub fn command_name(self) -> &'static str {
        match self {
            Os::Windows => "rondun.exe",
            Os::MacOs | Os::Linux => "rondun",
        }
    }
}

/// The environment variables the layout reads, and the user's id for the pipe's name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vars {
    /// `HOME` on macOS and Linux, `USERPROFILE` on Windows.
    pub home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    /// `XDG_CONFIG_HOME`, for the autostart file ([`crate::login::LoginItem`]).
    pub xdg_config_home: Option<PathBuf>,
    pub xdg_runtime_dir: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    /// [`crate::HOME_VARIABLE`].
    pub rondun_home: Option<PathBuf>,
    /// The user's SID on Windows; unused elsewhere.
    pub user_id: Option<String>,
}

impl Vars {
    /// This process's variables.
    pub fn from_process() -> io::Result<Vars> {
        let os = Os::current();
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Ok(Vars {
            home: match os {
                Os::Windows => var("USERPROFILE"),
                Os::MacOs | Os::Linux => var("HOME"),
            },
            xdg_data_home: var("XDG_DATA_HOME"),
            xdg_config_home: var("XDG_CONFIG_HOME"),
            xdg_runtime_dir: var("XDG_RUNTIME_DIR"),
            local_app_data: var("LOCALAPPDATA"),
            rondun_home: var(crate::HOME_VARIABLE),
            user_id: match os {
                Os::Windows => Some(crate::sys::user_id()?),
                Os::MacOs | Os::Linux => None,
            },
        })
    }
}

/// Every folder and fixed file of rondun on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folders {
    os: Os,
    data: PathBuf,
    dot: PathBuf,
    run: PathBuf,
    projects: PathBuf,
    address: CoreAddress,
    app: Option<PathBuf>,
}

fn missing(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("rondun can't find its folders: {what} is not set"),
    )
}

/// An XDG variable counts only when it is an absolute path (the XDG base directory rules).
fn absolute(p: &Option<PathBuf>) -> Option<&Path> {
    p.as_deref()
        .filter(|p| p.is_absolute() || p.starts_with("/"))
}

/// FNV-1a, 64 bits: a short stable name for a folder, used in a pipe's name.
pub(crate) fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl Folders {
    /// This machine's folders, from this process's variables.
    pub fn from_env() -> io::Result<Folders> {
        Folders::resolve(Os::current(), &Vars::from_process()?)
    }

    /// The folders for `os` with `vars`. Pure: nothing is read or created.
    pub fn resolve(os: Os, vars: &Vars) -> io::Result<Folders> {
        // Where the installer puts the desktop app: in the home folder, whatever RONDUN_HOME
        // says, as install.sh does.
        let app = match os {
            Os::MacOs => vars
                .home
                .as_deref()
                .map(|h| h.join("Applications").join("rondun.app")),
            Os::Linux | Os::Windows => None,
        };
        if let Some(root) = &vars.rondun_home {
            let run = root.join("run");
            let address = match os {
                Os::Windows => {
                    let user = vars
                        .user_id
                        .as_deref()
                        .ok_or_else(|| missing("the user's id"))?;
                    let place = root.to_string_lossy();
                    CoreAddress::Pipe(format!(r"\\.\pipe\rondun-{user}-{:016x}", fnv(&place)))
                }
                Os::MacOs | Os::Linux => CoreAddress::Socket(run.join("core.sock")),
            };
            return Ok(Folders {
                os,
                data: root.join("data"),
                dot: root.clone(),
                run,
                projects: root.join("projects"),
                address,
                app,
            });
        }
        let home = vars.home.as_deref().ok_or_else(|| match os {
            Os::Windows => missing("USERPROFILE"),
            Os::MacOs | Os::Linux => missing("HOME"),
        })?;
        let dot = home.join(".rondun");
        // In the home folder itself: not ~/Documents or the Desktop (macOS asks for permission,
        // iCloud may sync them), not ~/Library (people don't look there), not inside OneDrive.
        let projects = home.join(APP_FOLDER).join("projects");
        match os {
            Os::MacOs => {
                let run = dot.join("run");
                Ok(Folders {
                    os,
                    data: home
                        .join("Library")
                        .join("Application Support")
                        .join(APP_FOLDER),
                    address: CoreAddress::Socket(run.join("core.sock")),
                    dot,
                    run,
                    projects,
                    app,
                })
            }
            Os::Linux => {
                let data = match absolute(&vars.xdg_data_home) {
                    Some(x) => x.join(APP_FOLDER),
                    None => home.join(".local").join("share").join(APP_FOLDER),
                };
                let run = match absolute(&vars.xdg_runtime_dir) {
                    Some(x) => x.join(APP_FOLDER),
                    None => dot.join("run"),
                };
                Ok(Folders {
                    os,
                    data,
                    address: CoreAddress::Socket(run.join("core.sock")),
                    dot,
                    run,
                    projects,
                    app,
                })
            }
            Os::Windows => {
                let local = vars
                    .local_app_data
                    .as_deref()
                    .ok_or_else(|| missing("LOCALAPPDATA"))?;
                let data = local.join(APP_FOLDER);
                let user = vars
                    .user_id
                    .as_deref()
                    .ok_or_else(|| missing("the user's id"))?;
                Ok(Folders {
                    os,
                    run: data.join("run"),
                    data,
                    address: CoreAddress::Pipe(format!(r"\\.\pipe\rondun-{user}")),
                    dot,
                    projects,
                    app,
                })
            }
        }
    }

    /// The system these folders are for.
    pub fn os(&self) -> Os {
        self.os
    }

    /// The data folder: `local.db`, checkpoints, `spool/`, `backups/`. Private to the user.
    pub fn data(&self) -> &Path {
        &self.data
    }

    /// Events the database couldn't take, each a whole file, read back later.
    pub fn spool(&self) -> PathBuf {
        self.data.join("spool")
    }

    /// Copies of settings files before a change, and of the database before an update.
    pub fn backups(&self) -> PathBuf {
        self.data.join("backups")
    }

    /// Checkpoint files.
    pub fn checkpoints(&self) -> PathBuf {
        self.data.join("checkpoints")
    }

    /// Lock files for [`crate::edit_file`], one per file edited. Separate from the files
    /// themselves, because a lock on Windows keeps others from reading the locked file.
    pub fn locks(&self) -> PathBuf {
        self.data.join("locks")
    }

    /// The fallback for secrets on a system without a secret store ([`crate::secrets`]).
    pub fn secrets(&self) -> PathBuf {
        self.data.join("secrets")
    }

    /// The folder of project files: one folder per project under it, plain files a person opens
    /// in any editor. `~/rondun/projects` (or `%USERPROFILE%\rondun\projects`). Not
    /// created here: the core makes a project's folder when it first needs it.
    pub fn projects(&self) -> &Path {
        &self.projects
    }

    /// `~/.rondun` (or `%USERPROFILE%\.rondun`).
    pub fn dot(&self) -> &Path {
        &self.dot
    }

    /// The command, at a path that never changes.
    pub fn command(&self) -> PathBuf {
        self.dot.join("bin").join(self.os.command_name())
    }

    /// The run folder: the socket and the core's lock.
    pub fn run(&self) -> &Path {
        &self.run
    }

    /// The one-core lock file ([`crate::CoreLock`]).
    pub fn core_lock(&self) -> PathBuf {
        self.run.join("core.lock")
    }

    /// Where the installer puts the desktop app on a Mac (`~/Applications/rondun.app`); `None`
    /// elsewhere, where the app isn't updated by rondun.
    pub fn installed_app(&self) -> Option<&Path> {
        self.app.as_deref()
    }

    /// Where the core listens.
    pub fn core_address(&self) -> &CoreAddress {
        &self.address
    }

    /// Creates the data and run folders, private to the user.
    pub fn create(&self) -> io::Result<()> {
        crate::make_private_dir(&self.data)?;
        crate::make_private_dir(&self.run)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(home: &str) -> Vars {
        Vars {
            home: Some(PathBuf::from(home)),
            ..Vars::default()
        }
    }

    #[test]
    fn the_installed_app_is_in_the_home_folder_on_a_mac_only() {
        let f = Folders::resolve(Os::MacOs, &vars("/Users/ana")).unwrap();
        assert_eq!(
            f.installed_app(),
            Some(Path::new("/Users/ana/Applications/rondun.app"))
        );
        let moved = Vars {
            rondun_home: Some(PathBuf::from("/tmp/x")),
            ..vars("/Users/ana")
        };
        let f = Folders::resolve(Os::MacOs, &moved).unwrap();
        assert_eq!(
            f.installed_app(),
            Some(Path::new("/Users/ana/Applications/rondun.app")),
            "install.sh puts it under HOME whatever RONDUN_HOME says"
        );
        let f = Folders::resolve(Os::Linux, &vars("/home/ana")).unwrap();
        assert_eq!(f.installed_app(), None);
    }

    #[test]
    fn macos_uses_application_support_and_the_dot_folder() {
        let f = Folders::resolve(Os::MacOs, &vars("/Users/ana")).unwrap();
        assert_eq!(
            f.data(),
            Path::new("/Users/ana/Library/Application Support/rondun")
        );
        assert_eq!(f.command(), Path::new("/Users/ana/.rondun/bin/rondun"));
        assert_eq!(
            f.core_address(),
            &CoreAddress::Socket(PathBuf::from("/Users/ana/.rondun/run/core.sock"))
        );
        assert_eq!(f.core_lock(), Path::new("/Users/ana/.rondun/run/core.lock"));
        assert_eq!(
            f.spool(),
            Path::new("/Users/ana/Library/Application Support/rondun/spool")
        );
        assert_eq!(f.projects(), Path::new("/Users/ana/rondun/projects"));
    }

    #[test]
    fn linux_follows_xdg_and_falls_back_to_the_home() {
        let plain = Folders::resolve(Os::Linux, &vars("/home/ana")).unwrap();
        assert_eq!(plain.data(), Path::new("/home/ana/.local/share/rondun"));
        assert_eq!(plain.run(), Path::new("/home/ana/.rondun/run"));
        assert_eq!(plain.projects(), Path::new("/home/ana/rondun/projects"));
        assert_eq!(plain.command(), Path::new("/home/ana/.rondun/bin/rondun"));

        let xdg = Folders::resolve(
            Os::Linux,
            &Vars {
                xdg_data_home: Some("/data/ana".into()),
                xdg_runtime_dir: Some("/run/user/1000".into()),
                ..vars("/home/ana")
            },
        )
        .unwrap();
        assert_eq!(xdg.data(), Path::new("/data/ana/rondun"));
        assert_eq!(
            xdg.core_address(),
            &CoreAddress::Socket(PathBuf::from("/run/user/1000/rondun/core.sock"))
        );

        // A relative XDG path doesn't count.
        let relative = Folders::resolve(
            Os::Linux,
            &Vars {
                xdg_data_home: Some("data".into()),
                ..vars("/home/ana")
            },
        )
        .unwrap();
        assert_eq!(relative.data(), Path::new("/home/ana/.local/share/rondun"));
    }

    #[test]
    fn windows_uses_local_app_data_and_a_pipe_named_after_the_user() {
        let v = Vars {
            home: Some(PathBuf::from(r"C:\Users\ana")),
            local_app_data: Some(PathBuf::from(r"C:\Users\ana\AppData\Local")),
            user_id: Some("S-1-5-21-1-2-3-1001".into()),
            ..Vars::default()
        };
        let f = Folders::resolve(Os::Windows, &v).unwrap();
        assert_eq!(
            f.data(),
            Path::new(r"C:\Users\ana\AppData\Local").join("rondun")
        );
        assert!(f.command().ends_with("rondun.exe"));
        assert!(f.command().starts_with(r"C:\Users\ana"));
        assert_eq!(
            f.projects(),
            Path::new(r"C:\Users\ana").join("rondun").join("projects")
        );
        assert_eq!(
            f.core_address(),
            &CoreAddress::Pipe(r"\\.\pipe\rondun-S-1-5-21-1-2-3-1001".into())
        );
        let no_local = Vars {
            local_app_data: None,
            ..v
        };
        assert!(Folders::resolve(Os::Windows, &no_local).is_err());
    }

    #[test]
    fn the_override_moves_everything_and_gives_each_its_own_pipe() {
        let v = |root: &str| Vars {
            rondun_home: Some(root.into()),
            user_id: Some("S-1".into()),
            ..Vars::default()
        };
        let f = Folders::resolve(Os::MacOs, &v("/tmp/t1")).unwrap();
        assert_eq!(f.data(), Path::new("/tmp/t1/data"));
        assert_eq!(f.command(), Path::new("/tmp/t1/bin/rondun"));
        assert_eq!(f.projects(), Path::new("/tmp/t1/projects"));
        assert_eq!(
            f.core_address(),
            &CoreAddress::Socket("/tmp/t1/run/core.sock".into())
        );
        let a = Folders::resolve(Os::Windows, &v(r"C:\t1")).unwrap();
        let b = Folders::resolve(Os::Windows, &v(r"C:\t2")).unwrap();
        assert_ne!(a.core_address(), b.core_address());
    }

    #[test]
    fn no_home_is_an_error_that_says_so() {
        let err = Folders::resolve(Os::Linux, &Vars::default()).unwrap_err();
        assert!(err.to_string().contains("HOME"), "{err}");
    }
}
