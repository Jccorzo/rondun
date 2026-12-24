//! The team commands against the test server, with a temporary home, a file secret store and a
//! repository folder made for the test.

use super::*;
use api::TeamId;
use local_core::signin::TOKEN_SECRET;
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
            rondun_home: Some(dir.join("as")),
            home: Some(dir.clone()),
            // Windows names the core's pipe after the user.
            user_id: Some("S-1-5-21-1-2-3-1001".into()),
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

    /// Runs a command whose questions `ask` answers; returns its exit and what it printed.
    fn run_asking(
        &self,
        cmd: Command,
        mut ask: impl FnMut(&str) -> Option<bool>,
    ) -> (Exit, String) {
        let mut out = Vec::new();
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

    /// Runs a command; returns its outcome, with a refusal's words, and what it printed.
    fn outcome(&self, cmd: Command, answer: Option<bool>) -> (Outcome, String) {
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
        let done = outcome(cmd, &mut env);
        (done, String::from_utf8(out).unwrap())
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
                all: false,
                with_history: false,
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
                json: false,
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
    // A core that runs looks at this.
    let mark = || std::fs::read(config::sign_in_mark(&home.folders)).ok();
    let signed_in = mark();
    assert!(signed_in.is_some());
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
                all: false,
                with_history: false,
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
                all: false,
                with_history: false,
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
    assert_ne!(mark(), signed_in);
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
                all: false,
                with_history: false,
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

/// Signs in from `home`, approving the code as `who` while the command waits.
async fn sign_in_approved(
    fake: &FakeServer,
    home: &Arc<TempHome>,
    who: &testkit::server::TestPerson,
    codes: usize,
) -> (Exit, String) {
    let h = home.clone();
    let url = fake.url.clone();
    let signing = tokio::task::spawn_blocking(move || {
        h.run(
            Command::SignIn {
                server: Some(url),
                name: Some("ana-mac".into()),
                json: false,
            },
            None,
        )
    });
    let mut approved = Vec::new();
    while approved.len() < codes && !signing.is_finished() {
        if let Some(code) = fake.waiting_sign_in()
            && !approved.contains(&code)
        {
            fake.approve_sign_in(&code, who).unwrap();
            approved.push(code);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    signing.await.unwrap()
}

/// The server answers 409 `wrong_state` to the id of a removed machine. Before, sign-in stopped
/// there and the machine could never sign in again; now the store makes a new id and the
/// sign-in starts again with a new code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_machine_signs_in_again_as_a_new_one() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let home = Arc::new(TempHome::new());
    let (exit, printed) = sign_in_approved(&fake, &home, &ana, 1).await;
    assert_eq!(exit, Exit::Done, "{printed}");
    let first = home.store().machine_id(system_now()).unwrap();

    fake.remove_machine(&api::MachineId::new(&first));
    let (exit, printed) = sign_in_approved(&fake, &home, &ana, 2).await;
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains("signs in as a new machine"), "{printed}");
    let second = home.store().machine_id(system_now()).unwrap();
    assert_ne!(second, first);

    // The new token is the new machine's, and it works.
    let token = home.secrets.get(TOKEN_SECRET).unwrap().unwrap();
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let reply: local_core::net::Reply<api::requests::Board> = server
        .route::<(), _>(
            "board",
            &[team.as_str(), &testkit::server::new_id()],
            None,
            None,
        )
        .await;
    assert!(
        matches!(&reply, local_core::net::Reply::Refused { status: 404, .. }),
        "{reply:?}"
    );
}

/// The server answers 426 to this version. Before, `join` printed "Joining: the rest goes out
/// with the core." and exited 0, though nothing would go out until an update.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_client_is_told_to_update_when_it_joins() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let home = TempHome::new();
    let machine = home.store().machine_id(system_now()).unwrap();
    let token = fake.add_machine(&ana, &api::MachineId::new(&machine), "mac");
    home.secrets.set(TOKEN_SECRET, &token).unwrap();
    config::save_server_url(&home.folders, &fake.url).unwrap();
    fake.require_client(api::Version::new(999, 0, 0));
    let h = Arc::new(home);
    let h2 = h.clone();
    let team_id = team.as_str().to_owned();
    let (exit, printed) = tokio::task::spawn_blocking(move || {
        h2.run(
            Command::Join {
                team: team_id,
                yes: true,
                all: false,
                with_history: false,
            },
            None,
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::WrongUse, "{printed}");
    assert!(printed.contains("once rondun is updated"), "{printed}");
    assert!(!printed.contains("goes out with the core"), "{printed}");
    let row = h
        .store()
        .repository_by_key(&repo::find(&h.repo).unwrap().root_key, system_now())
        .unwrap()
        .unwrap();
    assert_eq!(row.home, Home::Joining);
}

/// `join` takes the team's name, as people know it, and finds its id through `GET /v0/me`; a
/// name the person has no team by is refused with their teams' names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_takes_the_teams_name() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    fake.name_team(&team, "Shop team");
    let home = TempHome::new();
    let machine = home.store().machine_id(system_now()).unwrap();
    let token = fake.add_machine(&ana, &api::MachineId::new(&machine), "mac");
    home.secrets.set(TOKEN_SECRET, &token).unwrap();
    config::save_server_url(&home.folders, &fake.url).unwrap();
    let h = Arc::new(home);
    let run = |team: &str| {
        let h = h.clone();
        let team = team.to_owned();
        tokio::task::spawn_blocking(move || {
            h.run(
                Command::Join {
                    team,
                    yes: true,
                    all: false,
                    with_history: false,
                },
                None,
            )
        })
    };
    let (exit, printed) = run("Billing").await.unwrap();
    assert_eq!(exit, Exit::WrongUse, "{printed}");
    let (exit, printed) = run("Shop team").await.unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains("to team Shop team"), "{printed}");
    let row = h
        .store()
        .repository_by_key(&repo::find(&h.repo).unwrap().root_key, system_now())
        .unwrap()
        .unwrap();
    assert_eq!(row.home, Home::Team);
    assert_eq!(row.team_id.as_deref(), Some(team.as_str()));
}

/// `doctor`'s merge-gate section reads the gate setup of this repository from the team server,
/// then asks `gh` (a fake one here) with the person's own login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_reads_the_gate_from_the_team_and_github() {
    if !std::path::Path::new("/bin/sh").exists() {
        return; // Windows: no shell to stand in for `gh`.
    }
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
                all: false,
                with_history: false,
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
    platform::make_runnable(&gh_path).unwrap();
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

/// What the desktop app reads: `account --json` before and after, and `sign-in --json`'s
/// lines (the code, then how it stands). A machine the team removed is `refused`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_in_and_account_print_json_lines_for_the_app() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    fake.add_team(&ana);
    let home = Arc::new(TempHome::new());
    config::save_server_url(&home.folders, &fake.url).unwrap();

    let account = |home: &Arc<TempHome>| {
        let h = home.clone();
        tokio::task::spawn_blocking(move || h.run(Command::Account { json: true }, None))
    };
    let (exit, printed) = account(&home).await.unwrap();
    assert_eq!(exit, Exit::Done);
    assert_eq!(
        serde_json::from_str::<AccountAnswer>(printed.trim()).unwrap(),
        AccountAnswer::SignedOut
    );

    let h = home.clone();
    let signing = tokio::task::spawn_blocking(move || {
        h.run(
            Command::SignIn {
                server: None,
                name: Some("ana-mac".into()),
                json: true,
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
    let lines: Vec<SignInLine> = printed
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        matches!(&lines[0], SignInLine::Code { code: c, .. } if *c == code),
        "{printed}"
    );
    let SignInLine::Account(AccountAnswer::SignedIn { me, server }) = &lines[1] else {
        panic!("{printed}");
    };
    assert_eq!(me.person.name, "Ana");
    assert_eq!(me.teams.len(), 1);
    assert_eq!(server, &fake.url);

    // The team removes the machine: its token no longer counts.
    let machine = api::MachineId::new(home.store().machine_id(system_now()).unwrap());
    fake.remove_machine(&machine);
    let (_, printed) = account(&home).await.unwrap();
    assert!(
        matches!(
            serde_json::from_str::<AccountAnswer>(printed.trim()).unwrap(),
            AccountAnswer::Refused { .. }
        ),
        "{printed}"
    );
}

/// Signs `home` in as `who` without the browser: a machine token and the server's address.
fn signed_in_as(fake: &FakeServer, home: &TempHome, who: &testkit::server::TestPerson) -> String {
    let machine = home.store().machine_id(system_now()).unwrap();
    let token = fake.add_machine(who, &api::MachineId::new(&machine), "mac");
    home.secrets.set(TOKEN_SECRET, &token).unwrap();
    config::save_server_url(&home.folders, &fake.url).unwrap();
    token
}

/// `join <team> --all` shows one list and asks once: the repository on this machine joins, the
/// one in the person's own workspace moves, and each says where it is on its own line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_all_joins_this_machine_and_moves_the_workspace_with_one_question() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let workspace = fake.add_workspace(&ana);
    let team = fake.add_team(&ana);
    fake.name_team(&team, "Acme");
    let home = TempHome::new();
    let token = signed_in_as(&fake, &home, &ana);
    {
        let mut store = home.store();
        let found = repo::find(&home.repo).unwrap();
        store
            .ensure_repository(
                &RepositorySpec {
                    root_key: found.root_key,
                    name: found.name,
                },
                system_now(),
            )
            .unwrap();
        let api_repo = store
            .ensure_repository(
                &RepositorySpec {
                    root_key: "github.com/acme/api".into(),
                    name: "api".into(),
                },
                system_now(),
            )
            .unwrap();
        store
            .start_join_with(
                &api_repo.id,
                workspace.as_str(),
                &[],
                MoveHistory::All,
                system_now(),
            )
            .unwrap();
    }
    // The workspace has `api` before the list is shown.
    let local = Arc::new(StoreLocal::new(home.store(), system_now));
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    Sync::new(local, server).round().await.unwrap();

    let h = Arc::new(home);
    let h2 = h.clone();
    let (exit, printed) = tokio::task::spawn_blocking(move || {
        h2.run(
            Command::Join {
                team: "Acme".into(),
                yes: false,
                all: true,
                with_history: false,
            },
            Some(true),
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains("To Acme:"), "{printed}");
    assert!(
        printed.contains("shop: from this machine, 0 open items"),
        "{printed}"
    );
    assert!(
        printed.contains("api: from your own workspace"),
        "{printed}"
    );
    assert!(
        printed.contains("Only work from now on is shared"),
        "{printed}"
    );
    assert!(printed.contains("shop: in Acme now"), "{printed}");
    assert!(printed.contains("api: in Acme now"), "{printed}");
    let on_server = fake.repositories();
    for name in ["shop", "api"] {
        assert!(
            on_server
                .iter()
                .any(|(_, t, n)| n.ends_with(name) && *t == team),
            "{name}: {on_server:?}"
        );
    }

    // Asked again: nothing is left to move.
    let h2 = h.clone();
    let (exit, printed) = tokio::task::spawn_blocking(move || {
        h2.run(
            Command::Join {
                team: "Acme".into(),
                yes: true,
                all: true,
                with_history: false,
            },
            None,
        )
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains("Nothing to move"), "{printed}");
}

/// `move <team>` from a repository that is on this machine only joins it, with its past when
/// asked; a person who answers no moves nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn move_asks_once_and_no_moves_nothing() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    fake.name_team(&team, "Acme");
    let home = Arc::new(TempHome::new());
    signed_in_as(&fake, &home, &ana);
    let run = |answer: Option<bool>| {
        let h = home.clone();
        tokio::task::spawn_blocking(move || {
            h.run(
                Command::Move {
                    team: "Acme".into(),
                    yes: false,
                    with_history: true,
                },
                answer,
            )
        })
    };
    let (exit, printed) = run(Some(false)).await.unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains("Nothing moved."), "{printed}");
    assert!(fake.repositories().is_empty());
    let (exit, printed) = run(None).await.unwrap();
    assert_eq!(exit, Exit::WrongUse, "{printed}");
    let (exit, printed) = run(Some(true)).await.unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains("past sessions go too"), "{printed}");
    assert!(printed.contains("shop: in Acme now"), "{printed}");
}

/// `new-repositories` says where new repositories go and changes it; a word it doesn't know
/// changes nothing.
#[test]
fn new_repositories_reads_and_changes_the_machine_setting() {
    let home = TempHome::new();
    let (exit, printed) = home.run(Command::NewRepositories { to: None }, None);
    assert_eq!(exit, Exit::Done);
    assert!(
        printed
            .contains("My workspace in the cloud. To change it: rondun new-repositories machine"),
        "{printed}"
    );
    let (exit, printed) = home.run(
        Command::NewRepositories {
            to: Some("machine".into()),
        },
        None,
    );
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(printed.contains("This machine only"), "{printed}");
    assert_eq!(
        home.store().new_repositories(system_now()).unwrap(),
        NewRepositories::Machine
    );
    let (exit, _) = home.run(
        Command::NewRepositories {
            to: Some("nowhere".into()),
        },
        None,
    );
    assert_eq!(exit, Exit::WrongUse);
    assert_eq!(
        new_repositories_line(&home.folders).unwrap(),
        "New repositories, once this machine is signed in: This machine only. To change it: \
         rondun new-repositories cloud"
    );
}

/// This folder's repository, in the person's own workspace: joined there and answered.
async fn shop_in_workspace(fake: &FakeServer, home: &TempHome, token: String, workspace: &TeamId) {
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
            .start_join_with(
                &row.id,
                workspace.as_str(),
                &[],
                MoveHistory::All,
                system_now(),
            )
            .unwrap();
    }
    let local = Arc::new(StoreLocal::new(home.store(), system_now));
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    Sync::new(local, server).round().await.unwrap();
    let row = this_row(home);
    assert_eq!(
        (row.home, row.team_id.as_deref()),
        (Home::Team, Some(workspace.as_str()))
    );
}

fn this_row(home: &TempHome) -> store::RepositoryRow {
    home.store()
        .repository_by_key(&repo::find(&home.repo).unwrap().root_key, system_now())
        .unwrap()
        .unwrap()
}

fn move_to(team: &str) -> Command {
    Command::Move {
        team: team.into(),
        yes: true,
        with_history: false,
    }
}

fn join_to(team: &str) -> Command {
    Command::Join {
        team: team.into(),
        yes: true,
        all: false,
        with_history: false,
    }
}

/// `leave` while a move of this repository waits: refused in the words of
/// `rules::repository::may_leave`, as the app's Leave is; nothing leaves and the move still waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leave_waits_for_a_pending_move() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let workspace = fake.add_workspace(&ana);
    let team = fake.add_team(&ana);
    fake.name_team(&team, "Acme");
    let home = Arc::new(TempHome::new());
    let token = signed_in_as(&fake, &home, &ana);
    shop_in_workspace(&fake, &home, token, &workspace).await;
    let id = this_row(&home).id;
    {
        let mut store = home.store();
        let teams: Vec<store::TeamCacheRow> = [(&workspace, "Ana", true), (&team, "Acme", false)]
            .into_iter()
            .map(|(t, name, is_personal)| store::TeamCacheRow {
                id: t.as_str().into(),
                name: name.into(),
                role: rules::people::Role::Owner,
                is_personal,
                updated_at: system_now(),
                cloud: None,
            })
            .collect();
        store.save_teams(&teams, system_now()).unwrap();
        store
            .start_move(
                "m1",
                std::slice::from_ref(&id),
                team.as_str(),
                MoveHistory::FromNow,
                &[],
                system_now(),
            )
            .unwrap();
    }

    let h = home.clone();
    let (done, printed) = tokio::task::spawn_blocking(move || h.outcome(Command::Leave, None))
        .await
        .unwrap();
    let (exit, why) = done.unwrap_err();
    assert_eq!(exit, Exit::for_refusal(rules::Code::WrongState));
    assert_eq!(exit, Exit::Conflict);
    assert_eq!(why, "Wait for the move to finish.");
    assert_eq!(printed, "shop: Moving to Acme\n");
    assert!(!printed.contains("Left."), "{printed}");
    let row = this_row(&home);
    assert_eq!(
        (row.home, row.team_id.as_deref()),
        (Home::Team, Some(workspace.as_str()))
    );
    assert_eq!(
        home.store()
            .moving_to(&id, system_now())
            .unwrap()
            .as_deref(),
        Some(team.as_str())
    );
}

