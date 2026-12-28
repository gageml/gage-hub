//! How what a command checks came out.

use crate::table::Tone;

/// How a check came out, the worst last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    /// Sessions are not copied until this is corrected.
    Problem,
}

/// The color that goes with how a check came out.
pub fn tone(level: Level) -> Tone {
    match level {
        Level::Ok => Tone::Good,
        Level::Problem => Tone::Bad,
    }
}
