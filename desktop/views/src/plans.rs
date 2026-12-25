//! Plans: every plan from every provider in one list, with its steps' progress, the session
//! that works on it, Continue when that session stopped, and Start when no session works on it.

use std::ops::Range;

use desktop_model::plans::{
    PieceProps, PlanAsk, PlanButtonProps, PlanGestureProps, PlanGroupProps, PlanMenuProps,
    PlanRowProps, PlanUnderProps, PlansHeaderProps, PlansOrder, PlansProps,
};
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::{ThemeStyled as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AvailableSpace, BoxShadow, Div, FocusHandle, FontWeight, HighlightStyle,
    IntoElement, ParentElement as _, Pixels, Role, ScrollHandle, SharedString, Styled, StyledText,
    TestSupportExt as _, TextRun, Window, canvas, div, font, point, prelude::*, px, relative,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::plan_keys::{ListKeys, RowKeys, Stop, focus_of, step_plans};
use crate::plan_menu::{self, More};
use crate::plan_picker;
use crate::widgets::{PlanBar, ProviderAvatar, ProviderIcon, UiIcon};

/// A small word in a tinted box: the session's state, "@Ana", "Only you".
pub(crate) fn tag(text: String, tone: Tone, pal: &Palette) -> AnyElement {
    let s = pal.signal(tone);
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(brand::RADIUS_CONTROL)
        .bg(c(s.wash))
        .text_color(c(s.text))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .child(text)
        .into_any_element()
}

/// The words of a sentence with their looks: the names of plans and people dark, what is wrong
/// amber. A number stays on one line with the word it counts.
fn sentence(pieces: &[PieceProps], pal: &Palette) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let (mut text, mut looks) = (String::new(), Vec::new());
    for p in pieces {
        let start = text.len();
        if p.name {
            text.push_str(&p.text);
        } else {
            let mut before = ' ';
            let mut signs = p.text.chars().peekable();
            while let Some(sign) = signs.next() {
                let count = before.is_ascii_digit()
                    || (before != ',' && signs.peek().is_some_and(char::is_ascii_digit));
                text.push(if sign == ' ' && count { NO_BREAK } else { sign });
                before = sign;
            }
        }
        if p.name || p.warning {
            let look = HighlightStyle {
                color: Some(c(if p.warning { pal.warn_text } else { pal.ink })),
                font_weight: (p.name && !p.warning).then_some(FontWeight::MEDIUM),
                ..Default::default()
            };
            looks.push((start..text.len(), look));
        }
    }
    (text, looks)
}

/// A space at which a line does not break.
const NO_BREAK: char = '\u{a0}';

/// The text of a sentence about order: it wraps, and is never cut.
fn words(pal: &Palette) -> Div {
    div()
        .min_w_0()
        .text_size(brand::TEXT_12)
        .line_height(px(LINE))
        .text_color(c(pal.ink_2))
}

/// The height of a line in a sentence.
pub(crate) const LINE: f32 = 19.5;

/// A sentence about order, or the words beside the title of a group.
pub(crate) fn said(pieces: &[PieceProps], pal: &Palette) -> Div {
    let (text, looks) = sentence(pieces, pal);
    words(pal).child(StyledText::new(text).with_highlights(looks))
}

/// A sentence with a small lock after its last word: only the reader sees this plan.
fn said_with_lock(pieces: &[PieceProps], pal: &Palette) -> Div {
    let (text, looks) = sentence(pieces, pal);
    let end = text.len();
    // Room for the lock on the last line, or on one more where that is full.
    let room = String::from(NO_BREAK).repeat(5);
    let styled = StyledText::new(text + &room).with_highlights(looks);
    let layout = styled.layout().clone();
    let lock = canvas(
        move |_, window, cx| {
            let at = layout.position_for_index(end)?;
            let mut lock = UiIcon::muted("lock", 11.).into_any_element();
            lock.layout_as_root(AvailableSpace::min_size(), window, cx);
            lock.prepaint_at(at + point(px(6.), px(4.)), window, cx);
            Some(lock)
        },
        |_, lock, window, cx| {
            if let Some(mut lock) = lock {
                lock.paint(window, cx);
            }
        },
    );
    words(pal)
        .relative()
        .child(styled)
        .child(lock.absolute().top_0().left_0().size_full())
}

