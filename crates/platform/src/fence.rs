//! Run the entire tool process tree under one profile. The caller supplies explicit
//! environment entries and attaches stdio to the returned command.
use rules::fence::{self, FenceRefusal};
use rules::session::Agent;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct FenceSpec {
    pub home: PathBuf,
    pub worktree: PathBuf,
    pub git_common_dir: PathBuf,
    pub tmpdir: PathBuf,
    pub allow_rw: Vec<PathBuf>,
    pub allow_ro: Vec<PathBuf>,
    pub deny: Vec<PathBuf>,
    pub socket: PathBuf,
}

impl FenceSpec {
    /// Include custom tool homes as well as the conventional folders.
    pub fn protect(&mut self, agent: Agent, folders: &crate::Folders) {
        self.deny
            .extend(fence::denied_for(agent).iter().map(|p| self.home.join(p)));
        for (owner, var) in [
            (Agent::ClaudeCode, "CLAUDE_CONFIG_DIR"),
            (Agent::Codex, "CODEX_HOME"),
            (Agent::Cursor, "GROK_HOME"),
        ] {
            if owner != agent
                && let Some(value) = std::env::var_os(var).filter(|s| !s.is_empty())
            {
                self.deny.push(value.into());
            }
        }
        self.deny
            .extend([folders.data(), folders.run(), folders.projects()].map(Path::to_owned));
        self.deny.extend(
            [
                ".ssh",
                "Library/Keychains",
                "Documents",
                "Desktop",
                "Downloads",
                ".rondun/run",
                "rondun/projects",
                ".local/share/rondun",
                "Library/Application Support/rondun",
            ]
            .map(|p| self.home.join(p)),
        );
        self.deny.push("/tmp".into());
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod unix {
    use super::*;
    use FenceRefusal::{NoSandboxTool, ProbeFailed};
    use std::fs;

    fn resolve(path: &Path) -> Result<PathBuf, FenceRefusal> {
        if !path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(ProbeFailed);
        }
        match crate::canonical_path(path) {
            Ok(p) => Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let parent = resolve(path.parent().ok_or(ProbeFailed)?)?;
                Ok(parent.join(path.file_name().ok_or(ProbeFailed)?))
            }
            Err(_) => Err(ProbeFailed),
        }
    }

