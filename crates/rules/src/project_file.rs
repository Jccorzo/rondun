//! A project file: one file of a project's tree, its versions on the team server, its sync on a
//! machine, and its conflict copies (plan 07, sections 3.5 to 3.7, 4.1, 8.1 and 9).
//!
//! The path decides who sees a file, for its whole life: everything under `personal/` is only
//! its person's, the rest is the team's ([`visibility`]). Every save names the version it was
//! based on; a late save becomes a conflict copy, decided by [`write`]. What time does to a file
//! or a version is decided when read ([`file_status`], [`version_status`]), never stored.

use crate::actions::{Action, Actor, Allowed, NOT_FOR_AGENTS, NOT_MEMBER, Surface, no, yes};
use crate::people::Role;
use crate::plan_lines::is_order_line;
use crate::refusal::{Code, Refusal, check_version, refuse};
use crate::repository::Home;
use crate::{Millis, closed_list};

closed_list! {
    /// A file's stored state on the team server. Its path never changes.
    pub enum FileState("project_file_state") {
        Live = "live", "In the project",
        Deleted = "deleted", "Deleted",
        Purged = "purged", "Gone",
    }
}

closed_list! {
    /// A file as every reader sees it, decided on read ([`file_status`]).
    pub enum FileStatus("project_file_status") {
        Live = "live", "In the project",
        /// Deleted, and it can still be restored.
        Deleted = "deleted", "Deleted",
        Gone = "gone", "Gone",
    }
}

closed_list! {
    /// What one version of a file did.
    pub enum VersionKind("project_file_version_kind") {
        Write = "write", "Saved",
        Delete = "delete", "Deleted",
        Restore = "restore", "Restored",
    }
}

closed_list! {
    /// A version's stored state: whether its content is still in the database.
    pub enum VersionState("project_file_version_state") {
        Stored = "stored", "Kept",
        Purged = "purged", "No longer kept",
    }
}

closed_list! {
    /// A version as readers see it, decided on read ([`version_status`]).
    pub enum VersionStatus("project_file_version_status") {
        Stored = "stored", "Kept",
        Expired = "expired", "No longer kept",
        Purged = "purged", "No longer kept",
    }
}

closed_list! {
    /// Who sees a file. Decided by its path ([`visibility`]), never by a flag.
    pub enum Visibility("project_file_visibility") {
        Personal = "personal", "Only you",
        Team = "team", "The team",
    }
}

closed_list! {
    /// Where a file of this machine stands against its project's home. Stored in the store's
    /// `project_files.sync`; moved only by [`file_sync_step`].
    pub enum FileSync("project_file_sync") {
        /// The disk has content (or a delete) the home doesn't have yet.
        Pending = "pending", "Waiting to send",
        Synced = "synced", "Up to date",
        /// Not sent, and it won't be until its content changes.
        HeldBack = "held_back", "Not sent",
        Refused = "refused", "Refused by the team server",
        /// The server answered `stale` and made a conflict copy; this machine hasn't yet put
        /// the two files in place.
        Conflict = "conflict", "Conflict: both versions kept",
    }
}

closed_list! {
    /// The word a screen shows for a file on this machine. Derived by [`file_word`].
    pub enum FileWord("project_file_word") {
        OnlyHere = "only_here", "Only on this machine",
        Pending = "pending", "Waiting to send",
        Synced = "synced", "Up to date",
        Incoming = "incoming", "A newer version is coming",
        HeldBack = "held_back", "Not sent",
        Refused = "refused", "Refused by the team server",
        Conflict = "conflict", "Conflict: both versions kept",
    }
}

closed_list! {
    /// Why a file stays on its machine.
    pub enum HeldBack("project_file_held") {
        Secret = "secret", "It holds a secret",
        SecretFile = "secret_file", "Key and .env files stay on this machine",
        /// Over [`MAX_FILE_BYTES`], held back by a core that sends no file to the bucket. A
        /// core that does holds back only a file over the top, as [`HeldBack::OverTop`].
        TooLarge = "too_large", "It is over 1 MiB",
        BadName = "bad_name", "Its name can't be used on every system",
        /// A file of another project that this machine reaches only through a shortcut: it is
        /// pulled, never sent.
        ReadOnly = "read_only", "From another project: read only",
        /// Over [`TOP_FILE_BYTES`]: no project keeps a file this big ([`check_size`]). A file
        /// over [`MAX_FILE_BYTES`] and up to the top is sent to the bucket ([`place_for`]).
        OverTop = "over_top", "It is over 5 GiB",
        /// A big file changed in a cloud sandbox: a hook's pass neither reads nor sends it
        /// (`rules::project_presence::sends_by_itself`); `rondun files put` does, when asked.
        AskToSend = "ask_to_send", "A big file in a cloud sandbox: rondun files put sends it",
        /// Nobody said that the team may have it: the project was only on this machine when the
        /// file was saved, and the team has the project again
        /// (`crate::project::ProjectHomeMove::BackInTeam`), or the project's repository had left
        /// its team (`crate::project::Sending::AsksFirst`). It waits for a person's share
        /// ([`SyncMove::Shared`]), also when it is changed again
        /// ([`HeldBack::outlives_a_change`]). What is in it waits, not its name: another file of
        /// the project with the same content waits too, unless the team has that content in the
        /// project already. A file that was deleted here after its repository left waits too:
        /// the team keeps it until then.
        NotShared = "not_shared", "It waits for a person's yes",
    }
}

impl HeldBack {
    /// Whether new content is held back for the same reason. The others are about the content or
    /// the name, and are decided again when it changes.
    pub fn outlives_a_change(self) -> bool {
        self == HeldBack::NotShared
    }
}

closed_list! {
    /// Where the bytes of one version are kept. Decided by its size alone ([`place_for`]), when
    /// the version is made; never moved afterwards.
    pub enum Place("project_file_place") {
        /// Up to [`MAX_FILE_BYTES`]: in the database, sealed with the project's key, as before.
        Database = "database", "On the team server",
        /// Over [`MAX_FILE_BYTES`], up to [`TOP_FILE_BYTES`]: an object in the bucket
        /// (`crate::project_upload::object_name`), not sealed again.
        Bucket = "bucket", "In file storage",
    }
}

closed_list! {
    /// How a content reached this machine's local history (the store's
    /// `project_file_versions.made_by`).
    pub enum VersionSource("project_file_version_source") {
        /// The scan found it in the folder.
        Folder = "folder", "Found in the folder",
        /// An agent wrote it with `sync_file_write`.
        Tool = "tool", "Written by an agent",
        /// The saved plan of a session.
        Plan = "plan", "Saved session plan",
        /// Pulled from the team server.
        Team = "team", "From the team",
    }
}

closed_list! {
    /// What a person does with a conflict copy.
    pub enum ResolveAction("project_file_resolve") {
        /// Both stay as two ordinary files.
        KeepBoth = "keep_both", "Keep both",
        /// The copy's content becomes the file's next version; the copy is deleted.
        UseCopy = "use_copy", "Use this version",
    }
}

closed_list! {
    /// One step of a session's plan, as `plan.md` shows it (plan 07, 7.2).
    pub enum PlanStep("session_plan_step") {
        Pending = "pending", "To do",
        InProgress = "in_progress", "Doing",
        Done = "done", "Done",
        Dropped = "dropped", "Dropped",
    }
}

closed_list! {
    /// Whether the person approved a plan in its tool, as the plan's heading says
    /// ([`parse_plan_steps`]: `## Plan (approved …)` or `## Plan (not approved)`).
    pub enum PlanApproval("plan_approval") {
        Approved = "approved", "Approved",
        NotApproved = "not_approved", "Not approved yet",
    }
}

/// The approval of a plan from [`ParsedPlan::approved`]; `None` when the heading says neither
/// (the plan was not shown to the person yet, or it was written by hand).
pub fn plan_approval(approved: Option<bool>) -> Option<PlanApproval> {
    approved.map(|a| {
        if a {
            PlanApproval::Approved
        } else {
            PlanApproval::NotApproved
        }
    })
}

impl PlanStep {
    /// The step for a tool's own status word: `completed` is done; `deleted` and `cancelled` are
    /// dropped; the rest by name. `None` for a word no tool is known to use.
    pub fn from_tool(word: &str) -> Option<PlanStep> {
        Some(match word {
            "pending" => PlanStep::Pending,
            "in_progress" => PlanStep::InProgress,
            "completed" | "done" => PlanStep::Done,
            "deleted" | "cancelled" | "dropped" => PlanStep::Dropped,
            _ => return None,
        })
    }
}

// ---- Limits and times. Other crates never write these numbers. ----

/// The largest file kept in the database, sent as base64 in a write's JSON: 1 MiB. A bigger
/// file, up to [`TOP_FILE_BYTES`], goes to the bucket in an upload ([`place_for`],
/// `crate::project_upload`). Also the CHECK of `project_file_versions.size` for content in the
/// database.
pub const MAX_FILE_BYTES: usize = 1_048_576;
/// The top size of one project file, in the bucket: 5 GiB. One plain upload request of the
/// bucket is capped at the same size.
pub const TOP_FILE_BYTES: i64 = 5 * 1_024 * 1_048_576;
/// The longest path, in bytes.
pub const MAX_PATH_BYTES: usize = 400;
/// The longest part of a path, in bytes.
pub const MAX_SEGMENT_BYTES: usize = 255;
/// Live files in one project.
pub const MAX_FILES: usize = 2_000;
/// Stored bytes in one project, every stored version counted.
pub const MAX_PROJECT_BYTES: i64 = 2 * 1_024 * 1_048_576;
/// Stored bytes in one team, all its projects.
pub const MAX_TEAM_BYTES: i64 = 20 * 1_024 * 1_048_576;
/// The newest versions of a file that are always kept.
pub const VERSIONS_KEPT: i64 = 20;
/// How long an older version is kept.
pub const VERSION_KEEP: Millis = Millis::days(90);
/// How long a deleted file can be restored.
pub const DELETED_KEEP: Millis = Millis::days(30);
/// How long a personal file is kept after its person left the team.
pub const PERSONAL_AFTER_LEAVING: Millis = Millis::days(7);
/// A file changed more recently than this isn't read yet: an editor may still be writing.
pub const SETTLE: Millis = Millis(2_000);
/// The largest `plan.md`; a longer plan is cut, and says so.
pub const PLAN_MAX_BYTES: usize = 262_144;
/// How often the core scans a followed project's folder.
pub const SCAN_EVERY: Millis = Millis(5_000);
/// How often a scan hashes every file, whatever its size and time say.
pub const FULL_SCAN_EVERY: Millis = Millis::HOUR;
/// Files sent in one pass; the rest go at the next pass.
pub const SEND_PER_PASS: usize = 50;
/// Files in one list answer; more is `more: true`.
pub const LIST_LIMIT: usize = 500;

/// The most files one `project_files_delete` names.
pub const DELETE_MANY_MAX: usize = 500;

/// The sentence of `quota_full` when the project has [`MAX_FILES`] live files. Deleting a file
/// frees its place at once.
pub const PROJECT_FILES_FULL: &str =
    "This project has 2,000 files, the most it can hold. Delete files you don't need.";

/// The sentence of `quota_full` when the project's stored bytes are full. Deleting a file
/// doesn't free its bytes: they are kept 30 days so it can be restored, and old versions are
/// kept too. Only [`crate::actions::Action::PurgeFile`],
/// [`crate::actions::Action::EmptyDeleted`] and [`crate::actions::Action::PurgeVersions`] free
/// them at once.
pub const PROJECT_BYTES_FULL: &str = "This project is full (2 GiB). A deleted file keeps its \
     space for 30 days: delete it permanently to free it now. Old versions take space too: \
     delete the ones you don't need.";

/// The sentence of `quota_full` when the team, not the project, is full.
pub const TEAM_FULL: &str = "This team's project files are full (20 GiB). A deleted file keeps \
     its space for 30 days: delete it permanently to free it now. Old versions take space too: \
     delete the ones you don't need.";

/// The sentence of a write refused because its content is over [`MAX_FILE_BYTES`]: a bigger file
/// is sent with an upload (`crate::project_upload`), never in a write.
pub const WRITE_TOO_BIG: &str = "This file is over 1 MiB. Send it with an upload, not in a write.";

/// Where a version of `size` bytes is kept: in the database up to [`MAX_FILE_BYTES`], in the
/// bucket above it. The size alone decides, so the server, the machine and the browser agree
/// before anything is sent. A size over [`TOP_FILE_BYTES`] is kept nowhere: see
/// [`check_size`].
pub fn place_for(size: u64) -> Place {
    if size <= MAX_FILE_BYTES as u64 {
        Place::Database
    } else {
        Place::Bucket
    }
}

/// The sentence of a file refused because it is over [`TOP_FILE_BYTES`].
pub const OVER_TOP_SIZE: &str =
    "This file is over 5 GiB, the largest a project keeps. It stays on its machine.";

/// The guard of any size a file is saved with: 0 to [`TOP_FILE_BYTES`]. Over it, `bad_input`
/// with [`OVER_TOP_SIZE`]; on a machine such a file is held back as [`HeldBack::OverTop`].
pub fn check_size(size: i64) -> Result<(), Refusal> {
    if !(0..=TOP_FILE_BYTES).contains(&size) {
        return Err(Refusal::with_message(Code::BadInput, OVER_TOP_SIZE));
    }
    Ok(())
}

/// A size as people read it, in the binary units the limits use: "0 bytes", "1 byte",
/// "512 bytes", "3.4 KiB", "38 MiB", "1.5 GiB". One decimal below 10 of a unit, none above.
/// The web app's `size` gives the same text.
pub fn size_words(bytes: i64) -> String {
    if bytes < 1_024 {
        return if bytes == 1 {
            "1 byte".to_owned()
        } else {
            format!("{bytes} bytes")
        };
    }
    let mut value = bytes as f64 / 1_024.0;
    for unit in ["KiB", "MiB", "GiB"] {
        if value < 1_024.0 || unit == "GiB" {
            return if value < 10.0 {
                format!("{value:.1} {unit}")
            } else {
                format!("{} {unit}", value.round() as i64)
            };
        }
        value /= 1_024.0;
    }
    unreachable!("GiB returns")
}

/// The sentence of a write refused as `stale`, naming the conflict copy that keeps the caller's
/// content.
pub fn stale_message(copy_path: &str) -> String {
    format!("This file changed since you read it. Your version was kept as \"{copy_path}\".")
}

/// Whether a file whose modification time is `mtime` has been still long enough to be read.
pub fn settled(mtime: Millis, now: Millis) -> bool {
    !(mtime + SETTLE).is_after(now)
}

// ---- Paths ----

const DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// The name of the file that ties a folder to its project. Never synced, never a project file.
pub const MARKER: &str = ".rondun-project";

fn bad_path(why: &str) -> Refusal {
    Refusal::with_message(Code::BadInput, format!("This path can't be used: {why}."))
}

