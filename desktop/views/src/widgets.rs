//! The compiled widgets: the state mark, the state chip, the lane, the logo, official provider
//! brand icons, UI icons, and compact plan progress bar. They draw shapes, SVGs, and animations
//! that hot-ui's interpreter does not do, so they stay compiled and are registered for
//! interpreted views (`hot_bridge.rs`). All colours come from `brand.rs`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use desktop_model::props::LaneProps;
use desktop_model::style::{Mark, StateStyle, Tone};
use gpui_kit::component::{Icon, IconName, h_flex};
use gpui_kit::{
    Animation, AnimationExt as _, App, Div, ElementId, Image, ImageFormat, IntoElement,
    ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div, img, prelude::*,
    pulsating_between, px, relative, svg,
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

/// Lock icon for `personal/` folders.
const LOCK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="7" width="9" height="6.5" rx="1.2"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/></svg>"##;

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
}

impl ProviderIcon {
    pub fn new(word: impl Into<String>, size: f32) -> ProviderIcon {
        ProviderIcon {
            word: word.into(),
            size,
            muted: false,
        }
    }

    pub fn muted(word: impl Into<String>, size: f32, muted: bool) -> ProviderIcon {
        ProviderIcon {
            word: word.into(),
            size,
            muted,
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
                .text_color(c(if self.muted { pal.ink_3 } else { pal.ink }))
                .into_any_element(),
            "cursor" => svg()
                .data(GROK_SVG)
                .flex_none()
                .size(n)
                .text_color(c(if self.muted { pal.ink_3 } else { pal.ink }))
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
            size: 34.,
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
            .bg(c(pal.surface))
            .border_1()
            .border_color(c(pal.line))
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
}

impl UiIcon {
    pub fn new(name: impl Into<String>, size: f32) -> UiIcon {
        UiIcon {
            name: name.into(),
            size,
            muted: false,
        }
    }

    pub fn muted(name: impl Into<String>, size: f32) -> UiIcon {
        UiIcon {
            name: name.into(),
            size,
            muted: true,
        }
    }
}

impl RenderOnce for UiIcon {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = brand::palette(cx);
        let tint = c(if self.muted { pal.ink_3 } else { pal.ink_2 });
        let n = px(self.size);
        if self.name == "lock" {
            return svg()
                .data(LOCK_SVG)
                .flex_none()
                .size(n)
                .text_color(tint)
                .into_any_element();
        }
        let icon = match self.name.as_str() {
            "settings" => IconName::Settings,
            "sessions" => IconName::LayoutDashboard,
            "projects" | "folder" => IconName::Folder,
            "folder-open" => IconName::FolderOpen,
            "providers" => IconName::Cpu,
            "file" => IconName::FileText,
            "github" => IconName::Github,
            "plus" => IconName::Plus,
            "search" => IconName::Search,
            "chevron-right" => IconName::ChevronRight,
            "chevron-down" => IconName::ChevronDown,
            "chevrons-up-down" => IconName::ChevronsUpDown,
            "arrow-left" => IconName::ArrowLeft,
            "arrow-right" => IconName::ArrowRight,
            "external" => IconName::ExternalLink,
            "close" => IconName::Close,
            "check" => IconName::Check,
            "refresh" => IconName::RefreshCw,
            "terminal" => IconName::SquareTerminal,
            "building" => IconName::Building2,
            "user" => IconName::User,
            _ => IconName::Info,
        };
        Icon::new(icon)
            .flex_none()
            .size(n)
            .text_color(tint)
            .into_any_element()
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
}

impl PlanBar {
    pub fn new(done: u32, total: u32, width: f32, show_ratio: bool) -> PlanBar {
        PlanBar {
            done,
            total,
            width,
            show_ratio,
        }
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

/// The logo: a half-lap joint. The left piece is ink (the session that stopped), the right
/// piece green (the one that continues). On a 24 unit grid, as in brand/rondun-symbol.svg.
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
    let u = size / 24.;
    let rect = |x: f32, y: f32, w: f32, h: f32, fill: gpui_kit::Hsla| {
        div()
            .absolute()
            .left(px(x * u))
            .top(px(y * u))
            .w(px(w * u))
            .h(px(h * u))
            .bg(fill)
    };
    div()
        .relative()
        .flex_none()
        .size(px(size))
        // Left: M2 7 H15.2 V11.2 H7.2 V17 H2 Z
        .child(rect(2., 7., 13.2, 4.2, left))
        .child(rect(2., 11.2, 5.2, 5.8, left))
        // Right: M22 17 H8.8 V12.8 H16.8 V7 H22 Z
        .child(rect(8.8, 12.8, 13.2, 4.2, right))
        .child(rect(16.8, 7., 5.2, 5.8, right))
}
