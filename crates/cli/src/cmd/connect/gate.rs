//! `doctor`'s merge-gate checks (open question G2): what the team server reads of the
//! repository's rules on GitHub, then what only the person's own GitHub login can see, through
//! `gh api`: whether that account is an admin, and who may bypass each ruleset.

use api::views::GateSetupView;
use rules::ClosedList;
use rules::github::GateSetup;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

/// How bad one line of the report is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Good,
    Warn,
    Fail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub text: String,
}

fn found(level: Level, text: impl Into<String>) -> Finding {
    Finding {
        level,
        text: text.into(),
    }
}

/// The `gh` command: `gh` on PATH, or the program tests give.
pub struct Gh {
    pub program: PathBuf,
}

impl Default for Gh {
    fn default() -> Gh {
        Gh {
            program: PathBuf::from("gh"),
        }
    }
}

/// What one `gh api` call gave.
enum Answer {
    Json(Value),
    /// No `gh` to run.
    Missing,
    /// `gh` runs but isn't signed in.
    SignedOut,
    Failed(String),
}

impl Gh {
    fn api(&self, path: &str) -> Answer {
        let out = match Command::new(&self.program).args(["api", path]).output() {
            Ok(o) => o,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Answer::Missing,
            Err(e) => return Answer::Failed(e.to_string()),
        };
        let err = String::from_utf8_lossy(&out.stderr);
        if !out.status.success() {
            if err.contains("gh auth login") || err.contains("not logged in") {
                return Answer::SignedOut;
            }
            let first = err.lines().next().unwrap_or("").trim();
            return Answer::Failed(if first.is_empty() {
                format!("gh exited with {}", out.status)
            } else {
                first.to_owned()
            });
        }
        match serde_json::from_slice(&out.stdout) {
            Ok(v) => Answer::Json(v),
            Err(e) => Answer::Failed(format!("gh's answer isn't JSON: {e}")),
        }
    }
}

/// The merge-gate findings for the repository at `cwd`: the team server's view of its rules on
/// GitHub, then `gh`'s. A repository not shared with a team, or a server that doesn't answer,
/// is said, not failed: the gate is the team's.
pub fn report(
    folders: &platform::Folders,
    secrets: &dyn platform::secrets::Secrets,
    net: &local_core::net::NetConfig,
    cwd: &std::path::Path,
    gh: &Gh,
) -> Vec<Finding> {
    let say = |level, text: &str| vec![found(level, text)];
    let Some(found_repo) = super::super::hook::repo::find(cwd) else {
        return say(
            Level::Good,
            "Run `rondun doctor` inside a repository to check its merge gate.",
        );
    };
    let store_file = folders.data().join(store::FILE_NAME);
    if !store_file.is_file() {
        return say(Level::Good, "This repository isn't shared with a team.");
    }
    let row = store::Store::open(&store_file).and_then(|mut s| {
        s.repository_by_key(&found_repo.root_key, local_core::daemon::system_now())
    });
    let row = match row {
        Ok(Some(r)) => r,
        Ok(None) => return say(Level::Good, "This repository isn't shared with a team."),
        Err(e) => return say(Level::Fail, &format!("The store can't be read: {e}")),
    };
    let (Some(team), rules::repository::Home::Team) = (&row.team_id, row.home) else {
        return say(Level::Good, "This repository isn't shared with a team.");
    };
    let repo_id = row.team_repository_id.clone().unwrap_or(row.id.clone());
    let server = match local_core::net::http_client(net)
        .map_err(|e| e.to_string())
        .and_then(|http| local_core::config::signed_in_server(folders, secrets, &http))
    {
        Ok(Some(s)) => s,
        Ok(None) => {
            return say(
                Level::Warn,
                "Not signed in, so the merge gate wasn't checked: rondun sign-in.",
            );
        }
        Err(e) => return say(Level::Fail, &e),
    };
    let reply = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map(|rt| {
            rt.block_on(server.route::<(), api::requests::One<GateSetupView>>(
                "gate_setup",
                &[team.as_str(), repo_id.as_str()],
                None,
                None,
            ))
        });
    use local_core::net::Reply;
    match reply {
        Ok(Reply::Done { answer, .. }) => check(&answer.view, gh),
        Ok(Reply::NoAnswer(why)) => say(
            Level::Warn,
            &format!("The team server didn't answer, so the merge gate wasn't checked: {why}"),
        ),
        Ok(Reply::SignedOut) => say(
            Level::Warn,
            "The server says this machine is signed out, so the merge gate wasn't checked: rondun sign-in.",
        ),
        Ok(Reply::Refused { body, .. } | Reply::NotMember(body) | Reply::UpdateRequired(body)) => {
            say(
                Level::Fail,
                &format!(
                    "The team server refused to show the merge gate: {}",
                    body.error.message
                ),
            )
        }
        Err(e) => say(Level::Fail, &e.to_string()),
    }
}

