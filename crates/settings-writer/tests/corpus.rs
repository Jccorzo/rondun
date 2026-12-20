//! Connect and disconnect on every sample settings file of every tool, on a temporary home: the
//! file comes back byte for byte. Never the real `~/.claude`, `~/.codex`, `~/.gemini`, `~/.grok`
//! or `~/.cursor`.

use rules::Millis;
use rules::session::Agent;
use rules::setup::{PieceInFile, SetupState};
use settings_writer::edit::{self, J};
use settings_writer::jsonc::{self, Kind, Node};
use settings_writer::{
    Applied, Disk, Error, FilePreview, Journal, Machine, MemoryJournal, RealDisk, Undone, Writer,
    plan, targets,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A new empty folder, removed when dropped.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("sw-corpus-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn machine(home: &Path, windows: bool) -> Machine {
    Machine {
        home: home.join("home"),
        windows,
        command: if windows {
            r"C:\Users\Ana Li\.rondun\bin\rondun.exe".into()
        } else {
            home.join("home/.rondun/bin/rondun")
                .to_string_lossy()
                .into_owned()
        },
        codex_home: None,
        claude_config_dir: None,
        opencode_dir: None,
    }
}

/// The samples folder of each file, and the tool and which of its files it is.
const KINDS: [(&str, Agent, usize); 5] = [
    ("claude-code", Agent::ClaudeCode, 0),
    ("antigravity", Agent::Antigravity, 0),
    ("codex", Agent::Codex, 0),
    ("grok-desktop", Agent::Cursor, 0),
    ("grok-terminal", Agent::Cursor, 1),
];

const NOW: Millis = Millis(1_765_000_000_000);

struct Case {
    _temp: Temp,
    m: Machine,
    disk: RealDisk,
    journal: MemoryJournal,
    agent: Agent,
    file: PathBuf,
}

impl Case {
    fn new(agent: Agent, index: usize, windows: bool, sample: Option<&[u8]>) -> Case {
        let temp = Temp::new();
        let m = machine(&temp.0, windows);
        let file = targets(agent, &m)[index].file.clone();
        if let Some(bytes) = sample {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, bytes).unwrap();
        }
        Case {
            disk: RealDisk {
                locks: temp.0.join("locks"),
            },
            journal: MemoryJournal::default(),
            m,
            agent,
            file,
            _temp: temp,
        }
    }

    fn writer(&self) -> Writer<'_> {
        Writer {
            machine: self.m.clone(),
            disk: &self.disk,
            journal: &self.journal,
            backups: Some(self._temp.0.join("backups")),
        }
    }

    fn preview(&self) -> Result<FilePreview, Error> {
        let mut p = self.writer().preview(self.agent);
        let i = p
            .files
            .iter()
            .position(|f| match f {
                Ok(f) => f.target.file == self.file,
                Err(e) => e.file() == self.file,
            })
            .unwrap();
        p.files.swap_remove(i)
    }

    fn bytes(&self) -> Option<Vec<u8>> {
        std::fs::read(&self.file).ok()
    }

    fn state(&self) -> SetupState {
        let key = self.file.to_string_lossy();
        self.journal
            .rows()
            .unwrap()
            .into_iter()
            .rev()
            .find(|r| r.file == key)
            .unwrap()
            .state
    }

    fn undo(&self) -> Result<Undone, Error> {
        let mut all = self.writer().undo(self.agent, NOW);
        let i = targets(self.agent, &self.m)
            .iter()
            .position(|t| t.file == self.file)
            .unwrap();
        all.swap_remove(i)
    }

    fn found(&self) -> PieceInFile {
        let t = targets(self.agent, &self.m)
            .into_iter()
            .find(|t| t.file == self.file)
            .unwrap();
        let bytes = self.bytes().unwrap_or_default();
        plan::found(&t, &self.m.command, std::str::from_utf8(&bytes).unwrap())
            .unwrap()
            .piece
    }
}

/// Every sample, and no file at all.
fn samples(kind: &str) -> Vec<(String, Option<Vec<u8>>)> {
    let mut all: Vec<(String, Option<Vec<u8>>)> = testkit::settings_samples(kind)
        .into_iter()
        .filter(|(n, _)| n != ".gitattributes")
        .map(|(n, b)| (n, Some(b)))
        .collect();
    all.push(("(no file)".into(), None));
    all
}

