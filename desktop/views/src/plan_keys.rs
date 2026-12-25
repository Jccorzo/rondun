//! Where the keys are in a list of plans. The list is one stop of Tab: the row of the plan the
//! model names. From there Tab goes to the row's "…", its button, and out of the list. The model
//! says at which plan the keys are; here the focus follows it, and comes back to that row when
//! what had it is gone.

use desktop_model::props::Action;
use gpui_kit::{
    App, Entity, FocusHandle, KeyDownEvent, ScrollHandle, SharedString, Window, point, px,
};

use crate::hot_bridge::UiCallback;

/// Room above and below a row that the keys went to, for its ring.
const ROOM: f32 = 4.;

/// The row of the plan the keys are at.
#[derive(Clone, PartialEq)]
pub(crate) struct Stop {
    pub file: String,
    /// Its place among the children of the list, and the first child that is shown with it: the
    /// heading of its group, when it is the first there.
    pub ix: usize,
    pub from: usize,
}

/// What the list keeps between frames.
struct Kept {
    /// The list itself. Its rows have the focus, not the list.
    list: FocusHandle,
    /// The stop the list was last drawn with.
    stop: Option<Stop>,
    /// The plan a button led to: its ring shows, although the last press was the mouse's.
    led_to: Option<String>,
    /// The plan the model was last told of, whose row the focus went to by Tab or the mouse.
    told: Option<String>,
}

/// A list of plans and its focus.
#[derive(Clone)]
pub(crate) struct ListKeys {
    kept: Entity<Kept>,
    /// A menu or a dialog of the window lies over the list, and the keys are its own.
    covered: bool,
    pub list: FocusHandle,
    pub scroll: ScrollHandle,
}

/// The three stops of Tab in the row of a plan.
pub(crate) struct RowKeys {
    pub row: FocusHandle,
    pub more: FocusHandle,
    pub button: FocusHandle,
    /// The row has the focus itself, and shows it.
    pub ring: bool,
    /// The focus came with the keys and is somewhere in the row.
    pub within: bool,
}

/// The focus of something that is drawn now, by its name. When it isn't drawn any more, the focus
/// is gone with it.
pub(crate) fn focus_of(
    name: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    let kept = window.use_keyed_state(name.into(), cx, |_, cx| cx.focus_handle());
    kept.read(cx).clone()
}

/// Up and Down in a list, from plan to plan. No row moves while a menu or a picker is open.
pub(crate) fn step_plans(
    choosing: bool,
    on_action: &UiCallback<Action>,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    let cb = on_action.clone();
    move |ev, window, cx| {
        let down = match ev.keystroke.key.as_str() {
            "down" => true,
            "up" => false,
            _ => return,
        };
        if !choosing && !ev.keystroke.modifiers.modified() {
            cx.stop_propagation();
            cb.emit(Action::StepPlan { down }, window, cx);
        }
    }
}

