//! The compiled widgets: the state mark, the state chip, the lane, the logo, official provider
//! brand icons, UI icons, and compact plan progress bar. They draw shapes, SVGs, and animations
//! that hot-ui's interpreter does not do, so they stay compiled and are registered for
//! interpreted views (`hot_bridge.rs`). All colours come from `brand.rs`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use desktop_model::props::LaneProps;
use desktop_model::style::{Mark, StateStyle, Tone};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::text::{FrontmatterPlugin, MarkdownExtensions, TextView, TextViewStyle};
use gpui_kit::component::{Icon, IconName, h_flex};
use gpui_kit::{
    Animation, AnimationExt as _, App, Div, ElementId, FontWeight, HighlightStyle, Image,
    ImageFormat, IntoElement, Overflow, ParentElement as _, RenderOnce, SharedString,
    StyleRefinement, Styled as _, Window, div, img, prelude::*, pulsating_between, px, relative,
    rems, svg,
};

use crate::brand::{self, Palette, color as c};

/// How long one pulse of the live head takes (`--dur-pulse`).
const PULSE: Duration = Duration::from_secs(2);

/// Official Claude Code starburst SVG (monochrome path tinted with `brand::CLAUDE_ORANGE`).
const CLAUDE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M17.304 3.541l-3.672 16.885-2.063-.447 3.672-16.885 2.063.447zm-6.12 1.246l3.314 15.654-2.064.437-3.313-15.654 2.063-.437zm10.422 4.35l-15.4 6.647-.836-1.936 15.4-6.647.836 1.936zm-19.342.49l16.92 4.027-.488 2.053-16.92-4.027.488-2.053zm17.46 8.396l-13.97-9.41 1.18-1.751 13.97 9.41-1.18 1.751zm-14.212.567L18.42 7.116l1.404 1.576L6.916 20.166l-1.404-1.576z"/></svg>"##;

/// Official Antigravity multicolor arch SVG (rendered full-colour via `ImageFormat::Svg`).
const ANTIGRAVITY_COLOR_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs><linearGradient id="ag" x1="3" y1="20" x2="21" y2="4" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#4285F4"/><stop offset="35%" stop-color="#34A853"/><stop offset="70%" stop-color="#FBBC05"/><stop offset="100%" stop-color="#EA4335"/></linearGradient></defs><path fill="url(#ag)" d="M12 3.2C9.1 3.2 5.2 14.3 3.7 19.6c-.4 1.4 1.1 2.2 2.4 1.1 2.2-1.8 4.1-3.3 5.9-3.3s3.7 1.5 5.9 3.3c1.3 1.1 2.8.3 2.4-1.1C18.8 14.3 14.9 3.2 12 3.2z"/></svg>"##;

/// Monochrome Antigravity arch SVG for muted/disconnected states.
const ANTIGRAVITY_MONO_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M12 3.2C9.1 3.2 5.2 14.3 3.7 19.6c-.4 1.4 1.1 2.2 2.4 1.1 2.2-1.8 4.1-3.3 5.9-3.3s3.7 1.5 5.9 3.3c1.3 1.1 2.8.3 2.4-1.1C18.8 14.3 14.9 3.2 12 3.2z"/></svg>"##;

/// Official OpenAI Codex blossom SVG.
const CODEX_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M22.282 9.821a5.985 5.985 0 0 0-.516-4.91 6.046 6.046 0 0 0-6.51-2.9A6.065 6.065 0 0 0 4.981 4.18a5.985 5.985 0 0 0-3.998 2.9 6.046 6.046 0 0 0 .743 7.097 5.98 5.98 0 0 0 .51 4.911 6.051 6.051 0 0 0 6.515 2.9A5.985 5.985 0 0 0 13.26 24a6.056 6.056 0 0 0 5.772-4.206 5.99 5.99 0 0 0 3.997-2.9 6.056 6.056 0 0 0-.747-7.073zM13.26 22.43a4.476 4.476 0 0 1-2.876-1.04l.141-.081 4.779-2.758a.795.795 0 0 0 .392-.681v-6.737l2.02 1.168a.071.071 0 0 1 .038.052v5.583a4.504 4.504 0 0 1-4.494 4.494zM3.6 18.304a4.47 4.47 0 0 1-.535-3.014l.142.085 4.783 2.759a.771.771 0 0 0 .78 0l5.843-3.369v2.332a.08.08 0 0 1-.033.062L9.74 19.95a4.5 4.5 0 0 1-6.14-1.646zM2.34 7.896a4.485 4.485 0 0 1 2.366-1.973V11.6a.766.766 0 0 0 .388.676l5.815 3.355-2.02 1.168a.076.076 0 0 1-.071 0l-4.83-2.786A4.504 4.504 0 0 1 2.34 7.872zm16.597 3.855l-5.833-3.387L15.119 7.2a.076.076 0 0 1 .071 0l4.83 2.791a4.494 4.494 0 0 1-.676 8.105v-5.678a.79.79 0 0 0-.407-.667zm2.01-3.023l-.141-.085-4.774-2.782a.776.776 0 0 0-.785 0L9.409 9.23V6.897a.066.066 0 0 1 .028-.061l4.83-2.787a4.5 4.5 0 0 1 6.68 4.66zm-12.64 4.135l-2.02-1.164a.08.08 0 0 1-.038-.057V6.075a4.5 4.5 0 0 1 7.375-3.453l-.142.08-4.778 2.758a.795.795 0 0 0-.393.681zm1.097-2.365l2.602-1.5 2.607 1.5v2.999l-2.597 1.5-2.607-1.5z"/></svg>"##;

