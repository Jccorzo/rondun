//! Starting the desktop app at login (desktop/experience.md, 6.1; plan 01, "Start"). Off at
//! first; the person turns it on in Tools, and `uninstall` turns it off.
//!
//! The state has one home, the system's own entry, and nothing else keeps a copy: the app reads
//! [`LoginItem::state`] when it shows the switch and again after each change.
//!
//! | System | Entry | On means |
//! |---|---|---|
//! | macOS | `~/Library/LaunchAgents/com.rondun.desktop.plist` | the file exists |
//! | Windows | value `rondun` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | the value exists |
//! | Linux | `$XDG_CONFIG_HOME/autostart/rondun.desktop`, else `~/.config/autostart/…` | the file exists and isn't marked hidden or disabled |
//!
//! macOS: plan 01 names `SMAppService`, which only works from a signed app bundle. A LaunchAgent
//! file is what `SMAppService.agent` registers too, and it works unsigned, so it is used until
//! the signed bundle exists (docs/open-questions.md, D7).
//!
//! With [`crate::HOME_VARIABLE`] set, the entry moves with everything else, to a place the system
//! never reads: tests and a second copy never start anything at login.

use crate::{Os, Vars};
use std::io;
use std::path::{Path, PathBuf};

/// The LaunchAgent's label, the same as the app bundle's identifier.
pub const LAUNCH_AGENT_LABEL: &str = "com.rondun.desktop";

/// The argument the entry passes, so the app starts in the menu bar without opening its window.
pub const AT_LOGIN_ARG: &str = "--at-login";

/// The registry key of programs started at login, under `HKEY_CURRENT_USER`.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Whether the app starts at login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginState {
    Off,
    /// It does, and starts `program`, which may be another copy than this one.
    On {
        program: String,
    },
}

/// Where the entry lives.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    LaunchAgent(PathBuf),
    Autostart(PathBuf),
    /// A value under a key of `HKEY_CURRENT_USER`.
    RunKey {
        key: String,
        value: String,
    },
}

/// The app's login entry on this system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginItem {
    place: Place,
}

fn missing(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("rondun can't find where login items go: {what} is not set"),
    )
}

impl LoginItem {
    /// This machine's entry, from this process's variables.
    pub fn from_env() -> io::Result<LoginItem> {
        LoginItem::resolve(Os::current(), &Vars::from_process()?)
    }

    /// The entry for `os` with `vars`. Pure: nothing is read or written.
    pub fn resolve(os: Os, vars: &Vars) -> io::Result<LoginItem> {
        let place = if let Some(root) = &vars.rondun_home {
            match os {
                Os::MacOs => Place::LaunchAgent(
                    root.join("LaunchAgents")
                        .join(format!("{LAUNCH_AGENT_LABEL}.plist")),
                ),
                Os::Linux => Place::Autostart(root.join("autostart").join("rondun.desktop")),
                Os::Windows => Place::RunKey {
                    key: format!(
                        r"Software\rondun\home-{:016x}\Run",
                        crate::folders::fnv(&root.to_string_lossy())
                    ),
                    value: crate::APP_FOLDER.into(),
                },
            }
        } else {
            match os {
                Os::MacOs => {
                    let home = vars.home.as_deref().ok_or_else(|| missing("HOME"))?;
                    Place::LaunchAgent(
                        home.join("Library")
                            .join("LaunchAgents")
                            .join(format!("{LAUNCH_AGENT_LABEL}.plist")),
                    )
                }
                Os::Linux => {
                    let config = match vars.xdg_config_home.as_deref().filter(|p| p.is_absolute()) {
                        Some(c) => c.to_owned(),
                        None => vars
                            .home
                            .as_deref()
                            .ok_or_else(|| missing("HOME"))?
                            .join(".config"),
                    };
                    Place::Autostart(config.join("autostart").join("rondun.desktop"))
                }
                Os::Windows => Place::RunKey {
                    key: RUN_KEY.into(),
                    value: crate::APP_FOLDER.into(),
                },
            }
        };
        Ok(LoginItem { place })
    }

    /// Where the entry is, in words: a path, or `HKCU\…\Run\rondun`.
    pub fn describe(&self) -> String {
        match &self.place {
            Place::LaunchAgent(p) | Place::Autostart(p) => p.display().to_string(),
            Place::RunKey { key, value } => format!(r"HKCU\{key}\{value}"),
        }
    }

    /// Whether the app starts at login now, read from the entry.
    pub fn state(&self) -> io::Result<LoginState> {
        let program = match &self.place {
            Place::LaunchAgent(p) => read(p)?.map(|t| plist_program(&t)),
            Place::Autostart(p) => read(p)?.map(|t| autostart_program(&t)),
            Place::RunKey { key, value } => {
                crate::sys::user_registry_get(key, value)?.map(|t| Some(run_program(&t)))
            }
        };
        Ok(match program {
            // No entry, or one the person disabled.
            None | Some(None) => LoginState::Off,
            Some(Some(program)) => LoginState::On { program },
        })
    }

