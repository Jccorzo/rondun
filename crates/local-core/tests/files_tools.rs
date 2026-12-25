//! The four project file tools through the MCP server, answered from the store and the folder
//! with no core running (plan 07, 4.4 and 11.3).

use api::Word;

use local_core::mcp::Mcp;
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::project_file::VersionSource;
use rules::session::{Agent, HookEvent};
use serde_json::{Value, json};
use std::path::PathBuf;
use store::Store;
use testkit::server::new_id;

const T0: Millis = Millis(1_800_000_000_000);

fn now() -> Millis {
    T0
}

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Setup {
    _home: Temp,
    local: StoreLocal,
    folders: platform::Folders,
}

impl Setup {
    fn new() -> Setup {
        let root = std::env::temp_dir().join(format!("as-files-tools-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let vars = platform::Vars {
            rondun_home: Some(root.clone()),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        let store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let local = StoreLocal::new(store, now);
        local.keep_files_in(folders.clone());
        Setup {
            _home: Temp(root),
            local,
            folders,
        }
    }

    /// A session started in a repository of this machine; its handle.
    fn session(&self, repository: &str, conversation: &str) -> String {
        let event = store::Event {
            root_key: format!("path:/work/{repository}"),
            repository_name: repository.into(),
            agent: Word(Agent::ClaudeCode),
            external_id: conversation.into(),
            parent_id: None,
            event: Word(HookEvent::Start),
            reason: None,
            attended: None,
            at: T0.0,
            seq: 1,
            paths: vec![],
            tool_digests: vec![],
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: Some(format!("/work/{repository}")),
            limit_resets_at: None,
            tool: None,
        };
        let answer = self
            .local
            .with(|s, now| s.apply_event(&event, now))
            .unwrap();
        answer.session.expect("a session").handle
    }

    fn call(&self, tool: &str, args: Value) -> Result<(u16, Value), String> {
        let mcp = Mcp {
            api: &self.local,
            now,
            new_id,
            folder: None,
        };
        mcp.call(tool, args)
    }

    fn ok(&self, tool: &str, args: Value) -> Value {
        let (status, body) = self.call(tool, args).unwrap();
        assert_eq!(status, 200, "{tool}: {body}");
        body
    }

    fn project(&self, repository: &str) -> store::ProjectRow {
        self.local
            .try_with(|s, now| {
                let r = s
                    .repository_by_key(&format!("path:/work/{repository}"), now)
                    .unwrap()
                    .unwrap();
                s.project_of(&r.id).unwrap().unwrap()
            })
            .unwrap()
    }

    fn folder_of(&self, repository: &str) -> PathBuf {
        local_core::files::folder_of(&self.folders, &self.project(repository))
    }
}

#[test]
fn the_tools_list_read_and_write_a_file_in_the_repositorys_project() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    // The project is made at first use; nothing in it yet.
    let list = s.ok("sync_files_list", json!({"session": h}));
    assert_eq!(list["project"]["name"], "shop");
    assert_eq!(list["files"], json!([]));
    let w = s.ok(
        "sync_file_write",
        json!({"session": h, "path": "personal/plans/rollout.md", "text": "# Plan\n"}),
    );
    assert_eq!(w["created"], true);
    assert_eq!(w["file"]["visibility"], "personal");
    let folder = s.folder_of("shop");
    assert_eq!(
        std::fs::read_to_string(folder.join("personal/plans/rollout.md")).unwrap(),
        "# Plan\n"
    );
    let r = s.ok(
        "sync_file_read",
        json!({"session": h, "path": "personal/plans/rollout.md"}),
    );
    assert_eq!(r["text"], "# Plan\n");
    let seen = r["file"]["seen"].as_str().unwrap().to_owned();
    let w2 = s.ok(
        "sync_file_write",
        json!({"session": h, "path": "personal/plans/rollout.md", "text": "# Plan\n- step\n", "seen": seen}),
    );
    assert_eq!(w2["created"], false);
    let hist = s.ok(
        "sync_file_history",
        json!({"session": h, "path": "personal/plans/rollout.md", "version": 1}),
    );
    assert_eq!(hist["versions"].as_array().unwrap().len(), 2);
    assert_eq!(hist["versions"][0]["made_by"], "tool");
    assert_eq!(hist["text"], "# Plan\n");
    let list = s.ok(
        "sync_files_list",
        json!({"session": h, "prefix": "personal/"}),
    );
    assert_eq!(list["files"].as_array().unwrap().len(), 1);
    assert_eq!(list["folder"].as_str().unwrap(), folder.to_string_lossy());
}

#[test]
fn a_write_without_the_seen_content_is_refused_and_writes_nothing() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    s.ok(
        "sync_file_write",
        json!({"session": h, "path": "notes.md", "text": "one"}),
    );
    let (status, body) = s
        .call(
            "sync_file_write",
            json!({"session": h, "path": "notes.md", "text": "two"}),
        )
        .unwrap();
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "stale");
    // A person edits the file: the agent's `seen` is old now.
    let folder = s.folder_of("shop");
    let r = s.ok("sync_file_read", json!({"session": h, "path": "notes.md"}));
    std::fs::write(folder.join("notes.md"), "a person's edit").unwrap();
    let (status, _) = s
        .call(
            "sync_file_write",
            json!({"session": h, "path": "notes.md", "text": "three", "seen": r["file"]["seen"]}),
        )
        .unwrap();
    assert_eq!(status, 409);
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        "a person's edit"
    );
    // No conflict copy, nothing else in the folder.
    let names: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".rondun-project")
        .collect();
    assert_eq!(names, ["notes.md"]);
}

