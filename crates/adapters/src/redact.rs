//! Secrets hidden in a line of words: a command line, or the title made from a prompt.
//!
//! Copied from hushrun's `crates/hushrun/src/cmd/wrap.rs` (functions `redacted`,
//! `names_a_secret`, `token_shaped`, their constants and their tests) at commit
//! `827d2ba0897d02274ecc5004fbd7d00774c2e1d8`, under hushrun's MIT licence (see
//! THIRD-PARTY-NOTICES.md). Changed here: `redacted` is public; a word's surrounding quotes and
//! brackets are looked through ([`bare`]); [`title`] is new.

use std::collections::BTreeSet;

/// \[ADR 0050\] What a record shows in place of a word that holds a secret (C-10).
pub const REDACTED: &str = "[redacted]";

/// \[ADR 0050\] What a variable's name holds, in any case, when its value is a secret.
const SECRET_NAMES: [&str; 10] = [
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PASS",
    "KEY",
    "CREDENTIAL",
    "AUTH",
    "PRIVATE",
    "CERT",
];

/// \[ADR 0050\] The fewest bytes such a variable's value has for a word equal to it to be
/// redacted: a shorter one, such as `1` or `true`, is too common a word to give anything away.
const SECRET_BYTES: usize = 8;

/// \[ADR 0050\] How a token starts that a word is redacted for, whatever the variables say:
/// GitHub's, GitLab's and a PEM block's. Slack's, AWS's and `sk-` keys are in [`token_shaped`].
const TOKEN_STARTS: [&str; 8] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "-----BEGIN",
];

/// \[ADR 0050\] COMMAND as its record shows it (C-10): a word that is a secret is `[redacted]`, and
/// so is what follows an `=` in a word when that is one, as in `NAME=value` or `--token=value`,
/// with what comes before the first such `=` kept. A secret is the value, of 8 bytes or more, of
/// one of `vars` whose name says it is one, or anything shaped like a token. Only the record
/// changes: the key is made from COMMAND itself (C-9), so what skips stays as it was.
pub fn redacted<'a>(
    command: &[String],
    vars: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<String> {
    let values: BTreeSet<&str> = vars
        .into_iter()
        .filter(|(name, value)| value.len() >= SECRET_BYTES && names_a_secret(name))
        .map(|(_, value)| value)
        .collect();
    let secret = |text: &str| values.contains(text) || token_shaped(text);
    command
        .iter()
        .map(|word| {
            if secret(word) {
                return REDACTED.to_string();
            }
            // Changed here: a secret in quotes or brackets, as prompts write them.
            let (start, inner, end) = bare(word);
            if inner.len() < word.len() && secret(inner) {
                return format!("{start}{REDACTED}{end}");
            }
            match word
                .match_indices('=')
                .find(|(at, _)| secret(&word[at + 1..]))
            {
                Some((at, _)) => format!("{}{REDACTED}", &word[..=at]),
                None => word.clone(),
            }
        })
        .collect()
}

/// Whether a variable's name says its value is a secret, in any case.
fn names_a_secret(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    SECRET_NAMES.iter().any(|part| name.contains(part))
}

/// Whether `text` starts like a token: one of [`TOKEN_STARTS`]; Slack's, `xox`, one of `abprs`
/// and `-`; an AWS access key's, `AKIA` and 16 uppercase letters or digits; or an API key's, `sk-`
/// and 20 or more letters, digits, `-` or `_`.
fn token_shaped(text: &str) -> bool {
    // Whether `rest` starts with `n` bytes that are all `of`.
    let starts =
        |rest: &str, n: usize, of: fn(u8) -> bool| rest.len() >= n && rest.bytes().take(n).all(of);
    let aws = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    let api = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    let slack = text.strip_prefix("xox").is_some_and(|rest| {
        matches!(
            rest.as_bytes(),
            [b'a' | b'b' | b'p' | b'r' | b's', b'-', ..]
        )
    });
    TOKEN_STARTS.iter().any(|start| text.starts_with(start))
        || slack
        || text
            .strip_prefix("AKIA")
            .is_some_and(|rest| starts(rest, 16, aws))
        || text
            .strip_prefix("sk-")
            .is_some_and(|rest| starts(rest, 20, api))
}

