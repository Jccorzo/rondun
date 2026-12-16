//! Redaction, on this machine, before anything leaves it (plan 01, section 6).
//!
//! - Text (a conversation, facts, a handover) is redacted: known key shapes, private keys, every
//!   value found in the repository's `.env*` files, the home folder path, email addresses and the
//!   git author's name are replaced wherever they appear.
//! - Code is never changed, because that would break it. A changed file that holds a secret is
//!   left out whole and listed. `.env*`, key files and credential files are always left out.
//!
//! Redaction lowers the risk. It doesn't remove it: a secret in a shape this module doesn't know
//! goes through. The tests hold a set of fake secrets, built at run time so the source has none.

use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

/// What a replaced secret becomes: `[hidden: <kind>]`.
pub fn marker(kind: &str) -> String {
    format!("[hidden: {kind}]")
}

/// How sure a match is a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strength {
    /// A known key shape or a private key: a file holding one is left out of the code.
    Shape,
    /// `password = …` and similar: replaced in text, but not reason enough to leave code out.
    Assignment,
}

struct Pattern {
    kind: &'static str,
    strength: Strength,
    regex: Regex,
    /// The capture group to replace; 0 is the whole match.
    group: usize,
}

fn patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let p = |kind, strength, re: &str, group| Pattern {
            kind,
            strength,
            regex: Regex::new(re).expect("redaction pattern"),
            group,
        };
        use Strength::*;
        vec![
            p(
                "private key",
                Shape,
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----(?s:.*?)(-----END [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----|\z)",
                0,
            ),
            p("GitHub token", Shape, r"\bgh[pousr]_[A-Za-z0-9]{30,255}\b", 0),
            p("GitHub token", Shape, r"\bgithub_pat_[A-Za-z0-9_]{40,255}\b", 0),
            p("GitLab token", Shape, r"\bglpat-[A-Za-z0-9_-]{20,}\b", 0),
            p("Anthropic key", Shape, r"\bsk-ant-[A-Za-z0-9_-]{20,}", 0),
            p("OpenAI key", Shape, r"\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_-]{20,}", 0),
            p("xAI key", Shape, r"\bxai-[A-Za-z0-9]{20,}\b", 0),
            p("Google key", Shape, r"\bAIza[0-9A-Za-z_-]{35}\b", 0),
            p("Google OAuth token", Shape, r"\bya29\.[0-9A-Za-z_-]{20,}", 0),
            p("AWS key id", Shape, r"\b(?:AKIA|ASIA|ABIA|ACCA)[0-9A-Z]{16}\b", 0),
            p(
                "AWS secret key",
                Shape,
                r#"(?i)aws_?secret_?access_?key["']?\s*[:=]\s*["']?([A-Za-z0-9/+=]{40})\b"#,
                1,
            ),
            p("Slack token", Shape, r"\bxox[abposr]-[A-Za-z0-9-]{10,}", 0),
            p(
                "Slack webhook",
                Shape,
                r"https://hooks\.slack\.com/services/[A-Za-z0-9/_-]{20,}",
                0,
            ),
            p(
                "Stripe key",
                Shape,
                r"\b(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9]{16,}\b",
                0,
            ),
            p("Hugging Face token", Shape, r"\bhf_[A-Za-z]{30,}\b", 0),
            p("npm token", Shape, r"\bnpm_[A-Za-z0-9]{36}\b", 0),
            p("PyPI token", Shape, r"\bpypi-[A-Za-z0-9_-]{50,}", 0),
            p("Twilio key", Shape, r"\bSK[0-9a-fA-F]{32}\b", 0),
            p("SendGrid key", Shape, r"\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}", 0),
            p("Azure key", Shape, r"(?i)AccountKey=([A-Za-z0-9+/=]{40,})", 1),
            p(
                "JSON web token",
                Shape,
                r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
                0,
            ),
            // rondun's own tokens: `as` + one letter for the kind + `_` + at least 32
            // letters and digits (machine, person, invitation). The server's shapes must match.
            p("rondun token", Shape, r"\bas[a-z]_[A-Za-z0-9]{32,}\b", 0),
            // hushrun's tokens, which agents in these repositories often see.
            p("hushrun token", Shape, r"\bhr[a-z]_[A-Za-z0-9]{20,}\b", 0),
            p(
                "password in a URL",
                Shape,
                r"\b[a-zA-Z][a-zA-Z0-9+.-]*://[^\s:/@]+:([^\s@/]{3,})@",
                1,
            ),
            p(
                "secret value",
                Assignment,
                r#"(?i)\b[A-Z0-9_.-]*(?:password|passwd|secret|api[_-]?key|access[_-]?token|auth[_-]?token|private[_-]?key|client[_-]?secret)[A-Z0-9_]*["']?\s*[:=]\s*["']?([^\s"',;]{8,})"#,
                1,
            ),
            p(
                "bearer token",
                Assignment,
                r"(?i)\b(?:bearer|token)\s+([A-Za-z0-9._~+/-]{20,}=*)",
                1,
            ),
        ]
    })
}

