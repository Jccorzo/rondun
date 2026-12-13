//! What a sandbox's cloud key reaches on the test server (plan 07, 4.3 and 6.7), through the
//! client the hook uses (`Server::for_cloud`): its scope; its repository's project, made at the
//! first start; read and write in that project; read only under an active shortcut; never a
//! delete; 401 once its maker leaves the team.

use api::project::*;
use api::requests::One;
use api::{FileWriteId, ProjectFileId, ProjectId};
use base64::Engine as _;
use local_core::files::blobs::sha256_hex;
use local_core::net::{Reply, Server};
use rules::Code;
use testkit::server::{FakeServer, new_id};

fn write(path: &str, text: &str) -> ProjectFileWrite {
    ProjectFileWrite {
        path: path.to_owned(),
        base_version: 0,
        content: base64::engine::general_purpose::STANDARD.encode(text),
        sha256: sha256_hex(text.as_bytes()),
        executable: false,
        session: None,
    }
}

async fn put(s: &Server, team: &str, project: &ProjectId, path: &str) -> Reply<serde_json::Value> {
    s.route(
        "project_file_write",
        &[
            team,
            project.as_str(),
            &new_id(),
            FileWriteId::new(new_id()).as_str(),
        ],
        None,
        Some(&write(path, "text")),
    )
    .await
}

#[tokio::test]
async fn a_cloud_key_reaches_its_repositorys_project_and_reads_its_shortcuts() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let repo = fake.add_repository(&team, "shop-web");
    let brand = fake.add_project(&team, "brand");
    let (status, _) = fake.save_project_file(&ana, &brand, "design/logo.md", b"logo", 0);
    assert_eq!(status, 200);
    let (status, _) = fake.save_project_file(&ana, &brand, "notes/secret.md", b"no", 0);
    assert_eq!(status, 200);
    fake.add_shortcut(&ana, &repo, &brand, "design/");
    let key = fake.add_cloud_key(&ana, &team, &repo);
    let s = Server::for_cloud(&fake.url, Some(key.clone())).unwrap();
    let t = team.as_str();

    // The scope: no project yet, the shortcut active.
    let Reply::Done { answer, .. } = s
        .route::<(), One<CloudKeyScope>>("cloud_key_scope", &[], None, None)
        .await
    else {
        panic!("a cloud key reads its scope");
    };
    let scope = answer.view;
    assert_eq!(scope.repository, repo);
    assert_eq!(scope.repository_name, "shop-web");
    assert!(scope.project.is_none());
    assert_eq!(scope.shortcuts.len(), 1);
    assert_eq!(
        scope.shortcuts[0].status.known(),
        Some(rules::project::ShortcutStatus::Active)
    );

    // The first start makes the repository's project.
    let own = ProjectId::new(new_id());
    let set = RepositoryProjectSet {
        project: own.clone(),
        name: Some("shop-web".into()),
        seen: None,
    };
    let Reply::Done { .. } = s
        .route::<_, One<RepositoryProject>>(
            "repository_project_set",
            &[t, repo.as_str()],
            None,
            Some(&set),
        )
        .await
    else {
        panic!("a cloud key attaches its repository's first project");
    };
    assert_eq!(fake.project_of(&repo), Some(own.clone()));
    assert_eq!(
        fake.surfaces("repository_project_set"),
        [Some("agent".into())]
    );

    // Its own project: written. The shortcut's: read under the prefix only, never written.
    assert!(matches!(
        put(&s, t, &own, "notes/a.md").await,
        Reply::Done { .. }
    ));
    let Reply::Refused { body, .. } = put(&s, t, &brand, "design/new.md").await else {
        panic!("a shortcut is read only");
    };
    assert_eq!(body.error.code.known(), Some(Code::NotAllowed));
    let Reply::Done { answer, .. } = s
        .route::<(), One<ProjectChanges>>(
            "project_changes",
            &[t, brand.as_str()],
            Some("after=0"),
            None,
        )
        .await
    else {
        panic!("a shortcut's files are read");
    };
    let paths: Vec<_> = answer.view.files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(paths, ["design/logo.md"]);
    // A project it doesn't reach isn't there for it.
    let other = fake.add_project(&team, "other");
    let Reply::Refused { status, .. } = put(&s, t, &other, "a.md").await else {
        panic!("another project is not found");
    };
    assert_eq!(status, 404);
    // Never a delete.
    let file = ProjectFileId::new(new_id());
    let Reply::Refused { body, .. } = s
        .route::<_, serde_json::Value>(
            "project_file_delete",
            &[t, own.as_str(), file.as_str()],
            None,
            Some(&ProjectFileDelete {
                write: FileWriteId::new(new_id()),
                seen_version: 1,
            }),
        )
        .await
    else {
        panic!("a cloud key never deletes");
    };
    assert_eq!(body.error.code.known(), Some(Code::NotAllowed));

    // Its maker leaves: the key is refused.
    fake.remove_member(&team, &ana);
    let r = s
        .route::<(), One<CloudKeyScope>>("cloud_key_scope", &[], None, None)
        .await;
    assert!(matches!(r, Reply::SignedOut));
}