    /// Starts `program` at login from now on, replacing an entry for another copy.
    pub fn turn_on(&self, program: &Path) -> io::Result<()> {
        let program = program.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a path the system can start", program.display()),
            )
        })?;
        match &self.place {
            Place::LaunchAgent(p) => write(p, &plist_text(program)),
            Place::Autostart(p) => write(p, &autostart_text(program)),
            Place::RunKey { key, value } => {
                crate::sys::user_registry_set(key, value, &run_text(program))
            }
        }
    }

    /// Stops starting at login. Already off is fine.
    pub fn turn_off(&self) -> io::Result<()> {
        match &self.place {
            Place::LaunchAgent(p) | Place::Autostart(p) => match std::fs::remove_file(p) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            },
            Place::RunKey { key, value } => crate::sys::user_registry_delete(key, value),
        }
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::replace_file(path, text.as_bytes())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The LaunchAgent that starts `program` when the person logs in, in their own session.
pub(crate) fn plist_text(program: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>{AT_LOGIN_ARG}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
  <key>LimitLoadToSessionType</key>
  <string>Aqua</string>
</dict>
</plist>
"#,
        xml_escape(program)
    )
}

/// The program a LaunchAgent starts: the first string of `ProgramArguments`. `None` when the
/// file is marked `Disabled`, or names no program.
pub(crate) fn plist_program(text: &str) -> Option<String> {
    if let Some(i) = text.find("<key>Disabled</key>")
        && text[i..]
            .trim_start_matches("<key>Disabled</key>")
            .trim_start()
            .starts_with("<true/>")
    {
        return None;
    }
    let args = &text[text.find("<key>ProgramArguments</key>")?..];
    let start = args.find("<string>")? + "<string>".len();
    let end = start + args[start..].find("</string>")?;
    Some(xml_unescape(&args[start..end]))
}

/// One argument of an `Exec=` line: quoted when it needs to be, with `"`, `` ` ``, `$` and `\`
/// escaped inside the quotes, and `%` doubled (the Desktop Entry spec).
fn exec_arg(arg: &str) -> String {
    let doubled = arg.replace('%', "%%");
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c.is_whitespace() || "\"'\\><~|&;$*?#()`".contains(c))
    {
        return doubled;
    }
    let mut out = String::from("\"");
    for c in doubled.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// The first argument of an `Exec=` value, undoing [`exec_arg`].
fn exec_first(value: &str) -> Option<String> {
    let value = value.trim_start();
    let mut out = String::new();
    if let Some(rest) = value.strip_prefix('"') {
        let mut chars = rest.chars();
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => out.push(chars.next()?),
                c => out.push(c),
            }
        }
    } else {
        out = value.split_whitespace().next()?.to_owned();
    }
    let out = out.replace("%%", "%");
    (!out.is_empty()).then_some(out)
}

/// The XDG autostart file that starts `program` at login.
pub(crate) fn autostart_text(program: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec} {AT_LOGIN_ARG}\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
        name = crate::APP_FOLDER,
        exec = exec_arg(program),
    )
}

/// The program an autostart file starts. `None` when the person turned it off in their
/// desktop's settings, which marks the file `Hidden=true` or `X-GNOME-Autostart-enabled=false`.
pub(crate) fn autostart_program(text: &str) -> Option<String> {
    let mut exec = None;
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match (k.trim(), v.trim()) {
            ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => return None,
            ("Exec", v) => exec = exec_first(v),
            _ => {}
        }
    }
    exec
}

/// The `Run` value: the program, quoted, and the argument.
pub(crate) fn run_text(program: &str) -> String {
    format!("\"{program}\" {AT_LOGIN_ARG}")
}