/// Official Grok Build (`cursor`) slash-orbit SVG.
const GROK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M18.9 3.6L5.1 20.4l2.1 1.4L21 5l-2.1-1.4zM12 4.5a7.5 7.5 0 1 0 7.1 9.9l-2.2-.8A5.2 5.2 0 1 1 12 6.8c1.1 0 2.1.3 3 .9l1.6-1.9A7.4 7.4 0 0 0 12 4.5z"/></svg>"##;

// Sidebar outlines use a 24-unit grid. Keep smaller inline icons separate.
macro_rules! nav_icon {
    ($paths:expr) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">"#,
            $paths,
            "</svg>"
        )
        .as_bytes()
    };
}

const NAV_SESSIONS: &[u8] = nav_icon!(
    r#"<rect x="2" y="3.5" width="20" height="17" rx="4"/><path d="m6.5 8.5 3.5 3.5-3.5 3.5M13 15.5h4.5"/>"#
);
const NAV_PLANS: &[u8] = nav_icon!(
    r#"<path d="m2.5 6 1.8 1.8L7.8 4M11.5 6H21m-18.5 6 1.8 1.8L7.8 10M11.5 12H21M11.5 18H21"/><circle cx="5" cy="18" r="1.65"/>"#
);
const NAV_PEOPLE: &[u8] = nav_icon!(
    r#"<circle cx="9" cy="8" r="4"/><path d="M2 20c0-3.2 2.9-5 7-5s7 1.8 7 5M16 4.5a3.7 3.7 0 0 1 0 7.1M18 15.5c2.5.7 4 2.2 4 4.5"/>"#
);
const NAV_PROJECTS: &[u8] = nav_icon!(
    r#"<path d="M2 7a3 3 0 0 1 3-3h3.6c.9 0 1.5.25 2.1.85l1.45 1.45c.5.5 1.1.7 1.85.7h5a3 3 0 0 1 3 3v7a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3Z"/>"#
);
const NAV_PROVIDERS: &[u8] = nav_icon!(
    r#"<g transform="rotate(45 12 12)"><path d="M9 7V2.5M15 7V2.5M5 7h14M6.5 7v4.5a5.5 5.5 0 0 0 11 0V7M12 17v5"/></g>"#
);