/// `word` split into its leading quotes and brackets, the rest, and its trailing ones (with a
/// trailing `.`, `,`, `;`, `:`, `!` or `?`), so `"ghp_…",` is seen as `ghp_…`.
fn bare(word: &str) -> (&str, &str, &str) {
    const AROUND: &[char] = &['"', '\'', '`', '(', ')', '[', ']', '{', '}', '<', '>'];
    const AFTER: &[char] = &['.', ',', ';', ':', '!', '?'];
    let inner = word.trim_start_matches(AROUND);
    let start = &word[..word.len() - inner.len()];
    let trimmed = inner.trim_end_matches(|c| AROUND.contains(&c) || AFTER.contains(&c));
    let end = &inner[trimmed.len()..];
    (start, trimmed, end)
}

/// `line` without its markup tags: `<name>`, `</name>`, `<name/>` and `<name key="value">`.
/// A `<` that doesn't start such a tag stays, as in `a < b` or `Vec<String>`.
fn without_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        // An opening tag never sits right after a word: `Vec<String>` is code, not markup.
        let after_word = out.chars().next_back().is_some_and(char::is_alphanumeric);
        match tag_len(after).filter(|_| !after_word || after.starts_with('/')) {
            Some(len) => {
                out.push(' ');
                rest = &after[len..];
            }
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// How many bytes after a `<` belong to a tag, with its `>`; `None` when it isn't one. A tag is
/// a name, then `>` at once or attributes (`key=…`) up to the `>`.
fn tag_len(after: &str) -> Option<usize> {
    let body = after.strip_prefix('/').unwrap_or(after);
    let name = body
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':'))
        .unwrap_or(body.len());
    if name == 0 || !body.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    let close = body.find('>')?;
    let inside = body[name..close].trim_end_matches('/');
    let is_tag = inside.is_empty()
        || (inside.starts_with(char::is_whitespace)
            && inside.contains('=')
            && !inside.contains('<'));
    is_tag.then_some(after.len() - body.len() + close + 1)
}

/// The longest title, in characters.
pub const TITLE_MAX: usize = 80;