/// The findings for the server's view of a repository, then `gh`'s.
pub fn check(view: &GateSetupView, gh: &Gh) -> Vec<Finding> {
    let mut out = Vec::new();
    let name = view
        .github_repository
        .clone()
        .unwrap_or_else(|| "this repository".into());
    let branch = view
        .default_branch
        .clone()
        .unwrap_or_else(|| "the default branch".into());
    match view.setup.known() {
        Some(GateSetup::Required) => out.push(found(
            Level::Good,
            format!(
                "{name}: {branch} requires the check {} from the GitHub App.",
                view.check_name
            ),
        )),
        Some(GateSetup::AnySource) => out.push(found(
            Level::Warn,
            format!(
                "{name}: {branch} requires the check {} from any source, so anyone could report it. Choose the GitHub App as its source.",
                view.check_name
            ),
        )),
        Some(GateSetup::NotRequired) => out.push(found(
            Level::Fail,
            format!(
                "{name}: no rule on {branch} requires the check {}, so pull requests merge past the gate.",
                view.check_name
            ),
        )),
        Some(other) => out.push(found(Level::Fail, format!("{name}: {}.", other.label()))),
        None => out.push(found(
            Level::Fail,
            format!(
                "{name}: the server says {:?}, which this version doesn't know; update rondun.",
                view.setup
            ),
        )),
    }
    let Some(repo) = &view.github_repository else {
        return out;
    };
    // What only the person's own login can see.
    let account = match gh.api(&format!("repos/{repo}")) {
        Answer::Json(v) => v,
        Answer::Missing => {
            out.push(found(
                Level::Warn,
                "gh isn't installed, so who may skip the gate wasn't checked. Install the GitHub CLI and sign in to check it.",
            ));
            return out;
        }
        Answer::SignedOut => {
            out.push(found(
                Level::Warn,
                "gh isn't signed in, so who may skip the gate wasn't checked. Run `gh auth login` to check it.",
            ));
            return out;
        }
        Answer::Failed(why) => {
            out.push(found(
                Level::Fail,
                format!("GitHub didn't say who may skip the gate on {repo}: {why}"),
            ));
            return out;
        }
    };
    let admin = account["permissions"]["admin"].as_bool();
    match admin {
        Some(true) => out.push(found(
            Level::Fail,
            format!(
                "The GitHub account your agents use is an admin of {repo}, so it can merge past the gate."
            ),
        )),
        Some(false) => out.push(found(
            Level::Good,
            format!("The GitHub account your agents use isn't an admin of {repo}."),
        )),
        None => out.push(found(
            Level::Fail,
            format!("GitHub didn't say whether your account is an admin of {repo}."),
        )),
    }
    for id in &view.rulesets {
        let ruleset = match gh.api(&format!("repos/{repo}/rulesets/{id}")) {
            Answer::Json(v) => v,
            Answer::Missing | Answer::SignedOut => continue,
            Answer::Failed(why) => {
                out.push(found(
                    Level::Fail,
                    format!("GitHub didn't show ruleset {id}: {why}"),
                ));
                continue;
            }
        };
        let label = ruleset["name"]
            .as_str()
            .map(|n| format!("Ruleset \"{n}\""))
            .unwrap_or_else(|| format!("Ruleset {id}"));
        match ruleset["bypass_actors"].as_array() {
            Some(list) if !list.is_empty() => out.push(found(
                Level::Fail,
                format!(
                    "{label}: {} {} may bypass it.",
                    list.len(),
                    if list.len() == 1 {
                        "person or team"
                    } else {
                        "people or teams"
                    }
                ),
            )),
            Some(_) => out.push(found(Level::Good, format!("{label}: nobody may bypass it."))),
            // GitHub shows the list only to people who can edit the ruleset.
            None => out.push(found(
                Level::Warn,
                format!(
                    "{label}: an admin of the repository must run `rondun doctor` once to check who may bypass it."
                ),
            )),
        }
        match ruleset["current_user_can_bypass"].as_str() {
            Some("never") => {}
            Some(when) => out.push(found(
                Level::Fail,
                format!("{label}: your GitHub account may bypass it ({when})."),
            )),
            None => out.push(found(
                Level::Fail,
                format!("{label}: GitHub didn't say whether your account may bypass it."),
            )),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn view(setup: GateSetup) -> GateSetupView {
        GateSetupView {
            setup: setup.into(),
            github_repository: Some("acme/app".into()),
            default_branch: Some("main".into()),
            check_name: rules::github::CHECK_NAME.into(),
            app_id: Some("123".into()),
            rulesets: vec![7],
            overlap: rules::repository::Overlap::Warn.into(),
        }
    }

    /// A fake `gh` in `dir`: `gh api <path>` prints `answers[path]`, or fails like gh.
    /// Whether a shell script can stand in for `gh` here; where not (Windows), the tests that
    /// need one have nothing to check.
    fn shell_scripts_run() -> bool {
        Path::new("/bin/sh").exists()
    }

    fn fake_gh(dir: &Path, answers: &[(&str, &str)], signed_in: bool) -> Gh {
        let mut script = String::from("#!/bin/sh\n");
        if !signed_in {
            script.push_str(
                "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\nexit 4\n",
            );
        }
        script.push_str("case \"$2\" in\n");
        for (path, json) in answers {
            script.push_str(&format!("  '{path}') cat <<'JSON'\n{json}\nJSON\n  ;;\n"));
        }
        script.push_str("  *) echo 'gh: Not Found (HTTP 404)' >&2; exit 1;;\nesac\n");
        let program = dir.join("gh");
        std::fs::write(&program, script).unwrap();
        platform::make_runnable(&program).unwrap();
        Gh { program }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "as-gate-check-{}-{name}",
            testkit::server::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn levels(f: &[Finding]) -> Vec<Level> {
        f.iter().map(|f| f.level).collect()
    }

    fn texts(f: &[Finding]) -> String {
        f.iter()
            .map(|f| f.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn an_admin_account_fails_the_check() {
        if !shell_scripts_run() {
            return;
        }
        let dir = scratch("admin");
        let gh = fake_gh(
            &dir,
            &[
                ("repos/acme/app", r#"{"permissions":{"admin":true}}"#),
                (
                    "repos/acme/app/rulesets/7",
                    r#"{"name":"main","bypass_actors":[],"current_user_can_bypass":"never"}"#,
                ),
            ],
            true,
        );
        let f = check(&view(GateSetup::Required), &gh);
        assert_eq!(
            levels(&f),
            vec![Level::Good, Level::Fail, Level::Good],
            "{}",
            texts(&f)
        );
        assert!(
            texts(&f).contains("is an admin of acme/app, so it can merge past the gate"),
            "{}",
            texts(&f)
        );
    }

    #[test]
    fn a_ruleset_someone_may_bypass_fails() {
        if !shell_scripts_run() {
            return;
        }
        let dir = scratch("bypass");
        let gh = fake_gh(
            &dir,
            &[
                ("repos/acme/app", r#"{"permissions":{"admin":false}}"#),
                (
                    "repos/acme/app/rulesets/7",
                    r#"{"name":"main","bypass_actors":[{"actor_id":1},{"actor_id":2}],"current_user_can_bypass":"pull_requests_only"}"#,
                ),
            ],
            true,
        );
        let f = check(&view(GateSetup::Required), &gh);
        assert_eq!(
            levels(&f),
            vec![Level::Good, Level::Good, Level::Fail, Level::Fail],
            "{}",
            texts(&f)
        );
        assert!(texts(&f).contains("2 people or teams may bypass it"));
    }

    #[test]
    fn a_ruleset_hidden_from_a_member_asks_for_an_admin() {
        if !shell_scripts_run() {
            return;
        }
        let dir = scratch("hidden");
        let gh = fake_gh(
            &dir,
            &[
                ("repos/acme/app", r#"{"permissions":{"admin":false}}"#),
                (
                    "repos/acme/app/rulesets/7",
                    r#"{"name":"main","current_user_can_bypass":"never"}"#,
                ),
            ],
            true,
        );
        let f = check(&view(GateSetup::Required), &gh);
        assert_eq!(levels(&f), vec![Level::Good, Level::Good, Level::Warn]);
        assert!(texts(&f).contains("an admin of the repository must run"));
    }

    #[test]
    fn without_gh_the_account_checks_are_skipped_not_failed() {
        let dir = scratch("no_gh");
        let missing = Gh {
            program: dir.join("no-gh-here"),
        };
        let f = check(&view(GateSetup::Required), &missing);
        assert_eq!(levels(&f), vec![Level::Good, Level::Warn]);
        assert!(texts(&f).contains("gh isn't installed"));
        if !shell_scripts_run() {
            return;
        }
        let signed_out = fake_gh(&dir, &[], false);
        let f = check(&view(GateSetup::Required), &signed_out);
        assert_eq!(levels(&f), vec![Level::Good, Level::Warn]);
        assert!(texts(&f).contains("gh auth login"));
    }

    #[test]
    fn the_gate_must_be_required_and_any_source_warns() {
        let none = Gh {
            program: PathBuf::from("/nonexistent/gh"),
        };
        let first = |s: GateSetup| check(&view(s), &none)[0].level;
        assert_eq!(first(GateSetup::Required), Level::Good);
        assert_eq!(first(GateSetup::AnySource), Level::Warn);
        assert_eq!(first(GateSetup::NotRequired), Level::Fail);
        assert_eq!(first(GateSetup::NotMirrored), Level::Fail);
        assert_eq!(first(GateSetup::Unknown), Level::Fail);
    }
}