/// A move refused because the team has this repository already says what to run next, and
/// `join <team>` then uses the team's copy, as the app's "Work on it in <team>" does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_uses_the_teams_copy_after_a_refused_move() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let bo = fake.add_person("Bo");
    let workspace = fake.add_workspace(&ana);
    let team = fake.add_team(&ana);
    fake.name_team(&team, "Acme");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    // Bo's machine joins shop to Acme first.
    let bo_home = Arc::new(TempHome::new());
    signed_in_as(&fake, &bo_home, &bo);
    let h = bo_home.clone();
    let (exit, printed) = tokio::task::spawn_blocking(move || h.run(join_to("Acme"), None))
        .await
        .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    let (teams_shop, _, _) = fake
        .repositories()
        .into_iter()
        .find(|(_, t, _)| *t == team)
        .unwrap();

    let home = Arc::new(TempHome::new());
    let token = signed_in_as(&fake, &home, &ana);
    shop_in_workspace(&fake, &home, token, &workspace).await;
    // The move is sent and refused: Acme has shop. Then refused here at once, the same way.
    for _ in 0..2 {
        let h = home.clone();
        let (exit, printed) = tokio::task::spawn_blocking(move || h.run(move_to("Acme"), None))
            .await
            .unwrap();
        assert_eq!(exit, Exit::Conflict, "{printed}");
        assert!(
            printed.contains(
                "  shop: Not moved: Acme has this repository already. Use the team's copy; your \
                 past sessions stay in your workspace.\n    To work on Acme's copy, run this in \
                 shop: rondun join Acme\n"
            ),
            "{printed}"
        );
        assert_eq!(this_row(&home).team_id.as_deref(), Some(workspace.as_str()));
    }

    let h = home.clone();
    let (exit, printed) = tokio::task::spawn_blocking(move || h.run(join_to("Acme"), None))
        .await
        .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(
        printed.contains("Using Acme's copy of this repository.\n"),
        "{printed}"
    );
    assert!(printed.contains("Joined."), "{printed}");
    let row = this_row(&home);
    assert_eq!(
        (row.home, row.team_id.as_deref()),
        (Home::Team, Some(team.as_str()))
    );
    // The team's own repository, not a second one.
    assert_eq!(row.team_repository_id.as_deref(), Some(teams_shop.as_str()));
    assert_eq!(row.team_copy_answer, Some(TeamCopyAnswer::Team));
}