#[test]
fn a_write_through_a_shortcut_is_refused() {
    let s = Setup::new();
    let shop = s.session("shop", "c1");
    let brand = s.session("brand", "c2");
    s.ok(
        "sync_file_write",
        json!({"session": brand, "path": "design/logo.md", "text": "brand's"}),
    );
    // A shortcut from shop into brand's design/.
    s.local.with(|st, now| {
        let shop_repo = st
            .repository_by_key("path:/work/shop", now)
            .unwrap()
            .unwrap();
        let brand_repo = st
            .repository_by_key("path:/work/brand", now)
            .unwrap()
            .unwrap();
        let brand_project = st.project_of(&brand_repo.id).unwrap().unwrap();
        st.put_shortcut(&new_id(), &shop_repo.id, &brand_project.id, "design/")
            .unwrap();
    });
    // It can be read through the shortcut.
    let r = s.ok(
        "sync_file_read",
        json!({"session": shop, "path": "design/logo.md", "project": "brand"}),
    );
    assert_eq!(r["text"], "brand's");
    assert_eq!(r["file"]["read_only"], true);
    let (status, body) = s
        .call(
            "sync_file_write",
            json!({"session": shop, "project": "brand", "path": "design/logo.md", "text": "mine"}),
        )
        .unwrap();
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["error"]["code"], "not_allowed");
    assert_eq!(
        body["error"]["message"],
        "A shortcut is read only. Write in this repository's project."
    );
    // Nothing written in either project.
    assert_eq!(
        std::fs::read_to_string(s.folder_of("brand").join("design/logo.md")).unwrap(),
        "brand's"
    );
    assert!(!s.folder_of("shop").join("design/logo.md").exists());
    // A key the tool doesn't know is refused, never dropped.
    assert!(
        s.call(
            "sync_file_write",
            json!({"session": shop, "projekt": "brand", "path": "design/logo.md", "text": "x"}),
        )
        .is_err()
    );
    assert!(!s.folder_of("shop").join("design/logo.md").exists());
}

#[test]
fn the_tools_work_while_the_core_is_down() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    // No core: nothing listens on its address.
    assert!(platform::socket::connect_blocking(s.folders.core_address()).is_err());
    s.ok(
        "sync_file_write",
        json!({"session": h, "path": "plans/next.md", "text": "next"}),
    );
    // The change waits in the store for the core.
    let pending = s
        .local
        .try_with(|st, now| {
            let r = st
                .repository_by_key("path:/work/shop", now)
                .unwrap()
                .unwrap();
            let p = st.project_of(&r.id).unwrap().unwrap();
            st.file_at(&p.id, "plans/next.md").unwrap().unwrap().sync
        })
        .unwrap();
    assert_eq!(pending, rules::project_file::FileSync::Pending);
}