/// The one button of a plan: filled for a session that stopped, quiet for all others.
pub(crate) fn button(
    file: &str,
    b: &PlanButtonProps,
    focus: &FocusHandle,
    pal: &Palette,
    on_action: &UiCallback<Action>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let cb = on_action.clone();
    let (action, enabled) = (b.action.clone(), b.enabled);
    let icon = b.agent.clone().map(|agent| {
        if b.primary {
            ProviderIcon::on_ink(agent, 13.)
        } else {
            ProviderIcon::new(agent, 13.)
        }
    });
    let did_it =
        matches!(&b.action, Action::ChangePlan { ask, .. } if matches!(ask, PlanAsk::DidIt(_)));
    let ring = focus.is_focused(window) && window.last_input_was_keyboard();
    h_flex()
        .id(SharedString::from(format!("plan-button-{file}")))
        .test_support()
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(SharedString::from(b.spoken.clone()))
        .flex_none()
        .h(px(28.))
        .px(px(11.))
        .gap(px(6.))
        .items_center()
        .rounded(brand::RADIUS_CONTROL)
        .text_size(px(12.))
        .when(b.enabled, |el| el.cursor_pointer())
        .when(!b.enabled, |el| el.opacity(0.5))
        .map(|el| {
            if b.primary {
                el.bg(c(pal.ink))
                    .text_color(c(pal.on_ink))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|st| st.opacity(0.88))
            } else {
                el.bg(c(pal.ground))
                    .border_1()
                    .border_color(c(pal.line))
                    .text_color(c(pal.ink))
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|st| st.bg(c(pal.surface_2)))
            }
        })
        .when(ring, |el| el.focus_ring_style(window, cx))
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            if enabled && parts::is_first(ev) {
                cb.emit(action.clone(), window, cx);
            }
        })
        .children(icon)
        .when(did_it, |el| el.child(UiIcon::new("check", 13.)))
        .child(b.label.clone())
        .into_any_element()
}

