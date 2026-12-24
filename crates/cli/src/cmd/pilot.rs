//! `rondun pilot join|phase|leave` (hidden): the pilot that shares counts with rondun's owner.
//! Joining makes a random pilot id on this machine (not the person's name or account), shows
//! exactly what is sent, and asks first. Sharing stays off without it.
use super::Exit;
use local_core::daemon::system_now;
use local_core::ledger::week;
use rules::settings::PilotPhase;
use std::io::IsTerminal;
use store::Store;

#[derive(clap::Subcommand)]
pub enum Command {
    /// The pilot: share counts with rondun's owner.
    #[command(subcommand, hide = true)]
    Pilot(Action),
}

#[derive(clap::Subcommand)]
pub enum Action {
    /// Join with the code rondun's owner gave you. Shows what is sent and asks first.
    Join {
        code: String,
        /// Join without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Move to a phase: `baseline` hides Continue, `continue` shows it.
    Phase { phase: String },
    /// Leave: sharing stops, and the server is asked to delete what it has.
    Leave,
}

fn open() -> Result<Store, Exit> {
    let folders = platform::Folders::from_env().map_err(|e| {
        eprintln!("rondun: {e}");
        Exit::Unexpected
    })?;
    folders.create().map_err(|e| {
        eprintln!("rondun: {e}");
        Exit::Unexpected
    })?;
    Store::open(&folders.data().join(store::FILE_NAME)).map_err(|e| {
        eprintln!("rondun: {e}");
        Exit::Unexpected
    })
}

fn failed(e: store::StoreError) -> Exit {
    eprintln!("rondun: {e}");
    match e {
        store::StoreError::Refused(r) => Exit::for_refusal(r.code),
        _ => Exit::Unexpected,
    }
}

/// What one send looks like for `pilot`: this week's numbers, all zero.
pub fn example(pilot: &str, now: rules::Millis) -> String {
    let w = rules::ledger::week_of(now);
    let mut counts = serde_json::json!(week(&store::LedgerFacts::default(), &w));
    // Left out when it is zero, and the person sees every count before they agree.
    counts["links"] = 0.into();
    let counts = serde_json::json!({
        "counts": counts,
        "minutes": [],
        "restated": { "right": 0, "partly": 0, "wrong": 0 },
    });
    let send = store::pilot::PilotSend {
        id: 0,
        pilot: pilot.to_owned(),
        forget: false,
        counts: counts.to_string(),
        made_at: now,
    };
    let (_, body) = local_core::pilot::request(&send);
    serde_json::to_string_pretty(&body).unwrap_or_default()
}

pub fn run(Command::Pilot(action): Command) -> Exit {
    let now = system_now();
    let mut db = match open() {
        Ok(db) => db,
        Err(e) => return e,
    };
    match action {
        Action::Join { code, yes } => {
            if code.trim().is_empty() {
                eprintln!("rondun: say the code rondun's owner gave you.");
                return Exit::WrongUse;
            }
            let pilot = store::new_id();
            println!(
                "While sharing is on, this computer sends rondun's owner its week's counts when \
                 they change, under a random id made now. No names, paths, prompts or code. Exactly \
                 this, with your numbers:\n\n{}\n",
                example(&pilot, now)
            );
            if !yes {
                if !std::io::stdin().is_terminal() {
                    eprintln!("rondun: nothing changed. Run again with --yes to join.");
                    return Exit::WrongUse;
                }
                print!("Join the pilot and share these counts? [y/N] ");
                let _ = std::io::Write::flush(&mut std::io::stdout());
                let mut answer = String::new();
                let _ = std::io::stdin().read_line(&mut answer);
                if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    println!("Nothing changed.");
                    return Exit::Done;
                }
            }
            match db.pilot_join(&pilot, now) {
                Ok(()) => {
                    println!(
                        "Joined. This week is the baseline: stops are counted, and Continue is \
                         hidden. Turn sharing off in the app's settings, or run `rondun pilot leave`."
                    );
                    Exit::Done
                }
                Err(e) => failed(e),
            }
        }
        Action::Phase { phase } => {
            let Ok(phase) = phase.parse::<PilotPhase>() else {
                eprintln!("rondun: the phase is baseline or continue.");
                return Exit::WrongUse;
            };
            match db.pilot_phase(phase, now) {
                Ok(()) => {
                    println!("The pilot is in its {phase} phase.");
                    Exit::Done
                }
                Err(e) => failed(e),
            }
        }
        Action::Leave => match db.pilot_leave(now) {
            Ok(Some(_)) => {
                println!(
                    "Left the pilot. Sharing is off; the background process asks the server to \
                     delete this computer's counts, and tries again until it answers."
                );
                Exit::Done
            }
            Ok(None) => {
                println!("This computer isn't in the pilot.");
                Exit::Done
            }
            Err(e) => failed(e),
        },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_example_is_numbers_under_a_random_id() {
        let id = "9f1e0000-0000-4000-8000-000000000001";
        let text = super::example(id, rules::Millis(1_800_000_000_000));
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        assert_eq!(keys, ["counts", "minutes", "pilot", "restated", "sent_at"]);
        assert_eq!(v["counts"]["stops_by_kind"]["limit"], 0);
        assert_eq!(v["counts"]["links"], 0);
        assert_eq!(
            v["counts"]["median_minutes_to_work"],
            serde_json::Value::Null
        );
    }
}
