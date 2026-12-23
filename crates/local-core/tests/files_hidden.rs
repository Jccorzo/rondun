//! Project files beside a checkout are private: when git begins to see them, no more are written.

use local_core::files::mirror::{sync_checkout_for_repository, sync_project_mirrors};
use local_core::files::{folder_of, hidden};
use platform::Folders;
use rules::Millis;
use std::path::{Path, PathBuf};
use store::Store;

struct World {
    root: PathBuf,
    folders: Folders,
    store: Store,
    repo: PathBuf,
    id: String,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = checkpoint::git::bare_command()
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

impl World {
    fn new() -> World {
        let root = std::env::temp_dir().join(format!("rondun-hidden-{}", store::new_id()));
        let repo = root.join("shop");
        std::fs::create_dir_all(repo.join("app")).unwrap();
        let vars = platform::Vars {
            home: Some(root.join("home")),
            rondun_home: Some(root.join("rondun-home")),
            user_id: Some("test".into()),
            ..Default::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("app/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let mut store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let spec = store::RepositorySpec {
            root_key: "github.com/acme/shop".into(),
            name: "shop".into(),
        };
        let id = store.ensure_repository(&spec, Millis(1)).unwrap().id;
        World {
            root,
            folders,
            store,
            repo,
            id,
        }
    }

    /// Saves a project file where the person keeps them, then runs what a hook runs in
    /// `checkout`. Whether the file is beside the checkout after it.
    fn copies(&mut self, checkout: &Path, name: &str) -> bool {
        let project = local_core::files::project_of_repository(
            &mut self.store,
            &self.folders,
            &self.id,
            Millis(2),
        )
        .unwrap();
        let folder = folder_of(&self.folders, &project);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(name), "private\n").unwrap();
        sync_checkout_for_repository(
            &mut self.store,
            &self.folders,
            &self.id,
            checkout,
            Millis(3),
        );
        checkout.join(".rondun/files/shop").join(name).is_file()
    }

    /// The same with what the core runs for the project.
    fn core_copies(&mut self, checkout: &Path, name: &str) -> bool {
        let project = self.store.project_of(&self.id).unwrap().unwrap();
        std::fs::write(folder_of(&self.folders, &project).join(name), "private\n").unwrap();
        let folder = checkout.to_string_lossy();
        self.store
            .record_checkout(&self.id, &folder, Millis(4))
            .unwrap();
        sync_project_mirrors(&mut self.store, &self.folders, &project.id).unwrap();
        checkout.join(".rondun/files/shop").join(name).is_file()
    }

    fn status(&self, checkout: &Path) -> String {
        git(
            checkout,
            &["status", "--porcelain", "--untracked-files=all"],
        )
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_gitignore_that_brings_the_folder_back_stops_the_copies() {
    let mut w = World::new();
    let repo = w.repo.clone();
    assert!(w.copies(&repo, "one.md"));
    assert_eq!(w.status(&repo), "");
    std::fs::write(repo.join(".gitignore"), "target/\n!/.rondun/\n").unwrap();
    assert!(!w.copies(&repo, "two.md"));
    assert!(!w.core_copies(&repo, "three.md"));
    // The person takes the line out again: the copies go on.
    std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    assert!(w.core_copies(&repo, "four.md"));
    assert_eq!(w.status(&repo), "");
}

#[test]
fn a_gitignore_that_appears_later_counts_as_a_change() {
    let mut w = World::new();
    let repo = w.repo.clone();
    git(&repo, &["rm", "-q", ".gitignore"]);
    git(&repo, &["commit", "-q", "-m", "no gitignore"]);
    assert!(w.copies(&repo, "one.md"));
    std::fs::write(repo.join(".gitignore"), "!/.rondun/\n").unwrap();
    assert!(!w.copies(&repo, "two.md"));
    assert!(!w.core_copies(&repo, "three.md"));
}

#[test]
fn a_line_taken_out_of_the_exclude_file_is_put_back_before_the_next_copy() {
    let mut w = World::new();
    let repo = w.repo.clone();
    assert!(w.copies(&repo, "one.md"));
    std::fs::write(repo.join(".git/info/exclude"), "").unwrap();
    assert!(w.copies(&repo, "two.md"));
    assert_eq!(w.status(&repo), "", "git sees nothing of them");
}

#[test]
fn files_git_tracks_stop_the_copies() {
    let mut w = World::new();
    let repo = w.repo.clone();
    assert!(w.copies(&repo, "one.md"));
    git(&repo, &["add", "-f", ".rondun/files/shop/one.md"]);
    assert!(!w.copies(&repo, "two.md"));
    assert!(!w.core_copies(&repo, "three.md"));
}

#[test]
fn another_repository_in_the_same_folder_is_asked_anew() {
    let mut w = World::new();
    let repo = w.repo.clone();
    assert!(w.copies(&repo, "one.md"));
    std::fs::remove_dir_all(repo.join(".git")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "app", ".gitignore"]);
    git(&repo, &["commit", "-q", "-m", "again"]);
    assert!(w.copies(&repo, "two.md"));
    assert_eq!(w.status(&repo), "", "the new repository hides them too");
}

/// A linked worktree has an index of its own and shares `info/exclude`.
#[test]
fn a_linked_worktree_is_looked_at_by_its_own_index() {
    let mut w = World::new();
    let repo = w.repo.clone();
    let linked = w.root.join("shop-fix");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &linked.to_string_lossy(),
            "-b",
            "fix",
        ],
    );
    assert!(w.copies(&linked, "one.md"));
    assert!(w.copies(&repo, "two.md"));
    assert_eq!(w.status(&linked), "");
    git(&linked, &["add", "-f", ".rondun/files/shop/one.md"]);
    assert!(!w.copies(&linked, "three.md"));
    assert!(w.copies(&repo, "four.md"), "the other checkout goes on");
}