/// The tool that wrote a plan, with the state of its session.
fn avatar(r: &PlanRowProps, pal: &Palette) -> AnyElement {
    match &r.agent {
        Some(first) => ProviderAvatar::new(
            first.clone(),
            34.,
            r.session_style.as_ref().map(|s| s.tone),
            false,
        )
        .into_any_element(),
        None => div()
            .size(px(34.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(brand::RADIUS_ROW)
            .bg(c(pal.surface_2))
            .child(UiIcon::muted("docs", 16.))
            .into_any_element(),
    }
}

/// The title of a plan and its tags. In a narrow list the title wraps and the tags come below.
fn title_line(r: &PlanRowProps, narrow: bool, pal: &Palette) -> Div {
    let title = div()
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(pal.ink))
        .min_w_0()
        .child(r.title.clone());
    h_flex()
        .gap_x_2()
        .items_center()
        .min_w_0()
        .map(|el| match narrow {
            true => el.flex_wrap().gap_y(px(2.)).child(title),
            false => el.child(title.truncate()),
        })
        .when_some(r.session_style.as_ref(), |el, s| {
            el.child(tag(s.word.clone(), s.tone, pal))
        })
        .when_some(r.provenance.clone(), |el, who| {
            el.child(tag(who, Tone::Wait, pal))
        })
        .when(!narrow && !r.visibility.is_empty(), |el| {
            el.child(
                h_flex()
                    .flex_none()
                    .gap(px(3.))
                    .items_center()
                    .child(UiIcon::muted("lock", 11.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(c(pal.ink_3))
                            .child(r.visibility.clone()),
                    ),
            )
        })
}

/// What a plan waits for, or who works at which step of it. Only the step is cut.
fn second_line(r: &PlanRowProps, narrow: bool, pal: &Palette) -> AnyElement {
    if narrow {
        let private = !r.visibility.is_empty();
        return match &r.narrow {
            None if private => said_with_lock(&r.sentence, pal).into_any_element(),
            None => said(&r.sentence, pal).into_any_element(),
            Some(text) => h_flex()
                .gap_2()
                .items_center()
                .min_w_0()
                .child(words(pal).truncate().child(text.clone()))
                .when(private, |el| el.child(UiIcon::muted("lock", 11.)))
                .into_any_element(),
        };
    }
    let mark = |el: AnyElement| div().flex_none().pt(px(3.75)).child(el);
    h_flex()
        .gap_2()
        .items_start()
        .min_w_0()
        .child(mark(UiIcon::muted("project", 12.).into_any_element()))
        .child(words(pal).flex_none().child(r.project.clone()))
        // Each tool after the first: the plan was handed over to it.
        .children(r.handed_to.iter().map(|a| {
            let tools = h_flex()
                .gap(px(4.))
                .items_center()
                .child(UiIcon::muted("arrow-right", 11.))
                .child(ProviderIcon::muted(a.clone(), 12., true));
            mark(tools.into_any_element())
        }))
        .child(match r.wraps {
            true => said(&r.sentence, pal).flex_1(),
            false => said(&r.sentence, pal).truncate(),
        })
        .into_any_element()
}

/// The lines under a plan begin at the edge of its title: its parts, and what comes after it.
fn under(u: &PlanUnderProps, pal: &Palette) -> Div {
    let arrow = h_flex()
        .w(px(34.))
        .h(px(LINE))
        .flex_none()
        .items_center()
        .justify_end()
        .when(u.arrow, |el| el.child(UiIcon::new("after", 14.)));
    h_flex()
        .py(px(1.25))
        .gap_3()
        .items_start()
        .child(arrow)
        .child(said(&u.words, pal).flex_1())
}

/// How a plan is drawn now, beside what it says.
struct RowLook<'a> {
    keys: &'a RowKeys,
    /// Its menu, when that is open.
    menu: Option<&'a PlanMenuProps>,
    /// Its picker, when that is open.
    picker: Option<AnyElement>,
    narrow: bool,
    dim: bool,
}

/// One plan: who wrote it, its title and where it lives, its steps, and the one next step. "…"
/// stands where the time stands while the row is pointed at or has the focus. The row and the
/// lines under it are one block.
fn row(
    r: &PlanRowProps,
    look: RowLook,
    pal: &Palette,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let RowLook { keys, narrow, .. } = look;
    let (open_cb, open) = (on_action.clone(), r.open.clone());
    let block = SharedString::from(format!("plan-{}", r.file));
    // "…" is always there for a screen reader.
    let shown = r.marked || keys.within;
    let more = r.more.as_ref().map(|m| {
        let more = More {
            file: &r.file,
            props: m,
            menu: look.menu,
            quiet: false,
            focus: &keys.more,
        };
        let more = plan_menu::more(more, on_action, window, cx);
        div()
            .when(!shown, |el| el.opacity(0.))
            .group_hover(block.clone(), |st| st.opacity(1.))
            .child(more)
    });
    let button = r
        .button
        .as_ref()
        .map(|b| button(&r.file, b, &keys.button, pal, on_action, window, cx));
    let button = button.unwrap_or_else(|| UiIcon::muted("chevron-right", 13.).into_any_element());
    let ground = c(if keys.ring { pal.ground } else { pal.surface });
    let side = h_flex().relative().flex_none().items_center();
    let side = if narrow {
        // While the mouse passes, "…" lies over the end of the title and nothing moves. When it
        // stays, it has its own room.
        let more = more.map(|m| match shown {
            true => m,
            false => m
                .absolute()
                .top(px(3.))
                .right(relative(1.))
                .px(px(6.5))
                .bg(ground),
        });
        side.min_h(px(34.)).gap_2().children(more).child(button)
    } else {
        let time = div()
            .whitespace_nowrap()
            .text_size(brand::TEXT_12)
            .text_color(c(pal.ink_3))
            .when(more.is_some(), |el| {
                el.when(shown, |el| el.opacity(0.))
                    .group_hover(block.clone(), |st| st.opacity(0.))
            })
            .child(r.when.clone());
        side.gap_3()
            .when_some(r.progress.as_ref(), |el, p| {
                el.child(PlanBar::new(p.done, p.total, 84., true).ratio_signs(7))
            })
            .child(
                h_flex()
                    .relative()
                    .w(px(112.))
                    .h(px(28.))
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .child(time)
                    .children(more.map(|m| m.absolute().right_0().top_0())),
            )
            .child(h_flex().w(px(98.)).flex_none().justify_end().child(button))
    };
    // Its right edge is that of the row's button.
    let side = side.children(look.picker.map(|picker| {
        // In a narrow list "…" stands in the middle of 34.
        let top = plan_menu::UNDER_MORE + if narrow { 3. } else { 0. };
        plan_menu::under(top, picker, on_action, window)
    }));
    let ink = c(pal.ink);
    let ring = |spread, color| BoxShadow::new(px(0.), px(0.), color).spread_radius(px(spread));
    v_flex()
        .id(block.clone())
        .test_support()
        .track_focus(&keys.row)
        .role(Role::ListItem)
        .aria_label(SharedString::from(r.spoken.clone()))
        .group(block)
        .mx_3()
        .rounded(brand::RADIUS_PANEL)
        .cursor_pointer()
        .when(look.dim, |el| el.opacity(0.6))
        .when(shown, |el| el.bg(ground))
        .hover(|st| st.bg(c(pal.surface)))
        .when(keys.ring, |el| {
            el.shadow(vec![ring(3., ink.opacity(0.5)), ring(1., ink)])
        })
        .on_click(move |ev, window, cx| {
            if parts::is_first(ev) {
                open_cb.emit(open.clone(), window, cx);
            }
        })
        .child(
            h_flex()
                .min_h(px(56.))
                .px_3()
                .py_2()
                .gap_3()
                .map(|el| match narrow {
                    true => el.items_start(),
                    false => el.items_center(),
                })
                .child(avatar(r, pal))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(title_line(r, narrow, pal))
                        .child(second_line(r, narrow, pal)),
                )
                .child(side),
        )
        .when(!r.under.is_empty(), |el| {
            el.child(
                v_flex()
                    .mt(px(-3.25))
                    .px_3()
                    .pb(px(4.))
                    .children(r.under.iter().map(|u| under(u, pal))),
            )
        })
        .into_any_element()
}

