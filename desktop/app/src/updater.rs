//! The app's updates: the `update` crate's updater, shared with `rondun update` (the signed
//! list, the download into a part file, the SHA-256 and strict ed25519 checks, and the swap,
//! each step under the command folder's update lock), wired to the Tools tab, the menu and a
//! check at start and every 6 hours (`desktop_model::updates`). The run's state is
//! `rules::update::Update`.
//!
//! What it updates depends on where this copy runs ([`reach`]):
//!
//! - the installed app on a Mac (`~/Applications/rondun.app`): the command
//!   (`~/.rondun/bin/rondun`) and the app, from the same version. The app's archive is checked
//!   as the command is, unpacked beside the app, its Info.plist version checked, and swapped in
//!   whole (`platform::AppBundle`); then a small helper waits for this process to end and opens
//!   the new app ([`relaunch`]). A start finishes what a crash left ([`finish_at_start`]).
//! - Linux: the command only.
//! - anything else, such as a development build run from elsewhere: nothing, and it says why.
//!
//! The core is restarted when it is older than the installed command: the model compares the
//! version the core reports with [`command_version`], at every start and after each update.
//!
//! Where updates come from and the key they are checked with are release.conf's, read by the
//! `release` crate ([`feed`]), as the command reads them (`RONDUN_DOWNLOAD_BASE` names a mirror
//! or a test server; the list must still be signed with release.conf's key).

use std::path::{Path, PathBuf};

use desktop_model::updates::Reach;
pub use rules::update::{Update, UpdateFailure};
pub use update::{
    AppWant, Entry, Feed, ReleaseKey, Want, allowed_url, newer, run, run_async, this_target,
};

/// This app's version.
pub const THIS_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The variables the app reads, passed to the app opened after an update.
const KEPT_VARIABLES: &[&str] = &[
    "HOME",
    platform::HOME_VARIABLE,
    update::DOWNLOAD_BASE_VARIABLE,
    crate::SOCKET_ENV,
];

/// The released feed: release.conf's download address and update key. An error says in plain
/// words why there is nothing to update from yet (no address, or no key).
pub fn feed() -> Result<Feed, String> {
    Feed::published()
}

/// What the app updates: the command at its fixed path, built for this system, from this app's
/// version.
pub fn the_command(command: PathBuf) -> Want {
    Want {
        program: "rondun".into(),
        target: this_target(),
        current: THIS_VERSION.into(),
        path: command,
    }
}

/// What this copy may update, from where it runs (`exe`), where the installer puts the app
/// (`installed`, on a Mac), the system, and whether there is a feed.
pub fn reach_for(
    exe: &Path,
    installed: Option<&Path>,
    os: platform::Os,
    feed: Result<(), String>,
) -> Reach {
    if let Err(why) = feed {
        return Reach::Nothing(why);
    }
    match os {
        platform::Os::MacOs => {
            let Some(app) = installed else {
                return Reach::Nothing("No home folder, so no installed app to update.".into());
            };
            let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => a == b,
            };
            let installed_exe = app.join("Contents").join("MacOS").join("rondun-desktop");
            if same(exe, &installed_exe) {
                Reach::CommandAndApp
            } else {
                let from = exe.parent().unwrap_or(exe);
                Reach::Nothing(format!(
                    "This copy runs from {}, not ~/Applications/rondun.app, so it doesn't update itself.",
                    from.display()
                ))
            }
        }
        platform::Os::Linux => Reach::Command,
        platform::Os::Windows => Reach::Nothing(
            "This copy doesn't update itself on Windows yet. Run rondun update.".into(),
        ),
    }
}

/// What this copy may update now.
pub fn reach(folders: Option<&platform::Folders>) -> Reach {
    let exe = std::env::current_exe().unwrap_or_default();
    reach_for(
        &exe,
        folders.and_then(platform::Folders::installed_app),
        platform::Os::current(),
        feed().map(|_| ()),
    )
}

/// The installed command's version, as `rondun --version` says it; `None` when it isn't there
/// or doesn't run.
pub fn command_version(command: &Path) -> Option<String> {
    let out = std::process::Command::new(command)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.split_whitespace().nth(1)?;
    api::Version::parse(v).map(|_| v.to_owned())
}

/// The version the app shows: the app's, or on Linux, where only the command updates, the
/// command's.
pub fn shown_version(reach: &Reach, command: Option<&str>) -> String {
    match (reach, command) {
        (Reach::Command, Some(v)) => v.to_owned(),
        _ => THIS_VERSION.into(),
    }
}

/// The programs to update for `reach`: the command, and the app on a Mac.
fn wants(
    folders: &platform::Folders,
    reach: &Reach,
    command: Option<&str>,
) -> Option<(Want, Option<AppWant>)> {
    let mut want = the_command(folders.command());
    want.current = command.unwrap_or(THIS_VERSION).to_owned();
    let app = match reach {
        Reach::CommandAndApp => Some(AppWant {
            target: this_target(),
            current: THIS_VERSION.into(),
            bundle: folders.installed_app()?.to_owned(),
        }),
        Reach::Command => None,
        Reach::Nothing(_) => return None,
    };
    Some((want, app))
}