/// The program a `Run` value starts: the quoted first part, or the text up to a space.
pub(crate) fn run_program(text: &str) -> String {
    let text = text.trim();
    match text.strip_prefix('"').and_then(|r| r.split_once('"')) {
        Some((program, _)) => program.to_owned(),
        None => text.split(' ').next().unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    fn vars(home: &Path) -> Vars {
        Vars {
            home: Some(home.to_owned()),
            ..Vars::default()
        }
    }

    #[test]
    fn each_system_has_its_place() {
        let home = Path::new("/home/ana");
        let mac = LoginItem::resolve(Os::MacOs, &vars(home)).unwrap();
        assert_eq!(
            mac.describe(),
            home.join("Library")
                .join("LaunchAgents")
                .join("com.rondun.desktop.plist")
                .display()
                .to_string()
        );
        let linux = LoginItem::resolve(Os::Linux, &vars(home)).unwrap();
        assert_eq!(
            linux.place,
            Place::Autostart(home.join(".config/autostart/rondun.desktop"))
        );
        // A path that is absolute where the test runs: `/cfg` isn't on Windows.
        let cfg = std::env::temp_dir().join("cfg");
        let xdg = LoginItem::resolve(
            Os::Linux,
            &Vars {
                xdg_config_home: Some(cfg.clone()),
                ..vars(home)
            },
        )
        .unwrap();
        assert_eq!(
            xdg.place,
            Place::Autostart(cfg.join("autostart").join("rondun.desktop"))
        );
        let win = LoginItem::resolve(Os::Windows, &Vars::default()).unwrap();
        assert_eq!(
            win.describe(),
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run\rondun"
        );
    }

    #[test]
    fn with_rondun_home_the_entry_is_where_no_system_reads() {
        let root = Path::new("/tmp/as-test");
        let v = Vars {
            rondun_home: Some(root.into()),
            home: Some("/home/ana".into()),
            ..Vars::default()
        };
        for os in [Os::MacOs, Os::Linux] {
            let item = LoginItem::resolve(os, &v).unwrap();
            assert!(
                item.describe().starts_with(&root.display().to_string()),
                "{os:?}: {}",
                item.describe()
            );
        }
        let win = LoginItem::resolve(Os::Windows, &v).unwrap();
        assert!(
            !win.describe().contains(r"CurrentVersion\Run"),
            "{}",
            win.describe()
        );
    }

    #[test]
    fn the_files_name_the_program_and_read_back() {
        for program in [
            "/Applications/rondun.app/Contents/MacOS/rondun-desktop",
            "/home/ana/my apps/a&b <x> \"q\" $HOME `c` 100%/rondun-desktop",
        ] {
            assert_eq!(
                plist_program(&plist_text(program)).as_deref(),
                Some(program)
            );
            assert_eq!(
                autostart_program(&autostart_text(program)).as_deref(),
                Some(program)
            );
            // A Windows path can't hold a quote.
            if !program.contains('"') {
                assert_eq!(run_program(&run_text(program)), program);
            }
        }
        assert!(plist_text("/a").contains("<string>--at-login</string>"));
        assert!(autostart_text("/a/b").contains("Exec=/a/b --at-login\n"));
        assert_eq!(run_text(r"C:\A B\x.exe"), r#""C:\A B\x.exe" --at-login"#);
        assert_eq!(run_program(r"C:\x.exe --at-login"), r"C:\x.exe");
    }

    #[test]
    fn an_entry_the_person_disabled_reads_as_off() {
        let on = autostart_text("/a");
        assert!(autostart_program(&on).is_some());
        assert_eq!(autostart_program(&format!("{on}Hidden=true\n")), None);
        assert_eq!(
            autostart_program(&on.replace(
                "X-GNOME-Autostart-enabled=true",
                "X-GNOME-Autostart-enabled=false"
            )),
            None
        );
        // A key of another group doesn't count.
        assert!(autostart_program(&format!("{on}[Desktop Action x]\nHidden=true\n")).is_some());
        let plist = plist_text("/a").replace(
            "<key>RunAtLoad</key>",
            "<key>Disabled</key>\n  <true/>\n  <key>RunAtLoad</key>",
        );
        assert_eq!(plist_program(&plist), None);
    }

    /// On, off and on for another copy, against a temporary home, through this system's own
    /// entry (a file on macOS and Linux; a registry key the system never reads on Windows).
    #[test]
    fn on_and_off_against_a_temporary_home() {
        let dir = TestDir::new("login");
        let v = Vars {
            rondun_home: Some(dir.path().join("as")),
            home: Some(dir.path().to_owned()),
            ..Vars::default()
        };
        let item = LoginItem::resolve(Os::current(), &v).unwrap();
        let _cleanup = Cleanup(&item);
        assert_eq!(item.state().unwrap(), LoginState::Off, "off at first");
        item.turn_off().unwrap();
        assert_eq!(item.state().unwrap(), LoginState::Off, "off twice is fine");
        let a = dir.path().join("a b").join("rondun-desktop");
        item.turn_on(&a).unwrap();
        assert_eq!(
            item.state().unwrap(),
            LoginState::On {
                program: a.to_str().unwrap().into()
            }
        );
        let b = dir.path().join("other").join("rondun-desktop");
        item.turn_on(&b).unwrap();
        assert_eq!(
            item.state().unwrap(),
            LoginState::On {
                program: b.to_str().unwrap().into()
            },
            "on again replaces the entry"
        );
        item.turn_off().unwrap();
        assert_eq!(item.state().unwrap(), LoginState::Off);
    }

    /// Removes a test's registry key; files go with the test folder.
    struct Cleanup<'a>(&'a LoginItem);

    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            if let Place::RunKey { key, .. } = &self.0.place
                && !key.eq_ignore_ascii_case(RUN_KEY)
                && let Some(test_root) = key.strip_suffix(r"\Run")
            {
                let _ = crate::sys::user_registry_delete_tree(test_root);
            }
        }
    }
}