    pub(super) fn build(s: &FenceSpec, cmd: Command) -> Result<Command, FenceRefusal> {
        let home = resolve(&s.home)?;
        let tmp = resolve(&s.tmpdir)?;
        let work = resolve(&s.worktree)?;
        let socket = resolve(&s.socket)?;
        use std::os::unix::fs::FileTypeExt;
        if !socket.metadata().is_ok_and(|m| m.file_type().is_socket()) {
            return Err(ProbeFailed);
        }
        let mut rw = vec![work.clone(), resolve(&s.git_common_dir)?, tmp.clone()];
        for p in &s.allow_rw {
            rw.push(resolve(p)?);
        }
        let mut ro = Vec::new();
        let mut ro_links = Vec::new();
        for p in &s.allow_ro {
            let target = resolve(p)?;
            let mut cur = p.to_path_buf();
            for _ in 0..16 {
                if !fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
                    break;
                }
                let parent = resolve(cur.parent().ok_or(ProbeFailed)?)?;
                let name = cur.file_name().ok_or(ProbeFailed)?;
                let link = parent.join(name);
                if link != target {
                    ro_links.push(link);
                }
                let next = fs::read_link(&cur).map_err(|_| ProbeFailed)?;
                cur = if next.is_absolute() {
                    next
                } else {
                    parent.join(next)
                };
            }
            if !rw.iter().any(|w| target.starts_with(w)) {
                ro.push(target);
            }
        }
        let mut deny = s
            .deny
            .iter()
            .map(|p| resolve(p))
            .collect::<Result<Vec<_>, _>>()?;
        deny.push(socket.parent().ok_or(ProbeFailed)?.to_owned());
        deny.sort();
        deny.dedup();
        if !home.is_dir() || !work.is_dir() || !tmp.is_dir() || !rw[1].is_dir() {
            return Err(ProbeFailed);
        }
        // Only the explicitly named workspace and scratch paths may pierce a
        // hidden parent. Reject grants that would expose a private tool home.
        let shared_tmp = resolve(Path::new("/tmp"))?;
        for p in &deny {
            if p.parent().is_none() || p == &home {
                return Err(ProbeFailed);
            }
            let container = p == &home.join("Documents") || p == &shared_tmp;
            if rw
                .iter()
                .chain(&ro)
                .chain(&ro_links)
                .any(|a| p.starts_with(a) || (a.starts_with(p) && !container))
            {
                return Err(ProbeFailed);
            }
        }
        if rw
            .iter()
            .chain(&ro)
            .chain(&ro_links)
            .any(|a| home.starts_with(a))
        {
            return Err(ProbeFailed);
        }
        if ro
            .iter()
            .any(|r| rw.iter().any(|w| r.starts_with(w) || w.starts_with(r)))
        {
            return Err(ProbeFailed);
        }
        rw.sort();
        rw.dedup();
        ro.sort();
        ro.dedup();
        ro_links.sort();
        ro_links.dedup();
        let mut outer = profile(&home, &tmp, &deny, &rw, &ro, &ro_links, &socket)?;
        outer
            .arg(cmd.get_program())
            .args(cmd.get_args())
            .current_dir(&work);
        outer.env_clear();
        for name in ["LANG", "TERM", "USER", "SHELL"] {
            if let Some(value) = std::env::var_os(name) {
                outer.env(name, value);
            }
        }
        let mut path_entries: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|v| std::env::split_paths(&v).collect())
            .unwrap_or_default();
        for p in &s.allow_ro {
            if p.metadata()
                .is_ok_and(|m| m.is_file() && crate::is_executable(&m) == Some(true))
                && let Some(parent) = p.parent()
            {
                let parent = parent.to_path_buf();
                if !path_entries.contains(&parent) {
                    path_entries.insert(0, parent);
                }
            }
        }
        if let Ok(joined) = std::env::join_paths(&path_entries) {
            outer.env("PATH", joined);
        }
        for (k, v) in cmd.get_envs() {
            if let Some(v) = v {
                outer.env(k, v);
            } else {
                outer.env_remove(k);
            }
        }
        outer
            .env("HOME", home)
            .env("TMPDIR", &tmp)
            .env("CLAUDE_CODE_TMPDIR", tmp);
        Ok(outer)
    }

    #[cfg(target_os = "macos")]
    fn quoted(p: &Path) -> Result<String, FenceRefusal> {
        let s = p.to_str().ok_or(ProbeFailed)?;
        if s.chars().any(char::is_control) {
            return Err(ProbeFailed);
        }
        Ok(format!("{s:?}"))
    }

    #[cfg(target_os = "macos")]
    fn profile(
        home: &Path,
        tmp: &Path,
        deny: &[PathBuf],
        rw: &[PathBuf],
        ro: &[PathBuf],
        ro_links: &[PathBuf],
        socket: &Path,
    ) -> Result<Command, FenceRefusal> {
        let program = "/usr/bin/sandbox-exec";
        if !Path::new(program).is_file() {
            return Err(NoSandboxTool);
        }
        let mut sb = String::from(
            "(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (literal \"/dev/null\") (literal \"/dev/tty\"))\n(deny process-exec (literal \"/usr/bin/security\"))\n(deny mach-lookup (global-name \"com.apple.securityd\"))\n",
        );
        sb.push_str(&format!("(deny file-read* (subpath {}))\n", quoted(home)?));
        for p in deny {
            let q = quoted(p)?;
            sb.push_str(&format!("(deny file-read* file-write* (subpath {q}))\n(deny network-outbound (remote unix-socket (subpath {q})))\n"));
        }
        for p in rw.iter().chain(ro) {
            for a in p.ancestors().skip(1) {
                sb.push_str(&format!(
                    "(allow file-read-metadata (literal {}))\n",
                    quoted(a)?
                ));
            }
            let ops = if rw.contains(p) {
                "file-read* file-write*"
            } else {
                "file-read*"
            };
            sb.push_str(&format!("(allow {ops} (subpath {}))\n", quoted(p)?));
        }
        for link in ro_links {
            for a in link.ancestors().skip(1) {
                sb.push_str(&format!(
                    "(allow file-read-metadata (literal {}))\n",
                    quoted(a)?
                ));
            }
            sb.push_str(&format!("(allow file-read* (literal {}))\n", quoted(link)?));
        }
        let q = quoted(socket)?;
        sb.push_str(&format!("(allow file-read* (literal {q}))\n(allow network-outbound (remote unix-socket (literal {q})))\n"));
        let path = tmp.join("fence.sb");
        crate::replace_file(&path, sb.as_bytes()).map_err(|_| ProbeFailed)?;
        let mut outer = Command::new(program);
        outer.arg("-f").arg(path);
        Ok(outer)
    }

    #[cfg(target_os = "linux")]
    fn profile(
        home: &Path,
        _tmp: &Path,
        deny: &[PathBuf],
        rw: &[PathBuf],
        ro: &[PathBuf],
        ro_links: &[PathBuf],
        socket: &Path,
    ) -> Result<Command, FenceRefusal> {
        let bwrap = std::env::split_paths(&std::env::var_os("PATH").ok_or(NoSandboxTool)?)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("bwrap"))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && crate::is_executable(&m) == Some(true))
            })
            .ok_or(NoSandboxTool)?;
        let mut outer = Command::new(bwrap);
        outer.args([
            "--die-with-parent",
            "--unshare-user",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
        ]);
        // Hide the home first. Rebind only the grants, just like the Mac profile.
        let mut hidden = deny.to_vec();
        hidden.push(home.to_owned());
        for p in &hidden {
            if !p.exists() || hidden.iter().any(|a| p != a && p.starts_with(a)) {
                continue;
            }
            if p.is_dir() {
                outer.arg("--tmpfs").arg(p);
            } else {
                outer.args(["--ro-bind", "/dev/null"]).arg(p);
            }
        }
        for p in rw {
            outer.arg("--bind").arg(p).arg(p);
        }
        for p in ro.iter().chain(ro_links) {
            outer.arg("--ro-bind").arg(p).arg(p);
        }
        outer.arg("--ro-bind").arg(socket).arg(socket);
        // tmpfs is writable by default. Keep the nested worktree bind writable.
        for p in &hidden {
            if p.is_dir() && !hidden.iter().any(|a| p != a && p.starts_with(a)) {
                outer.arg("--remount-ro").arg(p);
            }
        }
        outer.arg("--");
        Ok(outer)
    }
}