/// A project folder below the repository's top: its own `.rondun/` is what git must not see, and
/// each `.gitignore` on the way down counts.
#[test]
fn a_folder_below_the_top_is_hidden_where_it_is() {
    let mut w = World::new();
    let (repo, app) = (w.repo.clone(), w.repo.join("app"));
    assert!(w.copies(&app, "one.md"));
    assert_eq!(w.status(&repo), "", "git sees nothing of them");
    std::fs::write(app.join(".gitignore"), "!/.rondun/\n").unwrap();
    assert!(!w.copies(&app, "two.md"));
}

/// The person is told once, with the folder and what to do; nothing is deleted, and the status
/// goes on saying it.
#[test]
fn the_person_is_told_once_of_files_git_began_to_see() {
    let mut w = World::new();
    let repo = w.repo.clone();
    assert!(w.copies(&repo, "one.md"));
    assert_eq!(hidden::untold(&w.folders, &repo), None);
    std::fs::write(repo.join(".gitignore"), "!/.rondun/\n").unwrap();
    assert!(!w.copies(&repo, "two.md"));
    let told = hidden::untold(&w.folders, &repo).expect("there is something to tell");
    let there = repo.join(".rondun").join("files");
    for part in [
        &*there.to_string_lossy(),
        "already there",
        "committed and pushed",
        ".gitignore",
    ] {
        assert!(told.text.contains(part), "{part}: {told:?}");
    }
    assert_eq!(
        hidden::untold(&w.folders, &repo).as_ref(),
        Some(&told),
        "until it is said"
    );
    hidden::told(&w.folders, &repo, &told);
    assert!(!w.copies(&repo, "three.md"));
    assert_eq!(hidden::untold(&w.folders, &repo), None, "once");
    assert_eq!(
        hidden::seen(&w.folders).len(),
        1,
        "the status still says it"
    );
    assert!(there.join("shop/one.md").is_file(), "nothing is deleted");

    // Hidden again, and seen again for another reason: that is news.
    std::fs::write(repo.join(".gitignore"), "").unwrap();
    assert!(w.copies(&repo, "four.md"));
    assert!(hidden::seen(&w.folders).is_empty());
    git(&repo, &["add", "-f", ".rondun/files/shop/one.md"]);
    assert!(!w.copies(&repo, "five.md"));
    let told = hidden::untold(&w.folders, &repo).unwrap().text;
    assert!(told.contains("git rm -r --cached .rondun/files"), "{told}");
}

/// Git no longer ignores the files, and the person knows. Then the files are added to git: that has
/// another remedy, so they are told again, once. After that remedy the first reason is left, and it
/// is said again.
#[test]
fn each_reason_is_told_once_with_its_own_remedy() {
    let mut w = World::new();
    let repo = w.repo.clone();
    assert!(w.copies(&repo, "one.md"));
    std::fs::write(repo.join(".gitignore"), "!/.rondun/\n").unwrap();
    assert!(!w.copies(&repo, "two.md"));
    let ignored = hidden::untold(&w.folders, &repo).unwrap();
    assert!(ignored.text.contains("out of .gitignore"), "{ignored:?}");

    // Someone adds them while a hook is telling the first reason.
    git(&repo, &["add", "-A"]);
    assert!(!w.copies(&repo, "three.md"));
    hidden::told(&w.folders, &repo, &ignored);
    let tracked = hidden::untold(&w.folders, &repo).expect("not told yet");
    let remedy = "git rm -r --cached .rondun/files";
    assert!(tracked.text.contains(remedy), "{tracked:?}");
    hidden::told(&w.folders, &repo, &tracked);
    assert!(!w.copies(&repo, "four.md"));
    assert_eq!(hidden::untold(&w.folders, &repo), None, "once");

    git(&repo, &["rm", "-r", "-q", "--cached", ".rondun/files"]);
    assert!(!w.copies(&repo, "five.md"));
    assert_eq!(hidden::untold(&w.folders, &repo), Some(ignored));
}

/// Files an earlier version put there, before anything was kept about the checkout.
#[test]
fn files_of_an_earlier_version_are_told_too() {
    let mut w = World::new();
    let repo = w.repo.clone();
    assert!(w.copies(&repo, "one.md"));
    for kept in std::fs::read_dir(w.folders.data().join("files")).unwrap() {
        let path = kept.unwrap().path();
        if path.to_string_lossy().contains("hidden-") {
            std::fs::remove_file(path).unwrap();
        }
    }
    std::fs::write(repo.join(".gitignore"), "!/.rondun/\n").unwrap();
    assert!(!w.copies(&repo, "two.md"));
    assert!(hidden::untold(&w.folders, &repo).is_some());
}