/// Bespoke unified 1.5px-stroke SVG UI icons matching rondun's clean geometric brand craft.
const SESSIONS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2 5.5h4.2l1.6-2.5 2 6 1.5-3.5H14"/><path d="M2 11.5h3.5l1.3 1.5 1.7-3.5 1.4 2H14" opacity="0.45"/></svg>"##;
const PROJECT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.2 13.8 5.4 8 8.6 2.2 5.4 8 2.2Z"/><path d="M2.2 8.4 8 11.6l5.8-3.2"/><path d="M2.2 11.2 8 14.4l5.8-3.2" opacity="0.55"/></svg>"##;
const REPO_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="4.5" cy="3.5" r="1.5"/><circle cx="4.5" cy="12.5" r="1.5"/><circle cx="11.5" cy="6" r="1.5"/><path d="M4.5 5v6"/><path d="M11.5 7.5c0 2.5-1.5 3.5-7 3.5"/></svg>"##;
const FOLDER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 4.5a1.5 1.5 0 0 1 1.5-1.5h2.6l1.3 1.5h4.7a1.5 1.5 0 0 1 1.5 1.5v5.8a1.5 1.5 0 0 1-1.5 1.5H3.7a1.5 1.5 0 0 1-1.5-1.5V4.5Z"/></svg>"##;
const FOLDER_OPEN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 4.5a1.4 1.4 0 0 1 1.4-1.4h2.5l1.3 1.4h4.2a1.4 1.4 0 0 1 1.4 1.4V7H3.6l-1.4 4.8V4.5Z"/><path d="M2.2 11.8 3.6 7h10.2l-1.3 4.8a1.2 1.2 0 0 1-1.2.9H3.4a1.2 1.2 0 0 1-1.2-.9Z"/></svg>"##;
const PROVIDERS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="4" cy="4.5" r="1.6"/><circle cx="12" cy="4.5" r="1.6"/><circle cx="8" cy="12" r="1.6"/><path d="M5.3 5.6 7 10.6M10.7 5.6 9 10.6M5.6 4.5h4.8"/></svg>"##;
const HISTORY_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3 4v6h6M3 10a9 9 0 1 1 1 7M12 7v5l3 2"/></svg>"##;
macro_rules! gear_paths {
    () => {
        r#"<path d="M11.00 2.00L13.00 2.00Q13.90 2.00 14.00 3.00C14.25 5.00 15.36 5.46 16.95 4.22Q17.73 3.59 18.36 4.22L19.78 5.64Q20.41 6.27 19.78 7.05C18.54 8.64 19.00 9.75 21.00 10.00Q22.00 10.10 22.00 11.00L22.00 13.00Q22.00 13.90 21.00 14.00C19.00 14.25 18.54 15.36 19.78 16.95Q20.41 17.73 19.78 18.36L18.36 19.78Q17.73 20.41 16.95 19.78C15.36 18.54 14.25 19.00 14.00 21.00Q13.90 22.00 13.00 22.00L11.00 22.00Q10.10 22.00 10.00 21.00C9.75 19.00 8.64 18.54 7.05 19.78Q6.27 20.41 5.64 19.78L4.22 18.36Q3.59 17.73 4.22 16.95C5.46 15.36 5.00 14.25 3.00 14.00Q2.00 13.90 2.00 13.00L2.00 11.00Q2.00 10.10 3.00 10.00C5.00 9.75 5.46 8.64 4.22 7.05Q3.59 6.27 4.22 5.64L5.64 4.22Q6.27 3.59 7.05 4.22C8.64 5.46 9.75 5.00 10.00 3.00Q10.10 2.00 11.00 2.00Z"/><circle cx="12" cy="12" r="3.4"/>"#
    };
}
const NAV_SETTINGS: &[u8] = nav_icon!(gear_paths!());
const SETTINGS_SVG: &[u8] = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round">"#,
    gear_paths!(),
    "</svg>"
)
.as_bytes();
const PLANS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 4.2 3.8 5.4 5.8 3.2"/><path d="M8 4.4h5.4"/><path d="M2.6 8.2 3.8 9.4 5.8 7.2"/><path d="M8 8.4h5.4"/><circle cx="4.1" cy="12.3" r="1.2" opacity="0.55"/><path d="M8 12.4h5.4" opacity="0.55"/></svg>"##;
const DOCS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 2.2h5.2L12.8 5.8v8a1.2 1.2 0 0 1-1.2 1.2H4A1.2 1.2 0 0 1 2.8 13.8V3.4A1.2 1.2 0 0 1 4 2.2Z"/><path d="M9 2.4V6h3.6"/><path d="M5.5 8.6h5M5.5 11.2h3.4"/></svg>"##;
const SHORTCUT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 9.5 12.5 3.5"/><path d="M8.5 3.5h4v4"/><path d="M12 9.2v2.6a1.4 1.4 0 0 1-1.4 1.4H4.2a1.4 1.4 0 0 1-1.4-1.4V5.4A1.4 1.4 0 0 1 4.2 4h2.6"/></svg>"##;
const WORKSPACES_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.6"/><path d="M2.6 8h10.8"/><path d="M8 2.4c1.6 1.7 2.4 3.6 2.4 5.6S9.6 11.9 8 13.6C6.4 11.9 5.6 10 5.6 8S6.4 4.1 8 2.4Z"/></svg>"##;
const TEAM_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="6.2" cy="5.5" r="2.1"/><path d="M2.4 12.8c.5-2.1 2-3.2 3.8-3.2s3.3 1.1 3.8 3.2"/><circle cx="11.2" cy="6.2" r="1.5"/><path d="M11.4 9.7c1.2.2 2.1 1.1 2.4 2.6"/></svg>"##;
const USER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="5.4" r="2.3"/><path d="M3.2 13.2c.7-2.4 2.5-3.6 4.8-3.6s4.1 1.2 4.8 3.6"/></svg>"##;
const MAC_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.8" y="3.2" width="10.4" height="7.4" rx="1.4"/><path d="M1.6 12.8h12.8"/></svg>"##;
const CLOUD_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.6 12.2h7.1a2.5 2.5 0 0 0 .4-4.96A3.7 3.7 0 0 0 5.1 6.1a2.7 2.7 0 0 0-.5 6.1Z"/></svg>"##;
const PLUS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3.2v9.6M3.2 8h9.6"/></svg>"##;
const CHECK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 8.4 6.4 11.5 12.8 4.8"/></svg>"##;
const SEARCH_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="7.2" cy="7.2" r="4.4"/><path d="m10.5 10.5 3 3"/></svg>"##;
const CHEV_RIGHT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.8 10.2 8 6 12.2"/></svg>"##;
const CHEV_DOWN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.8 6 8 10.2 12.2 6"/></svg>"##;
const CHEV_UD_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 6 8 3.5 10.5 6M5.5 10 8 12.5 10.5 10"/></svg>"##;
const ARROW_LEFT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12.5 8H3.8M7.5 4.2 3.8 8l3.7 3.8"/></svg>"##;
const ARROW_RIGHT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8h8.7M8.5 4.2 12.2 8l-3.7 3.8"/></svg>"##;
const AFTER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 2.5v5a2.5 2.5 0 0 0 2.5 2.5H13"/><path d="m10 7 3 3-3 3"/></svg>"##;
const RETURN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13 3.5v3A2.5 2.5 0 0 1 10.5 9H3"/><path d="M6 6 3 9l3 3"/></svg>"##;
const CLOSE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.2 4.2 11.8 11.8M11.8 4.2 4.2 11.8"/></svg>"##;
const REFRESH_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 8a5 5 0 1 0 1.4-3.5L3 5.8"/><path d="M3 3v2.8h2.8"/></svg>"##;
// The pictures of a file's kind, drawn where a file has no preview (`media::kind_icon`). The
// web app draws the same ones (`web/src/screens/kind-picture.tsx` in the server's repository).
const KIND_PICTURE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.2" y="3" width="11.6" height="10" rx="1.2"/><circle cx="5.8" cy="6.4" r="1.1"/><path d="M2.6 11.6 6 8.4l2.6 2.4 1.6-1.4 3.2 2.8"/></svg>"##;
const KIND_VIDEO_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="4" width="9" height="8" rx="1.2"/><path d="M10.8 7.2 14.2 5.2v5.6l-3.4-2"/></svg>"##;
const KIND_SOUND_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6 12.2V4.2l7-1.6v8.2"/><circle cx="4.4" cy="12.2" r="1.6"/><circle cx="11.4" cy="10.8" r="1.6"/></svg>"##;
const KIND_PDF_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 2.2h5.2L12.8 5.8v8a1.2 1.2 0 0 1-1.2 1.2H4A1.2 1.2 0 0 1 2.8 13.8V3.4A1.2 1.2 0 0 1 4 2.2Z"/><path d="M9 2.4V6h3.6"/><rect x="4.6" y="8.6" width="6.4" height="3.6" rx=".6"/></svg>"##;
const KIND_ARCHIVE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.2" y="2.8" width="11.6" height="3.2" rx=".8"/><path d="M3.2 6v6.8a1.2 1.2 0 0 0 1.2 1.2h7.2a1.2 1.2 0 0 0 1.2-1.2V6"/><path d="M6.4 8.8h3.2"/></svg>"##;
const KIND_OTHER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 2.2h5.2L12.8 5.8v8a1.2 1.2 0 0 1-1.2 1.2H4A1.2 1.2 0 0 1 2.8 13.8V3.4A1.2 1.2 0 0 1 4 2.2Z"/><path d="M9 2.4V6h3.6"/><path d="M5.6 10.4h.01M7.8 10.4h.01M10 10.4h.01"/></svg>"##;
const LOCK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="7" width="9" height="6.5" rx="1.2"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/></svg>"##;
const MAXIMIZE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M9.8 2.8h3.4v3.4M6.2 13.2H2.8V9.8M13.2 2.8 9 7M2.8 13.2 7 9"/></svg>"##;
const MINIMIZE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M9.2 6.8V3.4M9.2 6.8h3.4M6.8 9.2v3.4M6.8 9.2H3.4M13.2 2.8 9.2 6.8M2.8 13.2 6.8 9.2"/></svg>"##;

