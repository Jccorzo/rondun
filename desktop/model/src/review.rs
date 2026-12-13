//! The review of a settings change (desktop/experience.md, section 3, "Review"): nothing is
//! written before the person has seen the exact lines, and every failure says that nothing was
//! changed. One enum, moved only by [`Review::step`].

use api::error::Current;
use api::local::SetupPreviewView;
use api::views::ToolView;
use rules::Code;
use rules::session::Agent;
use rules::setup::SetupChange;

use crate::load::Failure;

/// Where the change goes: the home file (every folder), or one folder's project file.
pub type Folder = Option<String>;

/// The review screen's state.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Review {
    #[default]
    Closed,
    /// The preview was asked for.
    Loading {
        tool: Agent,
        change: SetupChange,
        folder: Folder,
        generation: u64,
    },
    /// The exact lines are shown; nothing is written.
    Shown { preview: SetupPreviewView },
    /// Apply was pressed: busy until the core answers.
    Applying {
        preview: SetupPreviewView,
        generation: u64,
    },
    /// The file changed after the preview. Nothing was written; this is the new preview.
    Dropped { preview: SetupPreviewView },
    /// The file is read-only. Nothing was written. Three ways on.
    Denied {
        preview: SetupPreviewView,
        message: String,
    },
    /// The file isn't valid JSON. Nothing was written.
    Invalid {
        preview: SetupPreviewView,
        message: String,
    },
    /// Another failure; nothing is known to be written.
    Failed {
        tool: Agent,
        change: SetupChange,
        failure: Failure,
    },
    /// The core wrote the change and answered with the tool's new state.
    Done { tool: ToolView, change: SetupChange },
}

/// A refused request: its failure and the current state the core sent with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub failure: Failure,
    pub current: Option<Current>,
}

/// A move of the review.
#[derive(Clone, Debug, PartialEq)]
pub enum ReviewMove {
    /// "Connect…" or "Disconnect…" pressed, or the scope changed: ask for a preview.
    Open {
        tool: Agent,
        change: SetupChange,
        folder: Folder,
        generation: u64,
    },
    Preview {
        generation: u64,
        result: Result<SetupPreviewView, Refused>,
    },
    /// The person pressed the button under the lines.
    Apply {
        generation: u64,
    },
    Applied {
        generation: u64,
        result: Result<ToolView, Refused>,
    },
    Cancel,
}

impl Review {
    /// The preview on screen, if any.
    pub fn preview(&self) -> Option<&SetupPreviewView> {
        match self {
            Review::Shown { preview }
            | Review::Applying { preview, .. }
            | Review::Dropped { preview }
            | Review::Denied { preview, .. }
            | Review::Invalid { preview, .. } => Some(preview),
            _ => None,
        }
    }

    /// Whether Apply may be pressed now.
    pub fn may_apply(&self) -> bool {
        matches!(self, Review::Shown { .. } | Review::Dropped { .. })
    }

    /// Whether a button is busy.
    pub fn busy(&self) -> bool {
        matches!(self, Review::Loading { .. } | Review::Applying { .. })
    }

    /// The one function that moves the review. A move that doesn't fit the state, and an
    /// answer to an older request, leave it unchanged.
    pub fn step(self, mv: ReviewMove) -> Review {
        match (self, mv) {
            (
                _,
                ReviewMove::Open {
                    tool,
                    change,
                    folder,
                    generation,
                },
            ) => Review::Loading {
                tool,
                change,
                folder,
                generation,
            },
            (_, ReviewMove::Cancel) => Review::Closed,
            (
                Review::Loading {
                    tool,
                    change,
                    generation,
                    ..
                },
                ReviewMove::Preview {
                    generation: g,
                    result,
                },
            ) if g == generation => match result {
                Ok(preview) => Review::Shown { preview },
                Err(r) => Review::Failed {
                    tool,
                    change,
                    failure: r.failure,
                },
            },
            (
                Review::Shown { preview } | Review::Dropped { preview },
                ReviewMove::Apply { generation },
            ) => Review::Applying {
                preview,
                generation,
            },
            (
                Review::Applying {
                    preview,
                    generation,
                },
                ReviewMove::Applied {
                    generation: g,
                    result,
                },
            ) if g == generation => match result {
                Ok(tool) => Review::Done {
                    tool,
                    change: preview.change.known().unwrap_or(SetupChange::Connect),
                },
                Err(r) => refused(preview, r),
            },
            (state, _) => state,
        }
    }
}

