//! The window frame: the logo and the product's name, the three sections, the connection
//! banner, the screen, and the footer.

use desktop_model::app::Section;
use desktop_model::props::{Action, ShellProps};
use desktop_model::style::Tone;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::Logo;

#[hot_ui::hot_ui]
pub fn render_shell(
    props: &ShellProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let tabs = [
        ("Now", Section::Now, Action::ShowNow, props.needs_you),
        ("History", Section::History, Action::ShowHistory, 0),
        ("Files", Section::Files, Action::ShowFiles, 0),
        ("Tools", Section::Tools, Action::ShowTools, 0),
    ];
    let bar = h_flex()
        .h(px(44.))
        .px_4()
        .gap_2()
        .items_center()
        .bg(c(pal.surface))
        .border_b_1()
        .border_color(c(pal.line))
        .child(Logo::new(18.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.ink))
                .child(props.product.clone()),
        )
        .child(div().flex_1())
        .when(props.show_tabs, |el| {
            el.children(tabs.into_iter().map(|(label, section, action, count)| {
                let selected = props.section == section;
                let cb = on_action.clone();
                let spoken: SharedString = if count > 0 {
                    format!("{label}, {count} need you").into()
                } else {
                    label.into()
                };
                h_flex()
                    .id(SharedString::from(format!("tab-{label}")))
                    .test_support()
                    .role(Role::Tab)
                    .aria_label(spoken)
                    .h_full()
                    .px_3()
                    .gap_1()
                    .items_center()
                    .cursor_pointer()
                    .border_b_2()
                    .border_color(if selected { c(pal.ink) } else { c(pal.surface) })
                    .text_color(if selected { c(pal.ink) } else { c(pal.ink_2) })
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .hover(|s| s.text_color(c(pal.ink)))
                    .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
                    .child(label)
                    .when(count > 0, |el| {
                        let s = pal.signal(Tone::Stop);
                        el.child(
                            div()
                                .px(px(5.))
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(s.wash))
                                .text_color(c(s.text))
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(count.to_string()),
                        )
                    })
            }))
        });
    let screen = slots.try_take("screen").unwrap_or_else(parts::nothing);
    v_flex()
        .size_full()
        .bg(c(pal.ground))
        .text_color(c(pal.ink))
        .font_family(brand::SANS)
        .text_size(brand::TEXT_13)
        .child(bar)
        .when_some(props.banner.clone(), |el, text| {
            el.child(
                div()
                    .px_4()
                    .pt_3()
                    .child(parts::banner("connection", &text, Tone::Wait, pal)),
            )
        })
        .child(div().flex_1().min_h_0().child(screen))
        .child(
            h_flex()
                .h(px(28.))
                .px_4()
                .items_center()
                .bg(c(pal.surface))
                .border_t_1()
                .border_color(c(pal.line))
                .text_size(brand::TEXT_12)
                .text_color(c(pal.ink_3))
                .child(props.footer.clone()),
        )
        .into_any_element()
}