/// A move into a team whose cloud ended is refused here, before anything is kept, in words that
/// say it was not moved; no move waits to be sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_into_a_team_whose_cloud_ended_is_not_kept() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let bo = fake.add_person("Bo");
    let workspace = fake.add_workspace(&ana);
    let team = fake.add_team(&bo);
    fake.name_team(&team, "Acme");
    fake.add_member(&team, &ana, rules::people::Role::Member);
    fake.set_cloud(&bo, rules::people::CloudAccess::Ended);
    let home = Arc::new(TempHome::new());
    let token = signed_in_as(&fake, &home, &ana);
    shop_in_workspace(&fake, &home, token, &workspace).await;

    let h = home.clone();
    let (exit, printed) = tokio::task::spawn_blocking(move || h.run(move_to("Acme"), None))
        .await
        .unwrap();
    assert_eq!(
        exit,
        Exit::for_refusal(rules::Code::CloudEnded),
        "{printed}"
    );
    assert!(
        printed.contains(
            "  shop: Not moved: The cloud trial ended for Acme. It was not moved; try again when \
             the cloud is on.\n"
        ),
        "{printed}"
    );
    let row = this_row(&home);
    assert_eq!(row.team_id.as_deref(), Some(workspace.as_str()));
    let mut store = home.store();
    assert_eq!(store.moving_to(&row.id, system_now()).unwrap(), None);
    assert!(store.pending_moves(system_now()).unwrap().is_empty());
    assert_eq!(fake.count("move"), 0);
}