/// One secret found in a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub kind: String,
    pub strength: Strength,
    pub start: usize,
    pub end: usize,
}

/// Values from the repository and the machine that are replaced wherever they appear.
#[derive(Clone, Debug, Default)]
pub struct Redactor {
    /// `(value, kind)`, longest first, so a value inside another is replaced after it.
    values: Vec<(String, String)>,
    /// The home folder, replaced by `~`.
    home: Option<String>,
}

/// The shortest `.env` value that is replaced. Shorter ones (`1`, `true`, `dev`) are too common.
pub const MIN_VALUE_LEN: usize = 6;

impl Redactor {
    /// A redactor with no values of its own: only the shapes.
    pub fn new() -> Redactor {
        Redactor::default()
    }

    /// Adds a value to replace, such as a `.env` value or the person's name.
    pub fn add_value(&mut self, value: &str, kind: &str) {
        let value = value.trim();
        if value.chars().count() < MIN_VALUE_LEN && kind != "name" {
            return;
        }
        if value.len() < 3 || self.values.iter().any(|(v, _)| v == value) {
            return;
        }
        self.values.push((value.to_owned(), kind.to_owned()));
        self.values.sort_by_key(|v| std::cmp::Reverse(v.0.len()));
    }

    /// Sets the home folder, replaced by `~`.
    pub fn set_home(&mut self, home: &str) {
        let home = home.trim_end_matches(['/', '\\']);
        if home.len() > 1 {
            self.home = Some(home.to_owned());
        }
    }

    /// A redactor for a repository: every value of its `.env*` files, the home folder, and the
    /// git author's name and address.
    pub fn for_repository(top: &Path, home: Option<&Path>, author: &[String]) -> Redactor {
        let mut r = Redactor::new();
        for file in env_files(top) {
            if let Ok(text) = std::fs::read_to_string(&file) {
                for value in env_values(&text) {
                    r.add_value(&value, "value from .env");
                }
            }
        }
        if let Some(home) = home {
            r.set_home(&home.to_string_lossy());
        }
        for a in author {
            let kind = if a.contains('@') { "email" } else { "name" };
            r.add_value(a, kind);
        }
        r
    }