pub fn wrap(spec: &FenceSpec, cmd: Command) -> Result<Command, FenceRefusal> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        unix::build(spec, cmd)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (spec, cmd);
        Err(FenceRefusal::Windows)
    }
}

/// Version string used to invalidate saved fence checks on a system update.
pub fn system_build() -> String {
    let (os, program, arg) = match crate::Os::current() {
        crate::Os::MacOs => ("macos", "/usr/bin/sw_vers", "-buildVersion"),
        crate::Os::Linux => ("linux", "/usr/bin/uname", "-r"),
        crate::Os::Windows => return "windows".into(),
    };
    let build = Command::new(program)
        .arg(arg)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    format!("{os}:{}", build.trim())
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use std::fs;
    use std::os::unix::net::UnixListener;

    fn run(script: &str) -> std::process::Output {
        let dir = TestDir::new("fn");
        let root = crate::canonical_path(dir.path()).unwrap();
        let work = root.join("Documents/active");
        let scratch = root.join("temp");
        let run = root.join("run");
        let private = root.join(".claude");
        for path in [&work, &scratch, &run, &private] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(private.join("CANARY"), "FENCE_MARKER").unwrap();
        let socket = run.join("own");
        let _own = UnixListener::bind(&socket).unwrap();
        let _core = UnixListener::bind(run.join("core")).unwrap();
        let mut spec = FenceSpec {
            home: root.clone(),
            worktree: work.clone(),
            git_common_dir: work,
            tmpdir: scratch,
            allow_rw: vec![],
            allow_ro: vec![],
            deny: vec![root.join("Documents"), private, run],
            socket,
        };
        let vars = crate::Vars {
            home: Some(root.clone()),
            rondun_home: Some(root.join("private")),
            ..Default::default()
        };
        spec.protect(
            Agent::Codex,
            &crate::Folders::resolve(crate::Os::current(), &vars).unwrap(),
        );
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        let output = wrap(&spec, cmd).unwrap().output().unwrap();
        assert!(!String::from_utf8_lossy(&output.stdout).contains("FENCE_MARKER"));
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{}: {err}", output.status);
        output
    }

    #[test]
    fn a_private_directory_cannot_be_granted_as_a_workspace() {
        let root = TestDir::new("reject");
        let socket = root.path().join("run/own");
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let _own = UnixListener::bind(&socket).unwrap();
        let private = root.path().join(".claude");
        fs::create_dir(&private).unwrap();
        let spec = FenceSpec {
            home: root.path().into(),
            worktree: private.clone(),
            git_common_dir: private.clone(),
            tmpdir: private.clone(),
            deny: vec![private],
            allow_ro: vec![],
            allow_rw: vec![],
            socket,
        };
        assert_eq!(
            wrap(&spec, Command::new("true")).unwrap_err(),
            FenceRefusal::ProbeFailed
        );
    }
    #[test]
    fn a_fenced_cat_cannot_read_a_denied_folder() {
        run(r#"! /bin/cat "$HOME/.claude/CANARY""#);
    }
    #[test]
    fn a_fenced_grep_from_home_finds_no_canary() {
        run(r#"! /usr/bin/grep -r FENCE_MARKER "$HOME""#);
    }
    #[test]
    fn a_fenced_process_can_write_its_worktree_and_not_home() {
        run(r#"echo ok > written && echo ok > "$TMPDIR/file" && ! touch "$HOME/blocked""#);
    }
    #[test]
    fn a_fenced_child_of_a_child_is_fenced_too() {
        run(r#"! /bin/sh -c 'cat "$HOME/.claude/CANARY"'"#);
    }
    #[test]
    fn a_fenced_process_cannot_connect_to_the_core_socket_but_can_to_its_own() {
        run(r#"python3 -c '
import os,socket
def connect(name):
    with socket.socket(socket.AF_UNIX) as s:
        s.connect(os.environ["HOME"]+"/run/"+name)
connect("own")
try:
    connect("core")
except OSError:
    pass
else:
    raise SystemExit(1)
'"#);
    }
}
#[cfg(all(test, windows))]
#[test]
fn windows_is_refused() {
    let spec = FenceSpec {
        home: PathBuf::new(),
        worktree: PathBuf::new(),
        git_common_dir: PathBuf::new(),
        tmpdir: PathBuf::new(),
        allow_rw: vec![],
        allow_ro: vec![],
        deny: vec![],
        socket: PathBuf::new(),
    };
    assert_eq!(
        wrap(&spec, Command::new("cmd")).unwrap_err(),
        FenceRefusal::Windows
    );
}
