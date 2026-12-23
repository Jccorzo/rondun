//! Your turn and Working, the two parts of the popover that the person can fold and switch. What
//! is open comes with the menu ([`desktop_model::menu::MenuView`]); a click on one of these
//! controls only asks for a change of it and never opens a session or closes the popover.
use super::*;
use desktop_model::menu::{MenuProject, ViewChange, WorkingList};

const GROUP_H: f64 = 27.;
const ROW_H: f64 = 25.;
const RECENT_H: f64 = 33.;
const BAR_H: f64 = 35.;
pub(super) const CARD_H: f64 = 57.;
pub(super) const TURN_H: f64 = 29.;

/// The right edge of everything in a row, and the column of its age: wide enough for "23h 59m".
const ROW_RIGHT: f64 = 339.;
const AGE_W: f64 = 54.;
/// The first thing beside a title may always take this much of its row.
const TAGS_W: f64 = 60.;

struct Project<'a> {
    project: &'a MenuProject,
    rows: Vec<usize>,
    open: bool,
}

/// The rows of the menu by where they are drawn, as indexes, in the menu's own order.
pub(super) struct Layout<'a> {
    menu: &'a Menu,
    cards: Vec<usize>,
    active: Vec<usize>,
    projects: Vec<Project<'a>>,
}

impl<'a> Layout<'a> {
    pub(super) fn new(menu: &'a Menu) -> Self {
        let of = |wanted: &[MenuSection]| -> Vec<usize> {
            let rows = menu.rows.iter().enumerate();
            rows.filter(|(_, r)| wanted.contains(&r.section))
                .map(|(i, _)| i)
                .collect()
        };
        let active = of(&[MenuSection::Active]);
        let projects = menu
            .projects
            .iter()
            .map(|project| Project {
                project,
                rows: active
                    .iter()
                    .copied()
                    .filter(|i| {
                        let context = menu.rows[*i].context.as_ref();
                        context.is_some_and(|c| c.project_id == project.id)
                    })
                    .collect(),
                open: menu.view.is_open(&project.id),
            })
            .collect();
        Self {
            menu,
            cards: of(&[MenuSection::Attention, MenuSection::Waiting]),
            active,
            projects,
        }
    }

    fn recent(&self) -> bool {
        self.menu.view.list == WorkingList::Recent
    }

    /// The cards that show, one height each; none while Your turn is folded.
    pub(super) fn card_heights(&self) -> Vec<f64> {
        if self.menu.view.turn_closed {
            Vec::new()
        } else {
            vec![CARD_H; self.cards.len()]
        }
    }

    pub(super) fn turn_height(&self) -> f64 {
        if self.cards.is_empty() { 0. } else { TURN_H }
    }

    pub(super) fn bar_height(&self) -> f64 {
        if self.active.is_empty() { 0. } else { BAR_H }
    }

    /// The working rows and the headings of their projects, one height each.
    pub(super) fn row_heights(&self) -> Vec<f64> {
        if self.recent() {
            return vec![RECENT_H; self.active.len()];
        }
        let mut out = Vec::new();
        for p in &self.projects {
            out.push(GROUP_H);
            if p.open {
                out.extend(p.rows.iter().map(|_| ROW_H));
            }
        }
        out
    }
}

/// A heading and its count. Returns where the count ends.
fn heading(parent: &AnyObject, y: f64, name: &str, count: usize, tint: &AnyObject) -> f64 {
    add_subview(
        parent,
        &make_label(
            Rect::new(16., y, 65., 16.),
            name,
            &font_system(12., 0.3),
            &color_label(),
            None,
        ),
    );
    add_subview(
        parent,
        &make_box(Rect::new(80., y, 28., 16.), 8., tint, None),
    );
    add_subview(
        parent,
        &make_label(
            Rect::new(80., y + 1., 28., 14.),
            &count.to_string(),
            &font_system(10.5, 0.2),
            &color_label(),
            Some(ALIGN_CENTER),
        ),
    );
    108.
}

fn disclosure(parent: &AnyObject, y: f64, open: bool) {
    add_subview(
        parent,
        &make_label(
            Rect::new(318., y, 24., 17.),
            if open { "⌄" } else { "›" },
            &font_system(14., 0.2),
            &color_secondary(),
            Some(ALIGN_CENTER),
        ),
    );
}

