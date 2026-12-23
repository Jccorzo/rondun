//! The core's socket says when a project's files changed: `{"type":"files","project":"…"}`.

use api::socket::{Hello, HelloAnswer, SocketMessage};
use api::{ProjectId, Version};
use local_core::memory::MemoryLocal;
use local_core::socket::{Connection, serve};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
async fn a_changed_project_is_said_on_the_socket() {
    let (_events_tx, events) = tokio::sync::broadcast::channel(4);
    let (files_tx, files) = tokio::sync::broadcast::channel(4);
    let (client, core_end) = tokio::io::duplex(1 << 16);
    tokio::spawn(serve(
        core_end,
        Connection {
            api: Arc::new(MemoryLocal::new(api::MachineId::new("m1"))),
            server: None,
            source: None,
            events,
            now: || testkit::NOW.into(),
            poke: None,
            routes: None,
            files: Some(files),
            me: None,
            works: Default::default(),
        },
    ));
    let (read, mut w) = tokio::io::split(client);
    let mut r = BufReader::new(read);
    let mut hello = serde_json::to_vec(&Hello {
        client_version: Version::this(),
        client: "app".into(),
    })
    .unwrap();
    hello.push(b'\n');
    w.write_all(&hello).await.unwrap();
    let mut s = String::new();
    r.read_line(&mut s).await.unwrap();
    let answer: HelloAnswer = serde_json::from_str(&s).unwrap();
    assert!(answer.compatible);

    files_tx.send(ProjectId::new("p1")).unwrap();
    s.clear();
    r.read_line(&mut s).await.unwrap();
    assert_eq!(s.trim_end(), r#"{"type":"files","project":"p1"}"#);
    let SocketMessage::Files(f) = serde_json::from_str(&s).unwrap() else {
        panic!("a files message");
    };
    assert_eq!(f.project.as_str(), "p1");
}
