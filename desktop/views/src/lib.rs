//! Every screen of the desktop app (desktop/experience.md, sections 3 and 6). Views draw the
//! props the model gives them and hand back actions; they hold no state of their own beyond
//! what GPUI keeps for focus and scrolling. Colours live only in `brand.rs`.

pub mod brand;
pub mod hot_bridge;
pub mod parts;
pub mod root;
pub mod widgets;

pub mod account;
pub mod files;
pub mod first_steps;
pub mod history;
pub mod links;
pub mod media;
pub mod now;
pub mod people;
mod plan_keys;
mod plan_menu;
mod plan_picker;
pub mod plans;
pub mod review;
pub mod settings;
pub mod shell;
pub mod tools;
pub mod welcome;
pub mod work;

pub use desktop_model::SessionWord;
pub use desktop_model::props::Action;
pub use hot_bridge::{UiCallback, UiSlots};
pub use root::Root;

/// Loads the fonts, the theme and, with the `hot-ui` feature, starts watching the view files.
/// Call once at start, after `gpui_kit::init`.
pub fn init(cx: &mut gpui_kit::App) {
    brand::init(cx);
    hot_bridge::init(cx);
}