/// The value read from a file, to compare two files by content.
fn value(node: &Node) -> J {
    match &node.kind {
        Kind::Object(ms) => J::Obj(
            ms.iter()
                .map(|m| (m.key.clone(), value(&m.value)))
                .collect(),
        ),
        Kind::Array(items) => J::Arr(items.iter().map(|i| value(&i.value)).collect()),
        Kind::String(s) => J::Str(s.clone()),
        Kind::Number(n) => n.parse().map_or_else(|_| J::Str(n.clone()), J::Int),
        Kind::Bool(b) => J::Bool(*b),
        Kind::Null => J::Str("null".into()),
    }
}

fn content(bytes: &[u8]) -> Option<J> {
    edit::read(std::str::from_utf8(bytes).unwrap())
        .unwrap()
        .map(|n| value(&n))
}

/// The tool rewrote the file its own way: two spaces, `\n`, no comments.
fn rewritten(bytes: &[u8]) -> Vec<u8> {
    let v = content(bytes).unwrap();
    let mut out = edit::pretty(&v, "", &edit::Style::new_file());
    out.push('\n');
    out.into_bytes()
}

#[test]
fn connect_then_disconnect_gives_back_the_same_bytes() {
    let mut checked = 0;
    for (kind, agent, index) in KINDS {
        for windows in [false, true] {
            for (name, sample) in samples(kind) {
                let what = format!("{kind}/{name} (windows: {windows})");
                let case = Case::new(agent, index, windows, sample.as_deref());
                let p = case.preview().unwrap_or_else(|e| panic!("{what}: {e}"));
                assert!(!p.already, "{what}");
                assert_eq!(p.before, sample, "{what}");
                assert!(!p.diff().is_empty(), "{what}");
                let applied = case.writer().apply_file(&p, NOW);
                assert!(
                    matches!(applied, Ok(Applied::Written { .. })),
                    "{what}: {applied:?}"
                );
                assert_eq!(case.state(), SetupState::Applied, "{what}");
                let after = case.bytes().unwrap();
                assert_eq!(after, p.after, "{what}");
                let after_text = after.clone();
                assert_eq!(case.found(), PieceInFile::Exact, "{what}");
                let text = String::from_utf8(after_text).unwrap();
                jsonc::parse(&text).unwrap_or_else(|e| panic!("{what}: {e}\n{text}"));
                if let Some(before) = &sample {
                    let before = std::str::from_utf8(before).unwrap();
                    assert_eq!(
                        text.starts_with(jsonc::BOM),
                        before.starts_with(jsonc::BOM),
                        "{what}"
                    );
                    if before.contains("\r\n") && !before.replace("\r\n", "").contains('\n') {
                        assert!(
                            !text.replace("\r\n", "").contains('\n'),
                            "{what}: a lone \\n in a CRLF file\n{text}"
                        );
                    }
                }
                // Connecting again changes nothing.
                assert!(case.preview().unwrap().already, "{what}");

                // The undo preview shows exactly what undo then writes.
                let shown = case
                    .writer()
                    .undo_preview(agent)
                    .into_iter()
                    .flatten()
                    .find(|u| u.target.file == case.file)
                    .unwrap();
                assert_eq!(shown.after, sample, "{what}");
                assert_eq!(case.bytes(), Some(after), "{what}: the preview wrote");

                let undone = case.undo().unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(undone, shown.how, "{what}");
                assert_eq!(case.bytes(), sample, "{what}: {undone:?}");
                assert!(
                    matches!(undone, Undone::Exact | Undone::Deleted),
                    "{what}: {undone:?}"
                );
                assert_eq!(case.state(), SetupState::Undone, "{what}");
                checked += 1;
            }
        }
    }
    assert!(checked > 400, "{checked}");
}

