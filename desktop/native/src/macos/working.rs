//! Local popover controls never dispatch a session action or close the popover.
use super::*;

const RECENT: &str = "RondunMenuRecent";
const FOLDED: &str = "RondunMenuFolded";
const GROUP_H: f64 = 27.;
const ROW_H: f64 = 25.;
const RECENT_H: f64 = 33.;
pub(super) const BAR_H: f64 = 35.;
pub(super) const CARD_H: f64 = 57.;
pub(super) const TURN_H: f64 = 29.;

fn preference(key: &str) -> Option<bool> {
    // SAFETY: standardUserDefaults returns the process defaults. Missing keys have no object.
    unsafe {
        let prefs: Retained<AnyObject> = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let key = NSString::from_str(key);
        let value: *mut AnyObject = msg_send![&*prefs, objectForKey: &*key];
        (!value.is_null()).then(|| msg_send![&*prefs, boolForKey: &*key])
    }
}

fn save(key: &str, value: bool) {
    // SAFETY: the defaults setter takes a BOOL and an NSString key.
    unsafe {
        let prefs: Retained<AnyObject> = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let _: () = msg_send![&*prefs, setBool: value, forKey: &*NSString::from_str(key)];
    }
}

struct Project<'a> {
    name: &'a str,
    rows: Vec<usize>,
    open: bool,
}

pub(super) struct Layout<'a> {
    cards: Vec<usize>,
    active: Vec<usize>,
    projects: Vec<Project<'a>>,
    recent: bool,
    folded: bool,
}

fn project_key(menu: &Menu, name: &str) -> String {
    format!("RondunMenuProject.{:?}.{name}", menu.active_team)
}

impl<'a> Layout<'a> {
    pub(super) fn new(menu: &'a Menu) -> Self {
        Self::with_preferences(menu, preference)
    }