/// "1 session", "3 sessions".
fn sessions(n: usize) -> String {
    match n {
        1 => "1 session".into(),
        n => format!("{n} sessions"),
    }
}

fn open_word(open: bool) -> &'static str {
    if open { "open" } else { "closed" }
}

/// What a row says beside its title, in the order it matters: the project in the list that has no
/// project headings, whose session it is or where it runs, and its plan's steps.
fn tags(row: &MenuRow, with_project: bool) -> Vec<&str> {
    let project = row.context.as_ref().filter(|_| with_project);
    let mut out: Vec<&str> = project.map(|c| c.project.as_str()).into_iter().collect();
    out.extend(row.provenance.as_deref());
    out.extend(row.plan_badge.as_deref());
    out
}

/// The label of as many `tags` as fit whole in `room`, what the title leaves, and its width. The
/// first is always there: it may take [`TAGS_W`] from the title, and is cut short beyond that.
fn tags_label(tags: &[&str], room: f64) -> Option<(Retained<AnyObject>, f64)> {
    let label = |n: usize| {
        let label = make_label(
            Rect::new(0., 0., 0., 14.),
            &tags[..n].join(" · "),
            &font_system(11., 0.),
            &color_secondary(),
            Some(ALIGN_RIGHT),
        );
        let width = natural_width(&label);
        (label, width)
    };
    if tags.is_empty() {
        return None;
    }
    (2..=tags.len())
        .rev()
        .map(label)
        .find(|(_, w)| *w <= room)
        .or_else(|| {
            let (first, w) = label(1);
            Some((first, w.min(room.max(TAGS_W))))
        })
}