#[test]
fn a_later_edit_by_the_person_stays_after_undo() {
    for (kind, agent, index) in KINDS {
        for (name, sample) in samples(kind) {
            let Some(sample) = sample else { continue };
            let what = format!("{kind}/{name}");
            let case = Case::new(agent, index, false, Some(&sample));
            let p = case.preview().unwrap();
            case.writer().apply_file(&p, NOW).unwrap();
            // The person adds a key at the end of the file's object.
            let text = String::from_utf8(case.bytes().unwrap()).unwrap();
            let root = jsonc::parse(&text).unwrap();
            let style = edit::Style::of(&text, Some(&root));
            let mine = edit::NewEntry {
                key: Some("addedByHand".into()),
                value: J::Bool(true),
            };
            let ins = edit::insert_entries(&text, &root, std::slice::from_ref(&mine), &style);
            std::fs::write(&case.file, edit::apply(&text, &[ins])).unwrap();

            let undone = case.undo().unwrap_or_else(|e| panic!("{what}: {e}"));
            let now = String::from_utf8(case.bytes().unwrap()).unwrap();
            let want = {
                let original = std::str::from_utf8(&sample).unwrap();
                match edit::read(original).unwrap() {
                    Some(root) => {
                        let style = edit::Style::of(original, Some(&root));
                        let ins = edit::insert_entries(original, &root, &[mine], &style);
                        Some(edit::apply(original, &[ins]))
                    }
                    None => None,
                }
            };
            match (undone, want) {
                (Undone::Exact, Some(want)) => assert_eq!(now, want, "{what}"),
                // Our piece was the whole file; the key stays, ours are gone.
                (_, _) => {
                    let v = content(now.as_bytes()).unwrap();
                    let J::Obj(ms) = v else { panic!("{what}") };
                    assert!(ms.iter().any(|(k, _)| k == "addedByHand"), "{what}");
                    assert!(!now.contains("rondun"), "{what}: {now}");
                }
            }
            assert_eq!(case.state(), SetupState::Undone, "{what}");
        }
    }
}

/// A file connect created, which the person then added to: undo removes ours and keeps the
/// file with what they added, a member or a comment. Untouched, it is deleted.
#[test]
fn a_created_file_the_person_added_to_stays_after_undo() {
    for (kind, agent, index) in KINDS {
        for added in [None, Some("member"), Some("comment")] {
            let what = format!("{kind} ({added:?})");
            let case = Case::new(agent, index, false, None);
            let p = case.preview().unwrap();
            assert_eq!(p.sha_before, None, "{what}");
            case.writer().apply_file(&p, NOW).unwrap();
            let text = String::from_utf8(case.bytes().unwrap()).unwrap();
            let text = match added {
                None => text,
                Some("member") => {
                    let root = jsonc::parse(&text).unwrap();
                    let style = edit::Style::of(&text, Some(&root));
                    let mine = edit::NewEntry {
                        key: Some("addedByHand".into()),
                        value: J::Bool(true),
                    };
                    let ins = edit::insert_entries(&text, &root, &[mine], &style);
                    edit::apply(&text, &[ins])
                }
                Some(_) => format!("// mine\n{text}"),
            };
            std::fs::write(&case.file, &text).unwrap();

            let undone = case.undo().unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(case.state(), SetupState::Undone, "{what}");
            match added {
                None => {
                    assert_eq!(undone, Undone::Deleted, "{what}");
                    assert_eq!(case.bytes(), None, "{what}");
                }
                Some(a) => {
                    assert_ne!(undone, Undone::Deleted, "{what}");
                    let now = String::from_utf8(case.bytes().unwrap()).unwrap();
                    let kept = if a == "member" {
                        "addedByHand"
                    } else {
                        "// mine"
                    };
                    assert!(now.contains(kept), "{what}: {now}");
                    assert!(!now.contains("rondun"), "{what}: {now}");
                }
            }
        }
    }
}

