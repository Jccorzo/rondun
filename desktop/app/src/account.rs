//! The app's Account part runs the `rondun` command, as `rondun core` is started: `account
//! --json` to read, `sign-in --json` to sign in, `sign-out` to sign out. The command keeps the
//! token and the server's address (local-core's sign-in), so the app keeps no copy of either.
//! Each run happens on a thread of its own and answers the model with messages; a sign-in's
//! process is kept until it ends or is stopped.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use api::local::{AccountAnswer, SignInLine};
use desktop_model::Msg;

/// Runs the command for the Account part.
pub struct Accounts {
    /// The command at its fixed path; `None` without a home folder.
    command: Option<PathBuf>,
    /// Sign-ins in flight, by attempt.
    running: Arc<Mutex<BTreeMap<u64, Child>>>,
    tx: Sender<Msg>,
}

impl Accounts {
    pub fn new(command: Option<PathBuf>, tx: Sender<Msg>) -> Accounts {
        Accounts {
            command,
            running: Arc::default(),
            tx,
        }
    }

    fn command(&self) -> Result<PathBuf, String> {
        match &self.command {
            Some(c) if c.exists() => Ok(c.clone()),
            Some(c) => Err(format!(
                "the rondun command isn't at {}; install it with the line on the rondun site",
                c.display()
            )),
            None => Err("there is no home folder".into()),
        }
    }