    /// [`Redactor::for_repository`] for a checkout on this machine: the home folder from `HOME`
    /// (or `USERPROFILE`), and the author from the repository's git config.
    pub fn for_checkout(top: &Path) -> Redactor {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from);
        let mut author = Vec::new();
        if let Ok(repo) = crate::git::Repo::discover(top) {
            for key in ["user.name", "user.email"] {
                if let Ok(v) = repo.text(&Default::default(), &["config", "--get", key])
                    && !v.is_empty()
                {
                    author.push(v);
                }
            }
        }
        Redactor::for_repository(top, home.as_deref(), &author)
    }

    /// Every secret in `text`, in order, without overlaps.
    pub fn find(&self, text: &str) -> Vec<Hit> {
        let mut hits = Vec::new();
        for (value, kind) in &self.values {
            for (start, m) in text.match_indices(value.as_str()) {
                hits.push(Hit {
                    kind: kind.clone(),
                    strength: if kind == "name" || kind == "email" {
                        Strength::Assignment
                    } else {
                        Strength::Shape
                    },
                    start,
                    end: start + m.len(),
                });
            }
        }
        for p in patterns() {
            for caps in p.regex.captures_iter(text) {
                if let Some(m) = caps.get(p.group) {
                    hits.push(Hit {
                        kind: p.kind.to_owned(),
                        strength: p.strength,
                        start: m.start(),
                        end: m.end(),
                    });
                }
            }
        }
        hits.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
        let mut out: Vec<Hit> = Vec::new();
        for h in hits {
            match out.last_mut() {
                Some(last) if h.start < last.end => {
                    // Overlapping: keep one span covering both, and the stronger kind.
                    if h.end > last.end {
                        last.end = h.end;
                    }
                    if h.strength == Strength::Shape {
                        last.strength = Strength::Shape;
                    }
                }
                _ => out.push(h),
            }
        }
        out
    }

    /// Whether `content` holds a secret strong enough to leave a code file out.
    pub fn holds_secret(&self, content: &str) -> Option<String> {
        self.find(content)
            .into_iter()
            .find(|h| h.strength == Strength::Shape)
            .map(|h| h.kind)
    }

    /// `text` with every secret replaced, the home folder written `~`, and email addresses
    /// replaced. Returns the text and how many replacements were made.
    pub fn redact(&self, text: &str) -> (String, usize) {
        self.redact_from(text, 0)
    }

    /// [`Redactor::redact`] for the part of `text` from byte `from` on. What is before `from`
    /// is read, so a name and its value (`password=…`) are found together, but isn't returned.
    fn redact_from(&self, text: &str, from: usize) -> (String, usize) {
        let mut out = String::with_capacity(text.len() - from);
        let mut at = from;
        let mut count = 0;
        for h in self.find(text).iter().filter(|h| h.end > from) {
            out.push_str(&text[at..h.start.max(at)]);
            out.push_str(&marker(&h.kind));
            at = h.end;
            count += 1;
        }
        out.push_str(&text[at..]);
        if let Some(home) = &self.home {
            let n = out.matches(home.as_str()).count();
            if n > 0 {
                out = out.replace(home.as_str(), "~");
                count += n;
            }
        }
        let (out, n) = replace_emails(&out);
        (out, count + n)
    }

    /// `text` redacted, then checked again: if a known shape is still there, the redactor
    /// failed, and nothing should be stored.
    pub fn redact_checked(&self, text: &str) -> Result<String, String> {
        let (out, _) = self.redact(text);
        match Redactor::new().holds_secret(&out) {
            Some(kind) => Err(format!("a {kind} was still present after redaction")),
            None => Ok(out),
        }
    }

    /// Redacts every text in a JSON value, one text at a time and as it is, not as JSON writes
    /// it: in JSON text a line break is `\n` and a quote `\"`, which hide a secret that follows
    /// one, and a replacement can leave text that no longer reads as JSON. Names are kept. A
    /// text is read with its name before it, so `{"password": "…"}` is found like `password=…`.
    /// Returns how many replacements were made.
    pub fn redact_json(&self, value: &mut serde_json::Value) -> usize {
        self.redact_json_named("", value)
    }

    /// [`Redactor::redact_json`], then checked again like [`Redactor::redact_checked`]: `Err`
    /// when a text of the value still holds a known shape.
    pub fn redact_json_checked(&self, value: &mut serde_json::Value) -> Result<(), String> {
        fn check(value: &serde_json::Value) -> Result<(), String> {
            use serde_json::Value;
            match value {
                Value::String(text) => match Redactor::new().holds_secret(text) {
                    Some(kind) => Err(format!("a {kind} was still present after redaction")),
                    None => Ok(()),
                },
                Value::Array(all) => all.iter().try_for_each(check),
                Value::Object(all) => all.values().try_for_each(check),
                Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
            }
        }
        self.redact_json(value);
        check(value)
    }

    fn redact_json_named(&self, name: &str, value: &mut serde_json::Value) -> usize {
        use serde_json::Value;
        match value {
            Value::String(text) => {
                let (out, n) = if name.is_empty() {
                    self.redact(text)
                } else {
                    let named = format!("{name}={text}");
                    self.redact_from(&named, name.len() + 1)
                };
                *text = out;
                n
            }
            Value::Array(all) => all
                .iter_mut()
                .map(|v| self.redact_json_named(name, v))
                .sum(),
            Value::Object(all) => all
                .iter_mut()
                .map(|(name, v)| self.redact_json_named(name, v))
                .sum(),
            Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        }
    }
}

fn replace_emails(text: &str) -> (String, usize) {
    static EMAIL: OnceLock<Regex> = OnceLock::new();
    let re = EMAIL.get_or_init(|| {
        Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}\b")
            .expect("email pattern")
    });
    let mut n = 0;
    let out = re.replace_all(text, |c: &regex::Captures<'_>| {
        let m = &c[0];
        if m.ends_with(".invalid") || m.ends_with("example.com") {
            m.to_owned()
        } else {
            n += 1;
            "[hidden: email]".to_owned()
        }
    });
    (out.into_owned(), n)
}