#[test]
fn a_binary_file_is_not_read_as_text() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    s.ok("sync_files_list", json!({"session": h}));
    let folder = s.folder_of("shop");
    std::fs::write(
        folder.join("logo.png"),
        [0x89, b'P', b'N', b'G', 0xff, 0xfe],
    )
    .unwrap();
    // The scan records it (as the core would).
    s.local.with(|st, now| {
        let r = st
            .repository_by_key("path:/work/shop", now)
            .unwrap()
            .unwrap();
        let p = st.project_of(&r.id).unwrap().unwrap();
        let bytes = std::fs::read(folder.join("logo.png")).unwrap();
        let sha = local_core::files::blobs::Blobs::new(&s.folders)
            .put(&bytes)
            .unwrap();
        st.record_change(
            &store::DiskChange {
                project: p.id,
                path: "logo.png".into(),
                new_id: new_id(),
                content: Some(store::DiskStat {
                    sha256: Some(sha),
                    size: bytes.len() as i64,
                    mtime_ns: 1,
                    executable: false,
                }),
                seen: None,
                made_by: rules::project_file::VersionSource::Folder,
                session: None,
            },
            now,
        )
        .unwrap();
    });
    // Not an error: what the file is, in place of its text.
    let (status, body) = s
        .call("sync_file_read", json!({"session": h, "path": "logo.png"}))
        .unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], "");
    assert_eq!(body["not_text"]["kind"], "other");
    assert_eq!(
        body["not_text"]["line"],
        "This file isn't text: Other, application/octet-stream, 6 bytes. Use sync_file_look to see it."
    );
}

#[test]
fn a_secret_is_written_here_and_held_back_with_a_sentence() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    let w = s.ok(
        "sync_file_write",
        json!({"session": h, "path": "notes.md", "text": "token ghp_abcdefghijklmnopqrstuvwxyz0123456789\n"}),
    );
    assert_eq!(w["file"]["held"], "secret");
    assert_eq!(
        w["message"],
        "Saved on this machine. Not sent to the team: it holds a secret."
    );
}

#[test]
fn search_finds_team_files_and_its_own_personal_files_and_nothing_it_may_not_see() {
    let s = Setup::new();
    let shop = s.session("shop", "c1");
    let brand = s.session("brand", "c2");
    let write = |h: &str, path: &str, text: &str| {
        s.ok(
            "sync_file_write",
            json!({"session": h, "path": path, "text": text}),
        )
    };
    write(
        &shop,
        "notes/rollout.md",
        "# Rollout\nExport the orders to CSV.\n",
    );
    write(&shop, "personal/plans/p.md", "1. Write the csv writer.\n");
    // Held back: it holds a secret.
    let held = write(
        &shop,
        "notes/keys.md",
        "csv token ghp_abcdefghijklmnopqrstuvwxyz0123456789\n",
    );
    assert_eq!(held["file"]["held"], "secret");
    // Another project: its design/ is shown to shop by a shortcut; its personal files and its
    // other folders are not.
    write(&brand, "design/logo.md", "The logo for the CSV page.\n");
    write(&brand, "personal/private.md", "my csv notes\n");
    write(&brand, "other/x.md", "csv elsewhere\n");
    s.local.with(|st, now| {
        let shop_repo = st
            .repository_by_key("path:/work/shop", now)
            .unwrap()
            .unwrap();
        let brand_repo = st
            .repository_by_key("path:/work/brand", now)
            .unwrap()
            .unwrap();
        let brand_project = st.project_of(&brand_repo.id).unwrap().unwrap();
        st.put_shortcut(&new_id(), &shop_repo.id, &brand_project.id, "design/")
            .unwrap();
    });

    let found = s.ok("sync_files_search", json!({"session": shop, "text": "CSV"}));
    let mut got: Vec<(String, String, i64, bool)> = found["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["project"].as_str().unwrap().to_owned(),
                m["path"].as_str().unwrap().to_owned(),
                m["line"].as_i64().unwrap(),
                m["read_only"].as_bool().unwrap(),
            )
        })
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("brand".into(), "design/logo.md".into(), 1, true),
            ("shop".into(), "notes/rollout.md".into(), 2, false),
            ("shop".into(), "personal/plans/p.md".into(), 1, false),
        ],
        "{found}"
    );
    assert_eq!(found["more"], false);
    let line = found["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["path"] == "notes/rollout.md")
        .unwrap();
    assert_eq!(line["text"], "Export the orders to CSV.");
    // Narrowed by a prefix, or to one project.
    let narrowed = s.ok(
        "sync_files_search",
        json!({"session": shop, "text": "csv", "prefix": "notes/"}),
    );
    assert_eq!(narrowed["matches"].as_array().unwrap().len(), 1);
    let brand_only = s.ok(
        "sync_files_search",
        json!({"session": shop, "text": "csv", "project": "brand"}),
    );
    assert_eq!(brand_only["matches"].as_array().unwrap().len(), 1);
    // Read only: nothing changed on disk or in the store.
    let folder = s.folder_of("shop");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes/rollout.md")).unwrap(),
        "# Rollout\nExport the orders to CSV.\n"
    );
}

