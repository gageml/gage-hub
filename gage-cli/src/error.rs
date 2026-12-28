//! The error a command returns. `main` prints it and sets the process
//! exit code.

use std::sync::OnceLock;

use gage_connector::error::guidance;

pub enum CliError {
    /// A deliberate exit. `message`, when present, prints to stderr; a
    /// command whose errors are already on screen exits without one.
    Exit { code: u8, message: Option<String> },
    /// A failure surfacing to the top. Prints as `{:#}`, so context
    /// added at the call site leads and the cause follows.
    Other(anyhow::Error),
}

impl CliError {
    pub fn exit(code: u8) -> Self {
        Self::Exit {
            code,
            message: None,
        }
    }
}

impl From<anyhow::Error> for CliError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

/// The command that runs, as the user gave it without its arguments, such
/// as `gage session list`. Every error starts with it.
static COMMAND: OnceLock<String> = OnceLock::new();

/// Say which command runs. `main` does, once, before the command starts.
pub fn set_command(command: String) {
    // It is set once, and a second one would be the same
    drop(COMMAND.set(command));
}

fn command() -> &'static str {
    COMMAND.get().map_or(env!("CARGO_BIN_NAME"), String::as_str)
}

/// Print `error` as the command's: the command, what is wrong with its
/// causes, and then any guidance, dim, after a blank line.
pub fn report(error: &anyhow::Error) {
    say(format_args!("{error:#}"));
    if let Some(guidance) = guidance(error) {
        eprintln!("\n{}", console::style(guidance).dim().for_stderr());
    }
}

/// Print `message` as an error of the command, which goes on. It is for
/// one of several things that a command does.
pub fn say(message: impl std::fmt::Display) {
    eprintln!("{}: {message}", command());
}
