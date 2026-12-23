//! The two small translations between the link and the model: a link event becomes a model
//! message, and a model request becomes a socket request. The app's loop and the tests share
//! them, so the tests run the app's own wiring.

use desktop_link::{Link, LinkEvent, NotConnected, SocketMessage, SocketRequest};
use desktop_model::app::Ask;
use desktop_model::{Msg, Out};
use rules::Millis;

/// The model's message for what the link reports.
pub fn msg(event: LinkEvent, now: Millis) -> Msg {
    match event {
        LinkEvent::Connected(h) => Msg::Connected {
            core_version: h.core_version.to_string(),
            compatible: h.compatible,
            now,
        },
        LinkEvent::Disconnected => Msg::Disconnected { now },
        LinkEvent::Message(SocketMessage::Answer(a)) => Msg::Answer {
            id: a.id,
            status: a.status,
            body: a.body,
            now,
        },
        LinkEvent::Message(SocketMessage::Working { id }) => Msg::Working { id, now },
        LinkEvent::Message(SocketMessage::Event(e)) => Msg::Event {
            repository: e.repository,
            kind: e.event.kind,
            entity: e.event.entity,
            now,
        },
        LinkEvent::Message(SocketMessage::Files(e)) => Msg::FilesChanged {
            project: e.project,
            now,
        },
        LinkEvent::Message(SocketMessage::MeReady) => Msg::MeReady { now },
        LinkEvent::Message(SocketMessage::MeTeam(e)) => Msg::MeTeam { team: e.team, now },
        LinkEvent::Message(SocketMessage::MeDown) => Msg::MeDown { now },
    }
}

/// The socket request for one of the model's requests; its id is the model's generation.
pub fn request(ask: Ask) -> SocketRequest {
    SocketRequest {
        id: ask.id,
        method: ask.method,
        path: ask.path,
        body: ask.body,
    }
}

/// Sends the model's requests and returns everything else for the app to do. A request the
/// link can't send (the core is away) is dropped here. The model fails what was waiting when
/// the link reports `Disconnected`; it keeps what is asked after that and sends it when the
/// link reports `Connected`.
pub fn send(link: &Link, outs: Vec<Out>) -> Vec<Out> {
    let mut rest = Vec::new();
    for out in outs {
        match out {
            Out::Ask(ask) => {
                let _: Result<(), NotConnected> = link.send(&request(ask));
            }
            other => rest.push(other),
        }
    }
    rest
}