/// Whether `path` can be a project file's path on every system (plan 07, 4.1.1). The refusal is
/// `bad_input`, and its sentence names the rule that failed.
pub fn check_path(path: &str) -> Result<(), Refusal> {
    if path.is_empty() {
        return Err(bad_path("it is empty"));
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(bad_path("it is longer than 400 bytes"));
    }
    if path.contains('\\') {
        return Err(bad_path("it has a backslash; parts are joined by /"));
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(bad_path("it starts or ends with /"));
    }
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts {
        if part.is_empty() {
            return Err(bad_path("it has an empty part (//)"));
        }
        if *part == "." || *part == ".." {
            return Err(bad_path("a part is . or .."));
        }
        if part.len() > MAX_SEGMENT_BYTES {
            return Err(bad_path("a part is longer than 255 bytes"));
        }
        if part.chars().any(|c| c < ' ' || c == '\u{7f}') {
            return Err(bad_path("it has a control character"));
        }
        if part.chars().any(|c| "<>:\"|?*".contains(c)) {
            return Err(bad_path("it has one of < > : \" | ? *"));
        }
        if part.ends_with(' ') || part.ends_with('.') {
            return Err(bad_path("a part ends with a space or a dot"));
        }
        if part.starts_with(' ') {
            return Err(bad_path("a part starts with a space"));
        }
        let base = part.split('.').next().unwrap_or(part);
        if DEVICE_NAMES
            .iter()
            .any(|d| d.eq_ignore_ascii_case(base.trim_end()))
        {
            return Err(bad_path(
                "a part is a Windows device name (CON, NUL, COM1…)",
            ));
        }
        if part.eq_ignore_ascii_case(MARKER) {
            return Err(bad_path("the name .rondun-project is rondun's own"));
        }
        if is_git_folder(part) {
            return Err(bad_path("a part is named .git"));
        }
    }
    Ok(())
}

/// Whether a file system may read `part` as `.git`: in any letter case, with characters HFS+
/// leaves out of a name, or as the short name Windows gives it. A file below such a folder can
/// run programs when git reads it (hooks, `config`), so a project never has one.
fn is_git_folder(part: &str) -> bool {
    const LEFT_OUT: &[char] = &[
        '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}',
        '\u{202d}', '\u{202e}', '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}',
        '\u{206f}', '\u{feff}',
    ];
    let name: String = part.chars().filter(|c| !LEFT_OUT.contains(c)).collect();
    name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1")
}

/// The path's key: two paths with the same key are one file. Lower case, from the standard
/// library's Unicode rules. The server never takes a key from a request.
pub fn path_key(path: &str) -> String {
    path.to_lowercase()
}

/// Whether the file at `path` is a plan: Markdown, in a folder `plans` at any depth.
pub fn is_plan_path(path: &str) -> bool {
    let key = path_key(path);
    key.ends_with(".md") && (key.starts_with("plans/") || key.contains("/plans/"))
}

/// Who sees the file at `path`: `personal/…` (in any letter case) is only its person's.
pub fn visibility(path: &str) -> Visibility {
    if path_key(path).starts_with("personal/") {
        Visibility::Personal
    } else {
        Visibility::Team
    }
}

/// Names the scan never tracks (plan 07, 5.3): system and editor litter, the marker, and every
/// folder named `.git`, `node_modules`, `__pycache__` or `.venv` with all it holds.
pub fn ignored(path: &str) -> bool {
    const FOLDERS: &[&str] = &[".git", "node_modules", "__pycache__", ".venv"];
    const NAMES: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini", "icon\r", MARKER];
    const STARTS: &[&str] = &["._", ".#", "~$"];
    const ENDS: &[&str] = &["~", ".swp", ".swx", ".tmp", ".part", ".crdownload"];
    let parts: Vec<&str> = path.split('/').collect();
    let Some((name, folders)) = parts.split_last() else {
        return false;
    };
    if folders.iter().any(|f| FOLDERS.contains(f)) || FOLDERS.contains(name) {
        return true;
    }
    let lower = name.to_lowercase();
    NAMES.contains(&lower.as_str())
        || STARTS.iter().any(|s| lower.starts_with(s))
        || ENDS.iter().any(|e| lower.ends_with(e))
}

/// The date of `at` in UTC as `yyyy-mm-dd hhmm`.
pub fn utc_minute(at: Millis) -> String {
    let secs = at.0.div_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}{:02}",
        rest / 3_600,
        (rest % 3_600) / 60
    )
}

fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The path of a conflict copy (plan 07, 3.7): `notes/rollout.md` becomes
/// `notes/rollout (conflict, ana-s-macbook, 2026-12-13 1502).md`. `who` is cleaned by
/// [`crate::project::name_from`] and cut to 40 characters; `at` is shown in UTC. While
/// `taken(path)` is true, ` 2`, ` 3`… goes before the closing bracket. For any `path` that passes
/// [`check_path`], the result does too, and is as visible as `path` ([`visibility`]): a long name
/// is cut, and a copy that can't fit in its folder goes to the top of the project, or to the top
/// of `personal/` for a personal file.
pub fn conflict_path(path: &str, who: &str, at: Millis, taken: impl Fn(&str) -> bool) -> String {
    let (dir, name) = match path.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, path),
    };
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    // A personal file's copy stays personal: when it can't fit in its folder, it goes to the top
    // of `personal/`, written as the path writes it.
    let personal = dir
        .and_then(|d| d.split('/').next())
        .filter(|_| visibility(path) == Visibility::Personal);
    let who = crate::project::name_from(who);
    let who = cut(&who, 40).trim_end_matches('-');
    let date = utc_minute(at);
    for n in 1u32.. {
        let number = if n == 1 {
            String::new()
        } else {
            format!(" {n}")
        };
        let suffix = format!(" (conflict, {who}, {date}{number}){ext}");
        let room = MAX_SEGMENT_BYTES - suffix.len();
        let dir_here = dir
            .filter(|d| d.len() + 1 + suffix.len() < MAX_PATH_BYTES)
            .or(personal);
        let room = match dir_here {
            Some(d) => room.min(MAX_PATH_BYTES - d.len() - 1 - suffix.len()),
            None => room,
        };
        let mut stem_here = cut(stem, room);
        if stem_here.is_empty() {
            stem_here = "file";
        }
        let segment = format!("{stem_here}{suffix}");
        let candidate = match dir_here {
            Some(d) => format!("{d}/{segment}"),
            None => segment,
        };
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!("some number is free")
}

/// Whether [`conflict_path`] gave this path. A file keeps its path, so this tells that it began as a
/// conflict copy also once a person kept it as a file of its own ([`ResolveAction::KeepBoth`]).
pub fn is_conflict_path(path: &str) -> bool {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    let inside = name.rsplit_once(" (conflict, ").map(|(_, rest)| rest);
    let inside = inside.and_then(|rest| rest.split_once(')'));
    let Some((_, date)) = inside.and_then(|(inside, _)| inside.rsplit_once(", ")) else {
        return false;
    };
    let mut parts = date.split(' ');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let day = parts.next().unwrap_or_default();
    let is_day = day.len() == 10 && day.split('-').count() == 3 && day.split('-').all(digits);
    let is_minute = parts.next().is_some_and(|t| t.len() == 4 && digits(t));
    is_day && is_minute && parts.next().is_none_or(digits) && parts.next().is_none()
}

/// The name a session's plan gets when the session holds a work item: `<number>-<title>` for an
/// item with a number, else the title; the title cleaned by [`crate::project::name_from`] and cut
/// to 40 characters. The core gives it to [`plan_path`].
pub fn item_plan_name(number: Option<i64>, title: &str) -> String {
    let title = crate::project::name_from(title);
    let title = cut(&title, 40).trim_end_matches('-');
    match number {
        Some(n) => format!("{n}-{title}"),
        None => title.to_owned(),
    }
}

/// Where a session's saved plan goes: `personal/plans/<date>-<name>.md`. `name` (an item's
/// title or a session's handle) is cleaned by [`crate::project::name_from`] and cut to 80
/// characters, so the result always passes [`check_path`].
pub fn plan_path(date: &str, name: &str) -> String {
    let name = crate::project::name_from(name);
    let name = cut(&name, 80).trim_end_matches('-');
    let date: String = date
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '-')
        .take(10)
        .collect();
    format!("personal/plans/{date}-{name}.md")
}

/// Where a review of a session's work is written: `reviews/<date>-<name>.md`, the session's
/// title cleaned by [`crate::project::name_from`] (`work` when it has no letters) and cut to 40
/// characters, so the result always passes [`check_path`].
pub fn review_path(date: &str, title: &str) -> String {
    let name = if title.chars().any(|c| c.is_ascii_alphanumeric()) {
        crate::project::name_from(title)
    } else {
        "work".to_owned()
    };
    let name = cut(&name, 40).trim_end_matches('-');
    let date: String = date
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '-')
        .take(10)
        .collect();
    format!("reviews/{date}-{name}.md")
}

/// The folder of the saved plans: every path [`plan_path`] makes starts with it.
pub const PLANS_FOLDER: &str = "personal/plans/";

// ---- Finding files (plan 07, 4.4 and 4.5) ----

/// How much of a file's start is read for its first heading.
pub const HEADING_READ_BYTES: usize = 4_096;

/// The first heading of a text: its first line that isn't blank, when that line is a Markdown
/// heading (`#` to `######`, then a space). Its text, without the `#`s.
pub fn first_heading(text: &str) -> Option<&str> {
    let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
    let marks = line.len() - line.trim_start_matches('#').len();
    if !(1..=6).contains(&marks) || !line[marks..].starts_with([' ', '\t']) {
        return None;
    }
    let heading = line[marks..].trim().trim_end_matches('#').trim_end();
    (!heading.is_empty()).then_some(heading)
}

/// The words of a text, lower case, split at every character that isn't a letter or a digit,
/// with every date (`2026-12-13`) left out first: a plan's name starts with one.
fn words(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let b = lower.as_bytes();
    let mut kept = String::with_capacity(lower.len());
    let mut i = 0;
    while i < b.len() {
        let date = b.len() - i >= 10
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
            && b[i..i + 10].iter().enumerate().all(|(k, c)| match k {
                4 | 7 => *c == b'-',
                _ => c.is_ascii_digit(),
            })
            && b.get(i + 10).is_none_or(|c| !c.is_ascii_alphanumeric());
        if date {
            kept.push(' ');
            i += 10;
            continue;
        }
        let c = lower[i..].chars().next().unwrap_or(' ');
        kept.push(c);
        i += c.len_utf8();
    }
    kept.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether a file mentions a work item: its name or its first heading does (plan 07, 4.5). The
/// one rule, for the hook, the sandbox and the tools.
///
/// - An item with a number (`#42`) is mentioned by that number standing alone: `42-add-csv.md`,
///   `issue 42`, `#42`, but not `420`, `v42` or the `12` of a date such as `2026-12-13`.
/// - Any item is mentioned by its title, cleaned by [`crate::project::name_from`], when that is
///   at least [`TITLE_MENTION_MIN`] characters: `add-csv-export` in `notes/add-csv-export.md`
///   or in the heading `# Add CSV export: the rollout`.
///
/// `path`: the file's path in its project; `heading`: [`first_heading`] of its text, if any.
pub fn mentions_item(path: &str, heading: Option<&str>, number: Option<i64>, title: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    let name = match file.rfind('.') {
        Some(dot) if dot > 0 => &file[..dot],
        _ => file,
    };
    let texts = [Some(name), heading];
    if let Some(n) = number {
        let n = n.to_string();
        if texts.iter().flatten().any(|t| words(t).contains(&n)) {
            return true;
        }
    }
    let title = crate::project::name_from(title);
    if title.len() < TITLE_MENTION_MIN {
        return false;
    }
    texts.iter().flatten().any(|t| {
        let cleaned = crate::project::name_from(t);
        format!("-{cleaned}-").contains(&format!("-{title}-"))
    })
}

/// The key that ties a saved plan to its work item (plan 07, 7.4): `#42` for an item with a
/// number, else its title as [`item_plan_name`] cleans it. The store keeps it for each plan file
/// ([`plan_item_of`]) and looks a session's item up by it.
pub fn plan_item_key(number: Option<i64>, title: &str) -> String {
    match number {
        Some(n) => format!("#{n}"),
        None => item_plan_name(None, title),
    }
}

/// The work item a saved plan is for, read from the plan file itself, as a [`plan_item_key`]:
/// the line under `plan.md`'s heading (`Session s_ab12cd, Claude Code. Item #42 "Add CSV
/// export". …`), else its name (`personal/plans/2026-12-13-42-add-csv-export.md`, made by
/// [`plan_path`] from [`item_plan_name`]). `start`: the file's first bytes, when it is text.
/// `None` for a file outside [`PLANS_FOLDER`], or one that names no item.
pub fn plan_item_of(path: &str, start: Option<&str>) -> Option<String> {
    let name = path.strip_prefix(PLANS_FOLDER)?;
    if name.contains('/') {
        return None;
    }
    if let Some(line) = start.and_then(session_line) {
        return item_in_header(line);
    }
    // `<date>-<number>-<title>.md`: the number right after the date.
    let stem = name.strip_suffix(".md").unwrap_or(name);
    let rest = stem.get(11..).filter(|_| {
        let d = stem.as_bytes();
        d.len() > 11
            && d[..10].iter().enumerate().all(|(k, c)| match k {
                4 | 7 => *c == b'-',
                _ => c.is_ascii_digit(),
            })
            && d[10] == b'-'
    })?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = &rest[digits.len()..];
    if digits.is_empty() || !(after.is_empty() || after.starts_with('-')) {
        return None;
    }
    Some(format!("#{}", digits.parse::<i64>().ok()?))
}

/// `plan.md`'s line under its heading, which says whose session saved it: one of the first five of
/// the text. The lines of the order that somebody wrote above it are not counted.
fn session_line(text: &str) -> Option<&str> {
    let lines = text.lines().filter(|l| !is_order_line(l));
    lines.take(5).find(|l| l.starts_with("Session "))
}

/// The item named by `plan.md`'s line under its heading: ` Item #42 "Title".` or ` Item
/// "Title".`. `None` when the line names no item.
fn item_in_header(line: &str) -> Option<String> {
    let at = line.find(". Item ")? + ". Item ".len();
    let rest = &line[at..];
    if let Some(num) = rest.strip_prefix('#') {
        let digits: String = num.chars().take_while(char::is_ascii_digit).collect();
        return Some(plan_item_key(Some(digits.parse().ok()?), ""));
    }
    let title = rest.strip_prefix('"')?;
    let end = title.find("\". ").or_else(|| title.rfind("\"."))?;
    Some(plan_item_key(None, &title[..end]))
}

/// One step read back from a saved `plan.md` or Markdown checklist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedPlanStep {
    pub text: String,
    pub status: PlanStep,
}

/// Counts of steps in a parsed plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanCounts {
    pub done: u32,
    pub in_progress: u32,
    pub pending: u32,
    pub dropped: u32,
    pub current_step: Option<String>,
}

