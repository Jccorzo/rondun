//! The compiled widgets: the state mark, the state chip, the lane and the logo. They draw
//! shapes and run the pulse, which hot-ui's interpreter does not do, so they stay compiled and
//! are registered for interpreted views (`hot_bridge.rs`). Each takes what to draw from the
//! model's `state_style` and lane props; colours come from `brand.rs`.

use std::time::Duration;

use desktop_model::props::LaneProps;
use desktop_model::style::{Mark, StateStyle, Tone};
use gpui_kit::{
    Animation, AnimationExt as _, App, Div, ElementId, IntoElement, ParentElement as _, RenderOnce,
    SharedString, Styled as _, Window, div, prelude::*, pulsating_between, px, relative,
};

use crate::brand::{self, Palette, color as c};

/// How long one pulse of the live head takes (`--dur-pulse`).
const PULSE: Duration = Duration::from_secs(2);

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
/// state's end mark there. Lanes are ink for every person and every tool; only the end has the
/// state's colour.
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
/// piece green (the one that continues). On a 24 unit grid, as in brand/agent-sync-symbol.svg.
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
