//! The team commands against the test server, with a temporary home, a file secret store and a
//! repository folder made for the test.

use super::*;
use platform::secrets::FileSecrets;
use std::path::PathBuf;
use testkit::server::FakeServer;

struct TempHome {
    dir: PathBuf,
    folders: Folders,
    secrets: FileSecrets,
    repo: PathBuf,
}

impl TempHome {
    fn new() -> TempHome {
        let dir = std::env::temp_dir().join(format!("as-team-{}", testkit::server::new_id()));
        let vars = platform::Vars {
            agent_sync_home: Some(dir.join("as")),
            home: Some(dir.clone()),
            ..platform::Vars::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        let secrets = FileSecrets::new(folders.secrets());
        let repo = dir.join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(
            repo.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/shop.git\n",
        )
        .unwrap();
        TempHome {
            dir,
            folders,
            secrets,
            repo,
        }
    }

    /// Runs a command; returns its exit and what it printed.
    fn run(&self, cmd: Command, answer: Option<bool>) -> (Exit, String) {
        let mut out = Vec::new();
        let mut ask = |_: &str| answer;
        let mut env = Env {
            folders: &self.folders,
            secrets: &self.secrets,
            net: NetConfig::default(),
            cwd: &self.repo,
            out: &mut out,
            ask: &mut ask,
        };
        let exit = run_with(cmd, &mut env);
        (exit, String::from_utf8(out).unwrap())
    }

    fn store(&self) -> Store {
        Store::open(&self.folders.data().join(store::FILE_NAME)).unwrap()
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_in_join_leave_and_sign_out() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let home = Arc::new(TempHome::new());

    // Not signed in: join says so, and nothing moves.
    let h = home.clone();
    let team_id = team.as_str().to_owned();
    let (exit, _) = tokio::task::spawn_blocking(move || {
        h.run(
            Command::Join {
                team: team_id,
                yes: true,
            },
            None,
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::WrongUse);

    // Sign in: the code is approved in the "browser" while the command waits.
    let h = home.clone();
    let url = fake.url.clone();
    let signing = tokio::task::spawn_blocking(move || {
        h.run(
            Command::SignIn {
                server: Some(url),
                name: Some("ana-mac".into()),
            },
            None,
        )
    });
    let code = loop {
        if let Some(code) = fake.waiting_sign_in() {
            break code;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    fake.approve_sign_in(&code, &ana).unwrap();
    let (exit, printed) = signing.await.unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains(&code), "{printed}");
    assert!(home.secrets.get(TOKEN_SECRET).unwrap().is_some());
    assert_eq!(
        config::server_url(&home.folders).unwrap().as_deref(),
        Some(fake.url.as_str())
    );

    // The repository knows #42 and a closed issue; only #42 is shared.
    {
        let mut store = home.store();
        let found = repo::find(&home.repo).unwrap();
        let row = store
            .ensure_repository(
                &RepositorySpec {
                    root_key: found.root_key,
                    name: found.name,
                },
                system_now(),
            )
            .unwrap();
        store
            .add_issue(&row.id, 42, "Fix the login page", system_now())
            .unwrap();
        store
            .upsert_issue(
                &row.id,
                7,
                "An old bug",
                rules::item::TrackerState::Closed,
                system_now(),
                system_now(),
            )
            .unwrap();
    }

    // Nobody can answer the question: nothing is shared without --yes.
    let h = home.clone();
    let team_id = team.as_str().to_owned();
    let (exit, printed) = tokio::task::spawn_blocking(move || {
        h.run(
            Command::Join {
                team: team_id,
                yes: false,
            },
            None,
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::WrongUse);
    assert!(printed.contains("#42 Fix the login page"), "{printed}");
    assert!(!printed.contains("#7"), "{printed}");
    assert!(fake.repositories().is_empty());

    // The person says yes: joined, and the team has #42 only.
    let h = home.clone();
    let team_id = team.as_str().to_owned();
    let (exit, printed) = tokio::task::spawn_blocking(move || {
        h.run(
            Command::Join {
                team: team_id,
                yes: false,
            },
            Some(true),
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    let repos = fake.repositories();
    assert_eq!(repos.len(), 1);
    let numbers: Vec<_> = fake.items(&repos[0].0).into_iter().map(|i| i.1).collect();
    assert_eq!(numbers, vec![Some(42)]);

    // Leave: home on this machine again, own items kept.
    let h = home.clone();
    let (exit, printed) = tokio::task::spawn_blocking(move || h.run(Command::Leave, None))
        .await
        .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    let mut store = home.store();
    let row = store
        .repository_by_key(&repo::find(&home.repo).unwrap().root_key, system_now())
        .unwrap()
        .unwrap();
    assert_eq!(row.home, Home::Machine);
    assert_eq!(store.items(&row.id, system_now()).unwrap().len(), 2);
    drop(store);

    // Sign out: the token is gone, the records stay.
    let h = home.clone();
    let (exit, _) = tokio::task::spawn_blocking(move || h.run(Command::SignOut, None))
        .await
        .unwrap();
    assert_eq!(exit, Exit::Done);
    assert!(home.secrets.get(TOKEN_SECRET).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_is_down_is_exit_4_and_the_list_waits() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let machine_home = TempHome::new();
    // Signed in by hand: a token for this machine's id, and the address.
    let machine = machine_home.store().machine_id(system_now()).unwrap();
    let token = fake.add_machine(&ana, &api::MachineId::new(&machine), "mac");
    machine_home.secrets.set(TOKEN_SECRET, &token).unwrap();
    config::save_server_url(&machine_home.folders, &fake.url).unwrap();
    fake.set_reachable(false);
    let h = Arc::new(machine_home);
    let h2 = h.clone();
    let team_id = team.as_str().to_owned();
    let (exit, printed) = tokio::task::spawn_blocking(move || {
        h2.run(
            Command::Join {
                team: team_id,
                yes: true,
            },
            None,
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::ServerNotReached, "{printed}");
    let mut store = h.store();
    let row = store
        .repository_by_key(&repo::find(&h.repo).unwrap().root_key, system_now())
        .unwrap()
        .unwrap();
    assert_eq!(row.home, Home::Joining);
}

/// `doctor`'s merge-gate section reads the gate setup of this repository from the team server,
/// then asks `gh` (a fake one here) with the person's own login.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_reads_the_gate_from_the_team_and_github() {
    use crate::cmd::connect::gate;
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let home = TempHome::new();
    let machine = home.store().machine_id(system_now()).unwrap();
    let token = fake.add_machine(&ana, &api::MachineId::new(&machine), "mac");
    home.secrets.set(TOKEN_SECRET, &token).unwrap();
    config::save_server_url(&home.folders, &fake.url).unwrap();
    let h = Arc::new(home);
    let h2 = h.clone();
    let team_id = team.as_str().to_owned();
    let (exit, printed) = tokio::task::spawn_blocking(move || {
        h2.run(
            Command::Join {
                team: team_id,
                yes: true,
            },
            None,
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    let (repo_id, _, _) = fake.repositories().into_iter().next().unwrap();
    fake.set_gate_setup(
        &repo_id,
        api::views::GateSetupView {
            setup: rules::github::GateSetup::Required.into(),
            github_repository: Some("acme/shop".into()),
            default_branch: Some("main".into()),
            check_name: rules::github::CHECK_NAME.into(),
            app_id: Some("1".into()),
            rulesets: vec![],
            overlap: rules::repository::Overlap::Warn.into(),
        },
    );
    let gh_path = h.dir.join("gh");
    std::fs::write(
        &gh_path,
        "#!/bin/sh\n[ \"$2\" = repos/acme/shop ] && echo '{\"permissions\":{\"admin\":true}}' && exit 0\nexit 1\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&gh_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let h2 = h.clone();
    let findings = tokio::task::spawn_blocking(move || {
        gate::report(
            &h2.folders,
            &h2.secrets,
            &NetConfig::default(),
            &h2.repo,
            &gate::Gh { program: gh_path },
        )
    })
    .await
    .unwrap();
    let levels: Vec<_> = findings.iter().map(|f| f.level).collect();
    assert_eq!(
        levels,
        vec![gate::Level::Good, gate::Level::Fail],
        "{findings:?}"
    );
    assert!(
        findings[1].text.contains("is an admin of acme/shop"),
        "{findings:?}"
    );
}
