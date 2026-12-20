//! `rondun files` with big files kept in the team's file storage, end to end: the real binary,
//! a temporary home signed in to the test team server, and its fake bucket. The list says what
//! each file is, its size and whether it is on this machine; `get`, `free` and `put` move a
//! file's bytes; `setting` changes how big a file comes by itself.

use api::requests::One;
use api::{MachineId, project::Projects};
use local_core::net::{NetConfig, Reply, Server, http_client};
use platform::secrets::Secrets as _;
use rules::ClosedList as _;
use rules::project_file::MAX_FILE_BYTES;
use rules::project_presence::Presence;
use std::path::{Path, PathBuf};
use std::process::Command;
use testkit::server::{FakeServer, new_id};

const BIN: &str = env!("CARGO_BIN_EXE_rondun");

struct Home {
    dir: PathBuf,
    folders: platform::Folders,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Ran {
    out: String,
    err: String,
    ok: bool,
}

impl Home {
    fn new() -> Home {
        let dir = std::env::temp_dir().join(format!("rondun-files-big-{}", new_id()));
        let rondun = dir.join("home").join(".rondun");
        std::fs::create_dir_all(&rondun).unwrap();
        let vars = platform::Vars {
            rondun_home: Some(rondun),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        Home { dir, folders }
    }

    fn run(&self, args: &[&str]) -> Ran {
        let out = Command::new(BIN)
            .args(args)
            .current_dir(&self.dir)
            .env_clear()
            .envs(
                ["SystemRoot", "SYSTEMROOT", "TEMP", "TMP", "PATH"]
                    .iter()
                    .filter_map(|k| Some((*k, std::env::var(k).ok()?))),
            )
            .env(
                platform::HOME_VARIABLE,
                self.dir.join("home").join(".rondun"),
            )
            .env(platform::secrets::SECRETS_VARIABLE, "file")
            .env("HOME", self.dir.join("home"))
            .env("USERPROFILE", self.dir.join("home"))
            .output()
            .unwrap();
        Ran {
            out: String::from_utf8_lossy(&out.stdout).into_owned(),
            err: String::from_utf8_lossy(&out.stderr).into_owned(),
            ok: out.status.success(),
        }
    }

    fn ok(&self, args: &[&str]) -> String {
        let r = self.run(args);
        assert!(r.ok, "rondun {args:?}: {}{}", r.out, r.err);
        r.out
    }

    fn store(&self) -> store::Store {
        store::Store::open(&self.folders.data().join(store::FILE_NAME)).unwrap()
    }
}

fn big(seed: u8) -> Vec<u8> {
    (0..MAX_FILE_BYTES + 1)
        .map(|i| (i % 251) as u8 ^ seed)
        .collect()
}

fn read(at: &Path) -> Option<Vec<u8>> {
    std::fs::read(at).ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_lists_gets_frees_and_puts_big_files_and_changes_the_setting() {
    let fake = FakeServer::start().await;
    fake.use_bucket(true);
    let ana = fake.add_person("ana");
    let bo = fake.add_person("bo");
    let team = fake.add_team(&ana);
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let project = fake.add_project(&team, "shop");

    // This machine is ana's, signed in, and knows the team's project.
    let home = Home::new();
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "anas-mac");
    local_core::config::save_server_url(&home.folders, &fake.url).unwrap();
    platform::secrets::FileSecrets::new(home.folders.secrets())
        .set(local_core::signin::TOKEN_SECRET, &token)
        .unwrap();
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let Reply::Done { answer, .. } = server
        .route::<(), One<Projects>>("projects", &[team.as_str()], None, None)
        .await
    else {
        panic!("the team's projects are listed");
    };
    let view = answer
        .view
        .projects
        .into_iter()
        .find(|p| p.id == project)
        .unwrap();
    let p = home
        .store()
        .seen_project(&view, &|n: &str| n.to_owned())
        .unwrap();
    let folder = local_core::files::folder_of(&home.folders, &p);

    // The setting: fetch by itself only up to 1 MiB.
    let out = home.ok(&["files", "setting", "--fetch-up-to", "1MiB"]);
    assert_eq!(
        out.trim(),
        "Fetch a file by itself up to 1.0 MiB (from 1.0 MiB to 5.0 GiB)."
    );
    let bad = home.run(&["files", "setting", "--fetch-up-to", "lots"]);
    assert!(!bad.ok);
    assert!(bad.err.contains("isn't a size"), "{}", bad.err);

    // Bo's big file: listed, with what it is, its size, and not on this machine.
    let bytes = big(3);
    fake.save_big_file(&bo, &project, "media/a.mp4", &bytes, 0);
    home.ok(&["files", "sync"]);
    assert_eq!(read(&folder.join("media/a.mp4")), None);
    let list = home.ok(&["files", "list", "--project", "shop"]);
    let line = list
        .lines()
        .find(|l| l.starts_with("media/a.mp4"))
        .unwrap_or_else(|| panic!("listed: {list}"));
    assert_eq!(
        line,
        format!(
            "media/a.mp4  {}  Other, {}, {}",
            rules::project_file::FileWord::Synced.label(),
            rules::project_file::size_words(bytes.len() as i64),
            Presence::NotHere.label()
        )
    );

    // Get of bytes that don't match their SHA-256: said, not "coming", and not a success.
    fake.save_big_file(&bo, &project, "media/bad.mp4", &big(5), 0);
    home.ok(&["files", "sync"]);
    let bad_id = fake
        .project_files(&project)
        .into_iter()
        .find(|f| f.path == "media/bad.mp4")
        .unwrap()
        .id;
    fake.damage_file_bytes(&bad_id);
    let r = home.run(&["files", "get", "media/bad.mp4", "--project", "shop"]);
    assert!(!r.ok, "{}{}", r.out, r.err);
    let why = rules::ClosedList::label(rules::project_presence::FetchFailure::BadBytes);
    assert!(r.err.contains(why), "{}{}", r.out, r.err);
    assert_eq!(read(&folder.join("media/bad.mp4")), None);

    // Get while a change can't go, the team server out of reach: the pass stops, and the get
    // is not a success.
    std::fs::write(folder.join("notes.md"), "a change").unwrap();
    // Written a while ago: a file being written now waits for a later scan.
    std::fs::File::options()
        .write(true)
        .open(folder.join("notes.md"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        .unwrap();
    fake.set_reachable(false);
    let r = home.run(&["files", "get", "media/a.mp4", "--project", "shop"]);
    fake.set_reachable(true);
    assert!(!r.ok, "{}{}", r.out, r.err);
    assert!(
        r.err.starts_with(&format!(
            "rondun: media/a.mp4: {}. ",
            Presence::Coming.label()
        )),
        "{}{}",
        r.out,
        r.err
    );

    // Get: fetched now, and its full path said.
    let out = home.ok(&["files", "get", "media/a.mp4", "--project", "shop"]);
    assert!(
        out.starts_with(&format!("media/a.mp4: {}: ", Presence::Here.label())),
        "{out}"
    );
    assert!(read(&folder.join("media/a.mp4")) == Some(bytes.clone()));

    // Free: out of the folder; nothing is deleted for the team.
    let out = home.ok(&["files", "free", "media/a.mp4", "--project", "shop"]);
    assert_eq!(
        out.trim(),
        format!(
            "media/a.mp4: {}. The team keeps it.",
            Presence::NotHere.label()
        )
    );
    assert_eq!(read(&folder.join("media/a.mp4")), None);
    assert_eq!(fake.count("project_file_delete"), 0);

    // Put: a big file from elsewhere is copied in, and sent by the next pass.
    let from = home.dir.join("cut.bin");
    let cut = big(4);
    std::fs::write(&from, &cut).unwrap();
    let out = home.ok(&[
        "files",
        "put",
        from.to_str().unwrap(),
        "media/cut.bin",
        "--project",
        "shop",
    ]);
    assert!(out.starts_with("media/cut.bin: saved, "), "{out}");
    // A path outside the project is refused before anything is read there.
    let r = home.run(&[
        "files",
        "put",
        from.to_str().unwrap(),
        "../cut.bin",
        "--project",
        "shop",
    ]);
    let why = rules::project_file::check_path("../cut.bin")
        .unwrap_err()
        .message;
    assert!(!r.ok && r.err.contains(why.as_str()), "{}{}", r.out, r.err);
    let r = home.run(&[
        "files",
        "put",
        from.to_str().unwrap(),
        "..",
        "--project",
        "shop",
    ]);
    assert!(!r.err.contains("plain file"), "{}", r.err);
    assert!(read(&folder.join("media/cut.bin")) == Some(cut.clone()));
    home.ok(&["files", "sync"]);
    let sent = fake
        .project_files(&project)
        .into_iter()
        .find(|f| f.path == "media/cut.bin")
        .expect("sent");
    assert!(sent.content == Some(cut));
}