    pub(super) fn with_preferences(menu: &'a Menu, read: impl Fn(&str) -> Option<bool>) -> Self {
        let mut projects: Vec<Project<'a>> = Vec::new();
        let mut active = Vec::new();
        let mut cards = Vec::new();
        // The model already supplies newest-first order. Keep its original action indices.
        for (idx, row) in menu.rows.iter().enumerate() {
            match row.section {
                MenuSection::Attention | MenuSection::Waiting => cards.push(idx),
                MenuSection::Active => {
                    active.push(idx);
                    let name = row
                        .context
                        .as_ref()
                        .map(|c| c.project.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Other");
                    if let Some(group) = projects.iter_mut().find(|g| g.name == name) {
                        group.rows.push(idx);
                    } else {
                        projects.push(Project {
                            name,
                            rows: vec![idx],
                            open: read(&project_key(menu, name)).unwrap_or(projects.is_empty()),
                        });
                    }
                }
                _ => {}
            }
        }
        Self {
            cards,
            active,
            projects,
            recent: read(RECENT).unwrap_or(false),
            folded: read(FOLDED).unwrap_or(false),
        }
    }

    pub(super) fn change(&self, menu: &Menu, tag: usize) {
        match tag {
            0 => save(FOLDED, !self.folded),
            1 | 2 => save(RECENT, tag == 2),
            n => {
                if let Some(group) = self.projects.get(n - 3) {
                    save(&project_key(menu, group.name), !group.open);
                }
            }
        }
    }

    pub(super) fn cards_height(&self) -> f64 {
        if self.cards.is_empty() {
            0.
        } else if self.folded {
            TURN_H
        } else {
            TURN_H + CARD_H * self.cards.len() as f64
        }
    }

    pub(super) fn bar_height(&self) -> f64 {
        if self.active.is_empty() { 0. } else { BAR_H }
    }

    pub(super) fn list_height(&self) -> f64 {
        if self.recent {
            return RECENT_H * self.active.len() as f64;
        }
        self.projects
            .iter()
            .map(|p| {
                GROUP_H
                    + if p.open {
                        ROW_H * p.rows.len() as f64
                    } else {
                        0.
                    }
            })
            .sum()
    }
}

fn control(parent: &AnyObject, frame: Rect, tag: usize, title: &str, target: &MenuTarget) {
    let button = make_hit_button(frame, tag, title, target);
    // SAFETY: the target implements changeView: and the sender is an NSButton.
    unsafe {
        let _: () = msg_send![&*button, setAction: sel!(changeView:)];
    }
    add_subview(parent, &button);
}

fn heading(parent: &AnyObject, y: f64, name: &str, count: usize, accent: bool) {
    let color = if accent {
        color_accent()
    } else {
        color_secondary()
    };
    add_subview(
        parent,
        &make_label(
            Rect::new(16., y, 65., 16.),
            name,
            &font_system(12., 0.3),
            &color,
            None,
        ),
    );
    add_subview(
        parent,
        &make_box(
            Rect::new(80., y, 28., 16.),
            8.,
            &color_with_alpha(&color, 0.14),
            None,
        ),
    );
    add_subview(
        parent,
        &make_label(
            Rect::new(80., y + 1., 28., 14.),
            &count.to_string(),
            &font_system(10.5, 0.2),
            &color,
            Some(ALIGN_CENTER),
        ),
    );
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

impl Layout<'_> {
    pub(super) fn turn(&self, root: &AnyObject, y: f64, target: &MenuTarget) {
        if self.cards.is_empty() {
            return;
        }
        heading(root, y + 6., "Your turn", self.cards.len(), true);
        disclosure(root, y + 7., !self.folded);
        control(
            root,
            Rect::new(8., y, 340., TURN_H),
            0,
            if self.folded {
                "Show your turn"
            } else {
                "Hide your turn"
            },
            target,
        );
    }

    pub(super) fn bar(&self, root: &AnyObject, y: f64, target: &MenuTarget) {
        if self.active.is_empty() {
            return;
        }
        heading(root, y + 9., "Working", self.active.len(), false);
        add_subview(
            root,
            &make_box(
                Rect::new(213., y + 5., 128., 25.),
                7.,
                &color_with_alpha(&color_label(), 0.06),
                None,
            ),
        );
        for (tag, x, label, selected) in [
            (1, 215., "Projects", !self.recent),
            (2, 277., "Recent", self.recent),
        ] {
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
            control(root, rect, tag, label, target);
        }
    }

    pub(super) fn cards(
        &self,
        doc: &AnyObject,
        menu: &Menu,
        target: &MenuTarget,
        hovers: &mut Vec<Retained<HoverOwner>>,
    ) {
        if self.folded {
            return;
        }
        let mut y = self.cards_height() - TURN_H;
        for &idx in &self.cards {
            y -= CARD_H;
            let row = &menu.rows[idx];
            let rect = Rect::new(8., y + 4., 340., 52.);
            let accent = color_accent();
            let rest = color_with_alpha(&accent, 0.08);
            let bg = make_box(rect, 8., &rest, Some(&color_with_alpha(&accent, 0.18)));
            add_subview(doc, &bg);
            hovers.push(HoverOwner::attach(
                target.mtm(),
                bg,
                rest,
                color_with_alpha(&accent, 0.16),
            ));
            add_provider_avatar(doc, 16., y + 18., row.agent.as_deref(), row.tone);
            let mut meta = Vec::new();
            if let Some(c) = &row.context {
                meta.extend(c.person.as_deref());
                meta.extend(c.reason.as_deref());
                meta.push(&c.project);
                meta.push(&c.age);
            } else {
                meta.push(&row.detail);
            }
            meta.extend(row.plan_badge.as_deref());
            meta.extend(row.provenance.as_deref());
            add_subview(
                doc,
                &make_label(
                    Rect::new(49., y + 31., 207., 15.),
                    &meta.join(" · "),
                    &font_system(11., 0.),
                    &color_secondary(),
                    None,
                ),
            );
            add_subview(
                doc,
                &make_label(
                    Rect::new(49., y + 13., 207., 17.),
                    &row.text,
                    &font_system(12.5, 0.25),
                    &color_label(),
                    None,
                ),
            );
            let action = if row.continue_action.is_some() {
                "Continue"
            } else if row.section == MenuSection::Waiting {
                "Reply"
            } else {
                "Review"
            };
            let tip = format!("{} · {} · {}", action, row.text, row.detail);
            add_subview(doc, &make_hit_button(rect, idx, &tip, target));
            let pill = Rect::new(265., y + 18., 72., 24.);
            add_subview(
                doc,
                &make_box(pill, 6., &color_with_alpha(&accent, 0.15), None),
            );
            add_subview(
                doc,
                &make_label(
                    Rect::new(265., y + 22., 72., 16.),
                    action,
                    &font_system(11.5, 0.3),
                    &accent,
                    Some(ALIGN_CENTER),
                ),
            );
            let tag = if row.continue_action.is_some() {
                idx + CONTINUE_TAG_OFFSET
            } else {
                idx
            };
            add_subview(doc, &make_hit_button(pill, tag, &tip, target));
        }
    }
    pub(super) fn list(
        &self,
        doc: &AnyObject,
        menu: &Menu,
        target: &MenuTarget,
        hovers: &mut Vec<Retained<HoverOwner>>,
        mut y: f64,
    ) -> f64 {
        let mut row = |idx: usize, y: f64| {
            let r = &menu.rows[idx];
            let h = if self.recent { RECENT_H } else { ROW_H };
            let x = if self.recent { 17. } else { 32. };
            let rect = Rect::new(8., y, 340., h);
            let bg = make_box(rect, 6., &color_clear(), None);
            add_subview(doc, &bg);
            hovers.push(HoverOwner::attach(
                target.mtm(),
                bg,
                color_clear(),
                color_surface_hover(),
            ));
            let mid = y + h / 2.;
            if let Some(icon) = r.agent.as_deref().and_then(|a| provider_image(a, 15.)) {
                add_subview(
                    doc,
                    &make_image_view(Rect::new(x, mid - 7.5, 15., 15.), &icon, 1.),
                );
            }
            let mut tags = Vec::new();
            if let Some(c) = &r.context {
                add_subview(
                    doc,
                    &make_label(
                        Rect::new(292., mid - 7., 47., 14.),
                        &c.age,
                        &font_system(11., 0.),
                        &color_secondary(),
                        Some(ALIGN_RIGHT),
                    ),
                );
                tags.extend(c.person.as_deref());
                if self.recent {
                    tags.push(&c.project);
                }
            }
            tags.extend(r.plan_badge.as_deref());
            tags.extend(r.provenance.as_deref());
            let tags = tags.join(" · ");
            let w = if tags.is_empty() {
                0.
            } else {
                (tags.chars().count() as f64 * 6. + 10.).min(116.)
            };
            if w > 0. {
                add_subview(
                    doc,
                    &make_label(
                        Rect::new(288. - w, mid - 7., w, 14.),
                        &tags,
                        &font_system(11., 0.),
                        &color_secondary(),
                        Some(ALIGN_RIGHT),
                    ),
                );
            }
            add_subview(
                doc,
                &make_label(
                    Rect::new(x + 24., mid - 8., 258. - x - w, 16.),
                    &r.text,
                    &font_system(12.5, 0.1),
                    &color_label(),
                    None,
                ),
            );
            add_subview(
                doc,
                &make_hit_button(
                    rect,
                    idx,
                    &format!("{} · {} · {tags}", r.text, r.detail),
                    target,
                ),
            );
        };
        if self.recent {
            for &idx in &self.active {
                y -= RECENT_H;
                row(idx, y);
            }
        } else {
            for (i, p) in self.projects.iter().enumerate() {
                y -= GROUP_H;
                add_subview(doc, &make_divider(y + GROUP_H - 1.));
                let label = format!("{}   {}", p.name, p.rows.len());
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
                add_subview(
                    doc,
                    &make_label(
                        Rect::new(38., y + 5., 274., 17.),
                        &label,
                        &font_system(12.5, 0.3),
                        &color_label(),
                        None,
                    ),
                );
                disclosure(doc, y + 6., p.open);
                control(doc, Rect::new(8., y, 340., GROUP_H), i + 3, &label, target);
                if p.open {
                    for &idx in &p.rows {
                        y -= ROW_H;
                        row(idx, y);
                    }
                }
            }
        }
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_model::menu::MenuSession;

    #[test]
    fn projects_keep_original_actions_and_recent_order() {
        let mut menu = Menu::default();
        for (i, name) in ["Alpha · one", "Beta", "Alpha · one", "Beta"]
            .iter()
            .enumerate()
        {
            menu.rows.push(MenuRow {
                text: "Same title".into(),
                detail: String::new(),
                context: Some(MenuSession {
                    project: name.to_string(),
                    person: None,
                    reason: None,
                    age: "now".into(),
                }),
                tone: None,
                agent: None,
                plan_badge: None,
                provenance: None,
                continue_action: None,
                section: if i == 1 {
                    MenuSection::Waiting
                } else {
                    MenuSection::Active
                },
                action: MenuAction::OpenWork(i.to_string()),
                separated: false,
            });
        }
        let grouped = Layout::with_preferences(&menu, |_| None);
        assert_eq!(grouped.cards, [1]);
        assert_eq!(grouped.projects[0].rows, [0, 2]);
        assert_eq!(grouped.projects[1].rows, [3]);
        assert!(grouped.projects[0].open && !grouped.projects[1].open);
        assert_eq!(grouped.list_height(), 2. * GROUP_H + 2. * ROW_H);
        assert_eq!(grouped.cards_height(), TURN_H + CARD_H);
        let recent = Layout::with_preferences(&menu, |_| Some(true));
        assert_eq!(recent.active, [0, 2, 3]);
        assert_eq!(recent.list_height(), 3. * RECENT_H);
        assert_eq!(recent.cards_height(), TURN_H);
        let expanded =
            Layout::with_preferences(&menu, |k| (k == project_key(&menu, "Beta")).then_some(true));
        assert_eq!(expanded.list_height(), 2. * GROUP_H + 3. * ROW_H);
    }
}
