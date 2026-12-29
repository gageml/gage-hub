//! How what a command checks came out.

use crate::error::CliError;
use crate::table::{StatusLine, Tone, status_table};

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

/// What a status command found: the lines of its box, what the box is
/// titled, and how the worst of them came out.
pub struct Report {
    pub title: String,
    pub level: Level,
    pub lines: Vec<StatusLine>,
}

impl Report {
    /// Show the report in a box of the color of how it came out. The error
    /// is of one with a problem, and ends the command with 1, so that a
    /// script can test for it.
    pub fn print(self) -> Result<(), CliError> {
        println!(
            "{}",
            status_table(&self.title, self.lines, tone(self.level))
        );
        if self.level == Level::Problem {
            Err(CliError::exit(1))
        } else {
            Ok(())
        }
    }
}