/// Structured view of a saved `plan.md` (plan 07, 7.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedPlan {
    /// `Some(true)`: approved. `Some(false)`: refused. `None`: not shown / draft.
    pub approved: Option<bool>,
    pub steps: Vec<ParsedPlanStep>,
}

impl ParsedPlan {
    /// Step counts and the active (or next pending) step text.
    pub fn counts(&self) -> PlanCounts {
        let mut counts = PlanCounts::default();
        let mut first_doing: Option<String> = None;
        let mut first_pending: Option<String> = None;
        for step in &self.steps {
            match step.status {
                PlanStep::Done => counts.done += 1,
                PlanStep::InProgress => {
                    counts.in_progress += 1;
                    if first_doing.is_none() {
                        first_doing = Some(step.text.clone());
                    }
                }
                PlanStep::Pending => {
                    counts.pending += 1;
                    if first_pending.is_none() {
                        first_pending = Some(step.text.clone());
                    }
                }
                PlanStep::Dropped => counts.dropped += 1,
            }
        }
        counts.current_step = first_doing.or(first_pending);
        counts
    }
}

/// Parses approval status and checklist steps from a saved `plan.md` or standard Markdown plan.
pub fn parse_plan_steps(markdown: &str) -> ParsedPlan {
    let mut approved = None;
    let mut steps = Vec::new();
    let mut in_fence = false;
    for raw in markdown.lines() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(rest) = line.strip_prefix("## Plan (") {
            if rest.starts_with("approved") {
                approved = Some(true);
            } else if rest.starts_with("not approved") {
                approved = Some(false);
            }
            continue;
        }
        let body = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
        let Some(body) = body else { continue };
        let parsed = if let Some(text) = body
            .strip_prefix("[x] ")
            .or_else(|| body.strip_prefix("[X] "))
        {
            Some((PlanStep::Done, text))
        } else if let Some(text) = body.strip_prefix("[-] ") {
            let text = text.strip_prefix("(dropped) ").unwrap_or(text);
            Some((PlanStep::Dropped, text))
        } else if let Some(text) = body.strip_prefix("[ ] ") {
            if let Some(doing) = text.strip_prefix("(doing) ") {
                Some((PlanStep::InProgress, doing))
            } else {
                Some((PlanStep::Pending, text))
            }
        } else {
            None
        };
        if let Some((status, text)) = parsed {
            let text = text.trim();
            if !text.is_empty() {
                steps.push(ParsedPlanStep {
                    text: text.to_owned(),
                    status,
                });
            }
        }
    }
    ParsedPlan { approved, steps }
}

// ---- The nudge at a turn's end ----

/// The words that make a Markdown file in the repository read as a plan or a document for a
/// person, when they are a word of its path or of its first heading.
pub const DOCUMENT_WORDS: &[&str] = &[
    "plan",
    "plans",
    "proposal",
    "proposals",
    "notes",
    "design",
    "roadmap",
    "todo",
];

/// File names that are never a document for the person, whatever they hold (letter case
/// ignored): the files a repository keeps about itself, and the agents' instruction files.
pub const NOT_DOCUMENTS: &[&str] = &[
    "readme.md",
    "changelog.md",
    "changes.md",
    "history.md",
    "license.md",
    "contributing.md",
    "code_of_conduct.md",
    "security.md",
    "agents.md",
    "claude.md",
    "gemini.md",
];

/// Folders whose Markdown is never the agent's document: other people's code.
const NOT_DOCUMENT_FOLDERS: &[&str] = &["node_modules", "vendor", "third_party"];

/// The most bytes of a file [`plan_like`] needs: its first heading and its checklist are near
/// the top.
pub const PLAN_LIKE_READ_MAX: usize = 64 * 1024;

/// Whether a Markdown file the session changed in the repository reads as a plan or a document
/// for a person, which belongs in the project files (the nudge at a turn's end). `path`: the
/// repository path, with `/`; `text`: the file's first bytes ([`PLAN_LIKE_READ_MAX`]), `None`
/// when it can't be read (gone, or not text).
///
/// The rule, cheap and with few false alarms:
///
/// - Only `.md` and `.markdown` files, and none that is gone.
/// - Never a file named in [`NOT_DOCUMENTS`], never under a folder whose name starts with a dot
///   (`.github/`, `.rondun/`, a tool's own folder), and never under `node_modules/`, `vendor/`
///   or `third_party/`.
/// - Then it is plan-like when a word of its path (folders and name, split at anything but a
///   letter or digit) or of its first heading is one of [`DOCUMENT_WORDS`], or when it holds a
///   Markdown checklist of at least two steps ([`parse_plan_steps`]).
///
/// Ordinary docs of the repository (`docs/api.md`, `docs/open-questions.md`) are not plan-like
/// unless their name, heading or checklist says so.
///
/// It is also the one rule both sides use to tie a project file to a session's plan (the
/// machine's store and the server's `session_plans`), so a plan-shaped file outside `plans/`
/// counts too: add no rule of a path beside it.
pub fn plan_like(path: &str, text: Option<&str>) -> bool {
    let Some(text) = text else {
        return false;
    };
    let lower = path.to_lowercase();
    if !(lower.ends_with(".md") || lower.ends_with(".markdown")) {
        return false;
    }
    let mut parts: Vec<&str> = lower.split('/').filter(|p| !p.is_empty()).collect();
    let Some(name) = parts.pop() else {
        return false;
    };
    if NOT_DOCUMENTS.contains(&name)
        || parts
            .iter()
            .any(|d| d.starts_with('.') || NOT_DOCUMENT_FOLDERS.contains(d))
    {
        return false;
    }
    let says = |t: &str| {
        words(t)
            .iter()
            .any(|w| DOCUMENT_WORDS.contains(&w.as_str()))
    };
    let stem = name
        .strip_suffix(".markdown")
        .or_else(|| name.strip_suffix(".md"))
        .unwrap_or(name);
    if parts.iter().any(|d| says(d)) || says(stem) {
        return true;
    }
    let heading = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with('#'))
        .map(|l| l.trim_start_matches('#'));
    if heading.is_some_and(says) {
        return true;
    }
    parse_plan_steps(text).steps.len() >= 2
}

/// The most files [`save_nudge`] names.
pub const SAVE_NUDGE_FILES_MAX: usize = 3;

/// What the agent is told, once, after a turn in which it changed plan-like Markdown in the
/// repository and saved no project file. `paths` is not empty.
pub fn save_nudge(paths: &[String]) -> String {
    let shown = paths.len().min(SAVE_NUDGE_FILES_MAX);
    let mut list = paths[..shown].join(", ");
    if paths.len() > shown {
        list.push_str(&format!(" and {} more", paths.len() - shown));
    }
    format!(
        "rondun: you wrote {list} in the repository and saved no project file. If it is a plan, a proposal, notes or another document for a person, save it as a project file with sync_file_write (or in the project's folder named at the session's start; plans as personal/plans/<name>.md); if it belongs in git, ignore this."
    )
}

/// The words a list of plans shows for one plan (the desktop app's Plans screen).
///
/// - A session's saved plan (`# Plan`, then `Session s_ab12cd, Claude Code. Item #42 "Add CSV
///   export". …`): the item's title.
/// - Else the text's first heading, unless it only says "Plan".
/// - Else the file's name in words, without its date and item number:
///   `personal/plans/2026-12-13-42-add-csv-export.md` reads "Add csv export".
///
/// `start`: the file's first bytes, when it is text. Never empty: a name with no letters reads
/// "Plan".
pub fn plan_title(path: &str, start: Option<&str>) -> String {
    if let Some(text) = start {
        let header = session_line(text);
        if let Some(title) = header.and_then(title_in_header) {
            return title.to_owned();
        }
        if let Some(h) = first_heading(text)
            && !h.eq_ignore_ascii_case("plan")
            && header.is_none()
        {
            return h.to_owned();
        }
    }
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = match file.rfind('.') {
        Some(dot) if dot > 0 => &file[..dot],
        _ => file,
    };
    let mut parts: Vec<&str> = stem
        .split(['-', '_', ' '])
        .filter(|p| !p.is_empty())
        .collect();
    // `<yyyy>-<mm>-<dd>-` and the item's number after it.
    let dated = parts.len() > 3
        && parts[0].len() == 4
        && parts[1].len() == 2
        && parts[2].len() == 2
        && parts[..3]
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_digit()));
    if dated {
        parts.drain(..3);
        if parts.len() > 1 && parts[0].bytes().all(|b| b.is_ascii_digit()) {
            parts.remove(0);
        }
    }
    let words = parts.join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Plan".to_owned(),
    }
}

/// The item's title in `plan.md`'s line under its heading: ` Item #42 "Title".` or ` Item
/// "Title".`. `None` when the line names no title.
fn title_in_header(line: &str) -> Option<&str> {
    let at = line.find(". Item ")? + ". Item ".len();
    let rest = &line[at..];
    let open = rest.find('"')?;
    // Only a number and a space may stand before the title.
    if !rest[..open]
        .chars()
        .all(|c| c == '#' || c == ' ' || c.is_ascii_digit())
    {
        return None;
    }
    let title = &rest[open + 1..];
    let end = title.find("\". ").or_else(|| title.rfind("\"."))?;
    let title = title[..end].trim();
    (!title.is_empty()).then_some(title)
}

/// The shortest cleaned title that counts as a mention: shorter ones (`fix`, `docs`) are in
/// too many names.
pub const TITLE_MENTION_MIN: usize = 8;

/// `sync_files_search`: the most matches one answer gives, and the default.
pub const SEARCH_MATCHES: usize = 50;
/// The most matches one file gives, so one file doesn't fill the answer.
pub const SEARCH_PER_FILE: usize = 10;
/// The most bytes of a line a match shows.
pub const SEARCH_CONTEXT_BYTES: usize = 160;
/// The most bytes of the text to find.
pub const SEARCH_TEXT_MAX_BYTES: usize = 200;
/// The most bytes of content one search reads; past it the answer says `more`.
pub const SEARCH_READ_BYTES: u64 = 32 * 1_048_576;

// ---- The one write, on the server (3.5) ----

/// A version row with this write's id already exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Repeated {
    /// Its SHA-256 equals this write's.
    pub same_content: bool,
    /// It is version 1 of a conflict copy: the answer is the same 409 as the first time.
    pub was_conflict_copy: bool,
}

/// What `PUT …/files/{file}/writes/{write}` finds, read under the project's and the file's locks.
/// The caller runs [`check_path`] on the request's path first, and checks the reader may write
/// there ([`can_write`], [`crate::project::agent_reach`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteFacts {
    /// A version row with this write's id already exists.
    pub repeated: Option<Repeated>,
    /// The file with this id, if it exists: its status now and its head version.
    pub file: Option<(FileStatus, i64)>,
    /// No file has this id, and another live file of the same audience has this path: its head.
    pub path_taken_by: Option<i64>,
    /// The content and the executable flag equal the head version's (of `file`, or of the file
    /// that has the path).
    pub same_as_head: bool,
    /// The version the caller saw. 0: none.
    pub base_version: i64,
    pub size: usize,
    pub live_files: usize,
    pub stored_bytes: i64,
    pub team_bytes: i64,
}

/// What a write does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteOutcome {
    /// The same write again: 200 with what it made the first time (or its 409 again).
    Same,
    /// The file already has exactly this content: 200, and nothing is stored.
    Unchanged,
    /// A new file, version 1.
    Created,
    /// The next version of the file.
    NewVersion,
    /// The file was deleted; this write brings it back. The answer says so.
    Restored,
    /// The caller's base is old, or another file has the path: the content is stored as a
    /// conflict copy, and the answer is 409 `stale`.
    ConflictCopy,
}

fn quota(f: &WriteFacts, new_live_file: bool) -> Result<(), Refusal> {
    let size = i64::try_from(f.size).unwrap_or(i64::MAX);
    if f.stored_bytes.saturating_add(size) > MAX_PROJECT_BYTES {
        return Err(Refusal::with_message(Code::QuotaFull, PROJECT_BYTES_FULL));
    }
    if new_live_file && f.live_files + 1 > MAX_FILES {
        return Err(Refusal::with_message(Code::QuotaFull, PROJECT_FILES_FULL));
    }
    if f.team_bytes.saturating_add(size) > MAX_TEAM_BYTES {
        return Err(Refusal::with_message(Code::QuotaFull, TEAM_FULL));
    }
    Ok(())
}

/// The one write of a project file (plan 07, 3.5). Nothing a refused write stores.
pub fn write(f: &WriteFacts) -> Result<WriteOutcome, Refusal> {
    if let Some(r) = f.repeated {
        return if r.same_content {
            Ok(WriteOutcome::Same)
        } else {
            refuse(Code::IdReused)
        };
    }
    if f.size > MAX_FILE_BYTES {
        return Err(Refusal::with_message(Code::BadInput, WRITE_TOO_BIG));
    }
    let outcome = outcome_of(f.file, f.path_taken_by, f.same_as_head, f.base_version)?;
    if outcome == WriteOutcome::Unchanged {
        return Ok(outcome);
    }
    quota(f, makes_live_file(outcome))?;
    Ok(outcome)
}

/// What a write, or an upload's commit, makes of a file, before any limit: the one table for
/// [`write`] and `crate::project_upload::upload_commit`. `Unchanged` stores nothing.
pub(crate) fn outcome_of(
    file: Option<(FileStatus, i64)>,
    path_taken_by: Option<i64>,
    same_as_head: bool,
    base_version: i64,
) -> Result<WriteOutcome, Refusal> {
    Ok(match file {
        Some((FileStatus::Gone, _)) => return refuse(Code::NotFound),
        Some((FileStatus::Deleted, _)) => WriteOutcome::Restored,
        Some((FileStatus::Live, _)) if same_as_head => WriteOutcome::Unchanged,
        Some((FileStatus::Live, head)) if base_version == head => WriteOutcome::NewVersion,
        Some((FileStatus::Live, _)) => WriteOutcome::ConflictCopy,
        None => match path_taken_by {
            Some(_) if same_as_head => WriteOutcome::Unchanged,
            Some(_) => WriteOutcome::ConflictCopy,
            None => WriteOutcome::Created,
        },
    })
}

/// Whether a write makes one more live file: a new file, a deleted one back, or a conflict copy.
pub fn makes_live_file(outcome: WriteOutcome) -> bool {
    matches!(
        outcome,
        WriteOutcome::Created | WriteOutcome::Restored | WriteOutcome::ConflictCopy
    )
}

// ---- Other moves of a file, on the server ----