fn antigravity_image() -> Arc<Image> {
    static IMG: OnceLock<Arc<Image>> = OnceLock::new();
    IMG.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            ANTIGRAVITY_COLOR_SVG.to_vec(),
        ))
    })
    .clone()
}

/// Official brand vector icon for one of the four coding providers.
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct ProviderIcon {
    pub word: String,
    pub size: f32,
    pub muted: bool,
    pub inverted: bool,
}

impl ProviderIcon {
    pub fn new(word: impl Into<String>, size: f32) -> ProviderIcon {
        ProviderIcon {
            word: word.into(),
            size,
            muted: false,
            inverted: false,
        }
    }

    pub fn muted(word: impl Into<String>, size: f32, muted: bool) -> ProviderIcon {
        ProviderIcon {
            word: word.into(),
            size,
            muted,
            inverted: false,
        }
    }

    /// Icon rendered on top of an ink-filled primary button (`bg(pal.ink)`, `text(pal.on_ink)`).
    pub fn on_ink(word: impl Into<String>, size: f32) -> ProviderIcon {
        ProviderIcon {
            word: word.into(),
            size,
            muted: false,
            inverted: true,
        }
    }
}

impl RenderOnce for ProviderIcon {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let n = px(self.size);
        match self.word.as_str() {
            "claude-code" => svg()
                .data(CLAUDE_SVG)
                .flex_none()
                .size(n)
                .text_color(c(if self.muted {
                    pal.ink_3
                } else {
                    brand::CLAUDE_ORANGE
                }))
                .into_any_element(),
            "antigravity" => {
                if self.muted {
                    svg()
                        .data(ANTIGRAVITY_MONO_SVG)
                        .flex_none()
                        .size(n)
                        .text_color(c(pal.ink_3))
                        .into_any_element()
                } else {
                    img(antigravity_image())
                        .flex_none()
                        .size(n)
                        .into_any_element()
                }
            }
            "codex" => svg()
                .data(CODEX_SVG)
                .flex_none()
                .size(n)
                .text_color(c(if self.muted {
                    pal.ink_3
                } else if self.inverted {
                    pal.on_ink
                } else {
                    pal.ink
                }))
                .into_any_element(),
            "cursor" => svg()
                .data(GROK_SVG)
                .flex_none()
                .size(n)
                .text_color(c(if self.muted {
                    pal.ink_3
                } else if self.inverted {
                    pal.on_ink
                } else {
                    pal.ink
                }))
                .into_any_element(),
            _ => Icon::new(IconName::Bot)
                .flex_none()
                .size(n)
                .text_color(c(if self.muted { pal.ink_3 } else { pal.ink_2 }))
                .into_any_element(),
        }
    }
}

