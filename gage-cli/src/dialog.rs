//! The dialog every interactive command runs in: an intro line, steps
//! and prompts, and one outro line that states the outcome.

#![allow(
    dead_code,
    reason = "for the commands that ask the user, which are to come"
)]

use std::io::{self, ErrorKind, IsTerminal};

use cliclack as cli;
use console::{Term, style};

use crate::error::CliError;
use crate::stop::Interrupts;
use crate::style as s;

struct GageTheme;

impl cli::Theme for GageTheme {
    fn default_progress_template(&self) -> String {
        s::PROGRESS_TEMPLATE.to_string()
    }

    fn progress_chars(&self) -> String {
        s::PROGRESS_CHARS.to_string()
    }

    /// indicatif takes the last character as the finished-state glyph
    /// and animates the rest, so a space follows the frames.
    fn spinner_chars(&self) -> String {
        format!("{} ", s::SPINNER_FRAMES.concat())
    }

    fn format_footer_with_message(&self, state: &cli::ThemeState, message: &str) -> String {
        format!(
            "{}\n",
            self.bar_color(state).apply_to(match state {
                cli::ThemeState::Active => format!("└  {message}"),
                cli::ThemeState::Cancel => "│\n└  Canceled".to_string(),
                cli::ThemeState::Submit => "│".to_string(),
                cli::ThemeState::Error(err) => format!("└  {err}"),
            })
        )
    }
}

pub enum DialogResult {
    Message(String),
}

impl<S: Into<String>> From<S> for DialogResult {
    fn from(s: S) -> Self {
        DialogResult::Message(s.into())
    }
}

/// Dialog-specific error type that distinguishes between user
/// cancellation (said "no"), Ctrl+C interrupts, and other errors.
pub enum DialogError {
    /// User explicitly declined a prompt (e.g. answered "no" to confirm).
    Canceled,
    /// Ctrl+C pressed during an interactive prompt. Cliclack already
    /// renders its own cancel UI so no outro is needed.
    Interrupted,
    /// The operation failed for a reason the dialog states in one
    /// line. The message goes straight to the outro line.
    Failed(String),
    /// Any other error. Carries `anyhow::Error` so the full source
    /// chain (and any `.context(...)` added at the call site) survives
    /// to the renderer, which prints with `{:#}`.
    Other(anyhow::Error),
}

impl From<io::Error> for DialogError {
    fn from(e: io::Error) -> Self {
        if e.kind() == ErrorKind::Interrupted {
            DialogError::Interrupted
        } else {
            DialogError::Other(e.into())
        }
    }
}

impl From<anyhow::Error> for DialogError {
    fn from(e: anyhow::Error) -> Self {
        DialogError::Other(e)
    }
}

/// True once Ctrl+C was pressed during the dialog. A loop that waits
/// checks this between steps and stops.
pub fn interrupted() -> bool {
    Interrupts::any()
}

pub fn install_theme() {
    cli::set_theme(GageTheme);
}

pub fn run<F>(title: &str, f: F) -> Result<(), CliError>
where
    F: FnOnce() -> Result<DialogResult, DialogError>,
{
    install_theme();
    let _interrupts = Interrupts::new();
    cli::intro(style(title).bold()).unwrap();
    handle_result(f())
}

/// `text` as a dialog shows it: as a sentence. An error is written to follow
/// the name of its command on one line, so it starts small and has no
/// period, which is not how a dialog reads. What starts with other than a
/// letter, as an option does, starts as it is.
pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut said: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !said.ends_with(['.', '!', '?', ':']) {
        said.push('.');
    }
    said
}

