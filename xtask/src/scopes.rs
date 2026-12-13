//! `cargo xtask scopes [--check]`: one definition for hushrun's scopes (06, section 3.4).
//!
//! hushrun decides a scope's inputs only from its globs; it doesn't read `Cargo.toml`. A scope
//! that misses a dependency gives a wrong skip, the one failure hushrun can't see. So the
//! `scopes:` block of `hushrun.yaml` is written from `cargo metadata` here, and `--check` fails
//! when it is stale, and when:
//!
//! - a `.rs` file uses `include_str!` or `include_bytes!` on a path outside its crate's `src/`
//!   (or, for a test file, outside its crate), or on a `.md` file, or not on a plain literal;
//! - OS-specific `cfg` appears outside `crates/platform` and `desktop/`;
//! - a check's `-p` list in `.github/workflows/ci.yml` names a crate its scope doesn't hold whole;
//! - a `-windows` check's command differs from its any-system twin;
//! - a check in `hushrun.yaml` isn't run by `ci.yml`, or `ci.yml` names an unknown scope;
//! - a `[patch]` or a path dependency leaves the repository;
//! - a file sits under `server/`, `web/`, `site/` or `deploy/`, or a crate depends on `server`
//!   or `server-db` (this repository is public; 06, section 1.3).

use crate::files::{rel, write_whole};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The root files every Rust scope includes ("R" in 06, section 3.2).
const ROOT_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/**",
    "clippy.toml",
];

/// A scope built from crates: the crates its checks test (whole), extra globs, and whether
/// Markdown is left out.
struct CrateScope {
    name: &'static str,
    tested: &'static [&'static str],
    extra: &'static [&'static str],
    exclude_md: bool,
}

/// The scopes of 06, section 3.2, in the order `hushrun.yaml` lists them. This table is the one
/// place a scope's crates are named.
const CRATE_SCOPES: &[CrateScope] = &[
    CrateScope {
        name: "contract",
        tested: &["rules", "api"],
        extra: &[],
        exclude_md: true,
    },
    CrateScope {
        name: "gen",
        tested: &["xtask"],
        extra: &["contract/**"],
        exclude_md: false,
    },
    CrateScope {
        name: "adapters",
        tested: &["adapters"],
        extra: &[],
        exclude_md: true,
    },
    CrateScope {
        name: "settings-writer",
        tested: &["settings-writer"],
        extra: &[],
        exclude_md: true,
    },
    CrateScope {
        name: "checkpoint",
        tested: &["checkpoint"],
        extra: &[],
        exclude_md: true,
    },
    CrateScope {
        name: "platform",
        tested: &["platform"],
        extra: &[],
        exclude_md: true,
    },
    CrateScope {
        name: "local",
        tested: &["store", "local-core", "cli", "update", "release"],
        extra: &[],
        exclude_md: true,
    },
    CrateScope {
        name: "desktop-logic",
        tested: &["desktop-model", "desktop-link"],
        extra: &[],
        exclude_md: true,
    },
    CrateScope {
        name: "desktop-ui",
        tested: &["desktop-model", "desktop-link", "desktop-views"],
        extra: &["brand/fonts/**"],
        exclude_md: true,
    },
    // The brand scan reads every desktop file at run time, so any of them reruns it.
    CrateScope {
        name: "desktop-scan",
        tested: &["desktop-model"],
        extra: &["desktop/**"],
        exclude_md: true,
    },
    CrateScope {
        name: "desktop-app",
        tested: &[
            "desktop-model",
            "desktop-link",
            "desktop-views",
            "desktop-native",
            "desktop",
        ],
        extra: &["desktop/packaging/**", "brand/fonts/**"],
        exclude_md: true,
    },
];

/// Crates that every scope using them holds whole: their files are read at run time by the
/// tests of other crates (saved hook samples, example answers).
const ALWAYS_WHOLE: &[&str] = &["testkit"];

/// Folders that never belong in this public repository.
const PRIVATE_FOLDERS: &[&str] = &["server", "web", "site", "deploy"];

struct Package {
    name: String,
    dir: String,
    /// (name, dir, kind): `kind` is `None` for a normal dependency, `dev` or `build`.
    path_deps: Vec<(String, String, Option<String>)>,
}

struct Scope {
    name: &'static str,
    include: Vec<String>,
    exclude: Vec<String>,
    /// Crates held whole, for the `-p` check.
    whole: BTreeSet<String>,
}

fn metadata(root: &Path, problems: &mut Vec<String>) -> Vec<Package> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(root)
        .output()
        .expect("run cargo metadata");
    if !out.status.success() {
        problems.push(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
        return Vec::new();
    }
    let meta: Value = serde_json::from_slice(&out.stdout).expect("metadata JSON");
    let root_canon = root.canonicalize().expect("root");
    let mut packages = Vec::new();
    for p in meta["packages"].as_array().into_iter().flatten() {
        let manifest = PathBuf::from(p["manifest_path"].as_str().unwrap_or_default());
        let dir = manifest.parent().expect("crate folder").to_path_buf();
        let mut path_deps = Vec::new();
        for d in p["dependencies"].as_array().into_iter().flatten() {
            let Some(path) = d["path"].as_str() else {
                continue;
            };
            let path = PathBuf::from(path);
            let canon = path.canonicalize().unwrap_or(path.clone());
            if !canon.starts_with(&root_canon) {
                problems.push(format!(
                    "{} has a path dependency outside the repository: {}",
                    p["name"].as_str().unwrap_or_default(),
                    path.display()
                ));
                continue;
            }
            path_deps.push((
                d["name"].as_str().unwrap_or_default().to_owned(),
                rel(&root_canon, &canon),
                d["kind"].as_str().map(str::to_owned),
            ));
            let dep_name = d["name"].as_str().unwrap_or_default();
            if dep_name == "server" || dep_name == "server-db" {
                problems.push(format!(
                    "{} depends on {dep_name}: server code is private",
                    p["name"]
                ));
            }
        }
        let dir_canon = dir.canonicalize().unwrap_or(dir);
        packages.push(Package {
            name: p["name"].as_str().unwrap_or_default().to_owned(),
            dir: rel(&root_canon, &dir_canon),
            path_deps,
        });
    }
    packages
}

fn build_scope(
    def: &CrateScope,
    packages: &[Package],
    root: &Path,
    problems: &mut Vec<String>,
) -> Scope {
    let by_name: BTreeMap<&str, &Package> = packages.iter().map(|p| (p.name.as_str(), p)).collect();
    let mut whole: Vec<String> = def.tested.iter().map(|s| s.to_string()).collect();
    for t in def.tested {
        if !by_name.contains_key(t) {
            problems.push(format!("scope {}: no crate named {t}", def.name));
        }
    }
    // The tested crates' path dependencies of every kind, then the non-dev path dependencies of
    // those, closed.
    let mut reached: BTreeSet<String> = BTreeSet::new();
    let mut queue: Vec<String> = Vec::new();
    for t in def.tested {
        if let Some(p) = by_name.get(t) {
            for (name, _, _) in &p.path_deps {
                queue.push(name.clone());
            }
        }
    }
    while let Some(name) = queue.pop() {
        if !reached.insert(name.clone()) {
            continue;
        }
        if let Some(p) = by_name.get(name.as_str()) {
            for (dep, _, kind) in &p.path_deps {
                if kind.as_deref() != Some("dev") {
                    queue.push(dep.clone());
                }
            }
        }
    }
    for w in ALWAYS_WHOLE {
        if reached.contains(*w) && !whole.iter().any(|x| x == w) {
            whole.push(w.to_string());
        }
    }
    let mut include: Vec<String> = Vec::new();
    for w in &whole {
        if let Some(p) = by_name.get(w.as_str()) {
            include.push(format!("{}/**", p.dir));
        }
    }
    let mut dep_dirs: Vec<&Package> = reached
        .iter()
        .filter(|n| !whole.contains(n))
        .filter_map(|n| by_name.get(n.as_str()).copied())
        .collect();
    dep_dirs.sort_by(|a, b| a.dir.cmp(&b.dir));
    for p in dep_dirs {
        include.push(format!("{}/Cargo.toml", p.dir));
        include.push(format!("{}/src/**", p.dir));
        if root.join(&p.dir).join("build.rs").exists() {
            include.push(format!("{}/build.rs", p.dir));
        }
    }
    include.extend(def.extra.iter().map(|s| s.to_string()));
    include.extend(ROOT_FILES.iter().map(|s| s.to_string()));
    Scope {
        name: def.name,
        include,
        exclude: if def.exclude_md {
            vec!["**/*.md".into()]
        } else {
            Vec::new()
        },
        whole: whole.into_iter().collect(),
    }
}