#[test]
fn after_the_tool_rewrites_the_file_undo_removes_ours_by_content() {
    for (kind, agent, index) in KINDS {
        for (name, sample) in samples(kind) {
            let what = format!("{kind}/{name}");
            let case = Case::new(agent, index, false, sample.as_deref());
            let p = case.preview().unwrap();
            case.writer().apply_file(&p, NOW).unwrap();
            std::fs::write(&case.file, rewritten(&case.bytes().unwrap())).unwrap();
            assert_eq!(case.found(), PieceInFile::Exact, "{what}");

            let undone = case.undo().unwrap_or_else(|e| panic!("{what}: {e}"));
            let original = sample.as_deref().and_then(content);
            match original {
                // No file, or nothing in it: gone, blank or `{}`.
                None => assert!(
                    case.bytes()
                        .is_none_or(|b| [None, Some(J::Obj(vec![]))].contains(&content(&b))),
                    "{what}: {undone:?}"
                ),
                Some(original) => {
                    assert_eq!(content(&case.bytes().unwrap()), Some(original), "{what}")
                }
            }
            assert_eq!(case.state(), SetupState::Undone, "{what}");
        }
    }
}

#[test]
fn a_file_changed_between_preview_and_apply_is_not_written() {
    for (kind, agent, index) in KINDS {
        for (name, sample) in samples(kind) {
            let what = format!("{kind}/{name}");
            let case = Case::new(agent, index, false, sample.as_deref());
            let p = case.preview().unwrap();
            // The tool writes its file after the preview.
            let mut changed = sample.clone().unwrap_or_default();
            changed.extend_from_slice(b"\n");
            std::fs::create_dir_all(case.file.parent().unwrap()).unwrap();
            std::fs::write(&case.file, &changed).unwrap();
            let r = case.writer().apply_file(&p, NOW);
            assert!(
                matches!(r, Err(Error::ChangedSincePreview { .. })),
                "{what}: {r:?}"
            );
            assert_eq!(case.bytes(), Some(changed), "{what}");
            assert_eq!(case.state(), SetupState::Dropped, "{what}");
            // A new preview applies.
            let p = case.preview().unwrap();
            assert!(case.writer().apply_file(&p, NOW).is_ok(), "{what}");
        }
    }
    // A file deleted after the preview counts as changed too.
    let case = Case::new(Agent::ClaudeCode, 0, false, Some(b"{}\n"));
    let p = case.preview().unwrap();
    std::fs::remove_file(&case.file).unwrap();
    assert!(matches!(
        case.writer().apply_file(&p, NOW),
        Err(Error::ChangedSincePreview { .. })
    ));
    assert_eq!(case.bytes(), None);
}

/// Disconnect from the app: the person saw the file at one hash; a file that changed since is
/// not written, and the file as seen is.
#[test]
fn undo_of_a_file_changed_since_its_preview_is_not_written() {
    let case = Case::new(Agent::ClaudeCode, 0, false, Some(b"{}\n"));
    let p = case.preview().unwrap();
    case.writer().apply_file(&p, NOW).unwrap();
    let t = targets(case.agent, &case.m).swap_remove(0);
    let seen = settings_writer::hash_of(case.bytes().as_deref());
    let mut changed = case.bytes().unwrap();
    changed.extend_from_slice(b"\n");
    std::fs::write(&case.file, &changed).unwrap();
    let r = case.writer().undo_seen(&t, seen.as_deref(), NOW);
    assert!(matches!(r, Err(Error::ChangedSincePreview { .. })), "{r:?}");
    assert_eq!(case.bytes(), Some(changed.clone()));
    assert_eq!(case.state(), SetupState::Applied);
    let seen = settings_writer::hash_of(Some(&changed));
    assert_eq!(
        case.writer().undo_seen(&t, seen.as_deref(), NOW).unwrap(),
        Undone::Exact
    );
    assert_eq!(case.found(), PieceInFile::Absent);
}

#[test]
fn a_tool_is_installed_when_the_folder_of_its_file_exists() {
    let temp = Temp::new();
    let m = machine(&temp.0, false);
    assert!(!settings_writer::installed(Agent::ClaudeCode, &m));
    std::fs::create_dir_all(m.home.join(".claude")).unwrap();
    assert!(settings_writer::installed(Agent::ClaudeCode, &m));
    assert!(!settings_writer::installed(Agent::Codex, &m));
}

#[test]
fn one_live_change_per_file() {
    let case = Case::new(Agent::ClaudeCode, 0, false, Some(b"{}\n"));
    let p = case.preview().unwrap();
    case.writer().apply_file(&p, NOW).unwrap();
    // The same stale preview, applied again: refused by the rule, file untouched.
    let before = case.bytes();
    let r = case.writer().apply_file(&p, NOW);
    assert!(matches!(r, Err(Error::Refused { .. })), "{r:?}");
    assert_eq!(case.bytes(), before);
}