fn refused(preview: SetupPreviewView, r: Refused) -> Review {
    match (
        r.failure
            .code
            .as_deref()
            .and_then(<Code as rules::ClosedList>::parse),
        r.current,
    ) {
        (Some(Code::Stale), Some(Current::Preview(new))) => Review::Dropped { preview: new },
        (Some(Code::NotAllowed), _) => Review::Denied {
            preview,
            message: r.failure.message,
        },
        (Some(Code::BadInput), _) => Review::Invalid {
            preview,
            message: r.failure.message,
        },
        _ => Review::Failed {
            tool: preview.tool.known().unwrap_or(Agent::ClaudeCode),
            change: preview.change.known().unwrap_or(SetupChange::Connect),
            failure: r.failure,
        },
    }
}

/// The apply button's words: "Change 1 file" or "Create 1 file".
pub fn apply_label(p: &SetupPreviewView) -> &'static str {
    match (p.change.known(), p.file_sha256.is_some()) {
        (Some(SetupChange::Disconnect), _) => "Remove our lines",
        (_, true) => "Change 1 file",
        (_, false) => "Create 1 file",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::requests::One;

    fn preview(name: &str) -> SetupPreviewView {
        serde_json::from_value::<One<SetupPreviewView>>(testkit::example(name))
            .unwrap()
            .view
    }

    fn shown() -> Review {
        Review::Closed
            .step(ReviewMove::Open {
                tool: Agent::ClaudeCode,
                change: SetupChange::Connect,
                folder: None,
                generation: 1,
            })
            .step(ReviewMove::Preview {
                generation: 1,
                result: Ok(preview("preview.connect")),
            })
    }

    fn refusal(code: Code, current: Option<Current>) -> Refused {
        Refused {
            failure: Failure {
                message: code.label().into(),
                code: Some(code.as_str().into()),
                status: code.http_status(),
            },
            current,
        }
    }

    use rules::ClosedList;

    #[test]
    fn a_stale_apply_shows_the_new_preview_and_writes_nothing() {
        let r = shown().step(ReviewMove::Apply { generation: 2 });
        assert!(r.busy());
        let mut newer = preview("preview.connect");
        newer.file_sha256 = Some("ab".repeat(32));
        let r = r.step(ReviewMove::Applied {
            generation: 2,
            result: Err(refusal(Code::Stale, Some(Current::Preview(newer.clone())))),
        });
        assert_eq!(r, Review::Dropped { preview: newer });
        assert!(r.may_apply());
    }

    #[test]
    fn read_only_and_invalid_files_keep_the_preview() {
        let denied = shown()
            .step(ReviewMove::Apply { generation: 2 })
            .step(ReviewMove::Applied {
                generation: 2,
                result: Err(refusal(Code::NotAllowed, None)),
            });
        assert!(matches!(denied, Review::Denied { .. }));
        assert!(!denied.may_apply());
        let invalid = shown()
            .step(ReviewMove::Apply { generation: 2 })
            .step(ReviewMove::Applied {
                generation: 2,
                result: Err(refusal(Code::BadInput, None)),
            });
        assert!(matches!(invalid, Review::Invalid { .. }));
    }

    #[test]
    fn an_answer_to_an_older_request_is_dropped() {
        // The scope changed while the first preview was asked for.
        let r = Review::Closed
            .step(ReviewMove::Open {
                tool: Agent::ClaudeCode,
                change: SetupChange::Connect,
                folder: None,
                generation: 1,
            })
            .step(ReviewMove::Open {
                tool: Agent::ClaudeCode,
                change: SetupChange::Connect,
                folder: Some("/code/shop".into()),
                generation: 2,
            });
        let r = r.step(ReviewMove::Preview {
            generation: 1,
            result: Ok(preview("preview.connect")),
        });
        assert!(matches!(r, Review::Loading { generation: 2, .. }));
        // Success is never shown without the core's answer.
        let applying = shown().step(ReviewMove::Apply { generation: 3 });
        let still = applying.clone().step(ReviewMove::Applied {
            generation: 2,
            result: Err(refusal(Code::Stale, None)),
        });
        assert_eq!(still, applying);
    }

    #[test]
    fn the_button_says_what_it_writes() {
        let mut p = preview("preview.connect");
        assert_eq!(apply_label(&p), "Change 1 file");
        p.file_sha256 = None;
        assert_eq!(apply_label(&p), "Create 1 file");
        assert_eq!(
            apply_label(&preview("preview.disconnect")),
            "Remove our lines"
        );
    }
}
