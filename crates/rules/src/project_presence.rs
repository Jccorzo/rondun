//! Whether a big project file is on this machine: here, not here, coming, going.
//!
//! A file in the database ([`crate::project_file::Place::Database`]) is always fetched, as
//! before. A file in the bucket is fetched by itself only up to the machine's setting
//! ([`fetches_by_itself`]); above it, it is "not on this machine": in the lists, not in the
//! folder, and no small file stands in for it. A person (or an agent) asks for it with Get and
//! gives its space back with Free, without deleting it for the team. The store keeps the state;
//! the scan never reads a file that is not here as deleted.

use crate::closed_list;
use crate::project_file::{MAX_FILE_BYTES, Place, TOP_FILE_BYTES, place_for};
use crate::refusal::{Code, Refusal, refuse};

closed_list! {
    /// Whether a big file is in this machine's folder. Moved only by [`presence_step`].
    pub enum Presence("project_file_presence") {
        /// In the folder, as the team's version (or with changes not sent yet).
        Here = "here", "On this machine",
        /// Not in the folder. The lists show it; Get puts it there.
        NotHere = "not_here", "Not on this machine",
        /// Being fetched. It replaces nothing until all of it arrived and its SHA-256 matched.
        Coming = "coming", "Coming to this machine",
        /// Being taken out of the folder to give the space back.
        Going = "going", "Being freed",
    }
}

closed_list! {
    /// What a person or an agent may do about where a big file is.
    pub enum PresenceAction("project_file_presence_action") {
        /// Put it in the folder.
        Get = "get", "Get",
        /// Take it out of the folder; the team keeps it.
        Free = "free", "Free",
        /// Stop fetching it.
        Cancel = "cancel", "Cancel",
    }
}

closed_list! {
    /// Which way the bytes of a big file go between this machine and the bucket.
    pub enum TransferDirection("project_file_transfer") {
        /// From this machine to the bucket: an upload.
        Sending = "sending", "Sending",
        /// From the bucket to this machine: Get, or a fetch by itself.
        Getting = "getting", "Getting",
    }
}

closed_list! {
    /// Why the fetch of one version of a big file failed for good. The machine doesn't fetch
    /// that version by itself again ([`fetches_again_by_itself`]): a Get tries again, and a newer
    /// version comes by the usual rule. A file here keeps the version it has.
    pub enum FetchFailure("project_file_fetch_failure") {
        /// The bytes in the file storage don't have the version's SHA-256.
        BadBytes = "bad_bytes",
            "Its bytes in the file storage don't match the version that was saved. Get tries again.",
        /// The team server no longer keeps that version.
        Gone = "gone", "This version is no longer kept by the team server.",
    }
}

/// Whether a machine fetches the team's newest version (`newest`) of a big file by itself, when
/// the fetch of version `failed` failed for good: only once a newer version came. A Get (by a
/// person or an agent) always tries again.
pub fn fetches_again_by_itself(failed: Option<i64>, newest: i64) -> bool {
    failed.is_none_or(|v| newest > v)
}

/// What a machine fetches by itself, by default: a file in the bucket up to 25 MiB. A machine
/// setting ([`check_fetch_up_to`]).
pub const FETCH_UP_TO_DEFAULT: i64 = 25 * 1_048_576;
/// The lowest the setting goes: every file in the database is fetched anyway.
pub const FETCH_UP_TO_MIN: i64 = MAX_FILE_BYTES as i64;
/// The highest the setting goes: every file is fetched.
pub const FETCH_UP_TO_MAX: i64 = TOP_FILE_BYTES;

/// The guard of the machine's "fetch by itself up to" setting: [`FETCH_UP_TO_MIN`] to
/// [`FETCH_UP_TO_MAX`] bytes.
pub fn check_fetch_up_to(bytes: i64) -> Result<(), Refusal> {
    if !(FETCH_UP_TO_MIN..=FETCH_UP_TO_MAX).contains(&bytes) {
        return Err(Refusal::with_message(
            Code::BadInput,
            "Fetch by itself up to 1 MiB at least and 5 GiB at most.",
        ));
    }
    Ok(())
}

/// Whether a machine fetches a version of `size` bytes without being asked. A file in the
/// database always; a file in the bucket up to `fetch_up_to` (the setting), and never in a
/// sandbox (a cloud session, whose hooks have a few seconds): it gets the small files and the
/// previews, and a big file only when an agent asks for it.
pub fn fetches_by_itself(size: u64, fetch_up_to: i64, in_sandbox: bool) -> bool {
    match place_for(size) {
        Place::Database => true,
        Place::Bucket => !in_sandbox && size <= u64::try_from(fetch_up_to).unwrap_or(0),
    }
}