/// The title of work started without a ticket (plan 01, section 2, "Work without a ticket"): the
/// first line of `prompt` that has words, its secrets hidden as [`redacted`] hides them, its
/// spaces made single, and cut at a word to [`TITLE_MAX`] characters with `…`. `None` when the
/// prompt has no words.
pub fn title<'a>(
    prompt: &str,
    vars: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<String> {
    // A prompt another agent or a tool wrote is often wrapped in tags (`<agent-message from="a1">`):
    // the tags say nothing about the work, so the title is the first line with words besides them.
    let line = prompt
        .lines()
        .map(without_tags)
        .find(|l| l.chars().any(char::is_alphanumeric))?;
    let words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    let words = redacted(&words, vars).join(" ");
    if words.chars().count() <= TITLE_MAX {
        return Some(words);
    }
    // Room for the words and the `…`.
    let room = TITLE_MAX - 1;
    let mut out = String::new();
    for word in words.split(' ') {
        let len = out.chars().count() + usize::from(!out.is_empty()) + word.chars().count();
        if len > room {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        // One very long first word: cut it.
        out = words.chars().take(room).collect();
    }
    out.push('…');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{REDACTED, redacted, title};
    /// `text`'s words, split at each space.
    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    // covers: C-10
    #[test]
    fn a_word_equal_to_a_secret_variables_value_is_redacted() {
        let secret = "s3cret-value-1";
        // Every part of a name that says its value is a secret, in any case.
        for name in [
            "DEPLOY_TOKEN",
            "deploy_token",
            "Client_Secret",
            "DB_PASSWORD",
            "mysql_passwd",
            "SSHPASS",
            "Api_Key",
            "GCP_CREDENTIALS",
            "auth",
            "PRIVATE_REGISTRY",
            "tls_cert_pem",
        ] {
            let vars = [("HOME", "/home/someone"), (name, secret)];
            assert_eq!(
                redacted(&words(&format!("deploy --token {secret} --to prod")), vars),
                words("deploy --token [redacted] --to prod"),
                "{name}"
            );
            // What follows an `=`: a `NAME=value` word's value, and a flag's.
            assert_eq!(
                redacted(
                    &words(&format!("env DEPLOY={secret} make --token={secret}")),
                    vars
                ),
                words("env DEPLOY=[redacted] make --token=[redacted]"),
                "{name}"
            );
        }
        // After any `=`, the first one that leaves a secret.
        let vars = [("NPM_TOKEN", secret)];
        assert_eq!(
            redacted(
                &words(&format!("docker build --build-arg=NPM_TOKEN={secret} .")),
                vars
            ),
            words("docker build --build-arg=NPM_TOKEN=[redacted] ."),
        );
        // A value that holds an `=` is still one value.
        let padded = "c2VjcmV0LXZhbHVl==";
        assert_eq!(
            redacted(
                &words(&format!("{padded} KEY={padded}")),
                [("API_KEY", padded)]
            ),
            words("[redacted] KEY=[redacted]"),
        );
        // A word that holds more than the value, or a part of it, stays; so does the value of a
        // variable whose name says nothing.
        let vars = [("DEPLOY_TOKEN", secret), ("BRANCH", "release-candidate")];
        let kept = words(&format!(
            "git push origin release-candidate x{secret} {secret}x s3cret A={secret}x"
        ));
        assert_eq!(redacted(&kept, vars), kept);
    }

    // covers: C-10
    #[test]
    fn a_secret_variables_value_needs_8_bytes() {
        let vars = [("SHORT_TOKEN", "1234567"), ("LONG_TOKEN", "12345678")];
        assert_eq!(
            redacted(&words("seed 1234567 12345678 N=1234567 N=12345678"), vars),
            words("seed 1234567 [redacted] N=1234567 N=[redacted]"),
        );
        // Bytes, not characters: four two-byte characters are 8 bytes.
        assert_eq!(
            redacted(
                &words("say éééé ééé"),
                [("A_KEY", "éééé"), ("B_KEY", "ééé")]
            ),
            words("say [redacted] ééé"),
        );
        // An empty value, or a word made of nothing, never matches.
        assert_eq!(
            redacted(&words("run  A="), [("EMPTY_TOKEN", "")]),
            words("run  A=")
        );
    }

    // covers: C-10
    #[test]
    fn a_word_shaped_like_a_token_is_redacted() {
        let body = |n: usize| "a1B2c3D4e5".repeat(n.div_ceil(10))[..n].to_string();
        let tokens = [
            format!("ghp_{}", body(36)),
            format!("gho_{}", body(36)),
            format!("ghu_{}", body(36)),
            format!("ghs_{}", body(36)),
            format!("ghr_{}", body(36)),
            format!("github_pat_{}", body(82)),
            format!("glpat-{}", body(20)),
            format!("xoxa-{}", body(24)),
            format!("xoxb-{}", body(24)),
            format!("xoxp-{}", body(24)),
            format!("xoxr-{}", body(24)),
            format!("xoxs-{}", body(24)),
            format!("AKIA{}", "IOSFODNN7EXAMPL0"),
            format!("AKIA{}:{}", "IOSFODNN7EXAMPL0", body(40)),
            format!("sk-{}", body(20)),
            format!("sk-proj-{}", body(48)),
            "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIA==\n-----END PRIVATE KEY-----\n"
                .to_string(),
        ];
        for token in &tokens {
            // With no variable at all, alone and after an `=`.
            assert_eq!(
                redacted(std::slice::from_ref(token), []),
                ["[redacted]"],
                "{token}"
            );
            assert_eq!(
                redacted(&[format!("GH_TOKEN={token}"), format!("--key={token}")], []),
                ["GH_TOKEN=[redacted]", "--key=[redacted]"],
                "{token}"
            );
        }
        // What only looks close stays.
        let close = [
            "ghp".to_string(),
            "gh_token".to_string(),
            "ghx_123".to_string(),
            "glpat_123".to_string(),
            "github_patch".to_string(),
            "xoxc-123".to_string(),
            "xox-123".to_string(),
            "xoxb".to_string(),
            format!("AKIA{}", "IOSFODNN7EXAMP"),
            format!("AKIA{}", "iosfodnn7exampl0"),
            format!("sk-{}", body(19)),
            format!("sk-{}.{}", body(10), body(10)),
            "----BEGIN PRIVATE KEY----".to_string(),
            "x-----BEGIN".to_string(),
            "AKIA".to_string(),
            "sk-".to_string(),
            "a=b".to_string(),
        ];
        assert_eq!(redacted(&close, []), close);
    }

    #[test]
    fn a_secret_in_quotes_or_brackets_is_redacted() {
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        assert_eq!(
            redacted(
                &[
                    format!("\"{token}\","),
                    format!("({token})"),
                    format!("`{token}`."),
                ],
                []
            ),
            [
                format!("\"{REDACTED}\","),
                format!("({REDACTED})"),
                format!("`{REDACTED}`."),
            ]
        );
        assert_eq!(
            redacted(&words("(see) \"this\""), []),
            words("(see) \"this\"")
        );
    }

    #[test]
    fn a_title_is_the_first_line_shortened_with_secrets_hidden() {
        assert_eq!(
            title("\n  \n  Fix   the login bug  \nmore", []).as_deref(),
            Some("Fix the login bug")
        );
        assert_eq!(title("   \n", []), None);
        assert_eq!(title("", []), None);
        let secret = "hunter2-hunter2";
        assert_eq!(
            title(
                &format!("deploy with {secret} and GH_TOKEN=ghp_{}", "x".repeat(36)),
                [("DEPLOY_PASSWORD", secret)]
            )
            .as_deref(),
            Some("deploy with [redacted] and GH_TOKEN=[redacted]")
        );
        let long = "word ".repeat(30);
        let t = title(&long, []).unwrap();
        assert!(t.chars().count() <= super::TITLE_MAX, "{t}");
        assert!(t.ends_with("word…"), "{t}");
        let one = "x".repeat(200);
        let t = title(&one, []).unwrap();
        assert_eq!(t.chars().count(), super::TITLE_MAX);
        assert!(t.ends_with('…'));
        // Characters, not bytes.
        let t = title(&"ééé ".repeat(40), []).unwrap();
        assert!(t.chars().count() <= super::TITLE_MAX);
    }

    #[test]
    fn a_title_is_never_a_tag_that_wraps_the_prompt() {
        // A message another agent sent: the tag line has no words of the work.
        assert_eq!(
            title(
                "<agent-message from=\"a442ec686dc578448\">\nFix the flaky cart test\n</agent-message>",
                []
            )
            .as_deref(),
            Some("Fix the flaky cart test")
        );
        // Tags and words on one line.
        assert_eq!(
            title("<task>Rename the price helpers</task>", []).as_deref(),
            Some("Rename the price helpers")
        );
        assert_eq!(
            title("<br/>Speed up <b>search</b>", []).as_deref(),
            Some("Speed up search")
        );
        // Only tags: no title.
        assert_eq!(title("<system-reminder>\n</system-reminder>", []), None);
        // A `<` that isn't a tag stays.
        assert_eq!(
            title("Make Vec<String> work when a < b", []).as_deref(),
            Some("Make Vec<String> work when a < b")
        );
        assert_eq!(
            title("if a <b and c> d then stop", []).as_deref(),
            Some("if a <b and c> d then stop")
        );
    }
}