/// A move of a file's stored state, other than a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileMove {
    /// A person deletes it, having seen version `seen`; `head` is its head now.
    Delete { seen: i64, head: i64 },
    /// A person restores it. `version: None` undoes a delete; `Some(status)` brings back the
    /// content of an old version, whose status is given.
    Restore {
        seen: i64,
        head: i64,
        version: Option<VersionStatus>,
    },
    /// The sweep purges it; `due`: its time is up (30 days deleted, or 7 days after its person
    /// left), read in the same `WHERE`.
    Purge { due: bool },
    /// A person deletes a deleted file permanently, having seen version `seen` (its delete);
    /// `head` is its head now. Its content is cleared now instead of after its 30 days. Asking
    /// again for a file already purged is the same answer.
    PurgeNow { seen: i64, head: i64 },
}

/// The one function that moves a file's stored state. `status` is [`file_status`] now. Who may
/// do it is [`can_delete`]'s; the caller checks that first.
pub fn file_step(from: FileState, status: FileStatus, mv: FileMove) -> Result<FileState, Refusal> {
    match mv {
        FileMove::Purge { due } => match from {
            FileState::Purged => Ok(FileState::Purged),
            _ if due => Ok(FileState::Purged),
            _ => refuse(Code::WrongState),
        },
        // A deleted file whose 30 days are over reads `gone` but isn't purged yet: purging it
        // now is what the sweep would do.
        FileMove::PurgeNow { seen, head } => match from {
            FileState::Purged => Ok(FileState::Purged),
            FileState::Deleted => {
                check_version(seen, head)?;
                Ok(FileState::Purged)
            }
            FileState::Live => Err(Refusal::with_message(
                Code::WrongState,
                "Only a deleted file is deleted permanently. Delete it first.",
            )),
        },
        _ if status == FileStatus::Gone => match mv {
            FileMove::Restore { .. } => Err(Refusal::with_message(
                Code::Expired,
                "This file can't be restored any more.",
            )),
            _ => refuse(Code::NotFound),
        },
        FileMove::Delete { seen, head } => {
            check_version(seen, head)?;
            Ok(FileState::Deleted)
        }
        FileMove::Restore {
            seen,
            head,
            version: None,
        } => {
            if from != FileState::Deleted {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "This file isn't deleted.",
                ));
            }
            check_version(seen, head)?;
            Ok(FileState::Live)
        }
        FileMove::Restore {
            seen,
            head,
            version: Some(v),
        } => {
            check_version(seen, head)?;
            if v != VersionStatus::Stored {
                return Err(Refusal::with_message(
                    Code::Expired,
                    "This version is no longer kept.",
                ));
            }
            Ok(FileState::Live)
        }
    }
}

/// The guard of "Delete old versions" (clear the content of every version of a file but its
/// newest): the file is live and the person saw its newest version, so the content they keep is
/// the one they saw. Who may is [`can_delete`]'s. Asking again is the same answer: there is
/// nothing left to clear.
pub fn purge_versions(status: FileStatus, seen: i64, head: i64) -> Result<(), Refusal> {
    match status {
        FileStatus::Gone => refuse(Code::NotFound),
        FileStatus::Deleted => Err(Refusal::with_message(
            Code::WrongState,
            "This file is deleted. Delete it permanently instead.",
        )),
        FileStatus::Live => check_version(seen, head),
    }
}

/// The guard of one `project_files_delete`: one to [`DELETE_MANY_MAX`] files, each named once.
/// Each file is then deleted as `project_file_delete` would, and refused on its own.
pub fn check_delete_many(files: &[&str]) -> Result<(), Refusal> {
    if files.is_empty() {
        return Err(Refusal::with_message(
            Code::BadInput,
            "Name at least one file.",
        ));
    }
    if files.len() > DELETE_MANY_MAX {
        return Err(Refusal::with_message(
            Code::BadInput,
            "Delete at most 500 files at once.",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    if !files.iter().all(|f| seen.insert(*f)) {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A file is named twice.",
        ));
    }
    Ok(())
}

/// A file as readers see it (the twin of the SQL rule `file_status`). `delete_left`: it isn't
/// deleted, or its 30 days aren't over. `owner_allowed`: it isn't a personal file whose person
/// left the team, after it was made, 7 or more days ago.
pub fn file_status(state: FileState, delete_left: bool, owner_allowed: bool) -> FileStatus {
    match state {
        FileState::Purged => FileStatus::Gone,
        _ if !owner_allowed => FileStatus::Gone,
        FileState::Deleted if !delete_left => FileStatus::Gone,
        FileState::Deleted => FileStatus::Deleted,
        FileState::Live => FileStatus::Live,
    }
}

/// `delete_left` for [`file_status`]: not deleted, or deleted less than [`DELETED_KEEP`] ago.
pub fn delete_left(deleted_at: Option<Millis>, now: Millis) -> bool {
    deleted_at.is_none_or(|d| (d + DELETED_KEEP).is_after(now))
}

/// When a deleted file stops being restorable.
pub fn restorable_until(deleted_at: Millis) -> Millis {
    deleted_at + DELETED_KEEP
}

/// `owner_allowed` for [`file_status`]. `left_at`: when the file's person left the team, if they
/// did and haven't joined again; `None` for a team file.
pub fn owner_allowed(created_at: Millis, left_at: Option<Millis>, now: Millis) -> bool {
    match left_at {
        Some(left) if left >= created_at => (left + PERSONAL_AFTER_LEAVING).is_after(now),
        _ => true,
    }
}

/// A version as readers see it (the twin of the SQL rule `file_version_status`).
pub fn version_status(state: VersionState, among_newest: bool, within_keep: bool) -> VersionStatus {
    match state {
        VersionState::Purged => VersionStatus::Purged,
        VersionState::Stored if among_newest || within_keep => VersionStatus::Stored,
        VersionState::Stored => VersionStatus::Expired,
    }
}

/// `among_newest` for [`version_status`]: one of the newest [`VERSIONS_KEPT`] of its file.
pub fn among_newest(version: i64, head: i64) -> bool {
    version > head - VERSIONS_KEPT
}

/// `within_keep` for [`version_status`]: made less than [`VERSION_KEEP`] ago.
pub fn within_keep(created_at: Millis, now: Millis) -> bool {
    (created_at + VERSION_KEEP).is_after(now)
}

// ---- A file's sync, on a machine (3.6) ----

/// A move of a file's sync on a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMove {
    /// The scan, a tool or a checkpoint found new content, or that the file is gone.
    Changed,
    /// Before sending: a secret, too large, a name other systems can't take.
    Hold(HeldBack),
    /// The server stored the write. `disk_is_what_was_sent`: nobody edited meanwhile.
    Accepted { disk_is_what_was_sent: bool },
    /// The server refused it for good ([`push_refusal_settles`]).
    Refused,
    /// The server answered `stale` and made the conflict copy.
    Stale,
    /// Both files are in place on this machine.
    Resolved { disk_is_what_was_sent: bool },
    /// A newer version from the server replaced the clean file on disk. Also a read-only
    /// file's pull: `held_back` (with `read_only`, which the store checks in its `WHERE`) to
    /// `synced`.
    Pulled,
    /// The server answered a delete with `stale` and no conflict copy: someone changed the file
    /// meanwhile, so the delete is dropped and the team's version comes back at the next fetch
    /// (plan 07, 5.5). `disk_is_what_was_sent`: the file is still gone here; else a new file
    /// was made at its path meanwhile, and it waits to be sent on its old base.
    DeleteDropped { disk_is_what_was_sent: bool },
    /// The project's `quota_full` stop ended (a write was stored, or a person freed space): a
    /// write the server refused `quota_full` waits to be sent again. Only such a refusal moves
    /// back; the store checks the refusal's code in its `WHERE`. A `quota_full` refusal is
    /// therefore never final, and no other refusal is ever sent again by it.
    QuotaEnded,
    /// A person shares what waited for their yes: `held_back` (with `not_shared`, which the store
    /// checks in its `WHERE`) to `pending`.
    Shared,
}

/// Every [`SyncMove`] with one sample reason, for tests that go over every pair.
pub const SYNC_MOVES: &[SyncMove] = &[
    SyncMove::Changed,
    SyncMove::Hold(HeldBack::Secret),
    SyncMove::Accepted {
        disk_is_what_was_sent: true,
    },
    SyncMove::Accepted {
        disk_is_what_was_sent: false,
    },
    SyncMove::Refused,
    SyncMove::Stale,
    SyncMove::Resolved {
        disk_is_what_was_sent: true,
    },
    SyncMove::Resolved {
        disk_is_what_was_sent: false,
    },
    SyncMove::Pulled,
    SyncMove::DeleteDropped {
        disk_is_what_was_sent: true,
    },
    SyncMove::DeleteDropped {
        disk_is_what_was_sent: false,
    },
    SyncMove::QuotaEnded,
    SyncMove::Shared,
];

/// The one function that moves a file's sync on a machine (plan 07, 3.6). The store puts `from`
/// in its `WHERE`. Repeating the move that settled a row gives the same state; every other pair
/// not in the table is `wrong_state`.
pub fn file_sync_step(from: FileSync, mv: SyncMove) -> Result<FileSync, Refusal> {
    use FileSync as S;
    match (from, mv) {
        (S::Conflict, SyncMove::Changed) => Ok(S::Conflict),
        (_, SyncMove::Changed) => Ok(S::Pending),
        (S::Pending | S::HeldBack, SyncMove::Hold(_)) => Ok(S::HeldBack),
        (
            S::Pending,
            SyncMove::Accepted {
                disk_is_what_was_sent: true,
            },
        ) => Ok(S::Synced),
        (
            S::Pending,
            SyncMove::Accepted {
                disk_is_what_was_sent: false,
            },
        ) => Ok(S::Pending),
        (S::Pending | S::Refused, SyncMove::Refused) => Ok(S::Refused),
        (S::Pending | S::Conflict, SyncMove::Stale) => Ok(S::Conflict),
        (
            S::Conflict,
            SyncMove::Resolved {
                disk_is_what_was_sent: true,
            },
        ) => Ok(S::Synced),
        (
            S::Conflict,
            SyncMove::Resolved {
                disk_is_what_was_sent: false,
            },
        ) => Ok(S::Pending),
        (S::Synced | S::HeldBack, SyncMove::Pulled) => Ok(S::Synced),
        (
            S::Pending,
            SyncMove::DeleteDropped {
                disk_is_what_was_sent: true,
            },
        ) => Ok(S::Synced),
        (
            S::Pending,
            SyncMove::DeleteDropped {
                disk_is_what_was_sent: false,
            },
        ) => Ok(S::Pending),
        (S::Refused, SyncMove::QuotaEnded) => Ok(S::Pending),
        (S::HeldBack, SyncMove::Shared) => Ok(S::Pending),
        _ => refuse(Code::WrongState),
    }
}

/// The word a screen shows for a file on this machine (the twin of the SQL rule `file_word`).
/// `incoming`: the team has a newer version than the one on disk.
pub fn file_word(home: Home, sync: FileSync, incoming: bool) -> FileWord {
    if home == Home::Machine {
        return FileWord::OnlyHere;
    }
    match sync {
        FileSync::Synced if incoming => FileWord::Incoming,
        FileSync::Pending => FileWord::Pending,
        FileSync::Synced => FileWord::Synced,
        FileSync::HeldBack => FileWord::HeldBack,
        FileSync::Refused => FileWord::Refused,
        FileSync::Conflict => FileWord::Conflict,
    }
}

/// Whether the server's refusal of a file write settles it (`refused`). Not a member, signed
/// out, update required and cloud ended leave it `pending` for the sending loop to handle; so
/// does a failure that may pass if sent again (500, 503), which isn't a refusal of the write.
pub fn push_refusal_settles(code: Code) -> bool {
    !matches!(
        code,
        Code::NotMember | Code::SignedOut | Code::UpdateRequired | Code::CloudEnded
    ) && !code.is_retryable()
}

// ---- Who may do what (8.1) ----

/// Who asks about a file, read again in the same transaction as the write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reader {
    /// `None`: not a member (any more).
    pub role: Option<Role>,
    pub surface: Surface,
    /// A cloud key acts as an agent of its maker.
    pub via_cloud_key: bool,
}

impl Reader {
    /// The reader for an actor.
    pub fn from_actor(actor: &Actor, via_cloud_key: bool) -> Reader {
        Reader {
            role: actor.role,
            surface: actor.surface,
            via_cloud_key,
        }
    }

    /// A person, not an agent and not a cloud key.
    pub fn is_person(&self) -> bool {
        self.surface.is_person() && !self.via_cloud_key
    }
}

/// Whether the reader may read a file of this audience. `owner_is_reader`: the file is under
/// `personal/` and is the reader's own. Nobody else reads a personal file, not even an admin.
/// What an agent reaches across projects is [`crate::project::agent_reach`]'s.
pub fn can_read(reader: &Reader, owner_is_reader: bool, visibility: Visibility) -> bool {
    reader.role.is_some() && (visibility == Visibility::Team || owner_is_reader)
}

/// Whether the reader may write a file of this audience. The same as reading; a shortcut's
/// read-only reach is [`crate::project::agent_reach`]'s.
pub fn can_write(reader: &Reader, owner_is_reader: bool, visibility: Visibility) -> bool {
    can_read(reader, owner_is_reader, visibility)
}

/// Whether the reader may delete, restore, resolve or share: a person who may write it. Never an
/// agent, never a cloud key.
pub fn can_delete(reader: &Reader, owner_is_reader: bool, visibility: Visibility) -> bool {
    reader.is_person() && can_write(reader, owner_is_reader, visibility)
}

/// The guard of resolving a conflict copy (plan 07, 3.7). `copy`: the copy's status;
/// `is_open`: its `conflict_of` is set; `original`: the original's status and head;
/// `seen_original`: for `use_copy`, the original's version the person saw.
pub fn resolve(
    action: ResolveAction,
    copy: FileStatus,
    is_open: bool,
    original: Option<(FileStatus, i64)>,
    seen_original: Option<i64>,
    actor: &Reader,
) -> Result<(), Refusal> {
    if actor.role.is_none() {
        return refuse(Code::NotMember);
    }
    if !actor.is_person() {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "Only a person resolves a conflict.",
        ));
    }
    if copy == FileStatus::Gone {
        return refuse(Code::NotFound);
    }
    if !is_open || copy != FileStatus::Live {
        return Err(Refusal::with_message(
            Code::WrongState,
            "This file isn't an open conflict copy.",
        ));
    }
    match action {
        ResolveAction::KeepBoth => Ok(()),
        ResolveAction::UseCopy => {
            let Some((status, head)) = original else {
                return refuse(Code::WrongState);
            };
            if status == FileStatus::Gone {
                return refuse(Code::WrongState);
            }
            let Some(seen) = seen_original else {
                return Err(Refusal::with_message(
                    Code::BadInput,
                    "Say which version of the original you saw.",
                ));
            };
            check_version(seen, head)
        }
    }
}

const GONE: &str = "It is gone.";