/// Whether a pass reads and sends a changed file of `size` bytes without being asked. A file
/// for the database always; a big one (for the bucket) never in a sandbox, whose hooks have a
/// few seconds: there it waits as [`crate::project_file::HeldBack::AskToSend`] until the agent
/// asks for it with `rondun files put`, which sends it in the foreground.
pub fn sends_by_itself(size: u64, in_sandbox: bool) -> bool {
    match place_for(size) {
        Place::Database => true,
        Place::Bucket => !in_sandbox,
    }
}

/// The command an agent in a cloud sandbox runs in its shell to put a big file in the folder:
/// a sandbox fetches none by itself, and a tool's call can't wait for gigabytes. `project`: a
/// shortcut's project, when it isn't the repository's.
pub fn sandbox_get_command(path: &str, project: Option<&str>) -> String {
    let mut out = format!("rondun files get {}", shell_word(path));
    if let Some(p) = project {
        out.push_str(&format!(" --project {}", shell_word(p)));
    }
    out
}

/// A word as a POSIX shell reads it back: as it is when plain, else in single quotes.
fn shell_word(w: &str) -> String {
    let plain = !w.is_empty()
        && w
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '+' | ','));
    if plain {
        w.to_owned()
    } else {
        format!("'{}'", w.replace('\'', "'\\''"))
    }
}

/// The presence a big file starts with on a machine that sees it for the first time: `coming`
/// when the machine fetches it by itself, else `not_here`. A file this machine saved is `here`.
pub fn first_presence(size: u64, fetch_up_to: i64, in_sandbox: bool) -> Presence {
    if fetches_by_itself(size, fetch_up_to, in_sandbox) {
        Presence::Coming
    } else {
        Presence::NotHere
    }
}

/// A move of a big file's presence on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresenceMove {
    /// A person or an agent asks for it (Get), or the machine fetches it by itself.
    GetAsked,
    /// All its bytes arrived and their SHA-256 is the version's; the file is in the folder.
    Arrived,
    /// The fetch failed for good (the SHA-256 didn't match, the version is gone, the link was
    /// refused). Nothing in the folder changed.
    FetchFailed,
    /// The person stopped the fetch.
    Cancelled,
    /// A person asks to give its space back (Free). `unsent`: the file here has changes not
    /// sent to the team yet.
    FreeAsked { unsent: bool },
    /// The file is out of the folder.
    Freed,
    /// The team made a newer version. A file here is kept current as any file is: the newer
    /// one is fetched and replaces it ([`before_replacing`]); a file not here stays not here.
    NewVersion,
    /// The person changed the file in the folder, or put a file at its path.
    ChangedHere,
    /// A version newer than one whose fetch failed for good came. A file not here because of
    /// that failure is fetched by itself again when [`fetches_by_itself`] says so (`by_itself`);
    /// any other stays as it is.
    NewerThanFailed { by_itself: bool },
}

/// The sentence of a Free refused because the file has changes not sent yet.
pub const UNSENT_NOT_FREED: &str =
    "This file has changes that aren't sent yet. It can be freed once they are sent.";

/// The one function that moves a big file's presence on a machine. The store puts `from` in its
/// `WHERE`. Repeating the move that settled a row gives the same state. A file with changes not
/// sent yet is never freed, and never replaced by a fetch ([`before_replacing`]).
pub fn presence_step(from: Presence, mv: PresenceMove) -> Result<Presence, Refusal> {
    use Presence as P;
    use PresenceMove as M;
    match (from, mv) {
        (P::NotHere | P::Coming, M::GetAsked) => Ok(P::Coming),
        (P::Here, M::GetAsked) => Ok(P::Here),
        (P::Going, M::GetAsked) => Err(Refusal::with_message(
            Code::WrongState,
            "It is being freed. Get it again when that is done.",
        )),
        (P::Coming | P::Here, M::Arrived) => Ok(P::Here),
        (P::Coming | P::NotHere, M::FetchFailed | M::Cancelled) => Ok(P::NotHere),
        (P::Here, M::FreeAsked { unsent: true }) => {
            Err(Refusal::with_message(Code::WrongState, UNSENT_NOT_FREED))
        }
        (P::Here | P::Going, M::FreeAsked { unsent: false }) => Ok(P::Going),
        (P::NotHere, M::FreeAsked { .. }) => Ok(P::NotHere),
        (P::Coming, M::FreeAsked { .. }) => Err(Refusal::with_message(
            Code::WrongState,
            "It is still coming to this machine. Cancel instead.",
        )),
        (P::Going | P::NotHere, M::Freed) => Ok(P::NotHere),
        (_, M::NewVersion) => Ok(from),
        (_, M::ChangedHere) => Ok(P::Here),
        (P::NotHere, M::NewerThanFailed { by_itself: true }) => Ok(P::Coming),
        (_, M::NewerThanFailed { .. }) => Ok(from),
        _ => refuse(Code::WrongState),
    }
}