/// Framed provider icon avatar (30×30 on session rows, 34×34 on provider cards) with an
/// optional semantic status dot tucked onto the bottom-right corner.
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct ProviderAvatar {
    pub word: String,
    pub size: f32,
    pub tone: Option<Tone>,
    pub pulse: bool,
    pub muted: bool,
}

impl ProviderAvatar {
    pub fn new(word: impl Into<String>, size: f32, tone: Option<Tone>, pulse: bool) -> Self {
        ProviderAvatar {
            word: word.into(),
            size,
            tone,
            pulse,
            muted: false,
        }
    }

    pub fn card(word: impl Into<String>, muted: bool) -> Self {
        ProviderAvatar {
            word: word.into(),
            size: 38.,
            tone: None,
            pulse: false,
            muted,
        }
    }
}

impl RenderOnce for ProviderAvatar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let icon_size = (self.size * 0.56).round();
        let dot_el = self.tone.map(|tone| {
            let s = pal.signal(tone);
            let dot = div()
                .absolute()
                .right(px(-2.))
                .bottom(px(-2.))
                .size(px(9.))
                .rounded_full()
                .bg(c(s.mark))
                .border_2()
                .border_color(c(pal.ground));
            if self.pulse && tone == Tone::Ok {
                dot.with_animation(
                    "avatar-dot-pulse",
                    Animation::new(PULSE)
                        .repeat()
                        .with_easing(pulsating_between(0.35, 1.)),
                    |el, delta| el.opacity(delta),
                )
                .into_any_element()
            } else {
                dot.into_any_element()
            }
        });
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(self.size))
            .rounded(brand::RADIUS_PANEL)
            .bg(brand::avatar_well(pal.dark))
            .child(ProviderIcon::muted(self.word, icon_size, self.muted))
            .children(dot_el)
    }
}

/// Crisp monochrome UI icons (including the proper Settings gear icon).
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct UiIcon {
    pub name: String,
    pub size: f32,
    pub muted: bool,
    pub on_ink: bool,
}

impl UiIcon {
    pub fn new(name: impl Into<String>, size: f32) -> UiIcon {
        UiIcon {
            name: name.into(),
            size,
            muted: false,
            on_ink: false,
        }
    }

    pub fn muted(name: impl Into<String>, size: f32) -> UiIcon {
        UiIcon {
            name: name.into(),
            size,
            muted: true,
            on_ink: false,
        }
    }

    pub fn on_ink(name: impl Into<String>, size: f32) -> UiIcon {
        UiIcon {
            name: name.into(),
            size,
            muted: false,
            on_ink: true,
        }
    }
}

impl RenderOnce for UiIcon {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let tint = c(if self.on_ink {
            pal.on_ink
        } else if self.muted {
            pal.ink_3
        } else {
            pal.ink_2
        });
        let n = px(self.size);
        let custom: Option<&'static [u8]> = match self.name.as_str() {
            "nav-sessions" => Some(NAV_SESSIONS),
            "nav-plans" => Some(NAV_PLANS),
            "nav-people" => Some(NAV_PEOPLE),
            "nav-projects" => Some(NAV_PROJECTS),
            "nav-providers" => Some(NAV_PROVIDERS),
            "nav-settings" => Some(NAV_SETTINGS),
            "settings" => Some(SETTINGS_SVG),
            "sessions" => Some(SESSIONS_SVG),
            "history" => Some(HISTORY_SVG),
            "projects" | "project" => Some(PROJECT_SVG),
            "repo" => Some(REPO_SVG),
            "folder" => Some(FOLDER_SVG),
            "folder-open" => Some(FOLDER_OPEN_SVG),
            "providers" => Some(PROVIDERS_SVG),
            "plans" => Some(PLANS_SVG),
            "file" | "docs" => Some(DOCS_SVG),
            "shortcut" | "external" => Some(SHORTCUT_SVG),
            "workspaces" | "building" => Some(WORKSPACES_SVG),
            "team" => Some(TEAM_SVG),
            "user" => Some(USER_SVG),
            "mac" => Some(MAC_SVG),
            "cloud" => Some(CLOUD_SVG),
            "lock" => Some(LOCK_SVG),
            "kind-picture" => Some(KIND_PICTURE_SVG),
            "kind-video" => Some(KIND_VIDEO_SVG),
            "kind-sound" => Some(KIND_SOUND_SVG),
            "kind-pdf" => Some(KIND_PDF_SVG),
            "kind-archive" => Some(KIND_ARCHIVE_SVG),
            "kind-other" => Some(KIND_OTHER_SVG),
            "plus" => Some(PLUS_SVG),
            "check" => Some(CHECK_SVG),
            "search" => Some(SEARCH_SVG),
            "chevron-right" => Some(CHEV_RIGHT_SVG),
            "chevron-down" => Some(CHEV_DOWN_SVG),
            "chevrons-up-down" => Some(CHEV_UD_SVG),
            "arrow-left" => Some(ARROW_LEFT_SVG),
            "arrow-right" => Some(ARROW_RIGHT_SVG),
            "after" => Some(AFTER_SVG),
            "return" => Some(RETURN_SVG),
            "close" => Some(CLOSE_SVG),
            "refresh" => Some(REFRESH_SVG),
            "maximize" => Some(MAXIMIZE_SVG),
            "minimize" => Some(MINIMIZE_SVG),
            _ => None,
        };
        if let Some(bytes) = custom {
            return svg()
                .data(bytes)
                .flex_none()
                .size(n)
                .text_color(tint)
                .into_any_element();
        }
        let icon = match self.name.as_str() {
            "github" => IconName::Github,
            "terminal" => IconName::SquareTerminal,
            _ => IconName::Info,
        };
        Icon::new(icon)
            .flex_none()
            .size(n)
            .text_color(tint)
            .into_any_element()
    }
}

