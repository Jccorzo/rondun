//! One plain struct per desktop screen, with pure update functions: data in, follow-up requests
//! out (desktop/experience.md, section 12.1). No I/O and no GPUI, so its tests run on any system.
//!
//! - [`load`]: the one request state every screen uses (`idle`, `waiting` with its generation,
//!   `shown`, `failed`); an answer from an older request is dropped there and nowhere else.
//! - [`style`]: `state_style`, the mark, word and tone of each session word, for the chip, the
//!   lane, the menu and the notification.
//! - [`app`]: the whole app's state and its one `update`, which returns what to do next.
//! - [`props`]: what each view is given, built from the state.
//! - [`updates`]: updates of rondun: when to check, the run's progress, and what follows.

pub mod account;
pub mod app;
pub mod cards;
pub mod clock;
pub mod connection;
pub mod files;
pub mod free_space;
pub mod launch;
pub mod links;
pub mod load;
pub mod login;
pub mod media;
pub mod menu;
pub mod moves;
pub mod notifications;
pub mod now;
pub mod people;
pub mod plans;
pub mod props;
pub mod review;
pub mod saved;
pub mod sessions;
pub mod style;
pub mod tray;
pub mod undo;
pub mod updates;
mod web_plans;
pub mod work;

pub use app::{AppModel, Msg, Out, Section, Target};
pub use rules::words::SessionWord;
pub use tray::Tray;

/// The product's name, in one place.
pub const PRODUCT: &str = "rondun";
