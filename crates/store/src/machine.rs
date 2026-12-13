//! This machine's id (plan 01, "Cloned laptops"): made here at first use, and kept beside the
//! hardware id it was made on. A database copied to another machine gets a new id at the core's
//! next start.

use crate::{Result, Store, new_id};
use rules::Millis;
use rusqlite::{OptionalExtension, Transaction, params};

/// What [`Store::check_machine`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineCheck {
    /// The id was made on this hardware.
    Same(String),
    /// The hardware id was recorded for the first time.
    Recorded(String),
    /// The database came from another machine: this one got a new id.
    Cloned { old: String, new: String },
}

/// This machine's id, made on first use. Cheap: hooks call it, so it never asks the system for
/// the hardware id.
pub(crate) fn id(tx: &Transaction<'_>) -> Result<String> {
    if let Some(id) = tx
        .query_row("SELECT id FROM machine WHERE one = 1", [], |r| r.get(0))
        .optional()?
    {
        return Ok(id);
    }
    tx.execute(
        "INSERT INTO machine (one, id) VALUES (1, ?1) ON CONFLICT (one) DO NOTHING",
        [new_id()],
    )?;
    Ok(tx.query_row("SELECT id FROM machine WHERE one = 1", [], |r| r.get(0))?)
}

impl Store {
    /// This machine's id.
    pub fn machine_id(&mut self, now: Millis) -> Result<String> {
        self.write(now, id)
    }

    /// Compares the stored hardware id with this machine's ([`platform::hardware_id`]); the
    /// core calls it at start. A different one means a cloned disk: the machine gets a new id,
    /// and only sessions of the new id are sent from now on.
    pub fn check_machine(&mut self, hardware_id: &str, now: Millis) -> Result<MachineCheck> {
        self.write(now, |tx| {
            let current = id(tx)?;
            let stored: Option<String> =
                tx.query_row("SELECT hardware_id FROM machine WHERE one = 1", [], |r| r.get(0))?;
            match stored {
                Some(h) if h == hardware_id => Ok(MachineCheck::Same(current)),
                None => {
                    tx.execute(
                        "UPDATE machine SET hardware_id = ?1 WHERE one = 1 AND hardware_id IS NULL",
                        [hardware_id],
                    )?;
                    Ok(MachineCheck::Recorded(current))
                }
                Some(old_hw) => {
                    let fresh = new_id();
                    tx.execute(
                        "UPDATE machine SET id = ?1, hardware_id = ?2 WHERE one = 1 AND hardware_id = ?3",
                        params![fresh, hardware_id, old_hw],
                    )?;
                    Ok(MachineCheck::Cloned {
                        old: current,
                        new: fresh,
                    })
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn a_copied_database_gets_a_new_machine_id() {
        let mut s = store();
        let first = s.machine_id(T0).unwrap();
        assert_eq!(s.machine_id(T0).unwrap(), first);
        assert_eq!(
            s.check_machine("hw-1", T0).unwrap(),
            MachineCheck::Recorded(first.clone())
        );
        assert_eq!(
            s.check_machine("hw-1", T0).unwrap(),
            MachineCheck::Same(first.clone())
        );
        let MachineCheck::Cloned { old, new } = s.check_machine("hw-2", T0).unwrap() else {
            panic!("not seen as cloned")
        };
        assert_eq!(old, first);
        assert_ne!(new, first);
        assert_eq!(s.machine_id(T0).unwrap(), new);
    }
}