/// A disk whose files are always in use by another program.
struct BusyDisk(RealDisk);

impl Disk for BusyDisk {
    fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        self.0.read(path)
    }
    fn replace(&self, _: &Path, _: &[u8]) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::ResourceBusy,
            "in use by another program",
        ))
    }
    fn remove(&self, path: &Path) -> std::io::Result<()> {
        self.0.remove(path)
    }
    fn lock(&self, path: &Path) -> std::io::Result<Box<dyn std::any::Any>> {
        self.0.lock(path)
    }
}

#[test]
fn a_busy_file_drops_the_change_and_stays_as_it_was() {
    let case = Case::new(Agent::Codex, 0, true, Some(b"{\r\n}\r\n"));
    let p = case.preview().unwrap();
    let busy = BusyDisk(case.disk.clone());
    let w = Writer {
        machine: case.m.clone(),
        disk: &busy,
        journal: &case.journal,
        backups: None,
    };
    let r = w.apply_file(&p, NOW);
    assert!(matches!(r, Err(Error::Busy { .. })), "{r:?}");
    assert!(r.unwrap_err().is_conflict());
    assert_eq!(case.bytes(), Some(b"{\r\n}\r\n".to_vec()));
    assert_eq!(case.state(), SetupState::Dropped);
}

#[test]
fn entries_removed_by_hand_end_the_change_and_connect_works_again() {
    let sample = b"{\n  \"model\": \"opus\"\n}\n";
    let case = Case::new(Agent::ClaudeCode, 0, false, Some(sample));
    let p = case.preview().unwrap();
    case.writer().apply_file(&p, NOW).unwrap();
    std::fs::write(&case.file, sample).unwrap();
    assert_eq!(case.undo().unwrap(), Undone::AlreadyGone);
    assert_eq!(case.state(), SetupState::Undone);
    let p = case.preview().unwrap();
    assert!(matches!(
        case.writer().apply_file(&p, NOW),
        Ok(Applied::Written { .. })
    ));
    // The file deleted by hand: the same.
    std::fs::remove_file(&case.file).unwrap();
    assert_eq!(case.undo().unwrap(), Undone::AlreadyGone);
    assert_eq!(case.undo().unwrap(), Undone::NotConnected);
}

#[test]
fn an_edited_entry_is_refused_and_left_alone() {
    let case = Case::new(Agent::ClaudeCode, 0, false, Some(b"{}\n"));
    let p = case.preview().unwrap();
    case.writer().apply_file(&p, NOW).unwrap();
    let edited = String::from_utf8(case.bytes().unwrap()).unwrap().replacen(
        "\"timeout\": 5",
        "\"timeout\": 50",
        1,
    );
    std::fs::write(&case.file, &edited).unwrap();
    assert_eq!(case.found(), PieceInFile::Edited);
    let r = case.undo();
    assert!(matches!(r, Err(Error::Refused { .. })), "{r:?}");
    assert_eq!(case.bytes(), Some(edited.into_bytes()));
    assert_eq!(case.state(), SetupState::Applied);
    // And connect says so instead of adding a second copy.
    assert!(matches!(case.preview(), Err(Error::Edited { .. })));
}

#[test]
fn a_crash_after_planning_is_settled_from_the_file() {
    for write_happened in [false, true] {
        let case = Case::new(Agent::Antigravity, 0, false, Some(b"{}\n"));
        let p = case.preview().unwrap();
        // The process died after recording `planned`: copy the row as apply would write it.
        case.journal
            .update(&mut |rows| {
                rows.push(settings_writer::Change {
                    id: "crashed".into(),
                    tool: "antigravity".into(),
                    file: case.file.to_string_lossy().into_owned(),
                    sha_before: p.sha_before.clone(),
                    pieces: p.pieces.clone(),
                    created: p.created.clone(),
                    backup: None,
                    state: SetupState::Planned,
                    changed_ms: NOW,
                })
            })
            .unwrap();
        if write_happened {
            std::fs::write(&case.file, &p.after).unwrap();
        }
        let settled = case.writer().settle(NOW).unwrap();
        let want = if write_happened {
            SetupState::Applied
        } else {
            SetupState::Dropped
        };
        assert_eq!(settled, vec![("crashed".to_string(), want)]);
        assert_eq!(case.state(), want);
    }
}