impl Layout<'_> {
    pub(super) fn turn(&self, page: &mut Page<'_>, root: &AnyObject, y: f64) {
        if self.cards.is_empty() {
            return;
        }
        let open = !self.menu.view.turn_closed;
        let tint = color_with_alpha(&color_accent(), 0.2);
        let x = heading(root, y + 6., "Your turn", self.cards.len(), &tint);
        // Your turn holds more than the number beside the icon counts: say what that is.
        let counted = self
            .menu
            .rows
            .iter()
            .find(|r| r.section == MenuSection::Headline)
            .map(|r| r.text.as_str());
        if let Some(text) = counted {
            add_subview(
                root,
                &make_label(
                    Rect::new(x + 6., y + 7., 318. - x - 6., 15.),
                    text,
                    &font_system(11., 0.),
                    &color_secondary(),
                    None,
                ),
            );
        }
        disclosure(root, y + 7., open);
        let mut name = vec![
            "Your turn".to_owned(),
            format!("{} waiting", self.cards.len()),
        ];
        name.extend(counted.map(str::to_owned));
        name.push(open_word(open).to_owned());
        page.button(
            root,
            Rect::new(8., y, 340., TURN_H),
            &name.join(", "),
            if open {
                "Hide your turn"
            } else {
                "Show your turn"
            },
            &MenuAction::View(ViewChange::Turn { open: !open }),
        );
    }

    pub(super) fn bar(&self, page: &mut Page<'_>, root: &AnyObject, y: f64) {
        if self.active.is_empty() {
            return;
        }
        let tint = color_with_alpha(&color_secondary(), 0.14);
        heading(root, y + 9., "Working", self.active.len(), &tint);
        add_subview(
            root,
            &make_box(
                Rect::new(213., y + 5., 128., 25.),
                7.,
                &color_with_alpha(&color_label(), 0.06),
                None,
            ),
        );
        for (list, x, label, tip) in [
            (
                WorkingList::Projects,
                215.,
                "Projects",
                "Working sessions by project",
            ),
            (
                WorkingList::Recent,
                277.,
                "Recent",
                "Working sessions, newest first",
            ),
        ] {
            let selected = self.menu.view.list == list;
            let rect = Rect::new(x, y + 7., 62., 21.);
            if selected {
                add_subview(
                    root,
                    &make_box(rect, 5., &color_with_alpha(&color_label(), 0.14), None),
                );
            }
            let color = if selected {
                color_label()
            } else {
                color_secondary()
            };
            add_subview(
                root,
                &make_label(
                    Rect::new(x, y + 10., 62., 15.),
                    label,
                    &font_system(11., 0.2),
                    &color,
                    Some(ALIGN_CENTER),
                ),
            );
            let button = page.button(
                root,
                rect,
                label,
                tip,
                &MenuAction::View(ViewChange::List(list)),
            );
            say_selected(&button, selected);
        }
    }

    /// The cards of Your turn, the first with its top at `y`.
    pub(super) fn cards(&self, page: &mut Page<'_>, doc: &AnyObject, mut y: f64) {
        for &idx in &self.cards {
            y -= CARD_H;
            let row = &self.menu.rows[idx];
            let rect = Rect::new(8., y + 4., 340., 52.);
            let accent = color_accent();
            let rest = color_with_alpha(&accent, 0.08);
            let bg = make_box(rect, 8., &rest, Some(&color_with_alpha(&accent, 0.18)));
            add_subview(doc, &bg);
            page.hover(bg, rest, color_with_alpha(&accent, 0.16));
            add_provider_avatar(doc, 16., y + 18., row.agent.as_deref(), row.tone);

            const TEXT_W: f64 = 207.;
            let mut meta: Vec<&str> = Vec::new();
            meta.extend(row.context.as_ref().and_then(|c| c.reason.as_deref()));
            if row.context.is_some() {
                meta.extend(tags(row, true));
            } else {
                meta.push(&row.detail);
            }
            let meta = make_label(
                Rect::new(0., 0., 0., 0.),
                &meta.join(" · "),
                &font_system(11., 0.),
                &color_secondary(),
                None,
            );
            // The age keeps its place whatever the line before it says.
            let mut meta_w = natural_width(&meta);
            if row.context.is_some() {
                let age = make_label(
                    Rect::new(0., 0., 0., 0.),
                    "",
                    &font_system(11., 0.),
                    &color_secondary(),
                    None,
                );
                page.age(&age, idx, "· ");
                let age_w = natural_width(&age);
                meta_w = meta_w.min(TEXT_W - age_w);
                set_frame(&age, Rect::new(49. + meta_w, y + 31., TEXT_W - meta_w, 15.));
                add_subview(doc, &age);
            }
            set_frame(&meta, Rect::new(49., y + 31., meta_w.min(TEXT_W), 15.));
            add_subview(doc, &meta);
            add_subview(
                doc,
                &make_label(
                    Rect::new(49., y + 13., TEXT_W, 17.),
                    &row.text,
                    &font_system(12.5, 0.25),
                    &color_label(),
                    None,
                ),
            );

            let does = if row.continue_action.is_some() {
                "Continue"
            } else if row.section == MenuSection::Waiting {
                "Reply"
            } else {
                "Review"
            };
            let pill = Rect::new(265., y + 18., 72., 24.);
            add_subview(
                doc,
                &make_box(pill, 6., &color_with_alpha(&accent, 0.22), None),
            );
            add_subview(
                doc,
                &make_label(
                    Rect::new(265., y + 22., 72., 16.),
                    does,
                    &font_system(11.5, 0.3),
                    &color_label(),
                    Some(ALIGN_CENTER),
                ),
            );
            // The whole card opens the session. Its button is a control of its own only when it
            // does something else.
            let opens = if row.continue_action.is_some() {
                "Open"
            } else {
                does
            };
            let name = format!("{opens} · {} · {}", row.text, row.detail);
            page.button(doc, rect, &name, &name, &row.action);
            if let Some(action) = &row.continue_action {
                let name = format!("{does} · {}", row.text);
                page.button(doc, pill, &name, &name, action);
            }
        }
    }

    /// The working sessions, the first row with its top at `y`. Returns where the last one ends.
    pub(super) fn list(&self, page: &mut Page<'_>, doc: &AnyObject, mut y: f64) -> f64 {
        if self.recent() {
            for &idx in &self.active {
                y -= RECENT_H;
                self.row(page, doc, idx, y);
            }
            return y;
        }
        for p in &self.projects {
            y -= GROUP_H;
            add_subview(doc, &make_divider(y + GROUP_H - 1.));
            // SAFETY: AppKit returns a template symbol, or nil for an unavailable name.
            let folder: Option<Retained<AnyObject>> = unsafe {
                msg_send![class!(NSImage), imageWithSystemSymbolName:&*NSString::from_str("folder"), accessibilityDescription:std::ptr::null::<AnyObject>()]
            };
            if let Some(image) = folder {
                add_subview(
                    doc,
                    &make_image_view(Rect::new(16., y + 6., 15., 15.), &image, 0.8),
                );
            }
            // The count follows the name and is never cut away by it.
            let count = make_label(
                Rect::new(0., 0., 0., 0.),
                &p.rows.len().to_string(),
                &font_system(12.5, 0.3),
                &color_label(),
                None,
            );
            let name = make_label(
                Rect::new(0., 0., 0., 0.),
                &p.project.name,
                &font_system(12.5, 0.3),
                &color_label(),
                None,
            );
            const NAME_X: f64 = 38.;
            const GAP: f64 = 7.;
            let count_w = natural_width(&count);
            let name_w = natural_width(&name).min(314. - NAME_X - GAP - count_w);
            set_frame(&name, Rect::new(NAME_X, y + 5., name_w, 17.));
            set_frame(
                &count,
                Rect::new(NAME_X + name_w + GAP, y + 5., count_w, 17.),
            );
            add_subview(doc, &name);
            add_subview(doc, &count);
            disclosure(doc, y + 6., p.open);
            let name = &p.project.name;
            page.button(
                doc,
                Rect::new(8., y, 340., GROUP_H),
                &format!("{name}, {}, {}", sessions(p.rows.len()), open_word(p.open)),
                &if p.open {
                    format!("Hide the sessions of {name}")
                } else {
                    format!("Show the sessions of {name}")
                },
                &MenuAction::View(ViewChange::Project {
                    id: p.project.id.clone(),
                    open: !p.open,
                }),
            );
            if p.open {
                for &idx in &p.rows {
                    y -= ROW_H;
                    self.row(page, doc, idx, y);
                }
            }
        }
        y
    }

    fn row(&self, page: &mut Page<'_>, doc: &AnyObject, idx: usize, y: f64) {
        let r = &self.menu.rows[idx];
        let recent = self.recent();
        let h = if recent { RECENT_H } else { ROW_H };
        let x = if recent { 17. } else { 32. };
        let rect = Rect::new(8., y, 340., h);
        let bg = make_box(rect, 6., &color_clear(), None);
        add_subview(doc, &bg);
        page.hover(bg, color_clear(), color_surface_hover());
        let mid = y + h / 2.;
        if let Some(icon) = r.agent.as_deref().and_then(|a| provider_image(a, 15.)) {
            add_subview(
                doc,
                &make_image_view(Rect::new(x, mid - 7.5, 15., 15.), &icon, 1.),
            );
        }
        let age = make_label(
            Rect::new(ROW_RIGHT - AGE_W, mid - 7., AGE_W, 14.),
            "",
            &font_system(11., 0.),
            &color_secondary(),
            Some(ALIGN_RIGHT),
        );
        page.age(&age, idx, "");
        add_subview(doc, &age);

        // The title goes first; what stands beside it gets the rest.
        let title = make_label(
            Rect::new(0., 0., 0., 0.),
            &r.text,
            &font_system(12.5, 0.1),
            &color_label(),
            None,
        );
        let left = x + 24.;
        let right = ROW_RIGHT - AGE_W - 4.;
        const GAP: f64 = 6.;
        let rest = right - left - GAP - natural_width(&title);
        let tags = tags(r, recent);
        let mut title_right = right;
        if let Some((label, w)) = tags_label(&tags, rest) {
            set_frame(&label, Rect::new(right - w, mid - 7., w, 14.));
            add_subview(doc, &label);
            title_right -= w + GAP;
        }
        set_frame(&title, Rect::new(left, mid - 8., title_right - left, 16.));
        add_subview(doc, &title);

        let mut name = vec![r.text.as_str(), r.detail.as_str()];
        name.extend(tags.iter().filter(|t| !r.detail.contains(**t)));
        let name = name.join(" · ");
        page.button(doc, rect, &name, &name, &r.action);
    }
}
