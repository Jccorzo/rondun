//! Launch and old process states for a takeover.
use crate::{Code, Refusal, closed_list, refusal::refuse};

closed_list! {
    pub enum LaunchState("launch_state") {
        Preparing = "preparing", "Preparing",
        Running = "running", "Running",
        Ended = "ended", "Ended",
    }
}

pub enum LaunchMove {
    Start,
    End,
}

pub fn launch_step(from: LaunchState, action: LaunchMove) -> Result<LaunchState, Refusal> {
    match (from, action) {
        (LaunchState::Preparing, LaunchMove::Start) => Ok(LaunchState::Running),
        (LaunchState::Preparing | LaunchState::Running, LaunchMove::End) => Ok(LaunchState::Ended),
        _ => refuse(Code::WrongState),
    }
}

closed_list! {
    pub enum StopOld("stop_old") {
        None = "none", "No process to stop",
        Pending = "pending", "Waiting to stop",
        Done = "done", "Stopped",
        Gone = "gone", "Already gone",
    }
}

pub enum StopOldMove {
    Request,
    Stopped,
    Gone,
}

pub fn stop_old_step(from: StopOld, action: StopOldMove) -> Result<StopOld, Refusal> {
    match (from, action) {
        (StopOld::None, StopOldMove::Request) => Ok(StopOld::Pending),
        (StopOld::Pending, StopOldMove::Stopped) => Ok(StopOld::Done),
        (StopOld::Pending, StopOldMove::Gone) => Ok(StopOld::Gone),
        _ => refuse(Code::WrongState),
    }
}
