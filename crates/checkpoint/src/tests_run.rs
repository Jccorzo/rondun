//! The last test result, read from the test's output, not from its exit code: an agent that
//! pipes its tests through `grep` or `tail` gets exit 0 with failing tests.

use serde::{Deserialize, Serialize};

/// What a test run's output says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The output names no failure and a summary with passes.
    Passed,
    /// The output names failing tests, or a build error.
    Failed,
    /// The output has no summary this module knows.
    Unknown,
}

/// The newest test run, as the facts keep it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    pub command: String,
    pub verdict: Verdict,
    /// The exit code the tool reported, for the record. The verdict doesn't use it.
    pub exit: Option<i32>,
    /// Failing tests, by name, as the output gives them.
    pub failing: Vec<String>,
    /// The summary line(s) of the output.
    pub summary: Vec<String>,
    /// The output's last lines.
    pub tail: String,
    pub at: Option<String>,
}

/// Whether a shell command runs tests.
pub fn is_test_command(command: &str) -> bool {
    const WORDS: &[&str] = &[
        "cargo test",
        "cargo nextest",
        "pytest",
        "python -m pytest",
        "python3 -m pytest",
        "go test",
        "npm test",
        "npm run test",
        "pnpm test",
        "pnpm run test",
        "yarn test",
        "bun test",
        "jest",
        "vitest",
        "mocha",
        "rspec",
        "mix test",
        "dotnet test",
        "gradle test",
        "./gradlew test",
        "mvn test",
        "make test",
        "ctest",
        "swift test",
        "deno test",
        "phpunit",
        "tox",
    ];
    WORDS.iter().any(|w| contains_word(command, w))
}

fn contains_word(text: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(i) = text[start..].find(word) {
        let at = start + i;
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if edge(before) && edge(after) {
            return true;
        }
        start = at + word.len();
    }
    false
}