fn all_scopes(packages: &[Package], root: &Path, problems: &mut Vec<String>) -> Vec<Scope> {
    let mut scopes: Vec<Scope> = CRATE_SCOPES
        .iter()
        .map(|d| build_scope(d, packages, root, problems))
        .collect();
    scopes.push(Scope {
        name: "rust-fmt",
        include: ["**/*.rs", "rustfmt.toml", "rust-toolchain.toml"]
            .map(String::from)
            .to_vec(),
        exclude: Vec::new(),
        whole: BTreeSet::new(),
    });
    scopes.push(Scope {
        name: "scopes",
        include: vec!["**".into()],
        exclude: Vec::new(),
        whole: BTreeSet::new(),
    });
    scopes
}

fn render(scopes: &[Scope]) -> String {
    let mut out = String::from("scopes:\n");
    for s in scopes {
        out.push_str(&format!("  {}:\n    include:\n", s.name));
        for g in &s.include {
            out.push_str(&format!("      - \"{g}\"\n"));
        }
        if !s.exclude.is_empty() {
            out.push_str("    exclude:\n");
            for g in &s.exclude {
                out.push_str(&format!("      - \"{g}\"\n"));
            }
        }
    }
    out
}

/// Splits `hushrun.yaml` around its `scopes:` block: (before, block, after). The block runs to
/// the next line that starts in column 0.
fn split_block<'a>(text: &'a str, key: &str) -> Option<(&'a str, &'a str, &'a str)> {
    let start = if text.starts_with(&format!("{key}:\n")) {
        0
    } else {
        text.find(&format!("\n{key}:\n"))? + 1
    };
    let body_start = start + key.len() + 2;
    let mut end = text.len();
    let mut offset = body_start;
    for line in text[body_start..].split_inclusive('\n') {
        if !line.starts_with(' ') && !line.trim().is_empty() {
            end = offset;
            break;
        }
        offset += line.len();
    }
    Some((&text[..start], &text[start..end], &text[end..]))
}