/// The heading of a group: how many, and what holds or frees them.
pub(crate) fn group_heading(
    g: &PlanGroupProps,
    narrow: bool,
    dim: bool,
    pal: &Palette,
) -> impl IntoElement + Styled {
    h_flex()
        .id(SharedString::from(format!("plans-group-{}", g.title)))
        .test_support()
        .role(Role::Heading)
        .aria_label(SharedString::from(g.spoken.clone()))
        .when(dim, |el| el.opacity(0.6))
        .px_5()
        .pt_4()
        .pb_1()
        .gap_2()
        .items_baseline()
        .flex_wrap()
        .gap_y_0()
        .when_some(g.agent.clone(), |el, a| {
            el.child(div().self_center().child(ProviderIcon::new(a, 14.)))
        })
        .child(parts::heading(g.title.clone(), pal).flex_none())
        .children(g.count.map(|n| {
            div()
                .flex_none()
                .text_size(brand::TEXT_12)
                .text_color(c(pal.ink_3))
                .child(n.to_string())
        }))
        .when(!g.words.is_empty(), |el| {
            el.child(said(&g.words, pal).when(!narrow, |el| el.ml_1()))
        })
}

/// The room a text takes in the font of the app.
fn width_of(text: &str, window: &Window) -> Pixels {
    let run = TextRun {
        len: text.len(),
        font: font(brand::SANS),
        color: Default::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(
        SharedString::from(text.to_owned()),
        brand::TEXT_12,
        &[run],
        None,
    );
    line.width().ceil()
}

/// What the header says of the list, and the button that leads to the first plan that can
/// start. The button is never left out; before it stands the longest sentence that has room.
pub(crate) fn counts(
    h: &PlansHeaderProps,
    lead: impl Fn(&mut Window, &mut App) + 'static,
    pal: &Palette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if let [one] = &h.sentences[..] {
        return parts::quiet(one.clone(), pal)
            .min_w_0()
            .flex_1()
            .truncate()
            .into_any_element();
    }
    const GAP: f32 = 9.75;
    let button = h.can_start.as_ref().map(|b| {
        let focus = focus_of("plans-can-start", window, cx)
            .tab_index(0)
            .tab_stop(true);
        let ring = focus.is_focused(window) && window.last_input_was_keyboard();
        // The text, the arrow, and what stands around them.
        let width = width_of(&b.label, window) + px(12. + 5. + 2. * 10.);
        let button = h_flex()
            .id("plans-can-start")
            .test_support()
            .track_focus(&focus)
            .role(Role::Button)
            .aria_label(SharedString::from(b.spoken.clone()))
            .flex_none()
            .h(px(28.))
            .px(px(9.))
            .gap(px(5.))
            .items_center()
            .whitespace_nowrap()
            .rounded(brand::RADIUS_CONTROL)
            .bg(c(pal.ground))
            .border_1()
            .border_color(c(pal.line))
            .text_size(brand::TEXT_12)
            .text_color(c(pal.ink))
            .cursor_pointer()
            .hover(|st| st.bg(c(pal.surface_2)))
            .when(ring, |el| el.focus_ring_style(window, cx))
            .on_click(move |_, window, cx| lead(window, cx))
            .child(b.label.clone())
            .child(UiIcon::new("chevron-down", 12.));
        (width, button.into_any_element())
    });
    let needs = button.as_ref().map_or(px(0.), |(width, _)| *width);
    let sentences = h.sentences.iter().map(|s| (width_of(s, window), s.clone()));
    let sentences: Vec<(Pixels, String)> = sentences.collect();
    let quiet = c(pal.ink_2);
    canvas(
        move |place, window, cx| {
            let room = place.size.width - needs - px(if needs > px(0.) { GAP } else { 0. });
            let fits = sentences.into_iter().find(|(width, _)| *width <= room);
            let text = fits.map(|(_, text)| text).filter(|text| !text.is_empty());
            let line = h_flex()
                .h(place.size.height)
                .gap(px(GAP))
                .items_center()
                .children(text.map(|text| {
                    let spoken = SharedString::from(text.clone());
                    div()
                        .id("plans-count")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(spoken)
                        .whitespace_nowrap()
                        .text_size(brand::TEXT_12)
                        .text_color(quiet)
                        .child(text)
                }))
                .children(button.map(|(_, button)| button));
            let mut line = line.into_any_element();
            line.layout_as_root(AvailableSpace::min_size(), window, cx);
            line.prepaint_at(place.origin, window, cx);
            line
        },
        |_, mut line, window, cx| line.paint(window, cx),
    )
    .flex_1()
    .min_w(needs)
    .h(px(28.))
    .into_any_element()
}

/// Under this width of the list, a row has no room for the project, the steps and the time.
const NARROW: f32 = 700.;

/// The width of a list as it was last drawn: the side of the window can be made wider and
/// narrower.
pub(crate) fn list_width(scroll: &ScrollHandle, window: &Window) -> Pixels {
    let drawn = scroll.bounds().size.width;
    match drawn > px(0.) {
        true => drawn,
        false => window.viewport_size().width - crate::shell::SIDE,
    }
}

/// Whether the list has no room for the project, the steps and the time.
fn is_narrow(scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> bool {
    let narrow = list_width(scroll, window) < px(NARROW);
    let scroll = scroll.clone();
    window.defer(cx, move |window, _| {
        if (scroll.bounds().size.width < px(NARROW)) != narrow {
            window.refresh();
        }
    });
    narrow
}

/// Where "N can start" leads: a plan's row, and the heading of its group in the list.
struct Lead {
    file: String,
    row: FocusHandle,
    heading: usize,
}

/// The groups, each a heading and its plans, all as children of the list: it scrolls to one of
/// them by its place.
fn list(
    props: &PlansProps,
    keys: &ListKeys,
    narrow: bool,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> (Vec<AnyElement>, Option<Lead>) {
    let pal = &brand::palette(cx);
    let dim = props.look.stale_since.is_some();
    let (mut menu, mut picker) = (None, None);
    match &props.gesture {
        Some(PlanGestureProps::Menu(m)) => menu = Some(m),
        Some(PlanGestureProps::Picker(p)) => {
            let width = list_width(&keys.scroll, window);
            let open = plan_picker::picker(p, width, slots, on_action, window, cx);
            picker = Some((&p.file, open));
        }
        None => {}
    }
    let free = props.header.can_start.as_ref().map(|b| &b.file);
    let (mut items, mut rows, mut lead, mut stop) = (Vec::new(), Vec::new(), None, None);
    for g in &props.groups {
        let heading = items.len();
        items.push(group_heading(g, narrow, dim, pal).into_any_element());
        for r in &g.rows {
            let at = props.stop.as_ref() == Some(&r.file);
            let label = r.button.as_ref().map(|b| b.label.as_str());
            let row_keys = keys.row(&r.file, label, at, window, cx);
            let ix = items.len();
            if at {
                let from = if ix == heading + 1 { heading } else { ix };
                let file = r.file.clone();
                stop = Some(Stop { file, ix, from });
            }
            if free == Some(&r.file) {
                let (file, row) = (r.file.clone(), row_keys.row.clone());
                lead = Some(Lead { file, row, heading });
            }
            rows.push((r.file.clone(), row_keys.row.clone()));
            let look = RowLook {
                keys: &row_keys,
                menu: menu.filter(|m| m.file == r.file),
                picker: (picker.take_if(|(file, _)| **file == r.file)).map(|(_, open)| open),
                narrow,
                dim,
            };
            items.push(row(r, look, pal, on_action, window, cx));
        }
    }
    items.push(div().h_4().into_any_element());
    keys.follow(stop, rows, on_action, window, cx);
    (items, lead)
}

#[hot_ui::hot_ui]
pub fn render_plans(
    props: &PlansProps,
    covered: bool,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let scroll = parts::search_scroll("plans-search-scroll", &props.search, window, cx);
    let narrow = is_narrow(&scroll, window, cx);
    let keys = ListKeys::of("plans-keys", scroll, covered, window, cx);
    let order = |label: &'static str, o: PlansOrder| {
        let cb = on_action.clone();
        parts::segment(
            SharedString::from(format!("plans-order-{label}")),
            label,
            props.order == o,
            pal,
        )
        .on_click(move |_, window, cx| cb.emit(Action::SetPlansOrder(o), window, cx))
    };
    let empty_action = if props.has_projects {
        Action::OpenNewPlan(None, None)
    } else {
        Action::OpenNewProject
    };
    // The rows, or what stands in their place.
    let mut leads = None;
    let items: Vec<AnyElement> = if props.look.loading {
        vec![parts::loading_rows(4, pal)]
    } else if props.groups.is_empty() && !props.search.trim().is_empty() {
        vec![parts::no_matches(
            "No plans match your search",
            Action::SetPlansSearch(String::new()),
            pal,
            &on_action,
        )]
    } else if let Some(e) = &props.empty {
        let accent = pal.signal(Tone::Ok);
        let empty = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .pb_12()
            .gap_3()
            .child(
                v_flex()
                    .w(px(76.))
                    .h(px(84.))
                    .px_3()
                    .justify_center()
                    .gap_2()
                    .rounded(brand::RADIUS_PANEL)
                    .bg(c(pal.surface))
                    .border_1()
                    .border_color(c(pal.line_strong))
                    .child(div().w(px(28.)).h(px(4.)).rounded_full().bg(c(pal.ink_3)))
                    .children([32., 24., 30.].into_iter().enumerate().map(|(i, width)| {
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(10.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(c(pal.line_strong))
                                    .when(i == 0, |el| {
                                        el.bg(c(accent.mark))
                                            .border_color(c(accent.mark))
                                            .child(UiIcon::on_ink("check", 8.))
                                    }),
                            )
                            .child(
                                div()
                                    .w(px(width))
                                    .h(px(3.))
                                    .rounded_full()
                                    .bg(c(pal.line_strong)),
                            )
                    })),
            )
            .child(parts::title(e.title.clone(), pal).pt_2().text_size(px(19.)))
            .child(
                parts::quiet(e.text.clone(), pal)
                    .text_size(brand::TEXT_13)
                    .line_height(px(20.))
                    .max_w(px(330.))
                    .text_center(),
            )
            .when_some(e.button.clone(), |el, label| {
                el.child(div().pt_1().child(parts::primary(
                    "empty-button",
                    label,
                    empty_action,
                    &on_action,
                )))
            })
            .into_any_element();
        vec![empty]
    } else {
        let (items, lead) = list(props, &keys, narrow, slots, &on_action, window, cx);
        leads = lead;
        items
    };
    let counts = {
        let keys = keys.clone();
        let lead = move |window: &mut Window, cx: &mut App| {
            if let Some(to) = &leads {
                keys.lead(&to.file, &to.row, to.heading, window, cx);
            }
        };
        counts(&props.header, lead, pal, window, cx)
    };
    let undo = props.undo.as_ref();
    let undo = undo.map(|u| crate::now::undo_line(u, pal, &on_action, window, cx));
    v_flex()
        .id("plans")
        .size_full()
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .flex_wrap()
                .child(parts::title("Plans", pal))
                .when(!props.groups.is_empty() || !props.search.is_empty(), |el| {
                    let field = if narrow { 172. } else { 200. };
                    el.child(counts)
                        .child(parts::list_search("plans-search", field, slots, pal))
                        .when(props.has_projects && !props.read_only, |el| {
                            el.child(parts::plain(
                                "plans-new-plan",
                                "+ New plan",
                                Action::OpenNewPlan(None, None),
                                &on_action,
                            ))
                        })
                        .child(
                            parts::segments(pal)
                                .child(order("By status", PlansOrder::ByStatus))
                                .child(order("By provider", PlansOrder::ByProvider))
                                .child(order("By project", PlansOrder::ByProject)),
                        )
                }),
        )
        .children(parts::look_line(&props.look, pal).map(|l| div().px_5().pt_2().child(l)))
        .child(
            div()
                .id("plans-list")
                .test_support()
                .role(Role::List)
                .track_focus(&keys.list)
                .track_scroll(&keys.scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .on_key_down(step_plans(props.gesture.is_some(), &on_action))
                .children(items),
        )
        .children(undo)
        .into_any_element()
}