/// The buttons of a file, for this reader. `old_versions`: a version older than the newest
/// still holds content.
pub fn file_actions(
    status: FileStatus,
    is_open_conflict: bool,
    old_versions: bool,
    visibility: Visibility,
    owner_is_reader: bool,
    reader: &Reader,
) -> Vec<Allowed> {
    let all = [
        Action::WriteFile,
        Action::DeleteFile,
        Action::RestoreFile,
        Action::KeepBoth,
        Action::UseCopy,
        Action::ShareFile,
        Action::PurgeFile,
        Action::PurgeVersions,
    ];
    if reader.role.is_none() {
        return all.into_iter().map(|a| no(a, NOT_MEMBER)).collect();
    }
    let write = can_write(reader, owner_is_reader, visibility);
    let person = |a: Action| -> Option<Allowed> {
        if !reader.is_person() {
            Some(no(a, NOT_FOR_AGENTS))
        } else if !write {
            Some(no(a, "Only its person may change it."))
        } else {
            None
        }
    };
    let mut out = Vec::new();
    out.push(match status {
        FileStatus::Gone => no(Action::WriteFile, GONE),
        _ if !write => no(Action::WriteFile, "Only its person may change it."),
        _ => yes(Action::WriteFile),
    });
    out.push(person(Action::DeleteFile).unwrap_or(match status {
        FileStatus::Live => yes(Action::DeleteFile),
        FileStatus::Deleted => no(Action::DeleteFile, "It is deleted already."),
        FileStatus::Gone => no(Action::DeleteFile, GONE),
    }));
    out.push(person(Action::RestoreFile).unwrap_or(match status {
        FileStatus::Deleted => yes(Action::RestoreFile),
        FileStatus::Live => no(Action::RestoreFile, "It isn't deleted."),
        FileStatus::Gone => no(Action::RestoreFile, GONE),
    }));
    for a in [Action::KeepBoth, Action::UseCopy] {
        out.push(
            person(a).unwrap_or(if is_open_conflict && status == FileStatus::Live {
                yes(a)
            } else {
                no(a, "It isn't an open conflict copy.")
            }),
        );
    }
    out.push(
        person(Action::ShareFile).unwrap_or(match (visibility, status) {
            (Visibility::Team, _) => no(Action::ShareFile, "The team has it already."),
            (Visibility::Personal, FileStatus::Live) => yes(Action::ShareFile),
            (Visibility::Personal, _) => no(Action::ShareFile, "It isn't in the project now."),
        }),
    );
    out.push(person(Action::PurgeFile).unwrap_or(match status {
        FileStatus::Deleted => yes(Action::PurgeFile),
        FileStatus::Live => no(Action::PurgeFile, "Delete it first."),
        FileStatus::Gone => no(Action::PurgeFile, GONE),
    }));
    out.push(person(Action::PurgeVersions).unwrap_or(match status {
        FileStatus::Live if old_versions => yes(Action::PurgeVersions),
        FileStatus::Live => no(Action::PurgeVersions, "It has no old versions kept."),
        FileStatus::Deleted => no(
            Action::PurgeVersions,
            "It is deleted. Delete it permanently instead.",
        ),
        FileStatus::Gone => no(Action::PurgeVersions, GONE),
    }));
    out
}

/// The button of one version in a file's history: bring its content back.
pub fn version_actions(
    version: VersionStatus,
    kind: VersionKind,
    is_newest: bool,
    file: FileStatus,
    visibility: Visibility,
    owner_is_reader: bool,
    reader: &Reader,
) -> Vec<Allowed> {
    let a = Action::RestoreVersion;
    let verdict = if reader.role.is_none() {
        no(a, NOT_MEMBER)
    } else if !reader.is_person() {
        no(a, NOT_FOR_AGENTS)
    } else if !can_write(reader, owner_is_reader, visibility) {
        no(a, "Only its person may change it.")
    } else if file == FileStatus::Gone {
        no(a, GONE)
    } else if kind == VersionKind::Delete {
        no(a, "This version is a delete.")
    } else if is_newest && file == FileStatus::Live {
        no(a, "This is the file now.")
    } else if version != VersionStatus::Stored {
        no(a, "This version is no longer kept.")
    } else {
        yes(a)
    };
    vec![verdict]
}

// ---- The two versions of a file, answered by a person on this machine (3.7) ----

closed_list! {
    /// A person's answer to the two versions of a file: the file, and a conflict copy beside
    /// it. Each is one request to the team server ([`CopyAnswer::request`]), and none can be
    /// taken back once it is sent.
    pub enum CopyAnswer("conflict_copy_answer") {
        /// The copy's content becomes the file's next version, and the copy goes.
        UseCopy = "use_copy", "Use the copy",
        /// The file stays as it is, and the copy is deleted.
        KeepFile = "keep_file", "Keep the file",
        /// Both stay, as two ordinary files.
        KeepBoth = "keep_both", "Keep both",
    }
}

/// What an answer asks of the team server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyRequest {
    /// `project_file_resolve` on the copy, with this action. `seen_original` is the version of
    /// the file this machine has on disk.
    Resolve(ResolveAction),
    /// `project_file_delete` on the copy, with the copy's version as `seen_version`. Deleting a
    /// copy is a person's delete like any other ([`file_actions`]); it ends the conflict.
    DeleteCopy,
}

impl CopyAnswer {
    /// The request this answer makes.
    pub fn request(self) -> CopyRequest {
        match self {
            CopyAnswer::UseCopy => CopyRequest::Resolve(ResolveAction::UseCopy),
            CopyAnswer::KeepFile => CopyRequest::DeleteCopy,
            CopyAnswer::KeepBoth => CopyRequest::Resolve(ResolveAction::KeepBoth),
        }
    }

    /// The words on the button. "Keep mine" and "Keep theirs" are true only when this machine
    /// made the copy (`made_here`): its save came second, so the copy holds what it wrote and
    /// the file holds the version that came first. Otherwise the neutral words of the list.
    pub fn button(self, made_here: bool) -> &'static str {
        match (self, made_here) {
            (CopyAnswer::UseCopy, true) => "Keep mine",
            (CopyAnswer::KeepFile, true) => "Keep theirs",
            (a, _) => crate::ClosedList::label(a),
        }
    }

    /// The line while the answer is held for its undo: "Keeping your version of
    /// notes/rollout.md". Nothing is sent until the time to undo it is over.
    pub fn held_line(self, made_here: bool, path: &str) -> String {
        match (self, made_here) {
            (CopyAnswer::UseCopy, true) => format!("Keeping your version of {path}"),
            (CopyAnswer::KeepFile, true) => format!("Keeping their version of {path}"),
            (CopyAnswer::UseCopy, false) => format!("Using the copy of {path}"),
            (CopyAnswer::KeepFile, false) => format!("Keeping {path} and deleting its copy"),
            (CopyAnswer::KeepBoth, _) => format!("Keeping both versions of {path}"),
        }
    }
}

/// What this machine knows of a conflict copy and of its file, read when the answers are
/// listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyFacts {
    /// Where the project lives. Only a team's project has a server to answer.
    pub home: Home,
    /// The copy's sync here.
    pub copy: FileSync,
    /// The file's sync here and whether the team's newest version of it is a delete; `None`
    /// when this machine has no row for it.
    pub file: Option<(FileSync, bool)>,
}

/// One answer, and whether it may be given now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyVerdict {
    pub answer: CopyAnswer,
    pub allowed: bool,
    /// Why not, in plain words.
    pub reason: Option<&'static str>,
}

/// The answers the card of two versions offers, in the order drawn: use the copy, keep the
/// file, keep both. The server decides again with [`resolve`] and [`file_step`]; this only
/// leaves out what it would refuse, and what would lose an edit not sent yet.
pub fn copy_answers(f: &CopyFacts) -> Vec<CopyVerdict> {
    const COPY_EDITED: &str = "The copy has an edit that isn't sent yet.";
    const FILE_EDITED: &str = "The file has an edit that isn't sent yet.";
    const FILE_GONE: &str = "The file was deleted. Keep both, or restore the file first.";
    let verdict = |answer, why: Option<&'static str>| CopyVerdict {
        answer,
        allowed: why.is_none(),
        reason: why,
    };
    let away = match f.home {
        Home::Team => None,
        Home::Machine => Some("This project is only on this computer."),
        Home::Joining => Some("This project is still joining its team."),
        Home::Leaving => Some("This project is leaving its team."),
    };
    let copy_clean = f.copy == FileSync::Synced;
    let use_copy = match f.file {
        _ if away.is_some() => away,
        _ if !copy_clean => Some(COPY_EDITED),
        None | Some((_, true)) => Some(FILE_GONE),
        Some((sync, false)) if sync != FileSync::Synced => Some(FILE_EDITED),
        Some(_) => None,
    };
    let keep_file = match away {
        Some(why) => Some(why),
        None if !copy_clean => Some(COPY_EDITED),
        None => None,
    };
    let keep_both = away;
    vec![
        verdict(CopyAnswer::UseCopy, use_copy),
        verdict(CopyAnswer::KeepFile, keep_file),
        verdict(CopyAnswer::KeepBoth, keep_both),
    ]
}

/// The sentence of the card of two versions.
pub fn two_versions_text(project: &str, made_here: bool) -> String {
    if made_here {
        format!(
            "Two saves met in project {project}. The file has the one that came first; the copy beside it has yours from this computer."
        )
    } else {
        format!(
            "Two saves met in project {project}, so both were kept: the file, and a copy beside it."
        )
    }
}

/// The line under the answers when the team server refused one with `stale` or `wrong_state`:
/// someone changed the file or its copy since this machine read them.
pub fn copy_moved_line(path: &str) -> String {
    format!("{path} or its copy changed meanwhile, so nothing was done. Look at both again.")
}

/// The line under the answers while this computer isn't signed in to the project's team.
pub const COPY_SIGNED_OUT: &str = "Sign in to the team to choose. Until then both stay.";