/// A new repository waits to be placed (`machine`, `placing`). While the person reads the list
/// of `join <team>`, the core puts it in their own workspace. After their yes, `join` looks
/// again: it says what happened, and shows the move's own list with its own question, instead of
/// failing with the bare label of `wrong_state`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_decides_again_when_the_core_placed_the_repository_during_the_question() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let workspace = fake.add_workspace(&ana);
    let team = fake.add_team(&ana);
    fake.name_team(&team, "Acme");
    let home = Arc::new(TempHome::new());
    signed_in_as(&fake, &home, &ana);
    let id = {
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
        assert_eq!((row.home, row.placing), (Home::Machine, true));
        row.id
    };

    let h = home.clone();
    let ws = workspace.as_str().to_owned();
    let (exit, printed, questions) = tokio::task::spawn_blocking(move || {
        let mut questions = Vec::new();
        let (exit, printed) = h.run_asking(
            Command::Join {
                team: "Acme".into(),
                yes: false,
                all: false,
                with_history: false,
            },
            |question| {
                if questions.is_empty() {
                    // The core's pass, while the person reads the list.
                    h.store()
                        .place_repository(
                            &id,
                            rules::moves::NewRepositoryStep::JoinWorkspace,
                            Some(&ws),
                            None,
                            system_now(),
                        )
                        .unwrap();
                }
                questions.push(question.to_owned());
                Some(true)
            },
        );
        (exit, printed, questions)
    })
    .await
    .unwrap();
    assert_eq!(exit, Exit::Done, "{printed}");
    assert!(
        !printed.contains(rules::Code::WrongState.label()),
        "{printed}"
    );
    assert!(
        printed.contains("rondun put shop in your own workspace while you were answering"),
        "{printed}"
    );
    assert_eq!(questions, ["Share this list?", "Move these?"], "{printed}");
    assert!(
        printed.contains("shop: from your own workspace"),
        "{printed}"
    );
    assert!(printed.contains("shop: in Acme now"), "{printed}");
    let row = this_row(&home);
    assert_eq!(
        (row.home, row.team_id.as_deref()),
        (Home::Team, Some(team.as_str()))
    );
}