/// Deterministic tinted monogram tile for a project (`RO`, `RS`, `HU`, `LI`, `CL`).
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct ProjectBadge {
    pub name: String,
    pub size: f32,
}

impl ProjectBadge {
    pub fn new(name: impl Into<String>, size: f32) -> ProjectBadge {
        ProjectBadge {
            name: name.into(),
            size,
        }
    }
}

fn project_monogram(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 2 {
        let a = words[0].chars().next().unwrap_or('P');
        let b = words[1].chars().next().unwrap_or(' ');
        format!("{a}{b}").to_uppercase()
    } else if let Some(w) = words.first() {
        let mut chars = w.chars();
        match (chars.next(), chars.next()) {
            (Some(a), Some(b)) => format!("{a}{b}").to_uppercase(),
            (Some(a), None) => a.to_uppercase().to_string(),
            _ => "P".into(),
        }
    } else {
        "P".into()
    }
}

impl RenderOnce for ProjectBadge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let (bg, fg) = brand::project_badge_colors(&self.name, pal.dark);
        let radius = if self.size <= 20. {
            px(5.)
        } else if self.size <= 26. {
            px(6.)
        } else {
            px(8.)
        };
        let font = if self.size <= 17. {
            px(8.5)
        } else if self.size <= 20. {
            px(9.5)
        } else if self.size <= 26. {
            px(10.5)
        } else {
            px(12.)
        };
        div()
            .flex_none()
            .size(px(self.size))
            .rounded(radius)
            .bg(c(bg))
            .text_color(c(fg))
            .flex()
            .items_center()
            .justify_center()
            .text_size(font)
            .font_weight(FontWeight::SEMIBOLD)
            .child(project_monogram(&self.name))
    }
}

/// Compact plan step progress bar (`done / total`).
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct PlanBar {
    pub done: u32,
    pub total: u32,
    pub width: f32,
    pub show_ratio: bool,
    /// The ratio takes the room of so many signs, so that the bars of a list begin at one edge.
    pub ratio_signs: u32,
}

impl PlanBar {
    pub fn new(done: u32, total: u32, width: f32, show_ratio: bool) -> PlanBar {
        PlanBar {
            done,
            total,
            width,
            show_ratio,
            ratio_signs: 0,
        }
    }

    pub fn ratio_signs(mut self, signs: u32) -> PlanBar {
        self.ratio_signs = signs;
        self
    }
}

impl RenderOnce for PlanBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let pct = if self.total == 0 {
            0.0
        } else {
            (self.done as f32 / self.total as f32).clamp(0.0, 1.0)
        };
        h_flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .w(px(self.width))
                    .h(px(4.))
                    .rounded_full()
                    .bg(c(pal.surface_2))
                    .overflow_hidden()
                    .child(div().h_full().w(relative(pct)).bg(c(pal.ok))),
            )
            .when(self.show_ratio, |el| {
                el.child(
                    div()
                        .font_family(brand::MONO)
                        .text_size(px(11.))
                        // A sign of this font is 0.6 of its size wide.
                        .min_w(px(self.ratio_signs as f32 * 11. * 0.6))
                        .text_color(c(pal.ink_3))
                        .child(format!("{}/{}", self.done, self.total)),
                )
            })
    }
}

/// The shape beside a state's word. A glyph and a word always go together.
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct StateMark {
    pub mark: Mark,
    pub tone: Tone,
    /// Pulse the live dot (off when reduced motion is on).
    pub pulse: bool,
    pub size: f32,
}

impl StateMark {
    pub fn new(mark: Mark, tone: Tone, pulse: bool, size: f32) -> StateMark {
        StateMark {
            mark,
            tone,
            pulse,
            size,
        }
    }
}