/// The line under the answers while the team server doesn't answer.
pub const COPY_NO_ANSWER: &str = "The team server isn't answering. Until it does, both stay.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    fn facts() -> WriteFacts {
        WriteFacts {
            repeated: None,
            file: Some((FileStatus::Live, 7)),
            path_taken_by: None,
            same_as_head: false,
            base_version: 7,
            size: 100,
            live_files: 10,
            stored_bytes: 1_000,
            team_bytes: 1_000,
        }
    }

    #[test]
    fn a_plan_is_markdown_in_a_folder_plans() {
        for path in [
            "plans/order-online.md",
            "personal/plans/order-online.md",
            "shop/Plans/spring/launch.MD",
        ] {
            assert!(is_plan_path(path), "{path}");
        }
        for path in [
            "order-online.md",
            "plans/order-online.txt",
            "docs/plans.md",
            "my-plans/order-online.md",
        ] {
            assert!(!is_plan_path(path), "{path}");
        }
    }

    fn person(surface: Surface, role: Option<Role>) -> Reader {
        Reader {
            role,
            surface,
            via_cloud_key: false,
        }
    }

    #[test]
    fn every_project_and_file_word_is_in_every_list() {
        let lists = crate::every_list();
        let names: Vec<&str> = lists.iter().map(|l| l.list).collect();
        for list in [
            FileState::LIST,
            FileStatus::LIST,
            VersionKind::LIST,
            VersionState::LIST,
            VersionStatus::LIST,
            Visibility::LIST,
            FileSync::LIST,
            FileWord::LIST,
            HeldBack::LIST,
            ResolveAction::LIST,
            CopyAnswer::LIST,
            PlanStep::LIST,
            VersionSource::LIST,
            crate::project::ProjectState::LIST,
            crate::project::ShortcutState::LIST,
            crate::project::ShortcutStatus::LIST,
            crate::project::FolderState::LIST,
            crate::project::Follow::LIST,
            crate::project::Sending::LIST,
            crate::project::FolderChoice::LIST,
        ] {
            assert!(names.contains(&list), "{list} is not in every_list()");
        }
        // Every sync word is also a screen word, and the screen adds exactly two.
        for s in FileSync::ALL {
            assert!(FileWord::parse(s.as_str()).is_some(), "{s}");
        }
        assert_eq!(FileWord::ALL.len(), FileSync::ALL.len() + 2);
    }

    #[test]
    fn a_late_write_becomes_a_conflict_copy_and_never_a_new_version() {
        let late = WriteFacts {
            base_version: 6,
            ..facts()
        };
        assert_eq!(write(&late), Ok(WriteOutcome::ConflictCopy));
        let none = WriteFacts {
            base_version: 0,
            ..facts()
        };
        assert_eq!(write(&none), Ok(WriteOutcome::ConflictCopy));
        assert_eq!(write(&facts()), Ok(WriteOutcome::NewVersion));
        let taken = WriteFacts {
            file: None,
            path_taken_by: Some(3),
            base_version: 0,
            ..facts()
        };
        assert_eq!(write(&taken), Ok(WriteOutcome::ConflictCopy));
        let free = WriteFacts {
            file: None,
            ..facts()
        };
        assert_eq!(write(&free), Ok(WriteOutcome::Created));
    }

    #[test]
    fn the_same_write_again_is_the_same_answer_and_other_content_is_id_reused() {
        for was_conflict_copy in [false, true] {
            let again = WriteFacts {
                repeated: Some(Repeated {
                    same_content: true,
                    was_conflict_copy,
                }),
                base_version: 1,
                ..facts()
            };
            assert_eq!(write(&again), Ok(WriteOutcome::Same));
        }
        let other = WriteFacts {
            repeated: Some(Repeated {
                same_content: false,
                was_conflict_copy: false,
            }),
            ..facts()
        };
        assert_eq!(write(&other).unwrap_err().code, Code::IdReused);
    }

    #[test]
    fn a_write_with_the_heads_content_is_unchanged_whatever_its_base() {
        for base in [0, 3, 7, 9] {
            let f = WriteFacts {
                same_as_head: true,
                base_version: base,
                ..facts()
            };
            assert_eq!(write(&f), Ok(WriteOutcome::Unchanged), "base {base}");
        }
        let full = WriteFacts {
            same_as_head: true,
            stored_bytes: MAX_PROJECT_BYTES,
            ..facts()
        };
        assert_eq!(write(&full), Ok(WriteOutcome::Unchanged));
    }

    #[test]
    fn a_write_to_a_deleted_file_restores_it() {
        for base in [0, 5, 8] {
            let f = WriteFacts {
                file: Some((FileStatus::Deleted, 8)),
                base_version: base,
                ..facts()
            };
            assert_eq!(write(&f), Ok(WriteOutcome::Restored));
        }
    }

    #[test]
    fn a_write_to_a_gone_file_is_not_found() {
        let f = WriteFacts {
            file: Some((FileStatus::Gone, 8)),
            ..facts()
        };
        assert_eq!(write(&f).unwrap_err().code, Code::NotFound);
    }

    #[test]
    fn small_files_get_two_gib_per_project_and_twenty_per_team() {
        let gib = 1_i64 << 30;
        let mut f = WriteFacts {
            size: 1,
            stored_bytes: 200 << 20,
            team_bytes: 2 * gib,
            ..facts()
        };
        assert_eq!(write(&f), Ok(WriteOutcome::NewVersion));
        f.stored_bytes = 2 * gib - 1;
        f.team_bytes = 20 * gib - 1;
        assert_eq!(write(&f), Ok(WriteOutcome::NewVersion));
        f.stored_bytes += 1;
        assert_eq!(write(&f).unwrap_err().message, PROJECT_BYTES_FULL);
        f.stored_bytes -= 1;
        f.team_bytes += 1;
        assert_eq!(write(&f).unwrap_err().message, TEAM_FULL);
    }

    #[test]
    fn a_write_over_a_limit_is_quota_full_and_stores_nothing() {
        let files = WriteFacts {
            file: None,
            live_files: MAX_FILES,
            ..facts()
        };
        assert_eq!(write(&files).unwrap_err().code, Code::QuotaFull);
        // A new version adds no file, so the file count doesn't stop it.
        let version = WriteFacts {
            live_files: MAX_FILES,
            ..facts()
        };
        assert_eq!(write(&version), Ok(WriteOutcome::NewVersion));
        let bytes = WriteFacts {
            stored_bytes: MAX_PROJECT_BYTES - 50,
            ..facts()
        };
        assert_eq!(write(&bytes).unwrap_err().code, Code::QuotaFull);
        let team = WriteFacts {
            team_bytes: MAX_TEAM_BYTES,
            ..facts()
        };
        let r = write(&team).unwrap_err();
        assert_eq!(r.code, Code::QuotaFull);
        assert_eq!(r.message, TEAM_FULL);
        // Each sentence names what frees the room it lacks: deleting frees a file's place, only
        // a permanent delete or deleting old versions frees space.
        assert_eq!(write(&files).unwrap_err().message, PROJECT_FILES_FULL);
        assert_eq!(write(&bytes).unwrap_err().message, PROJECT_BYTES_FULL);
        for m in [PROJECT_BYTES_FULL, TEAM_FULL] {
            assert!(m.contains("delete it permanently"), "{m}");
            assert!(m.contains("Old versions"), "{m}");
        }
        let copy = WriteFacts {
            base_version: 1,
            live_files: MAX_FILES,
            ..facts()
        };
        assert_eq!(write(&copy).unwrap_err().code, Code::QuotaFull);
        let big = WriteFacts {
            size: MAX_FILE_BYTES + 1,
            ..facts()
        };
        let refused = write(&big).unwrap_err();
        assert_eq!(refused.code, Code::BadInput);
        assert_eq!(refused.message, WRITE_TOO_BIG);
    }

    #[test]
    fn the_size_alone_decides_where_the_bytes_live() {
        assert_eq!(place_for(0), Place::Database);
        assert_eq!(place_for(MAX_FILE_BYTES as u64), Place::Database);
        assert_eq!(place_for(MAX_FILE_BYTES as u64 + 1), Place::Bucket);
        assert_eq!(place_for(TOP_FILE_BYTES as u64), Place::Bucket);
        assert_eq!(
            MAX_FILE_BYTES, 1_048_576,
            "the database's limit never moves"
        );
        assert_eq!(TOP_FILE_BYTES, 5_368_709_120);
        assert!(check_size(0).is_ok());
        assert!(check_size(TOP_FILE_BYTES).is_ok());
        let over = check_size(TOP_FILE_BYTES + 1).unwrap_err();
        assert_eq!(over.code, Code::BadInput);
        assert_eq!(over.message, OVER_TOP_SIZE);
        assert!(check_size(-1).is_err());
        // The old word keeps its meaning; the top has a word of its own.
        assert_eq!(HeldBack::TooLarge.label(), "It is over 1 MiB");
        assert_eq!(HeldBack::OverTop.label(), "It is over 5 GiB");
        // New words come last, after the ones older readers know.
        assert_eq!(
            HeldBack::ALL[HeldBack::ALL.len() - 3..],
            [HeldBack::OverTop, HeldBack::AskToSend, HeldBack::NotShared]
        );
        // Only the one that is about a person's yes stays when the content changes.
        for why in HeldBack::ALL {
            assert_eq!(why.outlives_a_change(), *why == HeldBack::NotShared);
        }
    }

    #[test]
    fn sizes_read_as_the_web_app_writes_them() {
        assert_eq!(size_words(0), "0 bytes");
        assert_eq!(size_words(1), "1 byte");
        assert_eq!(size_words(1_023), "1023 bytes");
        assert_eq!(size_words(1_024), "1.0 KiB");
        assert_eq!(size_words(3_482), "3.4 KiB");
        assert_eq!(size_words(10 * 1_024), "10 KiB");
        assert_eq!(size_words(1_048_576), "1.0 MiB");
        assert_eq!(size_words(38 * 1_048_576 + 100), "38 MiB");
        assert_eq!(size_words(TOP_FILE_BYTES), "5.0 GiB");
        assert_eq!(size_words(20 * 1_073_741_824), "20 GiB");
        assert_eq!(size_words(3_000 * 1_073_741_824), "3000 GiB");
    }

    #[test]
    fn every_pair_of_sync_state_and_move_is_decided() {
        use FileSync as S;
        let t = true;
        let f = false;
        // The table of plan 07, 3.6, plus repeats of a settling move. Everything else is
        // wrong_state.
        let allowed = |from: S, mv: SyncMove| -> Option<S> {
            Some(match (from, mv) {
                (S::Conflict, SyncMove::Changed) => S::Conflict,
                (_, SyncMove::Changed) => S::Pending,
                (S::Pending | S::HeldBack, SyncMove::Hold(_)) => S::HeldBack,
                (
                    S::Pending,
                    SyncMove::Accepted {
                        disk_is_what_was_sent,
                    },
                ) if disk_is_what_was_sent == t => S::Synced,
                (
                    S::Pending,
                    SyncMove::Accepted {
                        disk_is_what_was_sent,
                    },
                ) if disk_is_what_was_sent == f => S::Pending,
                (S::Pending | S::Refused, SyncMove::Refused) => S::Refused,
                (S::Pending | S::Conflict, SyncMove::Stale) => S::Conflict,
                (
                    S::Conflict,
                    SyncMove::Resolved {
                        disk_is_what_was_sent: true,
                    },
                ) => S::Synced,
                (
                    S::Conflict,
                    SyncMove::Resolved {
                        disk_is_what_was_sent: false,
                    },
                ) => S::Pending,
                (S::Synced | S::HeldBack, SyncMove::Pulled) => S::Synced,
                (
                    S::Pending,
                    SyncMove::DeleteDropped {
                        disk_is_what_was_sent: true,
                    },
                ) => S::Synced,
                (
                    S::Pending,
                    SyncMove::DeleteDropped {
                        disk_is_what_was_sent: false,
                    },
                ) => S::Pending,
                (S::Refused, SyncMove::QuotaEnded) => S::Pending,
                (S::HeldBack, SyncMove::Shared) => S::Pending,
                _ => return None,
            })
        };
        let mut pairs = 0;
        for from in S::ALL {
            for mv in SYNC_MOVES {
                pairs += 1;
                match (file_sync_step(*from, *mv), allowed(*from, *mv)) {
                    (Ok(got), Some(want)) => assert_eq!(got, want, "{from} {mv:?}"),
                    (Err(r), None) => assert_eq!(r.code, Code::WrongState, "{from} {mv:?}"),
                    (got, want) => panic!("{from} {mv:?}: {got:?}, wanted {want:?}"),
                }
            }
        }
        assert_eq!(pairs, 65);
        // A held file and a refused one get a new try with new content.
        assert_eq!(
            file_sync_step(S::HeldBack, SyncMove::Changed),
            Ok(S::Pending)
        );
        assert_eq!(
            file_sync_step(S::Refused, SyncMove::Changed),
            Ok(S::Pending)
        );
        assert!(file_sync_step(S::Synced, SyncMove::Stale).is_err());
    }

    #[test]
    fn a_file_of_a_machine_only_project_reads_only_here_whatever_its_sync() {
        for sync in FileSync::ALL {
            for incoming in [false, true] {
                assert_eq!(
                    file_word(Home::Machine, *sync, incoming),
                    FileWord::OnlyHere
                );
            }
        }
        assert_eq!(
            file_word(Home::Team, FileSync::Synced, true),
            FileWord::Incoming
        );
        assert_eq!(
            file_word(Home::Team, FileSync::Pending, true),
            FileWord::Pending
        );
    }

    #[test]
    fn an_agent_never_deletes_restores_resolves_or_adds_a_shortcut() {
        let agent = person(Surface::Agent, Some(Role::Owner));
        let key = Reader {
            via_cloud_key: true,
            ..person(Surface::Agent, Some(Role::Owner))
        };
        for reader in [agent, key] {
            assert!(!can_delete(&reader, true, Visibility::Team));
            assert!(can_write(&reader, true, Visibility::Team));
            for a in file_actions(
                FileStatus::Deleted,
                true,
                true,
                Visibility::Team,
                true,
                &reader,
            ) {
                let expect = a.action == Action::WriteFile;
                assert_eq!(a.allowed, expect, "{a:?}");
            }
            for action in ResolveAction::ALL {
                let r = resolve(
                    *action,
                    FileStatus::Live,
                    true,
                    Some((FileStatus::Live, 3)),
                    Some(3),
                    &reader,
                );
                assert_eq!(r.unwrap_err().code, Code::NotAllowed);
            }
            let actor = Actor {
                surface: reader.surface,
                role: reader.role,
                is_holders_person: true,
                is_sender: false,
            };
            for mv in [
                crate::project::ShortcutMove::Create,
                crate::project::ShortcutMove::Remove,
            ] {
                let from = (mv == crate::project::ShortcutMove::Remove)
                    .then_some(crate::project::ShortcutState::Active);
                let r = crate::project::shortcut_step(from, mv, &actor, true);
                assert_eq!(r.unwrap_err().code, Code::NotAllowed);
            }
        }
        let p = person(Surface::Browser, Some(Role::Member));
        assert!(can_delete(&p, false, Visibility::Team));
        assert!(
            resolve(
                ResolveAction::UseCopy,
                FileStatus::Live,
                true,
                Some((FileStatus::Live, 3)),
                Some(3),
                &p
            )
            .is_ok()
        );
        assert_eq!(
            resolve(
                ResolveAction::UseCopy,
                FileStatus::Live,
                true,
                Some((FileStatus::Live, 4)),
                Some(3),
                &p
            )
            .unwrap_err()
            .code,
            Code::Stale
        );
        assert_eq!(
            resolve(
                ResolveAction::KeepBoth,
                FileStatus::Live,
                false,
                None,
                None,
                &p
            )
            .unwrap_err()
            .code,
            Code::WrongState
        );
    }

    #[test]
    fn nobody_but_its_person_reads_a_personal_file_not_even_an_admin() {
        for role in Role::ALL {
            for surface in Surface::ALL {
                let r = person(*surface, Some(*role));
                assert!(
                    !can_read(&r, false, Visibility::Personal),
                    "{role} {surface}"
                );
                assert!(!can_write(&r, false, Visibility::Personal));
                assert!(can_read(&r, true, Visibility::Personal));
                assert!(can_read(&r, false, Visibility::Team));
            }
        }
        let gone = person(Surface::Browser, None);
        assert!(!can_read(&gone, true, Visibility::Personal));
        assert!(!can_read(&gone, false, Visibility::Team));
        assert_eq!(visibility("Personal/x.md"), Visibility::Personal);
        assert_eq!(visibility("personal"), Visibility::Team);
        assert_eq!(visibility("notes/personal/x.md"), Visibility::Team);
    }

    #[test]
    fn a_path_is_refused_for_each_rule() {
        let long_part = "a".repeat(256);
        let long_path = vec!["abcdefghij"; 40].join("/") + "/x";
        let cases: &[(&str, &str)] = &[
            ("", "empty"),
            (&long_path, "400 bytes"),
            ("a\\b", "backslash"),
            ("/a", "starts or ends"),
            ("a/", "starts or ends"),
            ("a//b", "empty part"),
            ("a/./b", ". or .."),
            ("../a", ". or .."),
            (&long_part, "255 bytes"),
            ("a\tb", "control"),
            ("a\u{7f}", "control"),
            ("a<b", "< >"),
            ("a:b", "< >"),
            ("a?", "< >"),
            ("a/b ", "ends with a space"),
            ("a/b.", "ends with a space or a dot"),
            (" a", "starts with a space"),
            ("con", "device"),
            ("x/Nul.txt", "device"),
            ("LPT9.tar.gz", "device"),
            ("x/.rondun-project", "rondun's own"),
            // A file system that folds letter case reads these as the marker.
            (".Rondun-Project", "rondun's own"),
            ("x/.RONDUN-PROJECT", "rondun's own"),
            (".rondun-project/x.md", "rondun's own"),
            // Git runs what a `.git` folder holds.
            (".git/config", "named .git"),
            (".git", "named .git"),
            ("notes/.Git/hooks/pre-commit", "named .git"),
            (".GIT/config", "named .git"),
            ("GIT~1/config", "named .git"),
            (".g\u{200c}it/config", "named .git"),
        ];
        for (path, why) in cases {
            let r = check_path(path).expect_err(path);
            assert_eq!(r.code, Code::BadInput);
            assert!(r.message.contains(why), "{path:?}: {}", r.message);
        }
        for ok in [
            "a",
            "notes/rollout.md",
            ".bashrc",
            "con-notes.md",
            "COM10",
            "a b/c d.txt",
            "日本/メモ.md",
            ".gitignore",
            "notes/.github/x.yml",
            "git/notes.md",
            "x.git",
            "rondun-project",
        ] {
            assert!(check_path(ok).is_ok(), "{ok}");
        }
        assert!(check_path(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn a_conflict_path_always_passes_check_path() {
        let at = Millis(1_797_163_200_000 + 15 * 60_000 + 2 * 3_600_000);
        let p = conflict_path("notes/rollout.md", "Ana's MacBook", at, |_| false);
        assert_eq!(
            p,
            "notes/rollout (conflict, ana-s-macbook, 2026-12-13 1415).md"
        );
        let taken = |c: &str| !c.contains(" 3)");
        assert_eq!(
            conflict_path("rollout.md", "cloud", at, taken),
            "rollout (conflict, cloud, 2026-12-13 1415 3).md"
        );
        let dir = vec!["d".repeat(50); 7].join("/");
        let inputs = [
            "README".to_owned(),
            ".env.local".to_owned(),
            "a".repeat(255),
            format!("{}.md", "b".repeat(252)),
            format!("{dir}/{}", "c".repeat(40)),
            format!("{}/x", "e".repeat(255)),
            format!("{}/{}", "f".repeat(200), "g".repeat(199)),
            format!("x.{}", "y".repeat(100)),
            "日本語のメモ.md".repeat(10),
            // A personal file deep in its folder: the copy must stay personal.
            format!("personal/{dir}/{}", "c".repeat(20)),
            format!("Personal/{dir}/notes.md"),
            format!("personal/{}/{}", "f".repeat(200), "g".repeat(180)),
        ];
        let who = "w".repeat(90);
        for input in &inputs {
            assert!(check_path(input).is_ok(), "{input}");
            for taken_until in [0u32, 1, 12] {
                let taken = |c: &str| {
                    let n = (2..=taken_until + 1).find(|n| c.contains(&format!(" {n})")));
                    taken_until > 0 && (n.is_none() || n.is_some_and(|n| n <= taken_until))
                };
                let c = conflict_path(input, &who, at, taken);
                assert!(
                    check_path(&c).is_ok(),
                    "{input} -> {c}: {:?}",
                    check_path(&c)
                );
                assert!(is_conflict_path(&c), "{c}");
                assert!(!is_conflict_path(input), "{input}");
                assert_eq!(visibility(&c), visibility(input), "{input} -> {c}");
            }
        }
        let deep = format!("Personal/{dir}/notes.md");
        assert_eq!(
            conflict_path(&deep, "cloud", at, |_| false),
            "Personal/notes (conflict, cloud, 2026-12-13 1415).md"
        );
        assert_eq!(
            conflict_path("personal/plans/a.md", "cloud", at, |_| false),
            "personal/plans/a (conflict, cloud, 2026-12-13 1415).md"
        );
        for other in [
            "notes (conflict, ana, 2026-12-13 1415).md/a.md",
            "notes (conflict, ana, 2026-12-13).md",
            "notes (conflict, ana).md",
            "notes (conflict, ana, 2026-12-13 1415 2 3).md",
            "conflict, ana, 2026-12-13 1415.md",
        ] {
            assert!(!is_conflict_path(other), "{other}");
        }
    }

    #[test]
    fn review_paths_are_short_and_pass_check_path() {
        let p = review_path(
            "2026-12-16",
            "Fix the login page so it shows the error, then the retry",
        );
        assert!(
            p.starts_with("reviews/2026-12-16-fix-the-login-page"),
            "{p}"
        );
        assert!(p.len() <= "reviews/2026-12-16-".len() + 40 + 3, "{p}");
        assert!(check_path(&p).is_ok(), "{p}");
        assert_eq!(
            review_path("2026-12-16", "  "),
            "reviews/2026-12-16-work.md"
        );
        assert!(check_path(&review_path("2026-12-16", "  ")).is_ok());
    }

    #[test]
    fn plan_paths_pass_check_path_and_stay_personal() {
        let p = plan_path("2026-12-13", "#42 Add CSV export");
        assert_eq!(p, "personal/plans/2026-12-13-42-add-csv-export.md");
        assert_eq!(
            plan_path("2026-12-13", &item_plan_name(Some(42), "Add CSV export")),
            p
        );
        assert_eq!(
            item_plan_name(
                None,
                "Checkout fails when the cart is empty, again and again"
            ),
            "checkout-fails-when-the-cart-is-empty-ag"
        );
        assert!(check_path(&p).is_ok());
        assert_eq!(visibility(&p), Visibility::Personal);
        assert!(check_path(&plan_path("2026-12-13", &"x".repeat(500))).is_ok());
    }

    #[test]
    fn litter_and_tool_folders_are_ignored() {
        for p in [
            ".DS_Store",
            "a/Thumbs.db",
            "._x",
            "a/.#x",
            "~$doc.docx",
            "x~",
            "a.swp",
            "b.TMP",
            "c.part",
            "d.crdownload",
            "node_modules/x/y.js",
            ".git/config",
            "a/__pycache__/m.pyc",
            ".venv/bin/python",
            ".rondun-project",
            "Icon\r",
        ] {
            assert!(ignored(p), "{p}");
        }
        for p in [
            "notes.md",
            "gitignore",
            "a/.gitignore",
            "tmp/x.md",
            "modules/x",
        ] {
            assert!(!ignored(p), "{p}");
        }
    }

    #[test]
    fn time_decides_file_and_version_status_on_read() {
        let made = Millis(1_000_000);
        let deleted = made + Millis::DAY;
        assert!(delete_left(None, deleted + Millis::days(400)));
        assert!(delete_left(
            Some(deleted),
            deleted + DELETED_KEEP - Millis(1)
        ));
        assert!(!delete_left(Some(deleted), deleted + DELETED_KEEP));
        assert_eq!(
            file_status(FileState::Deleted, false, true),
            FileStatus::Gone
        );
        assert_eq!(file_status(FileState::Live, true, false), FileStatus::Gone);
        assert_eq!(file_status(FileState::Purged, true, true), FileStatus::Gone);
        let left = made + Millis::DAY;
        assert!(owner_allowed(
            made,
            Some(left),
            left + PERSONAL_AFTER_LEAVING - Millis(1)
        ));
        assert!(!owner_allowed(
            made,
            Some(left),
            left + PERSONAL_AFTER_LEAVING
        ));
        // A departure before the file was made doesn't count: they joined again since.
        assert!(owner_allowed(
            left + Millis(1),
            Some(left),
            left + Millis::days(30)
        ));
        assert!(among_newest(30, 49) && !among_newest(29, 49));
        assert_eq!(
            version_status(VersionState::Stored, false, false),
            VersionStatus::Expired
        );
        assert!(within_keep(made, made + VERSION_KEEP - Millis(1)));
        assert!(!within_keep(made, made + VERSION_KEEP));
        assert!(!settled(made, made + Millis(1_999)));
        assert!(settled(made, made + SETTLE));
    }

    #[test]
    fn file_moves_check_what_the_person_saw() {
        let live = FileStatus::Live;
        assert_eq!(
            file_step(FileState::Live, live, FileMove::Delete { seen: 3, head: 3 }),
            Ok(FileState::Deleted)
        );
        assert_eq!(
            file_step(FileState::Live, live, FileMove::Delete { seen: 2, head: 3 })
                .unwrap_err()
                .code,
            Code::Stale
        );
        let undo = FileMove::Restore {
            seen: 4,
            head: 4,
            version: None,
        };
        assert_eq!(
            file_step(FileState::Deleted, FileStatus::Deleted, undo),
            Ok(FileState::Live)
        );
        assert_eq!(
            file_step(FileState::Live, live, undo).unwrap_err().code,
            Code::WrongState
        );
        assert_eq!(
            file_step(FileState::Deleted, FileStatus::Gone, undo)
                .unwrap_err()
                .code,
            Code::Expired
        );
        let old = |v| FileMove::Restore {
            seen: 4,
            head: 4,
            version: Some(v),
        };
        assert_eq!(
            file_step(FileState::Live, live, old(VersionStatus::Stored)),
            Ok(FileState::Live)
        );
        assert_eq!(
            file_step(FileState::Live, live, old(VersionStatus::Expired))
                .unwrap_err()
                .code,
            Code::Expired
        );
        assert_eq!(
            file_step(
                FileState::Deleted,
                FileStatus::Gone,
                FileMove::Purge { due: true }
            ),
            Ok(FileState::Purged)
        );
        assert_eq!(
            file_step(
                FileState::Deleted,
                FileStatus::Deleted,
                FileMove::Purge { due: false }
            )
            .unwrap_err()
            .code,
            Code::WrongState
        );
        assert_eq!(
            file_step(
                FileState::Purged,
                FileStatus::Gone,
                FileMove::Purge { due: false }
            ),
            Ok(FileState::Purged)
        );
    }

    #[test]
    fn a_write_waits_on_these_refusals_and_settles_on_the_rest() {
        for code in Code::ALL {
            let waits = matches!(
                code,
                Code::NotMember | Code::SignedOut | Code::UpdateRequired | Code::CloudEnded
            ) || code.is_retryable();
            assert_eq!(push_refusal_settles(*code), !waits, "{code}");
        }
    }

    #[test]
    fn plan_steps_map_the_tools_words() {
        assert_eq!(PlanStep::from_tool("completed"), Some(PlanStep::Done));
        assert_eq!(PlanStep::from_tool("cancelled"), Some(PlanStep::Dropped));
        assert_eq!(PlanStep::from_tool("deleted"), Some(PlanStep::Dropped));
        assert_eq!(
            PlanStep::from_tool("in_progress"),
            Some(PlanStep::InProgress)
        );
        assert_eq!(PlanStep::from_tool("sleeping"), None);
    }

    #[test]
    fn every_refused_file_action_says_why() {
        for status in FileStatus::ALL {
            for vis in Visibility::ALL {
                for surface in Surface::ALL {
                    for role in [None, Some(Role::Member)] {
                        for open in [false, true] {
                            for own in [false, true] {
                                let r = person(*surface, role);
                                for old in [false, true] {
                                    for a in file_actions(*status, open, old, *vis, own, &r) {
                                        assert_eq!(a.allowed, a.reason.is_none(), "{a:?}");
                                    }
                                }
                                for v in VersionStatus::ALL {
                                    for a in version_actions(
                                        *v,
                                        VersionKind::Write,
                                        false,
                                        *status,
                                        *vis,
                                        own,
                                        &r,
                                    ) {
                                        assert_eq!(a.allowed, a.reason.is_none(), "{a:?}");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_first_heading_is_the_first_line_that_isnt_blank_when_it_is_a_heading() {
        assert_eq!(
            first_heading("\n\n# Add CSV export\n\nText"),
            Some("Add CSV export")
        );
        assert_eq!(first_heading("### Rollout #42 ###\n"), Some("Rollout #42"));
        assert_eq!(first_heading("Text first\n# Later"), None);
        assert_eq!(first_heading("#!/bin/sh\necho"), None);
        assert_eq!(first_heading("####### seven\n"), None);
        assert_eq!(first_heading(""), None);
    }

    #[test]
    fn a_file_mentions_an_item_by_its_number_or_title_in_its_name_or_first_heading() {
        let title = "Add CSV export";
        let m = |path: &str, heading: Option<&str>| mentions_item(path, heading, Some(42), title);
        // The number, standing alone, in the name or the heading.
        assert!(m("personal/plans/2026-12-13-42-add-csv-export.md", None));
        assert!(m("notes/issue-42.md", None));
        assert!(m("notes/rollout.md", Some("Rollout of #42")));
        assert!(m("notes/rollout.md", Some("Issue 42: the rollout")));
        // Not inside another number or word, not a date's part, not in the folder's name.
        assert!(!m("notes/420.md", None));
        assert!(!m("notes/v42.md", None));
        assert!(!m("notes/rollout.md", Some("Rollout #421")));
        assert!(!m("42/notes.md", None));
        assert!(!mentions_item(
            "personal/plans/2026-12-13-s-ab12cd.md",
            None,
            Some(12),
            "Fix it"
        ));
        assert!(!mentions_item(
            "notes/x.md",
            Some("Done on 2026-12-13"),
            Some(13),
            "Fix it"
        ));
        // The title, cleaned, in the name or the heading.
        assert!(m("notes/add-csv-export-ideas.md", None));
        assert!(m("notes/ideas.md", Some("Add CSV Export: the ideas")));
        assert!(mentions_item(
            "notes/work-in-shop.md",
            None,
            None,
            "Work in shop"
        ));
        // A short title is in too many names.
        assert!(!mentions_item("notes/fix.md", None, Some(7), "Fix"));
        // Nothing to go on.
        assert!(!m("notes/rollout.md", None));
        assert!(!m("notes/rollout.md", Some("Rollout")));
    }

    #[test]
    fn search_limits_keep_an_answer_small() {
        const {
            assert!(SEARCH_MATCHES * (SEARCH_CONTEXT_BYTES + MAX_PATH_BYTES) < 64 * 1024);
            assert!(SEARCH_PER_FILE < SEARCH_MATCHES);
        }
        assert!(plan_path("2026-12-13", "x").starts_with(PLANS_FOLDER));
    }

    #[test]
    fn a_plan_file_names_its_item_in_its_first_lines_or_its_name() {
        let path = plan_path("2026-12-13", &item_plan_name(Some(42), "Add CSV export"));
        let key = plan_item_key(Some(42), "Add CSV export");
        assert_eq!(key, "#42");
        // By its name alone.
        assert_eq!(plan_item_of(&path, None), Some(key.clone()));
        assert_eq!(
            plan_item_of(&path, Some("not a plan.md")),
            Some(key.clone())
        );
        // By the line under plan.md's heading, whatever the name.
        let header = "# Plan\n\nSession s_ab12cd, Claude Code. Item #42 \"Add CSV export\". Last changed 2026-12-13 15:02 UTC.\n";
        let named = "personal/plans/2026-12-13-s-ab12cd.md";
        assert_eq!(plan_item_of(named, Some(header)), Some(key.clone()));
        // An item without a number, by its title.
        let local =
            "# Plan\n\nSession s_ab12cd, Codex. Item \"Tidy the notes\". Last changed x UTC.\n";
        assert_eq!(
            plan_item_of(named, Some(local)),
            Some(plan_item_key(None, "Tidy the notes"))
        );
        assert_eq!(plan_item_key(None, "Tidy the notes"), "tidy-the-notes");
        // The header wins over the name.
        let other = "# Plan\n\nSession s_x, Codex. Item #7 \"Other\". Last changed x UTC.\n";
        assert_eq!(plan_item_of(&path, Some(other)), Some("#7".into()));
        // No item: a session's own plan, a file outside the plans, a date that isn't a number.
        assert_eq!(plan_item_of(named, None), None);
        assert_eq!(
            plan_item_of(
                named,
                Some("# Plan\n\nSession s_x, Codex. Last changed x UTC.\n")
            ),
            None
        );
        assert_eq!(plan_item_of("notes/2026-12-13-42-add.md", None), None);
        assert_eq!(plan_item_of("personal/plans/2026-12-13.md", None), None);
        assert_eq!(
            plan_item_of("personal/plans/old/2026-12-13-42-x.md", None),
            None
        );
    }

    #[test]
    fn a_plan_is_titled_by_its_item_its_heading_or_its_name() {
        let saved = "# Plan\n\nSession s_ab12cd, Claude Code. Item #42 \"Add CSV export\". Last changed 2026-12-13 15:02 UTC.\n";
        assert_eq!(
            plan_title(
                "personal/plans/2026-12-13-42-add-csv-export.md",
                Some(saved)
            ),
            "Add CSV export"
        );
        let no_number = "# Plan\n\nSession s_ab12cd, Codex. Item \"Fix the \"flaky\" test\". Last changed 2026-12-13 15:02 UTC.\n";
        assert_eq!(
            plan_title("personal/plans/x.md", Some(no_number)),
            "Fix the \"flaky\" test"
        );
        // A saved plan with no item: its name, not the heading "Plan".
        let no_item =
            "# Plan\n\nSession s_ab12cd, Claude Code. Last changed 2026-12-13 15:02 UTC.\n";
        assert_eq!(
            plan_title("personal/plans/2026-12-13-s-ab12cd.md", Some(no_item)),
            "S ab12cd"
        );
        // However many lines of the order stand above its own line, that one is found.
        let order: String = (1..=6)
            .map(|n| format!("Waits for: plans/{n}.md\n"))
            .collect();
        for (text, item, title) in [
            (saved, "#42", "Add CSV export"),
            (no_number, "fix-the-flaky-test", "Fix the \"flaky\" test"),
        ] {
            let waits = text.replacen("\n\n", &format!("\n\n{order}Part of: a.md\n\n"), 1);
            let path = "personal/plans/x.md";
            assert_eq!(plan_title(path, Some(&waits)), title);
            assert_eq!(plan_item_of(path, Some(&waits)).as_deref(), Some(item));
        }
        // Somebody's own words further down are not it.
        let words = "# Plan\n\nOne.\n\nTwo.\n\nSession s_x, Codex. Item #7 \"Other\". More.\n";
        assert_eq!(plan_title("plans/a.md", Some(words)), "A");
        assert_eq!(
            plan_title(
                "plans/rollout.md",
                Some("\n# Stripe webhook retries\n\n- [ ] one\n")
            ),
            "Stripe webhook retries"
        );
        // No heading, unread or not text: the name, without the date and the item's number.
        assert_eq!(
            plan_title("personal/plans/2026-12-13-42-add-csv-export.md", None),
            "Add csv export"
        );
        assert_eq!(
            plan_title("plans/2026/checkout_flow.md", Some("- [ ] one")),
            "Checkout flow"
        );
        assert_eq!(plan_title("plans/2026-12-13.md", None), "2026 12 13");
        assert_eq!(plan_title("plans/---.md", None), "Plan");
        assert_eq!(plan_title("plans/élan.md", None), "Élan");
    }

    #[test]
    fn plan_like_markdown_is_told_by_its_path_its_heading_or_its_checklist() {
        let plain = Some("Some text.\n");
        // By a word of the path.
        assert!(plan_like("docs/gtm-plan.md", plain));
        assert!(plan_like("Plans/q3.md", plain));
        assert!(plan_like("design/auth.markdown", plain));
        assert!(plan_like("NOTES.md", plain));
        assert!(plan_like("roadmap.md", plain));
        // By the first heading.
        assert!(plan_like("docs/q3.md", Some("\n# Proposal: one inbox\n")));
        assert!(plan_like("x.md", Some("## Design notes\ntext")));
        // By a checklist of two steps.
        assert!(plan_like("work.md", Some("# Work\n- [x] one\n- [ ] two\n")));
    }

    #[test]
    fn plan_like_leaves_ordinary_docs_and_others_files_alone() {
        let plain = Some("Some text.\n");
        let checklist = Some("# Plan\n- [ ] one\n- [ ] two\n");
        // Ordinary docs: nothing in the name, the heading or a checklist says so.
        assert!(!plan_like("docs/open-questions.md", plain));
        assert!(!plan_like("docs/api.md", Some("# The API\n")));
        // A single checkbox is not a plan.
        assert!(!plan_like("notes-free.txt", checklist));
        assert!(!plan_like("x.md", Some("- [ ] milk\n")));
        // Words must be whole: planner, designer, notebook.
        assert!(!plan_like("planner.md", plain));
        assert!(!plan_like("docs/designer.md", plain));
        // The repository's own files and the agents' instruction files, whatever they hold.
        for name in [
            "README.md",
            "docs/README.md",
            "CHANGELOG.md",
            "LICENSE.md",
            "CONTRIBUTING.md",
            "AGENTS.md",
            "CLAUDE.md",
        ] {
            assert!(!plan_like(name, checklist), "{name}");
        }
        // Hidden folders, project files, other people's code.
        assert!(!plan_like(".github/plan.md", checklist));
        assert!(!plan_like(".rondun/files/shop/plan.md", checklist));
        assert!(!plan_like("node_modules/x/plan.md", checklist));
        assert!(!plan_like("vendor/plan.md", checklist));
        // Not Markdown, or gone.
        assert!(!plan_like("plan.txt", checklist));
        assert!(!plan_like("plan.md", None));
    }

    #[test]
    fn the_save_nudge_names_three_files_and_the_tool() {
        let one = save_nudge(&["docs/gtm-plan.md".into()]);
        assert!(
            one.contains("you wrote docs/gtm-plan.md in the repository"),
            "{one}"
        );
        assert!(one.contains("sync_file_write"), "{one}");
        assert!(one.contains("personal/plans/<name>.md"), "{one}");
        let many: Vec<String> = (0..5).map(|i| format!("p{i}.md")).collect();
        let text = save_nudge(&many);
        assert!(text.contains("p0.md, p1.md, p2.md and 2 more"), "{text}");
    }

    #[test]
    fn parse_plan_steps_reads_rendered_and_plain_markdown_checklists() {
        let md = "\
# Plan

Session s_7f3k, Claude Code. Last changed 2026-12-13 22:01 UTC.

## Plan (approved by the person)

Fix checkout when cart is empty.

```markdown
- [ ] ignored inside code fence
```

## Steps

- [x] Reproduce 500 error
- [ ] (doing) Add empty-cart guard
- [ ] Run e2e tests
- [-] (dropped) Add Redis cache
";
        let parsed = parse_plan_steps(md);
        assert_eq!(parsed.approved, Some(true));
        assert_eq!(
            parsed.steps,
            vec![
                ParsedPlanStep {
                    text: "Reproduce 500 error".into(),
                    status: PlanStep::Done,
                },
                ParsedPlanStep {
                    text: "Add empty-cart guard".into(),
                    status: PlanStep::InProgress,
                },
                ParsedPlanStep {
                    text: "Run e2e tests".into(),
                    status: PlanStep::Pending,
                },
                ParsedPlanStep {
                    text: "Add Redis cache".into(),
                    status: PlanStep::Dropped,
                },
            ]
        );
        let counts = parsed.counts();
        assert_eq!(counts.done, 1);
        assert_eq!(counts.in_progress, 1);
        assert_eq!(counts.pending, 1);
        assert_eq!(counts.dropped, 1);
        assert_eq!(counts.current_step.as_deref(), Some("Add empty-cart guard"));

        let refused = parse_plan_steps("## Plan (not approved)\n\n* [X] Step A\n* [ ] Step B\n");
        assert_eq!(refused.approved, Some(false));
        assert_eq!(refused.counts().done, 1);
        assert_eq!(refused.counts().pending, 1);
        assert_eq!(refused.counts().current_step.as_deref(), Some("Step B"));
    }

    #[test]
    fn the_answers_to_two_versions_say_mine_and_theirs_only_for_a_copy_made_here() {
        let words = |made_here: bool| -> Vec<&str> {
            CopyAnswer::ALL
                .iter()
                .map(|a| a.button(made_here))
                .collect()
        };
        assert_eq!(words(true), ["Keep mine", "Keep theirs", "Keep both"]);
        assert_eq!(words(false), ["Use the copy", "Keep the file", "Keep both"]);
        assert_eq!(
            CopyAnswer::UseCopy.request(),
            CopyRequest::Resolve(ResolveAction::UseCopy)
        );
        assert_eq!(CopyAnswer::KeepFile.request(), CopyRequest::DeleteCopy);
        assert_eq!(
            CopyAnswer::KeepBoth.request(),
            CopyRequest::Resolve(ResolveAction::KeepBoth)
        );
        assert_eq!(
            CopyAnswer::UseCopy.held_line(true, "notes/rollout.md"),
            "Keeping your version of notes/rollout.md"
        );
        assert_eq!(
            CopyAnswer::KeepFile.held_line(true, "notes/rollout.md"),
            "Keeping their version of notes/rollout.md"
        );
        assert_eq!(
            CopyAnswer::UseCopy.held_line(false, "a.md"),
            "Using the copy of a.md"
        );
        assert_eq!(
            CopyAnswer::KeepFile.held_line(false, "a.md"),
            "Keeping a.md and deleting its copy"
        );
        assert_eq!(
            CopyAnswer::KeepBoth.held_line(false, "a.md"),
            "Keeping both versions of a.md"
        );
        assert!(two_versions_text("shop", true).contains("yours from this computer"));
        assert!(!two_versions_text("shop", false).contains("yours"));
    }

    #[test]
    fn the_answers_to_two_versions_never_lose_an_edit_not_sent() {
        let allowed = |f: CopyFacts| -> Vec<(CopyAnswer, bool)> {
            copy_answers(&f)
                .into_iter()
                .map(|v| {
                    assert_eq!(v.allowed, v.reason.is_none(), "{v:?}");
                    (v.answer, v.allowed)
                })
                .collect()
        };
        use CopyAnswer::*;
        let clean = CopyFacts {
            home: Home::Team,
            copy: FileSync::Synced,
            file: Some((FileSync::Synced, false)),
        };
        assert_eq!(
            allowed(clean),
            [(UseCopy, true), (KeepFile, true), (KeepBoth, true)]
        );
        // The file was edited here and not sent: using the copy would write over it.
        let file_edited = CopyFacts {
            file: Some((FileSync::Pending, false)),
            ..clean
        };
        assert_eq!(
            allowed(file_edited),
            [(UseCopy, false), (KeepFile, true), (KeepBoth, true)]
        );
        // The copy was edited here: deleting it or using what the team has of it loses that.
        let copy_edited = CopyFacts {
            copy: FileSync::Pending,
            ..clean
        };
        assert_eq!(
            allowed(copy_edited),
            [(UseCopy, false), (KeepFile, false), (KeepBoth, true)]
        );
        // The file is deleted on the team: only keep both, as the server says.
        let gone = CopyFacts {
            file: Some((FileSync::Synced, true)),
            ..clean
        };
        assert_eq!(
            allowed(gone),
            [(UseCopy, false), (KeepFile, true), (KeepBoth, true)]
        );
        // No team: nothing.
        for home in [Home::Machine, Home::Joining, Home::Leaving] {
            let f = CopyFacts { home, ..clean };
            assert!(copy_answers(&f).iter().all(|v| !v.allowed), "{home:?}");
        }
    }

    #[test]
    fn a_person_deletes_a_deleted_file_permanently_and_asking_again_is_the_same() {
        let purge = |seen| FileMove::PurgeNow { seen, head: 9 };
        assert_eq!(
            file_step(FileState::Deleted, FileStatus::Deleted, purge(9)),
            Ok(FileState::Purged)
        );
        // Its 30 days are over but the sweep hasn't come: the same.
        assert_eq!(
            file_step(FileState::Deleted, FileStatus::Gone, purge(9)),
            Ok(FileState::Purged)
        );
        assert_eq!(
            file_step(FileState::Purged, FileStatus::Gone, purge(9)),
            Ok(FileState::Purged)
        );
        // Restored and deleted again since: the person saw another delete.
        assert_eq!(
            file_step(FileState::Deleted, FileStatus::Deleted, purge(7))
                .unwrap_err()
                .code,
            Code::Stale
        );
        let live = file_step(FileState::Live, FileStatus::Live, purge(9)).unwrap_err();
        assert_eq!(live.code, Code::WrongState);
        assert!(live.message.contains("Delete it first"), "{}", live.message);
    }

    #[test]
    fn old_versions_are_cleared_only_from_a_live_file_whose_newest_the_person_saw() {
        assert_eq!(purge_versions(FileStatus::Live, 5, 5), Ok(()));
        assert_eq!(
            purge_versions(FileStatus::Live, 4, 5).unwrap_err().code,
            Code::Stale
        );
        assert_eq!(
            purge_versions(FileStatus::Deleted, 5, 5).unwrap_err().code,
            Code::WrongState
        );
        assert_eq!(
            purge_versions(FileStatus::Gone, 5, 5).unwrap_err().code,
            Code::NotFound
        );
    }

    #[test]
    fn deleting_many_names_one_to_five_hundred_files_each_once() {
        assert_eq!(check_delete_many(&["a"]), Ok(()));
        assert_eq!(check_delete_many(&[]).unwrap_err().code, Code::BadInput);
        assert_eq!(
            check_delete_many(&["a", "b", "a"]).unwrap_err().code,
            Code::BadInput
        );
        let names: Vec<String> = (0..=DELETE_MANY_MAX).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(check_delete_many(&refs[..DELETE_MANY_MAX]), Ok(()));
        assert_eq!(check_delete_many(&refs).unwrap_err().code, Code::BadInput);
    }

    #[test]
    fn the_buttons_that_free_space_go_to_a_person_who_may_delete_the_file() {
        let me = person(Surface::Browser, Some(Role::Member));
        let verdict = |status, old, own, vis, r: &Reader, a: Action| {
            file_actions(status, false, old, vis, own, r)
                .into_iter()
                .find(|x| x.action == a)
                .unwrap()
                .allowed
        };
        let team = Visibility::Team;
        assert!(verdict(
            FileStatus::Deleted,
            false,
            false,
            team,
            &me,
            Action::PurgeFile
        ));
        assert!(!verdict(
            FileStatus::Live,
            true,
            false,
            team,
            &me,
            Action::PurgeFile
        ));
        assert!(!verdict(
            FileStatus::Gone,
            true,
            false,
            team,
            &me,
            Action::PurgeFile
        ));
        assert!(verdict(
            FileStatus::Live,
            true,
            false,
            team,
            &me,
            Action::PurgeVersions
        ));
        assert!(!verdict(
            FileStatus::Live,
            false,
            false,
            team,
            &me,
            Action::PurgeVersions
        ));
        assert!(!verdict(
            FileStatus::Deleted,
            true,
            false,
            team,
            &me,
            Action::PurgeVersions
        ));
        // Someone else's personal file, an agent, a cloud key: never.
        let personal = Visibility::Personal;
        assert!(!verdict(
            FileStatus::Deleted,
            true,
            false,
            personal,
            &me,
            Action::PurgeFile
        ));
        assert!(verdict(
            FileStatus::Deleted,
            true,
            true,
            personal,
            &me,
            Action::PurgeFile
        ));
        let agent = person(Surface::Agent, Some(Role::Owner));
        let key = Reader {
            via_cloud_key: true,
            ..person(Surface::Command, Some(Role::Owner))
        };
        for r in [agent, key] {
            assert!(!verdict(
                FileStatus::Deleted,
                true,
                true,
                team,
                &r,
                Action::PurgeFile
            ));
            assert!(!verdict(
                FileStatus::Live,
                true,
                true,
                team,
                &r,
                Action::PurgeVersions
            ));
        }
    }
}

closed_list! {
    /// Delivery of a request to open a saved plan on a person's own computer.
    pub enum PlanDelivery("plan_delivery") {
        Pending = "pending", "Queued",
        Claimed = "claimed", "Sent to computer",
        Opened = "opened", "Terminal opened",
        Failed = "failed", "Launch failed",
        Expired = "expired", "Expired",
    }
}

/// Lifetime in seconds of an offer or a queued launch.
pub const PLAN_LAUNCH_TTL: i64 = 30;

/// Only saved Markdown plans can be launched from another device.
pub fn launchable_plan(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    (path.starts_with("plans/") || path.contains("/plans/"))
        && (path.ends_with(".md") || path.ends_with(".markdown"))
        && !path.split('/').any(|s| matches!(s, "" | "." | ".."))
}