/// Which sessions of a team's board are the person's own is known from who is signed in: from
/// `account` on, and no longer after `sign-out`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_sessions_on_other_machines_are_known_while_signed_in() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let (here, there) = (Arc::new(TempHome::new()), Arc::new(TempHome::new()));
    let run = |home: &Arc<TempHome>, cmd: Command| {
        let h = home.clone();
        tokio::task::spawn_blocking(move || h.run(cmd, None))
    };
    let started = system_now();
    let works = |home: &TempHome, at: rules::Millis| {
        let event = store::Event {
            root_key: repo::find(&home.repo).unwrap().root_key,
            repository_name: "shop".into(),
            agent: api::Word(rules::session::Agent::Codex),
            external_id: "conv-1".into(),
            parent_id: None,
            event: api::Word(rules::session::HookEvent::Prompt),
            reason: None,
            attended: None,
            at: at.0,
            seq: at.0,
            paths: vec![],
            tool_digests: vec![],
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            tool: None,
            transcript_path: None,
            prompt: None,
            folder: None,
            limit_resets_at: None,
        };
        let done = home.store().apply_event(&event, at).unwrap();
        done.session.unwrap()
    };
    let sync = async |home: &TempHome, token: String| {
        let local = Arc::new(StoreLocal::new(home.store(), system_now));
        let http = http_client(&NetConfig::default()).unwrap();
        let server = Server::new(http, &fake.url, Some(token));
        Sync::new(local, server).round().await.unwrap();
    };
    let mut tokens = Vec::new();
    for home in [&here, &there] {
        tokens.push(signed_in_as(&fake, home, &ana));
        let join = Command::Join {
            team: team.as_str().to_owned(),
            yes: true,
            all: false,
            with_history: false,
        };
        let (exit, printed) = run(home, join).await.unwrap();
        assert_eq!(exit, Exit::Done, "{printed}");
    }
    works(&there, started - rules::Millis::MINUTE);
    let session = works(&here, started);
    sync(&there, tokens.remove(1)).await;
    sync(&here, tokens.remove(0)).await;
    let elsewhere = || {
        let mut store = here.store();
        let (_, came_from) = store.remote_candidates(&session.id, system_now()).unwrap();
        came_from.len()
    };

    let _ = run(&here, Command::Account { json: true }).await.unwrap();
    assert_eq!(elsewhere(), 1);
    let _ = run(&here, Command::SignOut).await.unwrap();
    assert_eq!(elsewhere(), 0);
}