#[test]
fn files_that_cant_be_read_are_left_alone() {
    for (bytes, agent) in [
        (&b"{\"hooks\": [] }"[..], Agent::ClaudeCode),
        (b"[1, 2]", Agent::Codex),
        (b"{ not json", Agent::Antigravity),
        (b"\xff\xfe{\x00}\x00", Agent::ClaudeCode),
        (b"{\"hooks\": {\"Stop\": {}}}", Agent::Codex),
    ] {
        let case = Case::new(agent, 0, false, Some(bytes));
        assert!(
            matches!(case.preview(), Err(Error::Unreadable { .. })),
            "{:?}",
            String::from_utf8_lossy(bytes)
        );
        assert_eq!(case.bytes().as_deref(), Some(bytes));
    }
}

#[test]
fn the_switches_of_the_tools_are_read() {
    let case = Case::new(
        Agent::ClaudeCode,
        0,
        false,
        Some(b"{\"disableAllHooks\": true}\n"),
    );
    let p = case.preview().unwrap();
    case.writer().apply_file(&p, NOW).unwrap();
    let s = &case.writer().status(Agent::ClaudeCode)[0];
    assert_eq!(s.word(true), rules::setup::ConnectionWord::SwitchedOff);

    let case = Case::new(Agent::Codex, 0, false, None);
    let p = case.preview().unwrap();
    case.writer().apply_file(&p, NOW).unwrap();
    let s = &case.writer().status(Agent::Codex)[0];
    assert_eq!(s.word(false), rules::setup::ConnectionWord::NeedsApproval);
    assert_eq!(s.word(true), rules::setup::ConnectionWord::Connected);
}

/// With the command deleted, each shell hook line ends with 0 and lets the tool go on; with it
/// there, the line passes the arguments and the exit code through.
#[test]
fn shell_hook_lines_fail_open() {
    if !Path::new("/bin/sh").exists() {
        return; // Windows: the lines there are bare `.exe` paths, tested by the tools' probes.
    }
    let temp = Temp::new();
    let m = machine(&temp.0, false);
    for agent in settings_writer::AGENTS {
        for t in targets(agent, &m) {
            let settings_writer::tools::LineForm::Shell { fallback } = t.form else {
                continue;
            };
            for h in t.hooks {
                let line = settings_writer::tools::line(t.form, &m.command, agent, h.event);
                let _ = std::fs::remove_file(&m.command);
                let out = std::process::Command::new("/bin/sh")
                    .args(["-c", &line])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{line}");
                let printed = String::from_utf8_lossy(&out.stdout);
                assert_eq!(
                    printed.trim(),
                    fallback.answer(h.event).unwrap_or(""),
                    "{line}"
                );
                // A command that is there: arguments and exit code pass through.
                std::fs::create_dir_all(Path::new(&m.command).parent().unwrap()).unwrap();
                std::fs::write(&m.command, "#!/bin/sh\necho \"$@\"\nexit 2\n").unwrap();
                let made_runnable = std::process::Command::new("chmod")
                    .args(["+x", &m.command])
                    .status()
                    .unwrap();
                assert!(made_runnable.success());
                let out = std::process::Command::new("/bin/sh")
                    .args(["-c", &line])
                    .output()
                    .unwrap();
                assert_eq!(out.status.code(), Some(2), "{line}");
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout).trim(),
                    format!("hook {} --agent {}", h.event, agent_word(agent))
                );
            }
        }
    }
}

fn agent_word(a: Agent) -> &'static str {
    use rules::ClosedList;
    a.as_str()
}

/// Claude Code runs the program directly; a missing program is a hook that can't start, which
/// doesn't block unless `onFailure` is `block`. We never set it.
#[test]
fn claude_codes_entry_never_blocks_on_failure() {
    let temp = Temp::new();
    for windows in [false, true] {
        let m = machine(&temp.0, windows);
        let t = &targets(Agent::ClaudeCode, &m)[0];
        for h in t.hooks {
            let item = edit::compact(&t.item(h, &m.command), &edit::Style::new_file());
            assert!(!item.contains("onFailure"), "{item}");
            assert!(item.contains("\"args\""), "{item}");
        }
    }
}