/// `hushrun run --scope S NAME -- COMMAND` lines of the CI workflow.
struct CiCheck {
    scope: String,
    name: String,
    command: String,
}

fn ci_checks(text: &str) -> Vec<CiCheck> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
        let Some(i) = line.find("hushrun run --scope ") else {
            continue;
        };
        let rest = &line[i + "hushrun run --scope ".len()..];
        let mut words = rest.splitn(3, ' ');
        let (Some(scope), Some(name), Some(tail)) = (words.next(), words.next(), words.next())
        else {
            continue;
        };
        let command = tail.strip_prefix("-- ").unwrap_or(tail).trim().to_owned();
        out.push(CiCheck {
            scope: scope.to_owned(),
            name: name.to_owned(),
            command,
        });
    }
    out
}

fn packages_named(command: &str) -> Vec<String> {
    let words: Vec<&str> = command.split_whitespace().collect();
    words
        .windows(2)
        .filter(|w| w[0] == "-p")
        .map(|w| w[1].to_owned())
        .collect()
}

fn yaml_checks(text: &str) -> Vec<String> {
    let Some((_, block, _)) = split_block(text, "checks") else {
        return Vec::new();
    };
    block
        .lines()
        .filter_map(|l| {
            let name = l.strip_prefix("  ")?;
            if name.starts_with(' ') || name.starts_with('#') {
                return None;
            }
            Some(name.split(':').next()?.trim().to_owned())
        })
        .filter(|n| !n.is_empty())
        .collect()
}