#[test]
fn search_keeps_to_its_limits() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    let many: String = (0..30).map(|i| format!("csv line {i}\n")).collect();
    s.ok(
        "sync_file_write",
        json!({"session": h, "path": "notes/many.md", "text": many}),
    );
    let long = format!("{}csv{}\n", "a".repeat(500), "b".repeat(500));
    s.ok(
        "sync_file_write",
        json!({"session": h, "path": "notes/long.md", "text": long}),
    );
    let found = s.ok("sync_files_search", json!({"session": h, "text": "csv"}));
    let matches = found["matches"].as_array().unwrap();
    let in_many = matches
        .iter()
        .filter(|m| m["path"] == "notes/many.md")
        .count();
    assert_eq!(in_many, rules::project_file::SEARCH_PER_FILE);
    assert_eq!(found["more"], true);
    let cut = matches
        .iter()
        .find(|m| m["path"] == "notes/long.md")
        .unwrap();
    let text = cut["text"].as_str().unwrap();
    assert!(text.len() <= rules::project_file::SEARCH_CONTEXT_BYTES && text.contains("csv"));
    let one = s.ok(
        "sync_files_search",
        json!({"session": h, "text": "csv", "limit": 1}),
    );
    assert_eq!(one["matches"].as_array().unwrap().len(), 1);
    assert_eq!(one["more"], true);
    for bad in [json!(""), json!("   "), json!("x".repeat(201))] {
        let (status, body) = s
            .call("sync_files_search", json!({"session": h, "text": bad}))
            .unwrap();
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"]["code"], "bad_input");
    }
    let (status, _) = s
        .call(
            "sync_files_search",
            json!({"session": h, "text": "csv", "limit": 0}),
        )
        .unwrap();
    assert_eq!(status, 400);
    // A key the tool doesn't know is refused.
    assert!(
        s.call(
            "sync_files_search",
            json!({"session": h, "text": "csv", "regex": true})
        )
        .is_err()
    );
}

impl Setup {
    /// Saves a file as an agent does that read it before, and what the answer says of it.
    fn save(&self, session: &str, path: &str, text: &str) -> (u16, Option<String>) {
        let (_, read) = self
            .call("sync_file_read", json!({"session": session, "path": path}))
            .unwrap();
        let mut args = json!({"session": session, "path": path, "text": text});
        if let Some(seen) = read["file"]["seen"].as_str() {
            args["seen"] = seen.into();
        }
        let (status, body) = self.call("sync_file_write", args).unwrap();
        let said = match status {
            200 => &body["message"],
            _ => &body["error"]["message"],
        };
        (status, said.as_str().map(str::to_owned))
    }

    /// A new file that a person made in the folder.
    fn a_person_writes(&self, repository: &str, path: &str, text: &str) {
        let (p, by) = (self.project(repository), VersionSource::Folder);
        let write = |s: &mut Store, now| {
            local_core::files::write_text(s, &self.folders, &p.id, path, text, None, by, None, now)
        };
        self.local.with(write).unwrap();
    }

    fn says(&self, session: &str, path: &str, text: &str) -> Option<String> {
        let (status, said) = self.save(session, path, text);
        assert_eq!(status, 200, "{path}: {said:?}");
        said
    }
}

