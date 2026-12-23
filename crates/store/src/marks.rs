//! Times of a hook's steps, for a measurement. Kept in memory and written once at the end.
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static MARKS: Mutex<Vec<(u128, String)>> = Mutex::new(Vec::new());
static START: OnceLock<Instant> = OnceLock::new();

pub fn mark(what: impl Into<String>) {
    let at = START.get_or_init(Instant::now).elapsed().as_micros();
    if let Ok(mut m) = MARKS.lock() {
        m.push((at, what.into()));
    }
}

pub fn write(end: &str) {
    mark(end);
    let Some(dir) = std::env::var_os("RONDUN_MARKS") else {
        return;
    };
    let Ok(marks) = MARKS.lock() else { return };
    let text: String = marks.iter().map(|(at, w)| format!("{at}\t{w}\n")).collect();
    let _ = std::fs::write(
        std::path::Path::new(&dir).join(format!("{}.txt", std::process::id())),
        text,
    );
}

pub(crate) struct Says(pub &'static str);
impl Drop for Says {
    fn drop(&mut self) {
        mark(self.0);
    }
}