fn rust_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = ["crates", "desktop", "xtask"]
        .iter()
        .map(|d| root.join(d))
        .collect();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "target" && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if name.ends_with(".rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// The crate folder of a file: the nearest folder with a `Cargo.toml`.
fn crate_dir(file: &Path) -> Option<PathBuf> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d.join("Cargo.toml").exists() {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

/// Folders outside a crate that code may include, because every scope holding a crate that
/// includes them lists them in its `extra` (the desktop's font files: `desktop-ui` and
/// `desktop-app`).
const SHARED_INCLUDES: &[&str] = &["brand/fonts"];

fn scan_sources(root: &Path, problems: &mut Vec<String>) {
    // Built from pieces, so this file doesn't match itself.
    let os_cfgs = [
        concat!("cfg", "(target_os"),
        concat!("cfg", "(target_family"),
        concat!("cfg", "(windows)"),
        concat!("cfg", "(unix)"),
        concat!("cfg", "!(windows)"),
        concat!("cfg", "!(unix)"),
        concat!("cfg", "!(target_os"),
        concat!("cfg", "(not(windows))"),
        concat!("cfg", "(not(unix))"),
    ];
    let includes = [concat!("include_", "str!("), concat!("include_", "bytes!(")];
    for file in rust_files(root) {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let shown = rel(root, &file);
        let os_allowed = shown.starts_with("crates/platform/") || shown.starts_with("desktop/");
        if !os_allowed {
            for needle in os_cfgs {
                if text.contains(needle) {
                    problems.push(format!("{shown}: `{needle}…` belongs in crates/platform"));
                }
            }
        }
        for needle in includes {
            for (at, _) in text.match_indices(needle) {
                let arg = text[at + needle.len()..].trim_start();
                let Some(literal) = arg.strip_prefix('"').and_then(|a| a.split('"').next()) else {
                    problems.push(format!("{shown}: {needle} takes a plain literal path here"));
                    continue;
                };
                let target = file.parent().expect("folder").join(literal);
                let Some(krate) = crate_dir(&file) else {
                    continue;
                };
                let in_src = file.starts_with(krate.join("src"));
                let limit = if in_src {
                    krate.join("src")
                } else {
                    krate.clone()
                };
                let normal = normalize(&target);
                let shared = SHARED_INCLUDES
                    .iter()
                    .any(|dir| normal.starts_with(normalize(&root.join(dir))));
                if !normal.starts_with(normalize(&limit)) && !shared {
                    problems.push(format!(
                        "{shown}: {needle}\"{literal}\") reads outside {}: a dependent's scope would miss it",
                        rel(root, &limit)
                    ));
                }
                if literal.ends_with(".md") {
                    problems.push(format!(
                        "{shown}: reads Markdown into code, but Rust scopes leave out **/*.md"
                    ));
                }
            }
        }
    }
}

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

pub fn run(root: &Path, check: bool) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    let packages = metadata(root, &mut problems);
    let scopes = all_scopes(&packages, root, &mut problems);

    // The scopes block.
    let yaml_path = root.join("hushrun.yaml");
    let yaml =
        std::fs::read_to_string(&yaml_path).map_err(|e| vec![format!("hushrun.yaml: {e}")])?;
    let Some((before, block, after)) = split_block(&yaml, "scopes") else {
        return Err(vec!["hushrun.yaml has no `scopes:` block".into()]);
    };
    let wanted = render(&scopes);
    if block != wanted {
        if check {
            problems.push("hushrun.yaml: the scopes block differs from cargo metadata: run `cargo xtask scopes` and commit it".into());
        } else {
            let text = format!("{before}{wanted}{after}");
            write_whole(&yaml_path, text.as_bytes())
                .map_err(|e| vec![format!("hushrun.yaml: {e}")])?;
            println!("xtask: wrote the scopes block of hushrun.yaml");
        }
    }

    // The checks in ci.yml against the scopes.
    let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap_or_default();
    let checks = ci_checks(&ci);
    if checks.is_empty() {
        problems.push(".github/workflows/ci.yml runs no check through hushrun".into());
    }
    let by_name: BTreeMap<&str, &Scope> = scopes.iter().map(|s| (s.name, s)).collect();
    let mut commands: BTreeMap<&str, &str> = BTreeMap::new();
    for c in &checks {
        commands.insert(&c.name, &c.command);
        let Some(scope) = by_name.get(c.scope.as_str()) else {
            problems.push(format!(
                "ci.yml: check {} names scope {}, which hushrun.yaml doesn't have",
                c.name, c.scope
            ));
            continue;
        };
        let runs_crates = ["cargo nextest run", "cargo test", "cargo clippy"]
            .iter()
            .any(|k| c.command.contains(k));
        if runs_crates {
            for p in packages_named(&c.command) {
                if !scope.whole.contains(&p) {
                    problems.push(format!(
                        "ci.yml: check {} runs -p {p}, but scope {} doesn't hold {p} whole: its tests' files are outside the scope",
                        c.name, c.scope
                    ));
                }
            }
        }
    }
    for c in &checks {
        if let Some(base) = c.name.strip_suffix("-windows")
            && let Some(twin) = commands.get(base)
            && *twin != c.command
        {
            problems.push(format!(
                "ci.yml: {} runs another command than {base}",
                c.name
            ));
        }
    }
    for name in yaml_checks(&yaml) {
        if !commands.contains_key(name.as_str()) {
            problems.push(format!("hushrun.yaml: check {name} isn't run by ci.yml"));
        }
    }

    // Leaks and escapes.
    if std::fs::read_to_string(root.join("Cargo.toml"))
        .unwrap_or_default()
        .contains("[patch")
    {
        problems.push(
            "Cargo.toml has a [patch] section: patch on the command line, never in a commit".into(),
        );
    }
    for folder in PRIVATE_FOLDERS {
        if root.join(folder).exists() {
            problems.push(format!("{folder}/ exists: server, web, site and deploy files belong in the private repository"));
        }
    }
    scan_sources(root, &mut problems);

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scopes_block_is_found_between_top_level_keys() {
        let text = "version: 1\nscopes:\n  a:\n    include: [x]\n# note\nchecks:\n  t: {}\n";
        let (before, block, after) = split_block(text, "scopes").unwrap();
        assert_eq!(before, "version: 1\n");
        assert_eq!(block, "scopes:\n  a:\n    include: [x]\n");
        assert_eq!(after, "# note\nchecks:\n  t: {}\n");
        assert_eq!(yaml_checks(text), ["t"]);
    }

    #[test]
    fn ci_lines_are_read() {
        let ci = "      - run: hushrun run --scope contract contract-test -- cargo nextest run -p rules -p api --locked\n";
        let checks = ci_checks(ci);
        assert_eq!(checks[0].scope, "contract");
        assert_eq!(checks[0].name, "contract-test");
        assert_eq!(packages_named(&checks[0].command), ["rules", "api"]);
    }
}
