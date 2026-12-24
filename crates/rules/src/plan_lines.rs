//! The lines about order in a plan's own file: `Waits for:`, `Part of:` and `Done:`, under its
//! title and before the next heading. The text is the only place they are kept; a store or an
//! answer never holds what they mean, only the lines.
//!
//! What they mean beside the other plans is [`crate::plan_order`]'s.

/// What a plan waits for, as one item of a `Waits for:` line says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waited {
    /// A plan's file, by a path from the project's top or by its name alone.
    Path(String),
    /// `the owner: …`: what the person whose plan it is does.
    Owner(String),
    /// `@ana: …`: what somebody does. `who` is as in the file, with its `@`.
    Named { who: String, what: String },
    /// Any other words. Empty when nothing stands behind the colon.
    Words(String),
}

/// One item of a `Waits for:` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    /// The item as in the file, with its backticks or as the link it is.
    pub written: String,
    pub what: Waited,
}

/// A line of the order that says nothing rondun can use, by its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ignored {
    /// A `Part of:` without a path.
    PartOf(String),
    /// A `Done:` without a day.
    Done(String),
}

/// What the lines of one plan say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanLines {
    pub waits: Vec<Wait>,
    /// It has `Waits for: nothing`. Beside a wait the wait counts.
    pub nothing: bool,
    /// What a person did last: the note of `Waits for: nothing (done: …)`.
    pub did: Option<String>,
    /// The path of `Part of:`.
    pub part_of: Option<String>,
    /// The day of `Done:`, as `2026-12-24`.
    pub done: Option<String>,
    pub ignored: Vec<Ignored>,
}

/// One change of a plan's lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange<'a> {
    /// Adds a wait.
    Wait(&'a Waited),
    /// Takes away every item with one of these texts ([`Wait::written`]).
    NoWait(&'a [String]),
    /// The same, and keeps what was done when nothing else is left to wait for.
    DidIt(&'a [String]),
    PartOf(&'a str),
    NotPartOf,
    /// The day, as `2026-12-24`.
    Done(&'a str),
    NotDone,
}

/// The lines about order in a plan's text, as they stand in it. None yet: a plan's text is only
/// text.
pub fn lines(_text: &str) -> Vec<String> {
    Vec::new()
}

/// What such lines say.
pub fn read(_lines: &[String]) -> PlanLines {
    PlanLines::default()
}