impl ListKeys {
    pub fn of(
        id: &'static str,
        scroll: ScrollHandle,
        covered: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> ListKeys {
        let kept = window.use_keyed_state(id, cx, |_, cx| Kept {
            list: cx.focus_handle(),
            stop: None,
            led_to: None,
            told: None,
        });
        ListKeys {
            list: kept.read(cx).list.clone(),
            kept,
            covered,
            scroll,
        }
    }

    /// The stops of a plan's row. When the keys went on to this plan, its row gets the focus from
    /// the one that had it. `button`: the words on its button. The next button of the plan
    /// is another one, which a second press of Return on this one must not reach.
    pub fn row(
        &self,
        file: &str,
        button: Option<&str>,
        stop: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> RowKeys {
        let row = focus_of(format!("plan-row-{file}"), window, cx);
        let before = self.kept.read(cx).stop.as_ref();
        let stepped = stop && before.is_some_and(|b| b.file != file);
        if stepped && self.list.contains_focused(window, cx) && !row.contains_focused(window, cx) {
            row.focus(window, cx);
        }
        let more = focus_of(format!("plan-more-{file}"), window, cx);
        let button = button.unwrap_or_default();
        let button = focus_of(format!("plan-button-{file}-{button}"), window, cx);
        let led = self.kept.read(cx).led_to.as_deref() == Some(file);
        let shown = led || window.last_input_was_keyboard();
        let as_stop = |h: FocusHandle| h.tab_index(0).tab_stop(stop && !self.covered);
        RowKeys {
            ring: shown && row.is_focused(window),
            within: shown && row.contains_focused(window, cx),
            row: as_stop(row),
            more: as_stop(more),
            button: as_stop(button),
        }
    }

    /// Goes to a plan because a button said so: the child `top` of the list comes to its upper
    /// edge, and the plan's ring shows.
    pub fn lead(
        &self,
        file: &str,
        row: &FocusHandle,
        top: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.kept
            .update(cx, |k, _| k.led_to = Some(file.to_owned()));
        if let Some(to) = self.scroll.bounds_for_item(top) {
            let up = self.scroll.bounds().top() - to.top();
            self.scroll.set_offset(point(px(0.), up));
        }
        row.focus(window, cx);
    }

    /// Once this frame is drawn: the focus goes to the plan the keys are at, or the model hears
    /// at which plan the focus is, and the list scrolls there. `rows`: every plan and its row.
    pub fn follow(
        &self,
        stop: Option<Stop>,
        rows: Vec<(String, FocusHandle)>,
        on_action: &UiCallback<Action>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let before = self.kept.read(cx).stop.clone();
        // A plan that moved to another group is followed there by the keys, not by the mouse.
        let was_in_view = before.as_ref().is_some_and(|b| self.is_in_view(b));
        self.kept.update(cx, |k, _| k.stop = stop.clone());
        let at = |file: &String| rows.iter().find(|(f, _)| f == file).map(|(_, row)| row);
        let Some((row, stop)) = stop.and_then(|s| Some((at(&s.file)?.clone(), s))) else {
            return;
        };
        let other = before.as_ref().is_none_or(|b| b.file != stop.file);
        let moved = !other && before.as_ref() != Some(&stop);
        let followed = moved && was_in_view && window.last_input_was_keyboard();
        let (first, keys, cb) = (before.is_none(), self.clone(), on_action.clone());
        window.defer(cx, move |window, cx| {
            // Another frame was drawn since, and the keys are at another plan.
            if keys.kept.read(cx).stop.as_ref() != Some(&stop) {
                return;
            }
            // What had the focus is gone, or it is only what the list stands in.
            let nowhere = window.focused(cx).is_none_or(|focused| {
                !focused.is_rendered(window) || focused.contains(&keys.list, window)
            });
            let mut others = rows.iter().filter(|(file, _)| *file != stop.file);
            let elsewhere = others.find(|(_, row)| row.contains_focused(window, cx));
            let elsewhere = elsewhere.map(|(file, _)| file.clone());
            if keys.covered {
                if keys.list.contains_focused(window, cx) {
                    window.blur(cx);
                }
            } else if nowhere {
                row.focus(window, cx);
            }
            if first || followed || (other && row.contains_focused(window, cx)) {
                keys.reveal(&stop, window);
            }
            if keys.kept.read(cx).told != elsewhere {
                keys.kept.update(cx, |k, _| k.told = elsewhere.clone());
                if let Some(file) = elsewhere {
                    cb.emit(Action::PlanAt(file), window, cx);
                }
            }
        });
    }

    fn is_in_view(&self, stop: &Stop) -> bool {
        let (list, up) = (self.scroll.bounds(), self.scroll.offset().y);
        let row = self.scroll.bounds_for_item(stop.ix);
        row.is_some_and(|r| r.top() + up < list.bottom() && r.bottom() + up > list.top())
    }

    /// Scrolls no further than the row needs.
    fn reveal(&self, stop: &Stop, window: &mut Window) {
        let (list, up) = (self.scroll.bounds(), self.scroll.offset().y);
        let place = |ix| self.scroll.bounds_for_item(ix);
        let (Some(from), Some(row)) = (place(stop.from), place(stop.ix)) else {
            return;
        };
        let room = px(ROOM);
        let highest = list.top() - from.top() + room;
        let lowest = list.bottom() - row.bottom() - room;
        let to = up.min(lowest).max(highest).min(px(0.));
        if to != up {
            self.scroll.set_offset(point(px(0.), to));
            window.refresh();
        }
    }
}
