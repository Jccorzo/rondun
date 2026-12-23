//! Draws the macOS popover into pictures, light and dark, with made-up sessions:
//! `cargo run -p desktop-native --example menu_pictures -- <folder>`.
//!
//! No window and no menu bar item is shown, and no setting is read or written: every scene says
//! how its popover was left.

#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    pictures::draw_all()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("The popover is drawn on macOS only.");
}

#[cfg(target_os = "macos")]
mod pictures {
    use std::io;
    use std::path::PathBuf;

    use desktop_model::clock::Millis;
    use desktop_model::menu::{
        self, Menu, MenuAction, MenuParts, MenuProject, MenuProvider, MenuRow, MenuSection,
        MenuSession, MenuView, WorkingList, with_update,
    };
    use desktop_model::style::Tone;
    use desktop_native::popover::{Area, Offscreen};

    const NOW: Millis = Millis(1_797_163_200_000);

    const TEAM: &str = "Acme";
    const AGENTS: [(&str, &str); 4] = [
        ("claude-code", "Claude Code"),
        ("codex", "Codex"),
        ("antigravity", "Antigravity"),
        ("cursor", "Grok"),
    ];
    const TITLES: [&str; 8] = [
        "Fix the sign-in redirect",
        "Add paging to the orders list",
        "Write the import tests",
        "Move the colours to tokens",
        "Find the slow query",
        "Update the readme",
        "Retry failed uploads",
        "Check the invoice totals",
    ];

