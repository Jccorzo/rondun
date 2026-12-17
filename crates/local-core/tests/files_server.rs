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

type FileAnswer = api::requests::One<ProjectFileView>;

#[tokio::test]
async fn the_test_server_resolves_a_conflict_copy_as_a_person_asks() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "anas-mac");
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    )
    .for_surface(Surface::App);
    let project: ProjectId = fake.add_project(&team, "shop");
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let (t, p) = (team.as_str().to_owned(), project.as_str().to_owned());
    // Bob saves `path` at version 1 and 2; Ana's save on 1 comes second and makes a copy.
    let conflict = |path: &'static str| {
        let (server, fake, bob, project) = (server.clone(), &fake, &bob, &project);
        let (t, p) = (t.clone(), p.clone());
        async move {
            fake.save_project_file(bob, project, path, b"one", 0);
            fake.save_project_file(bob, project, path, b"bob's", 1);
            let file = fake
                .project_files(project)
                .into_iter()
                .find(|f| f.path == path)
                .unwrap()
                .id;
            let w = FileWriteId::new(new_id());
            let reply: Reply<Written> = server
                .route(
                    "project_file_write",
                    &[&t, &p, file.as_str(), w.as_str()],
                    None,
                    Some(&write(path, 1, "ana's")),
                )
                .await;
            let Reply::Refused { body, .. } = reply else {
                panic!("a late write is refused: {reply:?}");
            };
            let Some(api::Current::ProjectFile(now)) = body.current else {
                panic!("the answer carries the copy");
            };
            (file, now.conflict_copy.expect("a copy").id)
        }
    };
    let resolve = |copy: &ProjectFileId,
                   action: rules::project_file::ResolveAction,
                   seen: Option<i64>,
                   write: &FileWriteId,
                   surface: Surface| {
        let server = server.for_surface(surface);
        let body = ProjectFileResolve {
            write: write.clone(),
            action: api::Word(action),
            seen_original: seen,
        };
        let (t, p, c) = (t.clone(), p.clone(), copy.as_str().to_owned());
        async move {
            server
                .route::<_, FileAnswer>("project_file_resolve", &[&t, &p, &c], None, Some(&body))
                .await
        }
    };
    use rules::project_file::ResolveAction::{KeepBoth, UseCopy};

    let (file, copy) = conflict("a.md").await;
    let w = FileWriteId::new(new_id());
    // Only a person resolves.
    let r = resolve(&copy, UseCopy, Some(2), &w, Surface::Agent).await;
    assert!(matches!(&r, Reply::Refused { status: 403, .. }), "{r:?}");
    // Using the copy says which version of the file was seen; an old one is 409 with the file.
    let r = resolve(&copy, UseCopy, None, &w, Surface::App).await;
    assert!(matches!(&r, Reply::Refused { status: 400, .. }), "{r:?}");
    let Reply::Refused { status, body } = resolve(&copy, UseCopy, Some(1), &w, Surface::App).await
    else {
        panic!("a stale version is refused");
    };
    assert_eq!((status, body.error.code.known()), (409, Some(Code::Stale)));
    let Some(api::Current::ProjectFile(now)) = body.current else {
        panic!("the file as it is now");
    };
    assert_eq!((now.file.id.clone(), now.file.version), (file.clone(), 2));
    // Seen right: the copy's content is the file's version 3, and the copy is deleted.
    let Reply::Done { answer, .. } = resolve(&copy, UseCopy, Some(2), &w, Surface::App).await
    else {
        panic!("used");
    };
    assert_eq!(
        (answer.view.id.clone(), answer.view.version),
        (file.clone(), 3)
    );
    let files = fake.project_files(&project);
    let a = files.iter().find(|f| f.id == file).unwrap();
    assert_eq!(a.content.as_deref(), Some(&b"ana's"[..]));
    let c = files.iter().find(|f| f.id == copy).unwrap();
    assert_eq!(
        (c.state, c.conflict_of.clone()),
        (rules::project_file::FileState::Deleted, None)
    );
    // The same write again: the same answer. Another one: the copy isn't open any more.
    let Reply::Done { answer, .. } = resolve(&copy, UseCopy, Some(2), &w, Surface::App).await
    else {
        panic!("the same resolve again");
    };
    assert_eq!(answer.view.version, 3);
    let r = resolve(
        &copy,
        KeepBoth,
        None,
        &FileWriteId::new(new_id()),
        Surface::App,
    )
    .await;
    assert!(matches!(&r, Reply::Refused { status: 409, .. }), "{r:?}");

    // Keep both: the copy is a file of its own, listed again in the changes.
    let (_, copy) = conflict("b.md").await;
    let before = fake.project_files(&project).len();
    let w = FileWriteId::new(new_id());
    let Reply::Done { answer, .. } = resolve(&copy, KeepBoth, None, &w, Surface::App).await else {
        panic!("kept");
    };
    assert_eq!(
        (answer.view.id.clone(), answer.view.conflict_of),
        (copy.clone(), None)
    );
    assert_eq!(fake.project_files(&project).len(), before);

    // Keep the file: a person's delete of the copy, with the copy's version.
    let (_, copy) = conflict("c.md").await;
    let del = |seen: i64| {
        let server = server.clone();
        let (t, p, c) = (t.clone(), p.clone(), copy.as_str().to_owned());
        async move {
            let body = ProjectFileDelete {
                write: FileWriteId::new(new_id()),
                seen_version: seen,
            };
            server
                .route::<_, FileAnswer>("project_file_delete", &[&t, &p, &c], None, Some(&body))
                .await
        }
    };
    let r = del(2).await;
    assert!(matches!(&r, Reply::Refused { status: 409, .. }), "{r:?}");
    let Reply::Done { answer, .. } = del(1).await else {
        panic!("deleted");
    };
    assert_eq!(answer.view.version, 2);
    assert_eq!(answer.view.open_conflicts, 0);
}