/// The values of a `.env` file: `KEY=value`, with `export`, quotes and comments handled.
pub fn env_values(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().is_empty() || key.contains(' ') {
            continue;
        }
        let value = value.trim();
        let value = if let Some(v) = value
            .strip_prefix('"')
            .and_then(|v| v.split_once('"').map(|(a, _)| a))
        {
            v
        } else if let Some(v) = value
            .strip_prefix('\'')
            .and_then(|v| v.split_once('\'').map(|(a, _)| a))
        {
            v
        } else {
            value.split(" #").next().unwrap_or(value).trim()
        };
        if !value.is_empty() {
            out.push(value.to_owned());
        }
    }
    out
}

/// Folders never searched for `.env` files.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "dist",
    "build",
    ".next",
];

/// The `.env*` files of a repository, at most four folders deep.
pub fn env_files(top: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    walk(top, 0, &mut out);
    out.sort();
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if depth < 4 && !SKIP_DIRS.contains(&name.as_str()) {
                walk(&e.path(), depth + 1, out);
            }
        } else if kind.is_file() && is_env_file(&name) {
            out.push(e.path());
        }
    }
}

fn is_env_file(name: &str) -> bool {
    name == ".env" || name.starts_with(".env.") || name.ends_with(".env")
}

/// Why a path is always left out of the code, from its name alone; `None` if it isn't.
/// `path` is a repository path with `/`.
pub fn always_left_out(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if is_env_file(&lower) {
        return Some("environment file");
    }
    let key_ext = [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".jks",
        ".keystore",
        ".ppk",
        ".asc",
        ".gpg",
    ];
    if key_ext.iter().any(|e| lower.ends_with(e)) {
        return Some("key file");
    }
    if ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"]
        .iter()
        .any(|k| lower.starts_with(k))
    {
        return Some("key file");
    }
    let credential_names = [
        ".netrc",
        "_netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        ".htpasswd",
        ".dockercfg",
    ];
    if credential_names.contains(&lower.as_str())
        || lower.contains("credentials")
        || lower.starts_with("service-account")
        || lower.starts_with("secrets.")
        || docker_config(path)
    {
        return Some("credential file");
    }
    None
}

/// Docker's sign-ins: `config.json` in a `.docker` folder. The folder is part of the name, so
/// the whole path is read, not its last part.
fn docker_config(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == ".docker/config.json" || lower.ends_with("/.docker/config.json")
}

#[cfg(test)]
pub(crate) mod fake {
    //! The fake secrets that must never leave the machine. Each is assembled at run time, so this
    //! public source holds no string a secret scanner would flag.

    fn rep(c: char, n: usize) -> String {
        std::iter::repeat_n(c, n).collect()
    }

    fn mixed(n: usize) -> String {
        "aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW0xYz"
            .chars()
            .cycle()
            .take(n)
            .collect()
    }

    /// `(kind, text holding the secret, the part that must vanish)`.
    pub(crate) fn cases() -> Vec<(&'static str, String, String)> {
        let begin = format!("-----BEGIN {}PRIVATE KEY-----", "OPENSSH ");
        let end = format!("-----END {}PRIVATE KEY-----", "OPENSSH ");
        let whole = |kind, s: String| (kind, s.clone(), s);
        let aws = mixed(40);
        let pw = mixed(16);
        vec![
            whole("github", format!("gh{}_{}", "p", mixed(36))),
            whole("github fine", format!("github_{}_{}", "pat", mixed(60))),
            whole("gitlab", format!("gl{}-{}", "pat", mixed(20))),
            whole("anthropic", format!("sk-{}-api03-{}", "ant", mixed(40))),
            whole("openai", format!("sk-{}-{}", "proj", mixed(48))),
            whole("xai", format!("x{}-{}", "ai", mixed(40))),
            whole("google", format!("AI{}{}", "za", mixed(35))),
            whole("aws id", format!("AK{}{}", "IA", rep('Q', 16))),
            ("aws secret", format!("aws_secret_access_key = {aws}"), aws),
            whole("slack", format!("xo{}-{}", "xb", "1234567890-abcdefghij")),
            whole("stripe", format!("sk_{}_{}", "live", mixed(24))),
            whole("huggingface", format!("h{}_{}", "f", rep('k', 34))),
            whole("npm", format!("np{}_{}", "m", mixed(36))),
            whole(
                "jwt",
                format!("eyJ{}.eyJ{}.{}", mixed(20), mixed(20), mixed(30)),
            ),
            whole("private key", format!("{begin}\n{}\n{end}", mixed(64))),
            whole("rondun", format!("as{}_{}", "m", mixed(40))),
            whole("hushrun", format!("hr{}_{}", "a", mixed(30))),
            (
                "url password",
                format!("postgres://app:{pw}@db.internal:5432/x"),
                pw,
            ),
        ]
    }