fn mark_shape(mark: Mark, tone: Tone, size: f32, pal: &Palette) -> Div {
    let s = pal.signal(tone);
    let fill = c(s.mark);
    let n = px(size);
    match mark {
        // A filled dot: working.
        Mark::Pulse => div().size(n).rounded_full().bg(fill),
        // Two upright bars: waiting for a person.
        Mark::Ring => div()
            .size(n)
            .flex()
            .flex_row()
            .justify_center()
            .gap(px((size / 4.).max(1.)))
            .child(div().w(px((size / 4.).max(1.5))).h_full().bg(fill))
            .child(div().w(px((size / 4.).max(1.5))).h_full().bg(fill)),
        // A filled square: stopped.
        Mark::Square => div().size(n).rounded(brand::RADIUS_MARK / 2.).bg(fill),
        // A dashed ring: no news.
        Mark::Dashed => div()
            .size(n)
            .rounded_full()
            .border_1()
            .border_dashed()
            .border_color(fill),
        // The joint: continued elsewhere.
        Mark::Joint => logo_shape(size, c(pal.ink), c(pal.ok)),
        // A short dash: ended, in ink.
        Mark::Dash => div()
            .size(n)
            .flex()
            .items_center()
            .child(div().w_full().h(px((size / 4.).max(2.))).bg(fill)),
        // A hollow square: a word this version doesn't know.
        Mark::Unknown => div().size(n).border_1().border_color(fill),
    }
}

impl RenderOnce for StateMark {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let shape = mark_shape(self.mark, self.tone, self.size, &pal).flex_none();
        if self.pulse && self.mark == Mark::Pulse {
            shape
                .with_animation(
                    "state-mark-pulse",
                    Animation::new(PULSE)
                        .repeat()
                        .with_easing(pulsating_between(0.35, 1.)),
                    |el, delta| el.opacity(delta),
                )
                .into_any_element()
        } else {
            shape.into_any_element()
        }
    }
}

/// A state as a chip: its mark and its words, in the state's colours.
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct StateChip {
    pub style: StateStyle,
    pub pulse: bool,
}

impl StateChip {
    pub fn new(style: StateStyle, pulse: bool) -> StateChip {
        StateChip { style, pulse }
    }
}

impl RenderOnce for StateChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let s = pal.signal(self.style.tone);
        let label: SharedString = if self.style.hint.is_empty() {
            self.style.word.clone().into()
        } else {
            format!("{}. {}", self.style.word, self.style.hint).into()
        };
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .px(px(6.))
            .h(px(22.))
            .rounded(brand::RADIUS_CONTROL)
            .bg(c(s.wash))
            .text_color(c(s.text))
            .text_size(brand::TEXT_12)
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .child(StateMark::new(
                self.style.mark,
                self.style.tone,
                self.pulse,
                8.,
            ))
            .child(div().whitespace_nowrap().child(label))
    }
}

/// One piece of work along the last two hours: an ink bar up to its last event, and the
/// state's end mark there. Lanes are ink for every person and every provider; only the end has
/// the state's colour.
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct Lane {
    pub id: String,
    pub lane: LaneProps,
    /// The large lane of one piece of work.
    pub large: bool,
    /// After a joint, the work goes on live up to here (0.0: it doesn't). The first-open
    /// picture uses it.
    pub then_live: f32,
}

impl Lane {
    pub fn new(id: impl Into<String>, lane: LaneProps, large: bool, then_live: f32) -> Lane {
        Lane {
            id: id.into(),
            lane,
            large,
            then_live,
        }
    }
}

impl RenderOnce for Lane {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let h = if self.large { 16. } else { pal.lane_h as f32 };
        let bar = if self.large { 6. } else { 4. };
        let l = &self.lane;
        let s = pal.signal(l.tone);
        let head = l.head.clamp(0., 1.);
        let ink = if l.tone == Tone::Ink {
            c(pal.ink_3)
        } else {
            c(pal.ink)
        };
        let end: gpui_kit::AnyElement = if l.joint {
            logo_shape(h, ink, c(pal.ok)).flex_none().into_any_element()
        } else {
            match l.tone {
                Tone::Ok => {
                    StateMark::new(Mark::Pulse, Tone::Ok, l.pulse, h * 0.75).into_any_element()
                }
                Tone::Stop => div()
                    .flex_none()
                    .w(px(3.))
                    .h(px(h))
                    .bg(c(s.mark))
                    .into_any_element(),
                Tone::Wait => mark_shape(Mark::Ring, Tone::Wait, h * 0.8, &pal)
                    .flex_none()
                    .into_any_element(),
                Tone::Warn => mark_shape(Mark::Square, Tone::Warn, h * 0.6, &pal)
                    .flex_none()
                    .into_any_element(),
                Tone::Off | Tone::Ink => div().flex_none().into_any_element(),
            }
        };
        let id: ElementId = SharedString::from(self.id.clone()).into();
        let after: gpui_kit::AnyElement = if self.then_live > head {
            div()
                .flex()
                .flex_row()
                .items_center()
                .w(relative(self.then_live - head))
                .child(div().flex_1().h(px(bar)).bg(c(pal.ok)))
                .child(StateMark::new(Mark::Pulse, Tone::Ok, l.pulse, h * 0.75))
                .into_any_element()
        } else if l.dashed {
            div()
                .flex_1()
                .h(px(bar + 2.))
                .border_1()
                .border_dashed()
                .border_color(c(pal.off))
                .into_any_element()
        } else {
            div().flex_1().h(px(1.)).bg(c(pal.line)).into_any_element()
        };
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(h))
            .child(div().w(relative(head)).h(px(bar)).rounded_l(px(1.)).bg(ink))
            .child(end)
            .child(after)
    }
}