    /// One session's row as `desktop_model::menu` makes it.
    struct Session<'a> {
        section: MenuSection,
        title: &'a str,
        project: &'a str,
        /// Minutes since its last event.
        age: i64,
        agent: usize,
        reason: Option<&'a str>,
        /// The teammate whose session it is.
        person: Option<&'a str>,
        plan: Option<&'a str>,
        tag: Option<&'a str>,
        can_continue: bool,
    }

    impl Default for Session<'_> {
        fn default() -> Self {
            Session {
                section: MenuSection::Active,
                title: TITLES[0],
                project: "storefront",
                age: 0,
                agent: 0,
                reason: None,
                person: None,
                plan: None,
                tag: None,
                can_continue: false,
            }
        }
    }

    impl Session<'_> {
        fn row(&self, i: usize) -> MenuRow {
            let (word, name) = AGENTS[self.agent % AGENTS.len()];
            let place = format!("{name} · {}", self.project);
            let place = self
                .person
                .map_or(place.clone(), |p| format!("{p} · {place}"));
            MenuRow {
                text: self.title.into(),
                detail: self
                    .reason
                    .map_or(place.clone(), |r| format!("{r} · {place}")),
                context: Some(MenuSession {
                    project_id: self.project.into(),
                    project: self.project.into(),
                    last_event_at: Millis(NOW.0 - self.age * 60_000),
                    reason: self.reason.map(Into::into),
                }),
                tone: Some(match (self.section, self.can_continue) {
                    (MenuSection::Active, _) => Tone::Ok,
                    (MenuSection::Attention, true) => Tone::Stop,
                    (MenuSection::Quiet | MenuSection::Attention, _) => Tone::Off,
                    _ => Tone::Wait,
                }),
                agent: Some(word.into()),
                plan_badge: self.plan.map(Into::into),
                provenance: match self.person {
                    Some(person) => Some(format!("@{person}")),
                    None => self.tag.map(Into::into),
                },
                continue_action: self
                    .can_continue
                    .then(|| MenuAction::ContinueWork(format!("s{i}"))),
                section: self.section,
                action: MenuAction::OpenWork(format!("s{i}")),
                separated: false,
            }
        }
    }

    /// The menu of these sessions, with the model's own first line, info lines and footer.
    fn menu(sessions: &[Session<'_>]) -> Menu {
        let needs = sessions
            .iter()
            .filter(|s| s.section == MenuSection::Attention)
            .count() as u32;
        let providers = AGENTS
            .iter()
            .map(|(word, name)| MenuProvider {
                word: (*word).into(),
                name: (*name).into(),
                connected: *word != "cursor",
            })
            .collect();
        let parts = MenuParts {
            needs: (needs, 0),
            active_team: Some(TEAM.into()),
            providers,
            ..MenuParts::default()
        };
        let mut menu = menu::menu(&parts);
        if !sessions.is_empty() {
            menu.rows.retain(|r| r.text != "No agent is working");
        }
        for s in sessions.iter().filter(|s| s.section == MenuSection::Active) {
            if menu.projects.iter().all(|p| p.id != s.project) {
                menu.projects.push(MenuProject {
                    id: s.project.into(),
                    name: s.project.into(),
                });
            }
        }
        let at = usize::from(needs > 0);
        let rows = sessions.iter().enumerate().map(|(i, s)| s.row(i));
        menu.rows.splice(at..at, rows);
        menu
    }

    /// `menu` with the popover left like this.
    fn left(mut menu: Menu, list: WorkingList, turn_closed: bool, closed: &[&str]) -> Menu {
        menu.view = MenuView {
            list,
            turn_closed,
            closed: closed.iter().map(|p| (*p).to_owned()).collect(),
        };
        menu
    }

    fn working<'a>(count: usize, projects: &[&'a str]) -> Vec<Session<'a>> {
        const AGES: [i64; 8] = [0, 1, 4, 12, 38, 65, 220, 1560];
        (0..count)
            .map(|i| Session {
                title: TITLES[i % TITLES.len()],
                project: projects[i % projects.len()],
                age: AGES[(i * AGES.len() / count).min(AGES.len() - 1)],
                agent: i,
                plan: (i % 4 == 1).then_some("3/6"),
                tag: (i % 5 == 3).then_some("Cloud"),
                ..Session::default()
            })
            .collect()
    }

    fn two_that_wait<'a>() -> Vec<Session<'a>> {
        vec![
            Session {
                section: MenuSection::Attention,
                title: "Split the checkout form",
                age: 6,
                reason: Some("Stopped: rate limit"),
                can_continue: true,
                ..Session::default()
            },
            Session {
                section: MenuSection::Waiting,
                title: "Name the export columns",
                project: "billing",
                age: 2,
                agent: 1,
                ..Session::default()
            },
        ]
    }

    pub fn draw_all() -> io::Result<()> {
        let folder = std::env::args_os()
            .nth(1)
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("say which folder the pictures go to"))?;
        std::fs::create_dir_all(&folder)?;

        let three = ["storefront", "billing", "docs-site"];
        let mut busy = two_that_wait();
        busy.extend(working(12, &three));
        let mut forty = two_that_wait();
        forty.extend(working(
            40,
            &[
                "storefront",
                "billing",
                "docs-site",
                "mobile",
                "search",
                "infra",
                "reports",
            ],
        ));

        let long_title =
            "Rewrite the retry queue so that a failed upload keeps its place and says why";
        let long_project = "customer-facing-storefront-and-checkout-experience-monorepo";
        let long = vec![
            Session {
                section: MenuSection::Attention,
                title: long_title,
                project: long_project,
                age: 1439,
                reason: Some("Stopped: rate limit"),
                plan: Some("12/24"),
                tag: Some("Cloud"),
                can_continue: true,
                ..Session::default()
            },
            Session {
                section: MenuSection::Waiting,
                title: long_title,
                project: long_project,
                agent: 1,
                ..Session::default()
            },
            Session {
                title: long_title,
                project: long_project,
                age: 1439,
                plan: Some("12/24"),
                tag: Some("Cloud"),
                ..Session::default()
            },
            Session {
                title: long_title,
                project: long_project,
                age: 12,
                agent: 1,
                person: Some("Maximiliana Oyarzún"),
                ..Session::default()
            },
            Session {
                title: long_title,
                project: "docs-site",
                age: 15_060,
                agent: 2,
                ..Session::default()
            },
        ];

        let mut all = two_that_wait();
        all.extend(working(4, &three));
        all.push(Session {
            title: "Read the new contract",
            person: Some("Ana"),
            age: 3,
            ..Session::default()
        });
        for (section, title) in [
            (MenuSection::TheirTurn, "Agree on the button names"),
            (MenuSection::Quiet, "Try the new parser"),
        ] {
            all.push(Session {
                section,
                title,
                age: 120,
                person: (section == MenuSection::TheirTurn).then_some("Ana"),
                ..Session::default()
            });
        }
        let ready = |text: &str, action| MenuRow {
            text: text.into(),
            detail: String::new(),
            context: None,
            tone: None,
            agent: None,
            plan_badge: None,
            provenance: None,
            continue_action: None,
            section: MenuSection::Footer,
            action,
            separated: false,
        };
        let update = vec![
            ready("rondun 9.9.9 is ready", MenuAction::OpenSettings),
            ready("Update", MenuAction::Update),
        ];
        let mut waiting = Vec::new();
        for _ in 0..4 {
            waiting.extend(two_that_wait());
        }
        waiting.extend(working(12, &three));

        let mut files = menu(&working(2, &three));
        files.rows.insert(
            0,
            MenuRow {
                detail: "Open Projects to decide".into(),
                tone: Some(Tone::Warn),
                section: MenuSection::Attention,
                ..ready("Project files need you", MenuAction::OpenFiles)
            },
        );

        // A plan to approve is one of the sessions the icon's number counts.
        let mut plan = vec![Session {
            section: MenuSection::Attention,
            title: "Plan the new export",
            project: "billing",
            age: 1,
            reason: Some("Plan to approve"),
            ..Session::default()
        }];
        plan.extend(working(3, &three));

        // Two teams' projects with the same name, told apart by the team.
        let mut equal = menu(&working(4, &["web-a", "web-b"]));
        for (project, name) in equal
            .projects
            .iter_mut()
            .zip(["web · Acme", "web · Globex"])
        {
            project.name = name.into();
        }
        for c in equal.rows.iter_mut().filter_map(|r| r.context.as_mut()) {
            let project = equal.projects.iter().find(|p| p.id == c.project_id);
            c.project = project.map(|p| p.name.clone()).unwrap_or_default();
        }

        let mut alone = menu(&working(1, &three));
        alone.providers.iter_mut().for_each(|p| p.connected = false);

        use WorkingList::{Projects, Recent};
        let scenes: Vec<(&str, Menu)> = vec![
            ("01-nothing", menu(&[])),
            ("02-one-working", menu(&working(1, &three))),
            ("03-busy-projects", menu(&busy)),
            (
                "04-busy-one-project-closed",
                left(menu(&busy), Projects, false, &["billing"]),
            ),
            (
                "05-busy-projects-all-closed",
                left(menu(&busy), Projects, false, &three),
            ),
            ("06-busy-recent", left(menu(&busy), Recent, false, &[])),
            (
                "07-busy-turn-folded",
                left(menu(&busy), Projects, true, &[]),
            ),
            (
                "08-busy-turn-folded-recent",
                left(menu(&busy), Recent, true, &[]),
            ),
            ("09-forty-projects", menu(&forty)),
            ("10-forty-recent", left(menu(&forty), Recent, false, &[])),
            ("11-long-projects", menu(&long)),
            ("12-long-recent", left(menu(&long), Recent, false, &[])),
            (
                "13-every-section-and-update",
                with_update(menu(&all), update.clone()),
            ),
            ("14-eight-wait", menu(&waiting)),
            ("15-only-two-wait", menu(&two_that_wait())),
            ("16-files-need-you", files),
            ("17-plan-to-approve", menu(&plan)),
            ("18-equal-names", equal.clone()),
            ("19-equal-names-recent", left(equal, Recent, false, &[])),
            ("20-no-provider-connected", alone),
        ];
        let draw = |name: &str, menu: &Menu, scrolled: bool| -> io::Result<()> {
            for (theme, dark) in [("light", false), ("dark", true)] {
                let popover = Offscreen::new(dark)?;
                popover.give(menu, NOW);
                popover.open();
                if scrolled {
                    popover.scroll(Area::Cards, f64::MAX);
                    popover.scroll(Area::List, f64::MAX);
                }
                let path = folder.join(format!("{name}-{theme}.png"));
                std::fs::write(&path, popover.png()?)?;
                println!("{}", path.display());
            }
            Ok(())
        };
        for (name, menu) in &scenes {
            draw(name, menu, false)?;
        }
        draw(
            "21-every-section-scrolled-down",
            &with_update(menu(&all), update),
            true,
        )?;
        Ok(())
    }
}
