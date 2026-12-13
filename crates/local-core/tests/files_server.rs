//! The test server's project routes, through the core's own client: the answers the pass
//! depends on (a write, the same write again, a late write's conflict copy, unchanged content,
//! a delete refused to an agent, the changes after a cursor).

use api::project::*;
use api::{FileWriteId, MachineId, ProjectFileId, ProjectId};
use base64::Engine as _;
use local_core::files::blobs::sha256_hex;
use local_core::net::{NetConfig, Reply, Server, Surface, http_client};
use rules::Code;
use testkit::server::{FakeServer, new_id};

fn write(path: &str, base: i64, text: &str) -> ProjectFileWrite {
    ProjectFileWrite {
        path: path.to_owned(),
        base_version: base,
        content: base64::engine::general_purpose::STANDARD.encode(text),
        sha256: sha256_hex(text.as_bytes()),
        executable: false,
        session: None,
    }
}

type Written = api::requests::One<ProjectFileWritten>;

#[tokio::test]
async fn the_test_server_keeps_versions_and_makes_conflict_copies() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "anas-mac");
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let project: ProjectId = fake.add_project(&team, "shop");
    let file = ProjectFileId::new(new_id());
    let (t, p, f) = (team.as_str(), project.as_str(), file.as_str());
    let put = |w: &FileWriteId, body: ProjectFileWrite| {
        let server = server.clone();
        let w = w.clone();
        async move {
            server
                .route::<_, Written>(
                    "project_file_write",
                    &[t, p, f, w.as_str()],
                    None,
                    Some(&body),
                )
                .await
        }
    };

    let first = FileWriteId::new(new_id());
    let Reply::Done { answer, .. } = put(&first, write("notes.md", 0, "one")).await else {
        panic!("the first write is stored");
    };
    assert!(answer.view.created);
    assert_eq!(answer.view.file.version, 1);
    // The same write again: the same answer, nothing new.
    let Reply::Done { answer, .. } = put(&first, write("notes.md", 0, "one")).await else {
        panic!("the same write again is 200");
    };
    assert_eq!(answer.view.file.version, 1);
    // Other content under the same write id.
    let Reply::Refused { body, .. } = put(&first, write("notes.md", 0, "two")).await else {
        panic!("other content is id_reused");
    };
    assert_eq!(body.error.code.known(), Some(Code::IdReused));

    // A teammate saves version 2; this machine's save based on 1 is late.
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let (status, _) = fake.save_project_file(&bob, &project, "notes.md", b"bob's", 1);
    assert_eq!(status, 200);
    let late = FileWriteId::new(new_id());
    let Reply::Refused { status, body } = put(&late, write("notes.md", 1, "mine")).await else {
        panic!("a late write is refused");
    };
    assert_eq!((status, body.error.code.known()), (409, Some(Code::Stale)));
    let Some(api::Current::ProjectFile(now)) = body.current else {
        panic!("the answer carries the file and the copy");
    };
    assert_eq!(now.file.version, 2);
    let copy = now.conflict_copy.expect("a copy");
    assert!(
        copy.path.starts_with("notes (conflict, anas-mac, "),
        "{}",
        copy.path
    );
    // Sent again, the late write gets the same 409 and no second copy.
    let Reply::Refused { status, .. } = put(&late, write("notes.md", 1, "mine")).await else {
        panic!("the same late write is refused again");
    };
    assert_eq!(status, 409);
    assert_eq!(fake.project_files(&project).len(), 2);
    // Content equal to the head is unchanged, whatever the base.
    let Reply::Done { answer, .. } =
        put(&FileWriteId::new(new_id()), write("notes.md", 1, "bob's")).await
    else {
        panic!("unchanged is 200");
    };
    assert!(answer.view.unchanged);

    // An agent can't delete; the changes list both files.
    let agent = server.for_surface(Surface::Agent);
    let del = ProjectFileDelete {
        write: FileWriteId::new(new_id()),
        seen_version: 2,
    };
    let reply: Reply<serde_json::Value> = agent
        .route("project_file_delete", &[t, p, f], None, Some(&del))
        .await;
    assert!(
        matches!(&reply, Reply::Refused { status: 403, .. }),
        "{reply:?}"
    );
    let changes: Reply<api::requests::One<ProjectChanges>> = server
        .route::<(), _>("project_changes", &[t, p], Some("after=0"), None)
        .await;
    let Reply::Done { answer, .. } = changes else {
        panic!("changes");
    };
    assert_eq!(answer.view.files.len(), 2);
    assert!(!answer.view.more);
    assert!(fake.any_body_holds(b"mine"));
    assert!(!fake.any_body_holds(b"never sent"));
}