/// The logo: two interlocking pieces. The left piece is ink (the session that stopped), the right
/// piece green (the one that continues). The paths match brand/rondun-symbol.svg.
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct Logo {
    pub size: f32,
}

impl Logo {
    pub fn new(size: f32) -> Logo {
        Logo { size }
    }
}

impl RenderOnce for Logo {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        logo_shape(self.size, c(pal.ink), c(pal.ok))
    }
}

fn logo_shape(size: f32, left: gpui_kit::Hsla, right: gpui_kit::Hsla) -> Div {
    // Separate masks let each piece follow the current theme.
    const LEFT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="20 20 160 160"><path d="M33 134V65Q33 57 41 57H137L112 93H70V118L51 143H42Q33 143 33 134Z"/></svg>"#;
    const RIGHT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="20 20 160 160"><path transform="rotate(180 100 100)" d="M33 134V65Q33 57 41 57H137L112 93H70V118L51 143H42Q33 143 33 134Z"/></svg>"#;
    let piece =
        |data: &'static [u8], tint| svg().data(data).absolute().size(px(size)).text_color(tint);
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(piece(LEFT, left))
        .child(piece(RIGHT, right))
}

/// Styled Markdown renderer for `.md` project files and plans (GFM headings, bold/italic,
/// lists, task checkboxes, tables, code blocks, blockquotes, links, and YAML frontmatter).
///
/// Compiled widget so interpreted `#[hot_ui]` views can embed rich Markdown documents directly.
#[derive(Clone, Debug, IntoElement)]
#[cfg_attr(feature = "hot-ui", derive(hot_ui::HotWidget))]
pub struct MarkdownDoc {
    pub id: String,
    pub text: String,
    /// True in the full-screen reader for larger editorial typography; false in the side inspector.
    pub comfortable: bool,
}

impl MarkdownDoc {
    pub fn new(id: impl Into<String>, text: impl Into<String>, comfortable: bool) -> MarkdownDoc {
        MarkdownDoc {
            id: id.into(),
            text: text.into(),
            comfortable,
        }
    }
}

impl RenderOnce for MarkdownDoc {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let comfortable = self.comfortable;
        let body_size = if comfortable { px(14.) } else { brand::TEXT_13 };

        let mut code_block = StyleRefinement::default()
            .bg(c(pal.surface))
            .border_1()
            .border_color(c(pal.line))
            .rounded(brand::RADIUS_CONTROL)
            .font_family(brand::MONO)
            .text_size(brand::TEXT_12);
        code_block.overflow.x = Some(Overflow::Scroll);

        let mut table = StyleRefinement::default()
            .border_1()
            .border_color(c(pal.line))
            .rounded(brand::RADIUS_CONTROL);
        table.overflow.x = Some(Overflow::Scroll);

        let table_head = StyleRefinement::default()
            .bg(c(pal.surface))
            .text_color(c(pal.ink))
            .font_weight(FontWeight::SEMIBOLD);

        let inline_code_style = StyleRefinement::default()
            .font_family(brand::MONO)
            .bg(c(pal.surface_2))
            .rounded(brand::RADIUS_MARK);

        let blockquote_style = StyleRefinement::default()
            .border_color(c(pal.line_strong))
            .text_color(c(pal.ink_2));

        let mut style = TextViewStyle::default()
            .paragraph_gap(if comfortable { rems(0.85) } else { rems(0.65) })
            .heading_font_size(move |level, _| match (comfortable, level) {
                (true, 1) => px(22.),
                (true, 2) => px(18.),
                (true, 3) => px(15.5),
                (true, 4) => px(14.),
                (true, _) => px(13.5),
                (false, 1) => px(18.),
                (false, 2) => px(15.5),
                (false, 3) => px(14.),
                (false, 4) => px(13.),
                (false, _) => px(12.5),
            })
            .code_block(code_block)
            .table(table)
            .table_head(table_head)
            .inline_code(HighlightStyle {
                background_color: Some(c(pal.surface_2)),
                ..Default::default()
            });
        style.highlight_theme = if pal.dark {
            HighlightTheme::default_dark()
        } else {
            HighlightTheme::default_light()
        };
        style.is_dark = pal.dark;

        div()
            .w_full()
            .min_w_0()
            .font_family(brand::SANS)
            .text_size(body_size)
            .text_color(c(pal.ink))
            .child(
                TextView::markdown(SharedString::from(self.id), SharedString::from(self.text))
                    .style(style)
                    .inline_code_style(inline_code_style)
                    .blockquote_style(blockquote_style)
                    .markdown_extensions(MarkdownExtensions::default().frontmatter())
                    .plugin(FrontmatterPlugin::new())
                    .selectable(true)
                    .on_link_click(|url, _, _, cx| {
                        // Only open http/https URLs from project files, never arbitrary schemes.
                        let s = url.as_ref();
                        if s.starts_with("https://") || s.starts_with("http://") {
                            cx.open_url(s);
                        }
                    }),
            )
    }
}