/// A disk that lets another rondun process run `settle` just before the first lock of the
/// settings file is taken: the moment between recording `planned` and writing, in the code
/// before this test.
struct SettleFirst<'a> {
    real: RealDisk,
    other: &'a dyn Fn(),
    fired: std::cell::Cell<bool>,
}

impl Disk for SettleFirst<'_> {
    fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        self.real.read(path)
    }
    fn replace(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.real.replace(path, bytes)
    }
    fn remove(&self, path: &Path) -> std::io::Result<()> {
        self.real.remove(path)
    }
    fn lock(&self, path: &Path) -> std::io::Result<Box<dyn std::any::Any>> {
        if !self.fired.replace(true) {
            (self.other)();
        }
        self.real.lock(path)
    }
}

#[test]
fn a_settle_from_another_process_never_drops_a_change_being_written() {
    let case = Case::new(Agent::ClaudeCode, 0, false, Some(b"{}\n"));
    let p = case.preview().unwrap();
    let settled = std::cell::RefCell::new(Vec::new());
    let other = || {
        let w = case.writer();
        settled.borrow_mut().extend(w.settle(NOW).unwrap());
    };
    let disk = SettleFirst {
        real: case.disk.clone(),
        other: &other,
        fired: std::cell::Cell::new(false),
    };
    let w = Writer {
        machine: case.m.clone(),
        disk: &disk,
        journal: &case.journal,
        backups: None,
    };
    let r = w.apply_file(&p, NOW);
    assert!(matches!(r, Ok(Applied::Written { .. })), "{r:?}");
    assert_eq!(case.found(), PieceInFile::Exact);
    assert_eq!(
        case.state(),
        SetupState::Applied,
        "settled: {:?}",
        settled.borrow()
    );
}

#[test]
fn a_hook_that_only_lives_in_a_folder_named_rondun_isnt_ours() {
    let sample = b"{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"~/src/rondun/scripts/notify.sh\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
    let case = Case::new(Agent::ClaudeCode, 0, false, Some(sample));
    assert_eq!(case.found(), PieceInFile::Absent);
    let p = case.preview().unwrap();
    case.writer().apply_file(&p, NOW).unwrap();
    assert_eq!(case.undo().unwrap(), Undone::Exact);
    assert_eq!(case.bytes().as_deref(), Some(&sample[..]));
}

#[test]
fn opencode_keeps_comments_and_recovers_after_only_the_config_was_written() {
    let original = br#"{ // keep
      "plugin": ["other"],
      "mcp": {"other": {"type": "local", "command": ["other"]}},
    }"#;
    let c = Case::new(Agent::OpenCode, 0, false, Some(original));
    let w = c.writer();
    let config = c.preview().unwrap();
    w.apply_file(&config, NOW).unwrap();
    let retry = w.preview(c.agent);
    assert!(retry.files[0].as_ref().unwrap().already);
    let plugin = retry.files[1].as_ref().unwrap();
    assert!(!plugin.already);
    w.apply_file(plugin, NOW).unwrap();
    for f in w.preview(c.agent).files {
        assert!(f.unwrap().already);
    }
    let js = &plugin.target.file;
    std::fs::write(js, "edited").unwrap();
    assert!(w.preview(c.agent).files[1].is_err());
    std::fs::write(js, &plugin.after).unwrap();
    for result in w.undo(c.agent, NOW) {
        result.unwrap();
    }
    assert!(!js.exists());
    assert_eq!(c.bytes().unwrap(), original);
}

#[test]
fn opencode_refuses_duplicate_or_foreign_registrations() {
    for s in [
        r#"{"plugins":["./plugins/rondun.js"]}"#,
        r#"{"mcp":{"rondun":{"type":"remote"}}}"#,
        r#"{"mcp":{},"mcp":{}}"#,
    ] {
        let c = Case::new(Agent::OpenCode, 0, false, Some(s.as_bytes()));
        assert!(c.preview().is_err());
    }
}
