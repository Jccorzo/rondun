//! Handoffs: what the holder of an item writes for whoever continues (plan 01, 3.9). A bonus:
//! a takeover must work without one, because an agent at its limit can't write one.

use crate::closed_list;
use crate::refusal::{Code, Refusal};

closed_list! {
    /// A handoff's stored state. At most one `current` per item.
    pub enum HandoffState("handoff_state") {
        Current = "current", "Current",
        Superseded = "superseded", "Superseded",
    }
}

/// The largest handoff: goal, done, failed and next together, in bytes.
pub const MAX_BYTES: usize = 16_384;

/// The guard for writing a handoff. The new one is `current`; in the same transaction the
/// caller moves the item's previous `current` one to `superseded`.
pub fn write(
    goal: &str,
    done: &str,
    failed: &str,
    next: &str,
    by_holder: bool,
) -> Result<HandoffState, Refusal> {
    if !by_holder {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "Only the item's holder writes its handoff.",
        ));
    }
    if goal.len() + done.len() + failed.len() + next.len() > MAX_BYTES {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A handoff has at most 16384 bytes.",
        ));
    }
    Ok(HandoffState::Current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_holder_writes_and_size_is_bounded() {
        assert_eq!(write("g", "d", "f", "n", true), Ok(HandoffState::Current));
        assert_eq!(
            write("g", "d", "f", "n", false).unwrap_err().code,
            Code::NotAllowed
        );
        assert_eq!(
            write(&"x".repeat(MAX_BYTES), "d", "", "", true)
                .unwrap_err()
                .code,
            Code::BadInput
        );
    }
}