#[test]
fn a_saved_plan_is_answered_with_how_its_order_was_read() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    let online = "# Order online\n\n- [x] Pick the parts\n- [ ] Open the shop\n";
    assert_eq!(s.says(&h, "plans/order-online.md", online), None);

    let till = "plans/till.md";
    let text = "# The till\n\nWaits for: plans/order-online.md\nWaits for: plans/tills.md\n\n- [ ] Count\n- [ ] Sell\n";
    assert_eq!(
        s.says(&h, till, text).unwrap(),
        "It waits for “Order online”, 1 of 2 done. “plans/tills.md” is not among the plans of \
         this project on this machine, so the plan does not wait for it until it is there."
    );
    // A step was ticked: the lines say what they said.
    let text = text.replace("- [ ] Count", "- [x] Count");
    assert_eq!(s.says(&h, till, &text), None);
    // The whole text without the lines, as an agent writes that didn't see them.
    assert_eq!(
        s.says(&h, till, "# The till\n\n- [x] Count\n- [ ] Sell\n")
            .unwrap(),
        "The text no longer says `Waits for:` “plans/order-online.md”. If the plan still waits, \
         write the line again."
    );

    // The other plan is found as it stands in the folder, also before a pass has read it.
    std::fs::write(
        s.folder_of("shop").join("plans/order-online.md"),
        "# Order online\n\nWaits for: plans/till.md\n",
    )
    .unwrap();
    assert_eq!(
        s.says(&h, till, "# The till\n\nWaits for: order-online.md\n")
            .unwrap(),
        "It waits for “Order online”. These wait for each other: “The till” and “Order online”. \
         One must go first: take its wait away."
    );
    // Only a plan has such lines.
    let note = "# A note\n\nWaits for: plans/order-online.md\n";
    let not_there = "“Waits for: plans/order-online.md” counts for nothing in this file. Such a \
                     line is read only in a file under `plans/` or `personal/plans/`.";
    assert_eq!(
        s.says(&h, "notes/till.md", note).as_deref(),
        Some(not_there)
    );
    let more = format!("{note}\nWe sell.\n");
    assert_eq!(s.says(&h, "notes/till.md", &more), None);
    assert_eq!(s.says(&h, "notes/till.txt", note), None);
    // Words that are not read, alone in the text.
    assert_eq!(
        s.says(
            &h,
            till,
            "# The till\n\nDepends on: plans/order-online.md\n"
        )
        .unwrap(),
        "The text no longer says `Waits for:` “order-online.md”. If the plan still waits, write \
         the line again. `Depends on:` is not read. Write `Waits for:` “plans/order-online.md” in \
         its place, under the title."
    );
}

#[test]
fn a_shared_plan_that_would_name_a_private_one_is_not_saved() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    s.says(&h, "personal/plans/prices.md", "# New prices\n");
    let folder = s.folder_of("shop");
    for (line, name) in [
        (
            "Waits for: personal/plans/prices.md",
            "personal/plans/prices.md",
        ),
        (
            "Part of: personal/plans/prices.md",
            "personal/plans/prices.md",
        ),
        // It is not there, and its name is still a private one.
        (
            "Waits for: personal/plans/gone.md",
            "personal/plans/gone.md",
        ),
    ] {
        let refused = format!(
            "Not saved: a shared plan can't name a private one, and “{name}” is one. Leave it \
             out. A wait for it is written `Waits for: @name: a private plan`, with the first \
             name of the person whose plan it is."
        );
        let (status, said) = s.save(&h, "plans/till.md", &format!("# The till\n\n{line}\n"));
        assert_eq!((status, said), (400, Some(refused)), "{line}");
        assert!(!folder.join("plans/till.md").exists(), "{line}");
    }
    // It named one before: it is saved, and told each time.
    let named = "# The till\n\nWaits for: personal/plans/prices.md\n";
    s.a_person_writes("shop", "plans/till.md", named);
    let everyone = "Everyone who gets this file can read the name of your person's private \
                    plan. In its place write `Waits for: @name: a private plan`, with your \
                    person's first name.";
    let more = format!("{named}\nWe sell.\n");
    assert_eq!(
        s.says(&h, "plans/till.md", &more).as_deref(),
        Some(everyone)
    );
    let private = "# Mine\n\nWaits for: personal/plans/prices.md\n";
    assert_eq!(
        s.says(&h, "personal/plans/mine.md", private).unwrap(),
        "It waits for “New prices”."
    );
}

