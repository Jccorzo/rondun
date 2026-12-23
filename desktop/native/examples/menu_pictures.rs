//! Draws the macOS popover into pictures, light and dark, with made-up sessions:
//! `cargo run -p desktop-native --example menu_pictures -- <folder>`.
//!
//! No window, no menu bar item, and no saved view setting is read or written: every scene says
//! which settings it has.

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
    use std::collections::BTreeMap;
    use std::io;
    use std::path::PathBuf;

    use desktop_model::clock::Offset;
    use desktop_model::menu::{
        Menu, MenuAction, MenuProvider, MenuRow, MenuSection, MenuSession, menu_rich, with_update,
    };
    use desktop_model::style::Tone;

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
        age: &'a str,
        agent: usize,
        reason: Option<&'a str>,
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
                age: "now",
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
                    project: self.project.into(),
                    person: self.person.map(Into::into),
                    age: self.age.into(),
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
                provenance: self.tag.map(Into::into),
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
        let mut menu = menu_rich(
            &[],
            (needs, 0),
            Default::default(),
            Offset(0),
            false,
            Some(TEAM.into()),
            providers,
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        if !sessions.is_empty() {
            menu.rows.retain(|r| r.text != "No agent is working");
        }
        let at = usize::from(needs > 0);
        let rows = sessions.iter().enumerate().map(|(i, s)| s.row(i));
        menu.rows.splice(at..at, rows);
        menu
    }

    fn working<'a>(count: usize, projects: &[&'a str]) -> Vec<Session<'a>> {
        const AGES: [&str; 8] = ["now", "1m", "4m", "12m", "38m", "1h 5m", "3h 40m", "1d 2h"];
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
                age: "6m",
                reason: Some("Stopped: rate limit"),
                can_continue: true,
                ..Session::default()
            },
            Session {
                section: MenuSection::Waiting,
                title: "Name the export columns",
                project: "billing",
                age: "2m",
                agent: 1,
                ..Session::default()
            },
        ]
    }

    const RECENT: &str = "RondunMenuRecent";
    const FOLDED: &str = "RondunMenuFolded";

    fn project(name: &str) -> String {
        format!("RondunMenuProject.{:?}.{name}", Some(TEAM))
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
                age: "23h 59m",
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
                age: "23h 59m",
                plan: Some("12/24"),
                tag: Some("Cloud"),
                ..Session::default()
            },
            Session {
                title: long_title,
                project: long_project,
                age: "12m",
                agent: 1,
                person: Some("Maximiliana Oyarzún"),
                tag: Some("@Maximiliana Oyarzún"),
                ..Session::default()
            },
            Session {
                title: long_title,
                project: "docs-site",
                age: "10d 11h",
                agent: 2,
                ..Session::default()
            },
        ];

        let mut all = two_that_wait();
        all.extend(working(4, &three));
        all.push(Session {
            title: "Read the new contract",
            person: Some("Ana"),
            tag: Some("@Ana"),
            age: "3m",
            ..Session::default()
        });
        for (section, title) in [
            (MenuSection::TheirTurn, "Agree on the button names"),
            (MenuSection::Quiet, "Try the new parser"),
        ] {
            all.push(Session {
                section,
                title,
                age: "2h",
                person: (section == MenuSection::TheirTurn).then_some("Ana"),
                tag: (section == MenuSection::TheirTurn).then_some("@Ana"),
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
                text: "Project files need you".into(),
                detail: "Open Projects to resolve conflicts or folder issues".into(),
                tone: Some(Tone::Warn),
                section: MenuSection::Attention,
                ..ready("", MenuAction::OpenFiles)
            },
        );

        // Each scene: its name, its menu, and the view settings that are on or off.
        let on = |keys: &[&str]| keys.iter().map(|k| ((*k).to_owned(), true)).collect();
        let every_project = three.iter().map(|p| (project(p), true)).collect();
        let no_project = three.iter().map(|p| (project(p), false)).collect();
        let scenes: Vec<(&str, Menu, BTreeMap<String, bool>)> = vec![
            ("01-nothing", menu(&[]), on(&[])),
            ("02-one-working", menu(&working(1, &three)), on(&[])),
            ("03-busy-projects", menu(&busy), on(&[])),
            ("04-busy-projects-all-open", menu(&busy), every_project),
            ("05-busy-projects-all-closed", menu(&busy), no_project),
            ("06-busy-recent", menu(&busy), on(&[RECENT])),
            ("07-busy-turn-folded", menu(&busy), on(&[FOLDED])),
            (
                "08-busy-turn-folded-recent",
                menu(&busy),
                on(&[FOLDED, RECENT]),
            ),
            ("09-forty-projects", menu(&forty), on(&[])),
            ("10-forty-recent", menu(&forty), on(&[RECENT])),
            ("11-long-projects", menu(&long), on(&[])),
            ("12-long-recent", menu(&long), on(&[RECENT])),
            (
                "13-every-section-and-update",
                with_update(menu(&all), update),
                on(&[]),
            ),
            ("14-eight-wait", menu(&waiting), on(&[])),
            ("15-only-two-wait", menu(&two_that_wait()), on(&[])),
            ("16-files-need-you", files, on(&[])),
        ];
        for (name, menu, settings) in &scenes {
            for (theme, dark) in [("light", false), ("dark", true)] {
                let png = desktop_native::draw_menu(menu, |k| settings.get(k).copied(), dark)?;
                let path = folder.join(format!("{name}-{theme}.png"));
                std::fs::write(&path, png)?;
                println!("{}", path.display());
            }
        }
        Ok(())
    }
}