/// The dialog prints its own outcome, so a failure exits without a
/// message.
fn handle_result(result: Result<DialogResult, DialogError>) -> Result<(), CliError> {
    match result {
        Ok(DialogResult::Message(msg)) => {
            cli::outro(style(msg).green().bright()).unwrap();
            Ok(())
        }
        Err(DialogError::Interrupted) => {
            // Cliclack already showed cancel UI — nothing more to print
            Ok(())
        }
        Err(DialogError::Canceled) => {
            cli::outro_cancel("Canceled").unwrap();
            Ok(())
        }
        Err(DialogError::Failed(msg)) => {
            cli::outro_cancel(msg).unwrap();
            Err(CliError::exit(1))
        }
        Err(DialogError::Other(e)) => {
            let wrapped = wrap_text(&Term::stderr(), &sentence(&format!("{e:#}")))
                .lines()
                .map(|l| style(l).red().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            cli::log::error(wrapped).unwrap();
            if let Some(guidance) = gage_connector::error::guidance(&e) {
                cli::log::remark(style(guidance).dim()).unwrap();
            }
            cli::outro_cancel("Canceled due to errors").unwrap();
            Err(CliError::exit(1))
        }
    }
}

/// The confirmation before a write; `yes` skips it. `initial` is the
/// answer selected when the prompt opens.
pub fn confirm(yes: bool, initial: bool) -> Result<(), DialogError> {
    confirm_prompt(yes, "Continue?", initial)
}

/// The confirmation before a write that cannot be reversed. The remark
/// informs the decision, so `yes` skips the remark along with the
/// prompt.
pub fn confirm_irreversible(yes: bool) -> Result<(), DialogError> {
    if yes {
        return Ok(());
    }
    cli::log::remark(IRREVERSIBLE)?;
    confirm(false, false)
}

/// A step that names a set of objects: `label` on the first line, then a
/// line for each, which has its own styling.
pub fn step_lines(label: &str, lines: impl IntoIterator<Item = String>) -> io::Result<()> {
    let mut text = label.to_string();
    for line in lines {
        text.push('\n');
        text.push_str(&line);
    }
    cli::log::step(text)
}

/// The failure of a loop that completed `done` of `total` objects:
/// `Deleted 2 of 3 sessions`. What failed was logged as the loop ran, so
/// the message goes straight to the outro.
pub fn partial(verb: &str, done: usize, total: usize, noun: &str) -> DialogError {
    DialogError::Failed(format!("{verb} {done} of {}", count(total, noun)))
}

/// `n` and `noun`, which gets an `s` when `n` is not one: `1 session`,
/// `3 sessions`.
pub fn count(n: usize, noun: &str) -> String {
    match n {
        1 => format!("{n} {noun}"),
        _ => format!("{n} {noun}s"),
    }
}

/// What is said before a confirmation whose effect cannot be reversed.
pub const IRREVERSIBLE: &str = "This cannot be undone.";

/// The confirmation before anything is changed, with the question
/// given; `yes` skips it. `initial` is the answer selected when the
/// prompt opens. Declining cancels the dialog.
pub fn confirm_prompt(yes: bool, prompt: &str, initial: bool) -> Result<(), DialogError> {
    confirm_on(yes, prompt, initial, io::stdin().is_terminal())
}

/// `confirm_prompt` with the terminal check given: a prompt cannot be
/// answered when stdin is not a terminal, and the failure names the
/// flag that skips it.
fn confirm_on(
    yes: bool,
    prompt: &str,
    initial: bool,
    interactive: bool,
) -> Result<(), DialogError> {
    if yes {
        return Ok(());
    }
    if !interactive {
        return Err(DialogError::Failed(NOT_A_TERMINAL.to_string()));
    }
    if !cli::confirm(prompt).initial_value(initial).interact()? {
        return Err(DialogError::Canceled);
    }
    Ok(())
}

/// The failure of a confirmation prompt opened without a terminal.
pub const NOT_A_TERMINAL: &str = "stdin is not a terminal; include --yes to run this command";

/// Wrap long text for dialog log lines. Width is capped at 79 columns
/// regardless of terminal width, subject to a 40-column floor and the
/// 4-column cliclack gutter. `term` must be the stream the wrapped text
/// is ultimately written to, so the width matches that stream's size.
pub fn wrap_text(term: &Term, text: &str) -> String {
    let width = term.size().1 as usize;
    let width = width.saturating_sub(4).clamp(40, 79);
    textwrap::fill(text, width)
}

/// The log lines of a dialog, with long text wrapped to the dialog's
/// width so that no line runs past the gutter.
pub mod log {
    use std::io;

    use cliclack as cli;
    use console::Term;

    use super::wrap_text;

    fn wrapped(text: &str) -> String {
        wrap_text(&Term::stdout(), text)
    }

    pub fn info(text: impl AsRef<str>) -> io::Result<()> {
        cli::log::info(wrapped(text.as_ref()))
    }

    pub fn step(text: impl AsRef<str>) -> io::Result<()> {
        cli::log::step(wrapped(text.as_ref()))
    }

    pub fn success(text: impl AsRef<str>) -> io::Result<()> {
        cli::log::success(wrapped(text.as_ref()))
    }

    pub fn warning(text: impl AsRef<str>) -> io::Result<()> {
        cli::log::warning(wrapped(text.as_ref()))
    }

    pub fn error(text: impl AsRef<str>) -> io::Result<()> {
        cli::log::error(wrapped(text.as_ref()))
    }

    pub fn remark(text: impl AsRef<str>) -> io::Result<()> {
        cli::log::remark(wrapped(text.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_skips_the_confirmation_without_a_terminal() {
        assert!(matches!(confirm_prompt(true, "Continue?", false), Ok(())));
        assert!(matches!(confirm_irreversible(true), Ok(())));
    }

    #[test]
    fn a_confirmation_without_a_terminal_fails_naming_the_flag() {
        match confirm_on(false, "Continue?", true, false) {
            Err(DialogError::Failed(msg)) => assert_eq!(msg, NOT_A_TERMINAL),
            _ => panic!("expected the not-a-terminal failure"),
        }
    }

    #[test]
    fn a_failure_reads_as_a_sentence_in_a_dialog() {
        assert_eq!(sentence("the hub did not start"), "The hub did not start.");
        assert_eq!(sentence("The hub did not start."), "The hub did not start.");
        assert_eq!(
            sentence("--new requires --connector"),
            "--new requires --connector."
        );
        assert_eq!(sentence(""), "");
    }
}
