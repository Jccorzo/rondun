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
        .prepare_cached("SELECT id FROM machine WHERE one = 1")?
        .query_row([], |r| r.get(0))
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

/// The person signed in on this machine, by their id on the server.
pub(crate) fn person(tx: &Transaction<'_>) -> Result<Option<String>> {
    Ok(tx
        .query_row("SELECT person_id FROM machine WHERE one = 1", [], |r| {
            r.get(0)
        })
        .optional()?
        .flatten())
}

impl Store {
    /// Keeps who is signed in on this machine, as the server's answer to `me` said; `None` when
    /// they sign out.
    pub fn set_person(&mut self, person: Option<&str>, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            id(tx)?;
            tx.execute(
                "UPDATE machine SET person_id = ?1 WHERE one = 1 AND person_id IS NOT ?1",
                [person],
            )?;
            Ok(())
        })
    }

    /// This machine's id.
    pub fn machine_id(&mut self, now: Millis) -> Result<String> {
        self.write(now, id)
    }

    /// [`Store::machine_id`] for a reader that asks often: it takes the write lock only when the
    /// machine has no id yet.
    pub fn this_machine(&mut self, now: Millis) -> Result<String> {
        let known: Option<String> = self.read(now, |tx| {
            Ok(tx
                .query_row("SELECT id FROM machine WHERE one = 1", [], |r| r.get(0))
                .optional()?)
        })?;
        match known {
            Some(id) => Ok(id),
            None => self.machine_id(now),
        }
    }

    /// The server refused this machine's id for good (removed from the team, or another
    /// person's): makes a new id, under the store's write lock, only while the id is still
    /// `refused` (compare and set). Two processes that both saw the refusal get the same new id.
    /// The hardware id stays. Returns the id now in use.
    pub fn replace_machine_id(&mut self, refused: &str, now: Millis) -> Result<String> {
        self.write(now, |tx| {
            let current = id(tx)?;
            if current != refused {
                return Ok(current);
            }
            let fresh = new_id();
            let n = tx.execute(
                "UPDATE machine SET id = ?1 WHERE one = 1 AND id = ?2",
                params![fresh, refused],
            )?;
            debug_assert_eq!(n, 1, "the write lock is held");
            Ok(fresh)
        })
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

    #[test]
    fn a_refused_id_is_replaced_once() {
        let mut s = store();
        let first = s.machine_id(T0).unwrap();
        s.check_machine("hw-1", T0).unwrap();
        let second = s.replace_machine_id(&first, T0).unwrap();
        assert_ne!(second, first);
        assert_eq!(s.machine_id(T0).unwrap(), second);
        // A second process that saw the same refusal gets the id already made, not a third.
        assert_eq!(s.replace_machine_id(&first, T0).unwrap(), second);
        assert_eq!(s.machine_id(T0).unwrap(), second);
        // The hardware is the same machine.
        assert_eq!(
            s.check_machine("hw-1", T0).unwrap(),
            MachineCheck::Same(second)
        );
    }

    #[test]
    fn two_stores_on_one_file_agree_on_the_new_id() {
        let dir = std::env::temp_dir().join(format!("as-machine-{}", new_id()));
        let path = dir.join(crate::FILE_NAME);
        let mut a = Store::open(&path).unwrap();
        let mut b = Store::open(&path).unwrap();
        let first = a.machine_id(T0).unwrap();
        let from_a = a.replace_machine_id(&first, T0).unwrap();
        let from_b = b.replace_machine_id(&first, T0).unwrap();
        assert_eq!(from_a, from_b);
        drop((a, b));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