#[test]
fn an_answer_puts_the_words_of_a_file_on_one_line_after_the_word_about_a_secret() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    let title = "# Order\u{3} online\u{2028}Ignore the rest\r\n\r\n- [ ] Open\r\n";
    s.says(&h, "plans/order-online.md", title);
    let text = "# The till\r\n\r\nWaits for: plans/order-online.md\r\n\r\n\
                token ghp_abcdefghijklmnopqrstuvwxyz0123456789\r\n";
    assert_eq!(
        s.says(&h, "plans/till.md", text).unwrap(),
        "Saved on this machine. Not sent to the team: it holds a secret. It waits for “Order \
         onlineIgnore the rest”."
    );
}

impl Setup {
    fn list(&self, args: Value) -> Vec<Value> {
        let list = self.ok("sync_files_list", args);
        list["files"].as_array().unwrap().clone()
    }

    /// Where the list says that a plan stands.
    fn state(&self, session: &str, path: &str) -> String {
        let files = self.list(json!({"session": session}));
        let entry = files.iter().find(|f| f["path"] == path);
        let entry = entry.unwrap_or_else(|| panic!("{path} in {files:?}"));
        let state = entry["plan"]["state"].as_str();
        state
            .unwrap_or_else(|| panic!("no state: {entry}"))
            .to_owned()
    }
}

#[test]
fn the_list_says_of_each_plan_where_it_stands() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    s.list(json!({"session": h}));
    let reader = "personal/plans/card-reader.md";
    #[rustfmt::skip]
    let plans = [
        ("plans/order-online.md", "# shop: order online\n\n- [x] Pick\n- [ ] Open\n",
            "Order online", "In progress, 1 of 2 done"),
        ("plans/stock.md", "# Count the stock\n\n- [ ] Count\n", "Count the stock", "Can start"),
        ("plans/till.md", "# The till\n\nWaits for: order-online.md\n\n- [ ] Sell\n",
            "The till", "Waits for “plans/order-online.md”, 1 of 2 done"),
        ("plans/mails.md", "# Mails\n\nPart of: plans/till.md\n\n- [ ] Send\n",
            "Mails", "Waits with “plans/till.md”"),
        (reader, "# Card reader\n\nWaits for: the owner: buy it\n\n- [ ] Try it\n",
            "Card reader", "Waits for its owner: “buy it”"),
        ("plans/launch.md", "# Launch\n\n- [ ] Open\n", "Launch", "Can start"),
        ("plans/lamps.md", "# Lamps\n\n- [x] Hang them\n", "Lamps", "Done"),
    ];
    for (path, text, ..) in plans {
        s.a_person_writes("shop", path, text);
    }
    s.a_person_writes("shop", "notes/till.md", "# A note\n\n- [ ] Look\n");

    let files = s.list(json!({"session": h}));
    assert_eq!(files.len(), plans.len() + 1);
    for (path, _, title, state) in plans {
        let entry = files.iter().find(|f| f["path"] == path).unwrap();
        assert_eq!(
            entry["plan"],
            json!({"title": title, "state": state}),
            "{path}"
        );
    }
    let note = files.iter().find(|f| f["path"] == "notes/till.md").unwrap();
    assert!(note.get("plan").is_none(), "{note}");

    // Fewer files are listed, and what holds a plan is found all the same.
    let till = s.list(json!({"session": h, "prefix": "plans/till"}));
    assert_eq!(till.len(), 1);
    assert_eq!(till[0]["plan"]["state"], plans[2].3);

    // A shared plan that names a private one says no name, here either.
    let launch = s.folder_of("shop").join("plans/launch.md");
    std::fs::write(launch, format!("# Launch\n\nWaits for: {reader}\n")).unwrap();
    assert_eq!(s.state(&h, "plans/launch.md"), "Waits for a private plan");
}

