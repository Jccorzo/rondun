//! The JSON of every request and answer, for the local socket and the team server alike
//! (plan 01, 4.1), with the live feeds' events (4.5, and the person's feed in [`me_feed`]), the MCP tools' shapes (4.2), the client
//! version check (decision 19) and one example answer per state.
//!
//! This crate is types only: no socket, no runtime, no I/O. Its states and words come from
//! `rules`; it never defines a state of its own. It always derives `JsonSchema`, so the web
//! app's TypeScript types are generated from it (06, section 2.4), and `cargo xtask gen` writes
//! [`schema::document`] and [`examples::all`] to `contract/`.

pub mod account;
pub mod common;
pub mod connector;
pub mod delivery;
pub mod error;
pub mod examples;
pub mod facts;
pub mod feed;
pub mod local;
pub mod mcp;
pub mod me_feed;
pub mod project;
pub mod project_media;
pub mod requests;
pub mod routes;
pub mod schema;
pub mod socket;
pub mod version;
pub mod views;
pub mod word;

pub use common::*;
pub use error::{Current, ErrorBody, ErrorDetail};
pub use routes::{Caller, Method, ROUTES, Route};
pub use version::{
    Compat, SURFACE_HEADER, THIS_VERSION, VERSION_HEADER, Version, compat, surface_from_header,
    surface_header_value,
};
pub use word::{OpenWord, Word};