/// Reads a test run's output.
pub fn read_output(output: &str) -> (Verdict, Vec<String>, Vec<String>) {
    let mut failing: Vec<String> = Vec::new();
    let mut summary: Vec<String> = Vec::new();
    let mut failed = false;
    let mut passed = false;
    for raw in output.lines() {
        let line = strip_ansi(raw);
        let l = line.trim();
        // cargo test: `test a::b ... FAILED`, `test result: FAILED. 0 passed; 3 failed; …`
        if let Some(rest) = l.strip_prefix("test ")
            && let Some(name) = rest.strip_suffix(" ... FAILED")
        {
            failing.push(name.to_owned());
        }
        if l.starts_with("test result:") {
            summary.push(l.to_owned());
            if l.contains("FAILED") || !l.contains(" 0 failed") {
                failed = true;
            } else {
                passed = true;
            }
        }
        // nextest: `FAIL [ 0.1s] crate::test`, `Summary [...] 3 tests run: 2 passed, 1 failed`
        if let Some(rest) = l.strip_prefix("FAIL [")
            && let Some((_, name)) = rest.split_once("] ")
        {
            failing.push(name.trim().to_owned());
        }
        if l.starts_with("Summary [") && l.contains("tests run") {
            summary.push(l.to_owned());
            if l.contains("failed") || l.contains("timed out") {
                failed = true;
            } else {
                passed = true;
            }
        }
        // pytest: `FAILED tests/x.py::test_y - …`, `==== 1 failed, 2 passed in 0.1s ====`
        if let Some(rest) = l.strip_prefix("FAILED ") {
            failing.push(rest.split(" - ").next().unwrap_or(rest).to_owned());
        }
        if l.starts_with("===")
            && (l.contains(" passed") || l.contains(" failed") || l.contains(" error"))
            && l.contains(" in ")
        {
            summary.push(l.trim_matches('=').trim().to_owned());
            if l.contains(" failed") || l.contains(" error") {
                failed = true;
            } else {
                passed = true;
            }
        }
        // go test: `--- FAIL: TestX (0.00s)`, `FAIL\tpkg`, `ok  \tpkg`
        if let Some(rest) = l.strip_prefix("--- FAIL: ") {
            failing.push(rest.split(' ').next().unwrap_or(rest).to_owned());
            failed = true;
        }
        if l == "FAIL" || l.starts_with("FAIL\t") {
            failed = true;
            summary.push(l.to_owned());
        }
        if l.starts_with("ok  \t") || l.starts_with("ok \t") {
            passed = true;
        }
        // jest and vitest: `Tests:       1 failed, 4 passed, 5 total`, `Tests  1 failed | 4 passed`
        if (l.starts_with("Tests:") || l.starts_with("Tests ") || l.starts_with("Test Files "))
            && (l.contains("passed") || l.contains("failed"))
        {
            summary.push(l.to_owned());
            if l.contains("failed") {
                failed = true;
            } else {
                passed = true;
            }
        }
        if let Some(rest) = l.strip_prefix("✕ ").or_else(|| l.strip_prefix("× ")) {
            failing.push(rest.to_owned());
        }
        // Builds that stop the tests.
        if l.starts_with("error: could not compile")
            || l.starts_with("error[E")
            || l.starts_with("SyntaxError:")
            || l.contains("build failed")
        {
            failed = true;
            if summary.len() < 20 {
                summary.push(l.to_owned());
            }
        }
    }
    failing.dedup();
    if !failing.is_empty() {
        failed = true;
    }
    let verdict = if failed {
        Verdict::Failed
    } else if passed {
        Verdict::Passed
    } else {
        Verdict::Unknown
    };
    (verdict, failing, summary)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The last lines of a text, at most `n`.
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// The newest test run among commands `(command, exit, output, at)`, oldest first.
pub fn last_test<'a>(
    commands: impl DoubleEndedIterator<Item = (&'a str, Option<i32>, &'a str, Option<&'a str>)>,
) -> Option<TestRun> {
    commands
        .rev()
        .find(|(c, ..)| is_test_command(c))
        .map(|(command, exit, output, at)| {
            let (verdict, failing, summary) = read_output(output);
            TestRun {
                command: command.to_owned(),
                verdict,
                exit,
                failing,
                summary,
                tail: tail(output, 45),
                at: at.map(str::to_owned),
            }
        })
}

/// Read at most the last MiB, never before the accepted session's initial byte offset.
/// When there is no offset, require a timestamp on the command itself.
///
/// OpenCode's conversation is one JSON document, printed by `opencode export`
/// ([`crate::transcript::opencode`]): read whole, up to [`OPENCODE_LIMIT`], or not at all, and
/// only the calls' own times count, never an offset.
pub fn after_accept(
    agent: rules::session::Agent,
    path: &std::path::Path,
    offset: Option<u64>,
    accepted: rules::Millis,
    now: rules::Millis,
) -> Option<TestRun> {
    use rules::session::Agent;
    use std::io::{Read, Seek, SeekFrom};
    const LIMIT: u64 = 1024 * 1024;
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let (offset, limit) = match agent {
        Agent::OpenCode if len > OPENCODE_LIMIT => return None,
        Agent::OpenCode => (None, len),
        _ => (offset, LIMIT),
    };
    let start = offset.unwrap_or(0).max(len.saturating_sub(limit));
    if start >= len {
        return None;
    }
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    f.take(limit).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let transcript = match agent {
        Agent::ClaudeCode => crate::transcript::claude_code(&text),
        Agent::Codex => crate::transcript::codex(&text),
        Agent::Cursor => crate::transcript::grok(&text),
        Agent::OpenCode => crate::transcript::opencode(&text).ok()?,
        Agent::Antigravity => return None,
    };
    let commands = transcript.commands();
    let valid = commands.iter().filter(|c| {
        match c.at.as_deref().and_then(crate::session_plan::parse_time) {
            Some(t) => {
                // Grok records whole seconds. Its offset distinguishes earlier calls in that second.
                let since = if agent == Agent::Cursor && offset.is_some() {
                    rules::Millis(accepted.0.div_euclid(1000) * 1000)
                } else {
                    accepted
                };
                t >= since && t <= now
            }
            None => offset.is_some() && c.at.is_none(),
        }
    });
    last_test(valid.map(|c| {
        (
            c.command.as_str(),
            c.exit,
            c.output.as_str(),
            c.at.as_deref(),
        )
    }))
    .filter(|run| run.verdict != Verdict::Unknown)
}

/// The largest printed OpenCode conversation [`after_accept`] reads.
pub const OPENCODE_LIMIT: u64 = 32 * 1024 * 1024;

/// Require the failing names as well as the verdict. Zero failures is a passing summary.
pub fn check_restatement(run: &TestRun, tests: &str) -> Result<(), String> {
    let lower = tests.to_ascii_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let mentions = |terms: &[&str]| {
        words.iter().enumerate().any(|(i, w)| {
            terms.contains(w) && (i == 0 || !matches!(words[i - 1], "0" | "no" | "not"))
        })
    };
    let failed = mentions(&[
        "fail", "failed", "failure", "failures", "failing", "fails", "error", "errors",
    ]);
    let passed = mentions(&[
        "ok",
        "pass",
        "passed",
        "passes",
        "passing",
        "green",
        "successful",
    ]);
    match run.verdict {
        Verdict::Failed if failed && run.failing.iter().all(|name| tests.contains(name)) => Ok(()),
        Verdict::Passed if passed && !failed => Ok(()),
        Verdict::Failed => {
            let names = if run.failing.is_empty() {
                String::new()
            } else {
                format!(
                    " Failing tests include {}.",
                    run.failing
                        .iter()
                        .take(8)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            Err(format!(
                "The tests failed.{names} Correct the Tests section of restated.md before editing."
            ))
        }
        Verdict::Passed => {
            Err("The tests passed. Correct the Tests section of restated.md before editing.".into())
        }
        Verdict::Unknown => Err("Run the tests again with a visible result.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::session::Agent;

    #[test]
    fn tests_piped_through_grep_are_read_from_output_not_exit_code() {
        // The takeover test's case: tests piped through grep, so the exit code was 0.
        let out = "test stats::json_output ... FAILED\n\u{1b}[31mtest stats::text_output ... FAILED\u{1b}[0m\ntest result: FAILED. 0 passed; 2 failed; 0 ignored";
        let run = last_test(
            [(
                "cargo test --test testsuite stats:: 2>&1 | grep -E \"^test \"",
                Some(0),
                out,
                None,
            )]
            .into_iter(),
        )
        .unwrap();
        assert_eq!(run.verdict, Verdict::Failed);
        assert_eq!(run.failing, ["stats::json_output", "stats::text_output"]);
        assert_eq!(run.exit, Some(0));
    }

    #[test]
    fn a_restated_tests_part_that_says_passed_when_tests_failed_is_refused_once() {
        let run =
            last_test([("cargo test", Some(0), "test foo::count ... FAILED", None)].into_iter())
                .unwrap();
        for bad in [
            "Pass.",
            "all passed, 0 failed",
            "failed elsewhere",
            "not failed foo::count",
        ] {
            assert!(
                check_restatement(&run, bad)
                    .unwrap_err()
                    .contains("foo::count")
            );
        }
        assert!(check_restatement(&run, "2 passed, 1 failed (foo::count)").is_ok());
    }

    #[test]
    fn each_runner_is_read() {
        let cases = [
            (
                "test result: ok. 12 passed; 0 failed; 0 ignored",
                Verdict::Passed,
            ),
            (
                "     Summary [   1.2s] 14 tests run: 14 passed, 0 skipped",
                Verdict::Passed,
            ),
            (
                "        FAIL [   0.02s] ( 2/11) checkpoint a::b\n     Summary [ 1s] 11 tests run: 10 passed, 1 failed",
                Verdict::Failed,
            ),
            (
                "FAILED tests/test_x.py::test_y - assert 1 == 2\n===== 1 failed, 3 passed in 0.12s =====",
                Verdict::Failed,
            ),
            ("====== 4 passed in 0.10s ======", Verdict::Passed),
            (
                "--- FAIL: TestParse (0.00s)\nFAIL\tgithub.com/x/y\t0.01s",
                Verdict::Failed,
            ),
            ("ok  \tgithub.com/x/y\t0.01s", Verdict::Passed),
            ("Tests:       1 failed, 4 passed, 5 total", Verdict::Failed),
            ("      Tests  5 passed (5)", Verdict::Passed),
            (
                "error[E0425]: cannot find value `x`\nerror: could not compile `y`",
                Verdict::Failed,
            ),
            ("Compiling x\nFinished", Verdict::Unknown),
        ];
        for (out, want) in cases {
            assert_eq!(read_output(out).0, want, "{out}");
        }
        assert_eq!(
            read_output("FAILED tests/test_x.py::test_y - x").1,
            ["tests/test_x.py::test_y"]
        );
    }

    #[test]
    fn test_commands_are_recognised() {
        assert!(is_test_command("cd x && cargo test -p y"));
        assert!(is_test_command("hushrun run dev -- cargo nextest run"));
        assert!(is_test_command("npx vitest run"));
        assert!(!is_test_command("cargo build"));
        assert!(!is_test_command("cat tests/attest.rs"));
        assert!(!is_test_command("echo contest"));
    }

    /// OpenCode's printed conversation (a recorded export) whose two shell calls ran tests: one
    /// before the takeover was accepted, one after.
    fn opencode_export(dir: &std::path::Path, after: &str) -> std::path::PathBuf {
        use serde_json::{Value, json};
        let path = testkit::hooks::folder().join("opencode/1.19.6/export-basic.json");
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut runs = [
            ("cargo test", "test result: ok. 1 passed; 0 failed", 0),
            ("cargo test 2>&1 | tail -3", after, 0),
        ]
        .into_iter();
        for m in v["messages"].as_array_mut().unwrap() {
            for p in m["parts"].as_array_mut().unwrap() {
                if p["tool"] == "bash" {
                    let (command, output, exit) = runs.next().unwrap();
                    p["state"]["input"]["command"] = json!(command);
                    p["state"]["output"] = json!(output);
                    p["state"]["metadata"]["exit"] = json!(exit);
                }
            }
        }
        let file = dir.join("tool-conversation.json");
        std::fs::write(&file, v.to_string()).unwrap();
        file
    }

    /// OpenCode's conversation is one JSON document: read whole, and the calls' own times say
    /// which ran after the takeover was accepted. Its shell calls are at 1700000012000 and
    /// 1700000021000.
    #[test]
    fn an_opencode_test_run_after_the_accept_is_read_from_its_printed_conversation() {
        let t = crate::testutil::TempDir::new("tests-opencode");
        let failing = "test stats::count ... FAILED\ntest result: FAILED. 0 passed; 1 failed";
        let file = opencode_export(t.path(), failing);
        let now = rules::Millis(1_700_000_100_000);
        let read = |accepted: i64, offset: Option<u64>| {
            after_accept(Agent::OpenCode, &file, offset, rules::Millis(accepted), now)
        };
        let run = read(1_700_000_015_000, None).unwrap();
        assert_eq!(run.verdict, Verdict::Failed);
        assert_eq!(run.failing, ["stats::count"]);
        assert_eq!(run.command, "cargo test 2>&1 | tail -3");
        // A byte offset means nothing in one JSON document.
        assert_eq!(
            read(1_700_000_015_000, Some(40)).unwrap().failing,
            ["stats::count"]
        );
        // Accepted after both runs: no test run counts.
        assert!(read(1_700_000_025_000, None).is_none());
        // A run dated after now doesn't count either.
        assert!(
            after_accept(
                Agent::OpenCode,
                &file,
                None,
                rules::Millis(1_700_000_015_000),
                rules::Millis(1_700_000_016_000)
            )
            .is_none()
        );
        // A cut export isn't read as a shorter conversation.
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, &text[..text.len() / 2]).unwrap();
        assert!(read(1_700_000_015_000, None).is_none());
    }
}