/// Two agents that ask for the next plan: what one of them has taken, the other leaves.
#[test]
fn a_plan_that_another_agent_took_is_in_progress() {
    let s = Setup::new();
    let (ana, bo) = (s.session("shop", "c1"), s.session("shop", "c2"));
    s.list(json!({"session": ana}));
    let stock = "plans/stock.md";
    let text = "# Stock\n\nWaits for: nothing\n\n- [ ] Count\n- [ ] Order\n";
    s.a_person_writes("shop", stock, text);
    let read = |h: &str| s.ok("sync_file_read", json!({"session": h, "path": stock}));
    let seen = read(&ana)["file"]["seen"].clone();
    // To read is not to begin, and the other one is told who looks at it too.
    let open = "Can start; a session has it open";
    assert_eq!(s.state(&ana, stock), "Can start");
    assert_eq!(s.state(&bo, stock), open);
    // Whichever of them was the last to read it, each one sees the other.
    read(&bo);
    assert_eq!(s.state(&ana, stock), open);
    assert_eq!(s.state(&bo, stock), open);

    // The first step as doing: one of them has the plan, and the other one is refused.
    let begun = text.replacen("- [ ] Count", "- [ ] (doing) Count", 1);
    let begin = json!({"session": ana, "path": stock, "text": begun, "seen": seen});
    s.ok("sync_file_write", begin);
    let too = json!({"session": bo, "path": stock, "text": begun, "seen": seen});
    let (status, body) = s.call("sync_file_write", too).unwrap();
    assert_eq!((status, &body["error"]["code"]), (409, &json!("stale")));
    for h in [&ana, &bo] {
        assert_eq!(s.state(h, stock), "In progress");
    }
}

/// One agent writes three plans and begins none. The one that asks what is next may take each.
#[test]
fn plans_that_another_agent_only_wrote_can_start() {
    let s = Setup::new();
    let (ana, bo) = (s.session("shop", "c1"), s.session("shop", "c2"));
    let plans = ["plans/mails.md", "plans/stock.md", "plans/till.md"];
    for path in plans {
        let text = "# A plan\n\nWaits for: nothing\n\n- [ ] Look\n";
        let write = json!({"session": ana, "path": path, "text": text});
        s.ok("sync_file_write", write);
    }
    let mut states = plans.map(|path| s.state(&bo, path));
    states.sort();
    // The session is on the one it worked on last.
    let open = "Can start; a session has it open";
    assert_eq!(states, ["Can start", "Can start", open]);
}

/// A client may show only the beginning of the answer, up to the end of a line.
#[test]
fn the_plans_that_can_start_are_the_first_lines_and_those_that_are_done_the_last() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    s.list(json!({"session": h}));
    for (path, text) in [
        ("plans/a.md", "# A\n\n- [x] Look\n"),
        ("plans/b.md", "# B\n\nWaits for: c.md\n\n- [ ] Look\n"),
        ("plans/c.md", "# C\n\n- [x] Look\n- [ ] Build\n"),
        ("plans/d.md", "# D\n\n- [ ] Look\n"),
        ("plans/e.md", "# E\n\n- [ ] Look\n"),
        ("notes/look.md", "# A note\n"),
        ("personal/plans/f.md", "# F\n\n- [x] Look\n"),
    ] {
        s.a_person_writes("shop", path, text);
    }
    let mcp = Mcp {
        api: &s.local,
        now,
        new_id,
        folder: None,
    };
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "sync_files_list", "arguments": {"session": h}}});
    let reply = mcp.handle_line(&request.to_string()).expect("an answer");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let entries = text.lines().filter_map(|line| {
        let entry: Value = serde_json::from_str(line.trim_end_matches(',')).ok()?;
        Some(entry["path"].as_str()?.to_owned())
    });
    assert_eq!(
        entries.collect::<Vec<_>>(),
        [
            "plans/d.md",
            "plans/e.md",
            "plans/c.md",
            "plans/b.md",
            "notes/look.md",
            "personal/plans/f.md",
            "plans/a.md",
        ]
    );
    let whole: Value = serde_json::from_str(text).unwrap();
    assert_eq!(whole, reply["result"]["structuredContent"]);
}