/// Reads the signed list: the version it offers, none, or why it couldn't, in plain words.
pub fn check(folders: &platform::Folders) -> Result<Option<String>, String> {
    let reach = reach(Some(folders));
    let command = command_version(&folders.command());
    let Some((want, app)) = wants(folders, &reach, command.as_deref()) else {
        return Ok(None);
    };
    let feed = feed()?;
    update::check(&feed, &want, app.as_ref())
        .map(|o| o.map(|o| o.version))
        .map_err(|f| Update::Failed(f).says(&want.current))
}

/// Runs the update; `on_state` sees each step. Blocking.
pub fn run_update(folders: &platform::Folders, on_state: impl FnMut(&Update)) -> Update {
    let reach = reach(Some(folders));
    let command = command_version(&folders.command());
    let Some((want, app)) = wants(folders, &reach, command.as_deref()) else {
        return Update::Idle;
    };
    match feed() {
        Ok(feed) => update::run_both(&feed, &want, app.as_ref(), on_state),
        Err(why) => Update::Failed(UpdateFailure::List(why)),
    }
}

/// At start, before the window: finishes an update of the app that a crash or a running copy
/// left. When that put a newer app in place than this one, it is opened instead and this
/// process should end (`true`).
pub fn finish_at_start(folders: Option<&platform::Folders>) -> bool {
    let Some(f) = folders else { return false };
    if reach(Some(f)) != Reach::CommandAndApp {
        return false;
    }
    let Some(app) = f.installed_app() else {
        return false;
    };
    let Ok(Some(held)) = platform::ProgramUpdate::try_begin(&f.command()) else {
        return false;
    };
    let bundle = platform::AppBundle::at(app);
    match bundle.finish(&held) {
        Ok(platform::Finished::MovedIn(v)) if newer(&v, THIS_VERSION) => {
            drop(held);
            relaunch(app).is_ok()
        }
        _ => false,
    }
}

/// Opens the app at `bundle` once this process has ended, with the variables the app reads.
/// The caller quits.
pub fn relaunch(bundle: &Path) -> std::io::Result<()> {
    let env: Vec<(String, String)> = KEPT_VARIABLES
        .iter()
        .filter_map(|k| {
            std::env::var(k)
                .ok()
                .filter(|v| !v.is_empty())
                .map(|v| ((*k).to_owned(), v))
        })
        .collect();
    platform::relaunch_after_exit(bundle, std::process::id(), &env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_reads_the_same_release_conf_as_the_command() {
        match feed() {
            Ok(f) => assert_eq!(
                Ok(f.list),
                release::ReleasePlaces::get().versions_url(),
                "the app's list is release.conf's"
            ),
            // No domain or no key yet: nothing is checked or installed, and it says why.
            Err(why) => assert!(
                why.ends_with("Install new versions with the installer."),
                "{why}"
            ),
        }
    }

    #[test]
    fn only_the_installed_app_on_a_mac_updates_itself() {
        let dir = std::env::temp_dir().join(format!("as-reach-{}", std::process::id()));
        let app = dir.join("Applications").join("rondun.app");
        let exe = app.join("Contents").join("MacOS").join("rondun-desktop");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"app").unwrap();
        let mac = platform::Os::MacOs;
        assert_eq!(
            reach_for(&exe, Some(&app), mac, Ok(())),
            Reach::CommandAndApp
        );
        // A development build, run from the source tree: shows why, updates nothing.
        let dev = Path::new("/Users/ana/src/rondun/target/debug/rondun-desktop");
        assert_eq!(
            reach_for(dev, Some(&app), mac, Ok(())),
            Reach::Nothing(
                "This copy runs from /Users/ana/src/rondun/target/debug, not ~/Applications/rondun.app, so it doesn't update itself.".into()
            )
        );
        // A copy of the app elsewhere (Downloads) doesn't either.
        let other = dir.join("Downloads/rondun.app/Contents/MacOS/rondun-desktop");
        assert!(matches!(
            reach_for(&other, Some(&app), mac, Ok(())),
            Reach::Nothing(_)
        ));
        // Linux: the command only. No feed: nothing, with the feed's reason.
        assert_eq!(
            reach_for(dev, None, platform::Os::Linux, Ok(())),
            Reach::Command
        );
        assert_eq!(
            reach_for(&exe, Some(&app), mac, Err("no key".into())),
            Reach::Nothing("no key".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_shows_the_commands_version() {
        assert_eq!(shown_version(&Reach::Command, Some("0.1.3")), "0.1.3");
        assert_eq!(
            shown_version(&Reach::CommandAndApp, Some("0.1.3")),
            THIS_VERSION
        );
        assert_eq!(shown_version(&Reach::Command, None), THIS_VERSION);
    }
}