    /// `(kind, secret)`: each text above.
    pub(crate) fn secrets() -> Vec<(&'static str, String)> {
        cases().into_iter().map(|(k, s, _)| (k, s)).collect()
    }

    /// A value only a `.env` file knows: no shape gives it away.
    pub(crate) fn env_value() -> String {
        format!("plain-{}-value", mixed(12))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fake_secret_is_replaced() {
        let r = Redactor::new();
        for (kind, secret, core) in fake::cases() {
            let text = format!("before {secret} after");
            let (out, n) = r.redact(&text);
            assert!(n >= 1, "{kind}: nothing replaced");
            assert!(!out.contains(core.as_str()), "{kind}: still in {out}");
            assert!(out.starts_with("before "), "{kind}: {out}");
            assert!(r.holds_secret(&secret).is_some(), "{kind} is a shape");
        }
    }

    /// A tool call's arguments are JSON: each text in them is redacted as it is.
    #[test]
    fn every_text_of_a_json_value_is_redacted_as_it_is() {
        let (_, token) = fake::secrets().remove(0);
        let pw = fake::env_value();
        let mut r = Redactor::new();
        r.set_home(r"C:\Users\someone");
        let mut v = serde_json::json!({
            "command": format!("echo \"hi\"\n{token}"),
            "cwd": r"C:\Users\someone\work",
            "password": pw,
            "env": { "API_KEYS": [pw, "short"] },
            "timeout": 30,
            "description": "says hi",
        });
        let n = r.redact_json(&mut v);
        assert_eq!(n, 4, "{v}");
        assert_eq!(
            v,
            serde_json::json!({
                "command": format!("echo \"hi\"\n{}", marker("GitHub token")),
                "cwd": r"~\work",
                "password": marker("secret value"),
                "env": { "API_KEYS": [marker("secret value"), "short"] },
                "timeout": 30,
                "description": "says hi",
            })
        );
    }

    #[test]
    fn env_values_home_and_email_are_replaced() {
        let dir = crate::testutil::TempDir::new("redact-env");
        let value = fake::env_value();
        std::fs::write(
            dir.path().join(".env.local"),
            format!("# comment\nexport API_URL=\"{value}\"\nDEBUG=1\n"),
        )
        .unwrap();
        let r = Redactor::for_repository(
            dir.path(),
            Some(Path::new("/Users/someone")),
            &["Some Person".into(), "person@company.test".into()],
        );
        let text = format!(
            "url {value} in /Users/someone/x by Some Person <person@company.test>, DEBUG=1"
        );
        let (out, _) = r.redact(&text);
        assert!(!out.contains(&value));
        assert!(!out.contains("/Users/someone"));
        assert!(!out.contains("Some Person"));
        assert!(!out.contains("person@company.test"));
        assert!(out.contains("~/x"));
        assert!(out.contains("DEBUG=1"), "short values stay: {out}");
        // A value in a code file is a reason to leave the file out.
        assert!(r.holds_secret(&format!("const U = '{value}';")).is_some());
    }

    #[test]
    fn plain_code_is_not_a_secret() {
        let r = Redactor::new();
        for text in [
            "let password = read_line();",
            "fn main() { println!(\"hello\"); }",
            "sha 5447cbfbb224039fd795c322e54039565e12d83d",
            "skip-this-test",
            "task-runner",
        ] {
            assert_eq!(r.holds_secret(text), None, "{text}");
        }
        let (out, _) = r.redact("PASSWORD=hunter2hunter2");
        assert_eq!(out, "PASSWORD=[hidden: secret value]");
    }

    #[test]
    fn secret_files_are_left_out_by_name() {
        for p in [
            ".env",
            "app/.env.production",
            "certs/server.pem",
            "deploy/id_ed25519",
            "gcp/service-account-prod.json",
            ".npmrc",
            "aws/credentials",
            ".docker/config.json",
            "ci/.Docker/config.json",
        ] {
            assert!(always_left_out(p).is_some(), "{p}");
        }
        for p in [
            "src/main.rs",
            "README.md",
            "env.rs",
            "keys.rs",
            "config.json",
            "docker/config.json",
        ] {
            assert_eq!(always_left_out(p), None, "{p}");
        }
    }

    #[test]
    fn redact_checked_refuses_when_a_shape_survives() {
        let r = Redactor::new();
        assert!(r.redact_checked("nothing here").is_ok());
        let (kind, secret) = &fake::secrets()[0];
        let out = r.redact_checked(&format!("a {secret}")).unwrap();
        assert!(!out.contains(secret.as_str()), "{kind}");
    }
}