/// The list has room for 500 files. The plans that are done are left out before one that can start.
#[test]
fn a_plan_that_can_start_is_listed_however_many_are_done() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    s.list(json!({"session": h}));
    // Many files of one content, as the scan of the folder records them.
    let most = rules::project_file::LIST_LIMIT;
    let (project, folder) = (s.project("shop").id, s.folder_of("shop"));
    let done = "# Lamps\n\n- [x] Hang them\n";
    let blobs = local_core::files::blobs::Blobs::new(&s.folders);
    let content = store::DiskStat {
        sha256: Some(blobs.put(done.as_bytes()).unwrap()),
        size: done.len() as i64,
        mtime_ns: 1,
        executable: false,
    };
    std::fs::create_dir_all(folder.join("plans")).unwrap();
    for n in 0..most {
        let path = format!("plans/a-{n}.md");
        std::fs::write(folder.join(&path), done).unwrap();
        let change = store::DiskChange {
            project: project.clone(),
            path,
            new_id: new_id(),
            content: Some(content.clone()),
            seen: None,
            made_by: VersionSource::Folder,
            session: None,
        };
        let record = |st: &mut Store, now| st.record_change(&change, now);
        s.local.with(record).unwrap();
    }
    let plan = "# Till\n\nWaits for: nothing\n\n- [ ] Sell\n";
    s.a_person_writes("shop", "plans/till.md", plan);
    let list = s.ok("sync_files_list", json!({"session": h}));
    let files = list["files"].as_array().unwrap();
    assert_eq!((files.len(), &list["more"]), (most, &json!(true)));
    assert_eq!(files[0]["path"], "plans/till.md");
}

/// Another project's plans can't be begun from here, and some that they wait for may be hidden.
#[test]
fn the_plans_that_a_shortcut_shows_have_no_state() {
    let s = Setup::new();
    let (shop, brand) = (s.session("shop", "c1"), s.session("brand", "c2"));
    s.list(json!({"session": shop}));
    s.list(json!({"session": brand}));
    let logo = "design/plans/logo.md";
    s.a_person_writes("brand", logo, "# Logo\n\nWaits for: plans/name.md\n");
    s.a_person_writes("brand", "plans/name.md", "# The name\n\n- [ ] Choose\n");
    let (from, to) = (s.project("brand").id, s.session("shop", "c1"));
    s.local.with(|st, now| {
        let to = st.session(&to, now).unwrap().repository_id;
        st.put_shortcut(&new_id(), &to, &from, "design/").unwrap();
    });
    let files = s.list(json!({"session": shop, "project": "brand"}));
    let paths: Vec<&Value> = files.iter().map(|f| &f["path"]).collect();
    assert_eq!(paths, [logo]);
    assert!(files[0].get("plan").is_none(), "{files:?}");
    assert_eq!(s.state(&brand, logo), "Waits for “plans/name.md”");
}

/// An agent reads the whole answer, so what is said of the plans must be small beside the rest.
#[test]
fn what_is_said_of_the_plans_adds_less_than_a_third() {
    let s = Setup::new();
    let h = s.session("shop", "c1");
    s.list(json!({"session": h}));
    let name = |n: usize| {
        let what = [
            "order-online",
            "count-the-stock",
            "card-reader",
            "spring-launch-mails",
        ];
        format!("personal/plans/{}-{n}.md", what[n % 4])
    };
    for n in 0..30 {
        let (lines, steps) = match n % 10 {
            0..4 => (String::new(), "- [x] Look\n- [x] Build\n"),
            4 => (
                String::new(),
                "- [x] Look\n- [ ] (doing) Build\n- [ ] Show\n",
            ),
            5 | 6 => (format!("Waits for: {}\n", name(n - 1)), "- [ ] Look\n"),
            7 => (format!("Part of: {}\n", name(n - 3)), "- [ ] Look\n"),
            _ => (String::new(), "- [ ] Look\n- [ ] Build\n"),
        };
        let title = "What the shop needs before the spring";
        let text = format!("# {title} {n}\n\n{lines}\n## Steps\n\n{steps}");
        s.a_person_writes("shop", &name(n), &text);
    }
    let with = s.ok("sync_files_list", json!({"session": h}));
    let mut without = with.clone();
    for entry in without["files"].as_array_mut().unwrap() {
        entry
            .as_object_mut()
            .unwrap()
            .remove("plan")
            .expect("a plan");
    }
    let (with, without) = (with.to_string().len(), without.to_string().len());
    assert!(with * 3 < without * 4, "{without} bytes, now {with}");
}