/// What the core does before a fetched version takes the place of the file in the folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replace {
    /// The file has no changes that aren't sent: replace it (by a rename of the fetched file).
    Now,
    /// The file has changes not sent yet: move it aside by a rename first, so they are never
    /// lost; it is then sent as any changed file, and the team's answer decides (a conflict
    /// copy when the two met).
    MoveAsideFirst,
}

/// The rule for replacing a big file in the folder with a fetched version. A big file is kept
/// once on a machine, with no copy in the blob folder, so its unsent changes exist only in the
/// folder.
pub fn before_replacing(unsent: bool) -> Replace {
    if unsent {
        Replace::MoveAsideFirst
    } else {
        Replace::Now
    }
}

/// One action about a big file's presence, and whether it may be taken now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenceVerdict {
    pub action: PresenceAction,
    pub allowed: bool,
    /// Why not, in plain words.
    pub reason: Option<&'static str>,
}

/// The actions a screen or an agent's list offers for a big file, in the order drawn: Get,
/// Free, Cancel. `unsent`: the file here has changes not sent yet.
pub fn presence_actions(p: Presence, unsent: bool) -> Vec<PresenceVerdict> {
    const HERE: &str = "It is on this machine.";
    const NOT_HERE: &str = "It isn't on this machine.";
    const COMING: &str = "It is coming to this machine.";
    const GOING: &str = "It is being freed.";
    const NOT_COMING: &str = "It isn't being fetched.";
    let verdict = |action, why: Option<&'static str>| PresenceVerdict {
        action,
        allowed: why.is_none(),
        reason: why,
    };
    let get = match p {
        Presence::NotHere => None,
        Presence::Here => Some(HERE),
        Presence::Coming => Some(COMING),
        Presence::Going => Some(GOING),
    };
    let free = match p {
        Presence::Here if unsent => Some(UNSENT_NOT_FREED),
        Presence::Here => None,
        Presence::NotHere => Some(NOT_HERE),
        Presence::Coming => Some(COMING),
        Presence::Going => Some(GOING),
    };
    let cancel = match p {
        Presence::Coming => None,
        _ => Some(NOT_COMING),
    };
    vec![
        verdict(PresenceAction::Get, get),
        verdict(PresenceAction::Free, free),
        verdict(PresenceAction::Cancel, cancel),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    const MIB: u64 = 1_048_576;

    #[test]
    fn a_machine_fetches_by_itself_up_to_its_setting_and_a_sandbox_never_a_big_file() {
        assert_eq!(FETCH_UP_TO_DEFAULT, 25 * MIB as i64);
        let d = FETCH_UP_TO_DEFAULT;
        // In the database: always, even in a sandbox.
        assert!(fetches_by_itself(0, d, true));
        assert!(fetches_by_itself(MIB, FETCH_UP_TO_MIN, true));
        // In the bucket: up to the setting, never in a sandbox.
        assert!(fetches_by_itself(MIB + 1, d, false));
        assert!(fetches_by_itself(25 * MIB, d, false));
        assert!(!fetches_by_itself(25 * MIB + 1, d, false));
        assert!(!fetches_by_itself(MIB + 1, d, true));
        assert!(!fetches_by_itself(MIB + 1, FETCH_UP_TO_MIN, false));
        assert!(fetches_by_itself(
            TOP_FILE_BYTES as u64,
            FETCH_UP_TO_MAX,
            false
        ));
        assert_eq!(first_presence(2 * MIB, d, false), Presence::Coming);
        assert_eq!(first_presence(2 * MIB, d, true), Presence::NotHere);
        assert_eq!(first_presence(100 * MIB, d, false), Presence::NotHere);
        // The setting's bounds.
        assert!(check_fetch_up_to(FETCH_UP_TO_DEFAULT).is_ok());
        assert!(check_fetch_up_to(FETCH_UP_TO_MIN).is_ok());
        assert!(check_fetch_up_to(FETCH_UP_TO_MAX).is_ok());
        assert_eq!(
            check_fetch_up_to(FETCH_UP_TO_MIN - 1).unwrap_err().code,
            Code::BadInput
        );
        assert!(check_fetch_up_to(FETCH_UP_TO_MAX + 1).is_err());
    }

    #[test]
    fn every_state_and_move_of_presence_is_decided() {
        use Presence as P;
        use PresenceMove as M;
        let moves = [
            M::GetAsked,
            M::Arrived,
            M::FetchFailed,
            M::Cancelled,
            M::FreeAsked { unsent: false },
            M::FreeAsked { unsent: true },
            M::Freed,
            M::NewVersion,
            M::ChangedHere,
            M::NewerThanFailed { by_itself: true },
            M::NewerThanFailed { by_itself: false },
        ];
        let want = |from: P, mv: M| -> Option<P> {
            Some(match (from, mv) {
                (P::NotHere | P::Coming, M::GetAsked) => P::Coming,
                (P::Here, M::GetAsked) => P::Here,
                (P::Coming | P::Here, M::Arrived) => P::Here,
                (P::Coming | P::NotHere, M::FetchFailed | M::Cancelled) => P::NotHere,
                (P::Here | P::Going, M::FreeAsked { unsent: false }) => P::Going,
                (P::NotHere, M::FreeAsked { .. }) => P::NotHere,
                (P::Going | P::NotHere, M::Freed) => P::NotHere,
                (_, M::NewVersion) => from,
                (_, M::ChangedHere) => P::Here,
                (P::NotHere, M::NewerThanFailed { by_itself: true }) => P::Coming,
                (_, M::NewerThanFailed { .. }) => from,
                _ => return None,
            })
        };
        for &from in P::ALL {
            for mv in moves {
                match want(from, mv) {
                    Some(to) => assert_eq!(presence_step(from, mv), Ok(to), "{from} {mv:?}"),
                    None => assert_eq!(
                        presence_step(from, mv).unwrap_err().code,
                        Code::WrongState,
                        "{from} {mv:?}"
                    ),
                }
            }
        }
        // A file with changes not sent is never freed, and moved aside before a fetch.
        let unsent = presence_step(P::Here, M::FreeAsked { unsent: true }).unwrap_err();
        assert_eq!(unsent.message, UNSENT_NOT_FREED);
        assert_eq!(before_replacing(true), Replace::MoveAsideFirst);
        assert_eq!(before_replacing(false), Replace::Now);
    }

    #[test]
    fn each_presence_offers_its_actions() {
        let allowed = |p, unsent| -> Vec<PresenceAction> {
            presence_actions(p, unsent)
                .into_iter()
                .filter(|v| v.allowed)
                .map(|v| v.action)
                .collect()
        };
        assert_eq!(allowed(Presence::NotHere, false), [PresenceAction::Get]);
        assert_eq!(allowed(Presence::Here, false), [PresenceAction::Free]);
        assert!(allowed(Presence::Here, true).is_empty());
        assert_eq!(allowed(Presence::Coming, false), [PresenceAction::Cancel]);
        assert!(allowed(Presence::Going, false).is_empty());
        for &p in Presence::ALL {
            let all = presence_actions(p, false);
            assert_eq!(all.len(), 3);
            for v in all {
                assert_eq!(v.allowed, v.reason.is_none());
            }
        }
        assert_eq!(
            presence_actions(Presence::Here, true)[1].reason,
            Some(UNSENT_NOT_FREED)
        );
        assert_eq!(Presence::NotHere.label(), "Not on this machine");
        assert_eq!(TransferDirection::words(), ["sending", "getting"]);
    }

    #[test]
    fn a_sandbox_sends_no_big_file_by_itself_and_is_told_how_to_get_one() {
        assert!(sends_by_itself(MIB, true));
        assert!(sends_by_itself(MIB + 1, false));
        assert!(!sends_by_itself(MIB + 1, true));
        assert_eq!(
            sandbox_get_command("media/clip.mp4", None),
            "rondun files get media/clip.mp4"
        );
        assert_eq!(
            sandbox_get_command("media/ana's clip.mp4", Some("brand kit")),
            "rondun files get 'media/ana'\\''s clip.mp4' --project 'brand kit'"
        );
    }

    #[test]
    fn a_version_that_failed_for_good_is_fetched_by_itself_only_once_a_newer_one_came() {
        assert!(fetches_again_by_itself(None, 3));
        assert!(!fetches_again_by_itself(Some(3), 3));
        assert!(fetches_again_by_itself(Some(3), 4));
        assert_eq!(FetchFailure::words(), ["bad_bytes", "gone"]);
    }
}