    /// Reads the account; answers [`Msg::AccountRead`].
    pub fn read(&self, generation: u64) {
        let command = self.command();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let read = command.and_then(|c| account(&c));
            let _ = tx.send(Msg::AccountRead {
                generation,
                read,
                failed: None,
            });
        });
    }

    /// Signs out, then reads the account.
    pub fn sign_out(&self, generation: u64) {
        let command = self.command();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let (read, failed) = match command {
                Err(e) => (Err(e.clone()), Some(e)),
                Ok(c) => {
                    let failed = match Command::new(&c)
                        .arg("sign-out")
                        .stdin(Stdio::null())
                        .output()
                    {
                        Ok(o) if o.status.success() => None,
                        Ok(o) => Some(said(&o.stderr, "sign-out failed")),
                        Err(e) => Some(e.to_string()),
                    };
                    (account(&c), failed)
                }
            };
            let _ = tx.send(Msg::AccountRead {
                generation,
                read,
                failed,
            });
        });
    }

    /// Runs `rondun sign-in --json`: [`Msg::SignInCode`] when the code comes, then
    /// [`Msg::AccountRead`] with `attempt` when it ends. A stopped sign-in answers nothing.
    pub fn sign_in(&self, attempt: u64) {
        let started = self.command().and_then(|c| {
            Command::new(c)
                .args(["sign-in", "--json"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())
        });
        let mut child = match started {
            Ok(child) => child,
            Err(e) => {
                let _ = self.tx.send(Msg::AccountRead {
                    generation: attempt,
                    read: Err(e.clone()),
                    failed: Some(e),
                });
                return;
            }
        };
        let stdout = child.stdout.take().expect("piped");
        self.running
            .lock()
            .expect("sign-ins")
            .insert(attempt, child);
        let running = self.running.clone();
        let command = self.command();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut last = None;
            let mut failed = None;
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                match serde_json::from_str::<SignInLine>(&line) {
                    Ok(SignInLine::Code {
                        code, approve_url, ..
                    }) => {
                        let _ = tx.send(Msg::SignInCode {
                            attempt,
                            code,
                            url: approve_url,
                        });
                    }
                    // The next code comes on its own line.
                    Ok(SignInLine::NewMachine) => {}
                    Ok(SignInLine::Account(a)) => last = Some(a),
                    Ok(SignInLine::Failed { message }) => failed = Some(message),
                    Err(_) => {}
                }
            }
            // Stopped: [`Accounts::stop`] took the process, and nothing more is said.
            let Some(mut child) = running.lock().expect("sign-ins").remove(&attempt) else {
                return;
            };
            let status = child.wait();
            if failed.is_none() && !status.as_ref().is_ok_and(|s| s.success()) {
                failed = Some("the sign-in stopped before it finished".into());
            }
            let read = match last {
                Some(a) => Ok(a),
                None => command.and_then(|c| account(&c)),
            };
            let _ = tx.send(Msg::AccountRead {
                generation: attempt,
                read,
                failed,
            });
        });
    }

    /// Stops a sign-in: its process ends, and the code is left to run out on the server.
    pub fn stop(&self, attempt: u64) {
        let child = self.running.lock().expect("sign-ins").remove(&attempt);
        if let Some(mut child) = child {
            let _ = child.kill();
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// `rondun account --json`.
fn account(command: &PathBuf) -> Result<AccountAnswer, String> {
    let out = Command::new(command)
        .args(["account", "--json"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(said(&out.stderr, "rondun account failed"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().last().unwrap_or_default();
    serde_json::from_str(line).map_err(|e| format!("rondun account's answer couldn't be read: {e}"))
}

/// What the command printed on stderr, without its "rondun: " prefix; `otherwise` if nothing.
fn said(stderr: &[u8], otherwise: &str) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let text = text.strip_prefix("rondun: ").unwrap_or(text);
    if text.is_empty() {
        otherwise.to_owned()
    } else {
        text.to_owned()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    /// A stand-in for the command: `account --json` says what `state` holds; `sign-in --json`
    /// prints a code, waits for `go` to exist, then signs in.
    fn fake_command(dir: &std::path::Path) -> PathBuf {
        let path = dir.join("rondun");
        let script = format!(
            r#"#!/bin/sh
d='{dir}'
case "$1 $2" in
  "account --json") cat "$d/state" ;;
  "sign-in --json")
    echo '{{"kind":"code","code":"WDJB-MJHT","approve_url":"https://app.rondun.com/device?code=WDJB-MJHT","expires_at":1}}'
    while [ ! -e "$d/go" ]; do sleep 0.05; done
    echo '{{"state":"refused","server":"https://sync.example.com"}}' > "$d/state"
    echo '{{"kind":"account","state":"refused","server":"https://sync.example.com"}}' ;;
  "sign-out ") echo '{{"state":"signed_out"}}' > "$d/state" ;;
esac
"#,
            dir = dir.display()
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("state"), r#"{"state":"signed_out"}"#).unwrap();
        path
    }

    fn next(rx: &Receiver<Msg>) -> Msg {
        rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
    }

    #[test]
    fn reads_signs_in_and_a_stopped_sign_in_answers_nothing() {
        let dir = std::env::temp_dir().join(format!("rondun-accounts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = channel();
        let accounts = Accounts::new(Some(fake_command(&dir)), tx);

        accounts.read(1);
        assert_eq!(
            next(&rx),
            Msg::AccountRead {
                generation: 1,
                read: Ok(AccountAnswer::SignedOut),
                failed: None
            }
        );

        // A sign-in stopped while it waits: its process ends, and nothing more comes.
        accounts.sign_in(2);
        assert!(matches!(next(&rx), Msg::SignInCode { attempt: 2, .. }));
        accounts.stop(2);
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());

        // One that is approved ends with the account as the command read it.
        accounts.sign_in(3);
        let Msg::SignInCode {
            attempt: 3,
            code,
            url,
        } = next(&rx)
        else {
            panic!("the code first");
        };
        assert_eq!(
            (code.as_str(), url.as_str()),
            ("WDJB-MJHT", "https://app.rondun.com/device?code=WDJB-MJHT")
        );
        std::fs::write(dir.join("go"), "").unwrap();
        assert_eq!(
            next(&rx),
            Msg::AccountRead {
                generation: 3,
                read: Ok(AccountAnswer::Refused {
                    server: "https://sync.example.com".into()
                }),
                failed: None
            }
        );

        accounts.sign_out(4);
        assert_eq!(
            next(&rx),
            Msg::AccountRead {
                generation: 4,
                read: Ok(AccountAnswer::SignedOut),
                failed: None
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_command_is_said_not_hidden() {
        let (tx, rx) = channel();
        let accounts = Accounts::new(Some(PathBuf::from("/nonexistent/rondun")), tx);
        accounts.read(1);
        let Msg::AccountRead { read: Err(why), .. } = next(&rx) else {
            panic!("an error");
        };
        assert!(why.contains("isn't at /nonexistent/rondun"), "{why}");
    }
}
