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
            let msg = wrap_text(&Term::stderr(), &msg);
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
            cli::outro_cancel(wrap_text(&Term::stderr(), &msg)).unwrap();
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
                let guidance = wrap_text(&Term::stderr(), guidance);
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

/// The first line of a dialog that stops, removes or leaves something:
/// `You are about to <what>.` Every such dialog starts with it, so that
/// they all read alike. `what` is as in `leave hub 95955962bb (ada@box)`.
pub fn about_to(what: impl std::fmt::Display) -> String {
    format!("You are about to {what}.")
}

/// What the user types to agree to a deletion.
pub const AGREEMENT: &str = "I AGREE";

/// Have the user type [`AGREEMENT`] before sessions are deleted from a
/// hub; `yes` skips it. Every such deletion asks this, and in these words.
/// Anything else is asked for again, and Esc cancels the dialog. It cannot
/// be typed when stdin is not a terminal, and the failure names the flag
/// that skips it.
pub fn agree(yes: bool) -> Result<(), DialogError> {
    if yes {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        return Err(DialogError::Failed(NOT_A_TERMINAL.to_string()));
    }
    let _: String = cli::input(format!("Type {AGREEMENT} to confirm"))
        .validate(|typed: &String| match is_agreement(typed) {
            true => Ok(()),
            false => Err(format!("Type {AGREEMENT}, or press Esc to cancel")),
        })
        .interact()?;
    Ok(())
}

/// Whether to delete sessions from a hub, which is never done unless the
/// user asks for it and then types [`AGREEMENT`].
///
/// `delete` is whether the command was given the option that asks for it.
/// Without it the user is asked `question`, with No selected. `yes` skips
/// what is asked: the question, whose answer is then No, and the typing.
pub fn confirm_delete(yes: bool, delete: bool, question: &str) -> Result<bool, DialogError> {
    let is_wanted = match (delete, yes) {
        (true, _) => true,
        (false, true) => false,
        (false, false) => {
            if !io::stdin().is_terminal() {
                return Err(DialogError::Failed(NOT_A_TERMINAL.to_string()));
            }
            cli::confirm(question).initial_value(false).interact()?
        }
    };
    if is_wanted {
        agree(yes)?;
    }
    Ok(is_wanted)
}

/// Whether `typed` is the agreement, as it is written.
fn is_agreement(typed: &str) -> bool {
    typed.trim() == AGREEMENT
}

/// The failure of a confirmation prompt opened without a terminal.
pub const NOT_A_TERMINAL: &str = "stdin is not a terminal; include --yes to run this command";

/// Wrap long text for dialog log lines. Width is capped at 79 columns
/// regardless of terminal width, subject to a 40-column floor and the
/// 4-column cliclack gutter. `term` must be the stream the wrapped text
/// is ultimately written to, so the width matches that stream's size.
///
/// A line is broken only between words. A word that is longer than the
/// width stays whole, since a break would end up in what the user copies:
/// a ticket, an address, or a path.
pub fn wrap_text(term: &Term, text: &str) -> String {
    let width = term.size().1 as usize;
    wrap_to(text, width.saturating_sub(4).clamp(40, 79))
}

fn wrap_to(text: &str, width: usize) -> String {
    // A word is what is between spaces, and is not broken at a hyphen or
    // any other mark in it.
    let options = textwrap::Options::new(width)
        .break_words(false)
        .word_separator(textwrap::WordSeparator::AsciiSpace)
        .word_splitter(textwrap::WordSplitter::NoHyphenation);
    textwrap::fill(text, options)
}

/// The log lines of a dialog, with long text wrapped to the dialog's
/// width so that no line runs past the gutter.
///
/// Every line of a dialog goes through here. A test fails when another
/// file writes one with `cliclack` itself, which does not wrap.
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
        assert!(matches!(agree(true), Ok(())));
        // Sessions are deleted only when that was asked for.
        assert!(matches!(confirm_delete(true, false, "Delete?"), Ok(false)));
        assert!(matches!(confirm_delete(true, true, "Delete?"), Ok(true)));
    }

    /// The Rust files under `dir`.
    fn source_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(source_files(&path));
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
        found
    }

    /// A line that `cliclack` writes itself is not wrapped, and runs past
    /// the gutter of the dialog in a terminal that is narrower than it.
    #[test]
    fn no_other_file_writes_a_dialog_line_without_wrapping_it() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files = source_files(&src);
        // Made of parts, so that this file does not have them itself.
        let unwrapped = [
            ["cli", "::log::"].concat(),
            ["cliclack", "::log::"].concat(),
        ];
        let mut found = Vec::new();
        for file in files.iter().filter(|file| !file.ends_with("dialog.rs")) {
            let text = std::fs::read_to_string(file).unwrap();
            for (number, line) in text.lines().enumerate() {
                let line = line.replace("dialog::log::", "");
                if unwrapped.iter().any(|call| line.contains(call.as_str())) {
                    found.push(format!("{}:{}", file.display(), number + 1));
                }
            }
        }
        assert!(
            found.is_empty(),
            "use crate::dialog::log, which wraps, in place of cliclack's log at: {found:?}"
        );
    }

    /// The words that the dialogs share are written once, here, so that
    /// no dialog has its own.
    #[test]
    fn no_other_file_has_its_own_words_for_what_the_dialogs_share() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Made of parts, so that this test does not have them itself.
        let shared = [
            (["You are ", "about to"].concat(), "dialog::about_to"),
            (
                ["I ", "AGREE"].concat(),
                "dialog::agree or dialog::AGREEMENT",
            ),
            (
                ["cannot be ", "undone"].concat(),
                "dialog::confirm_irreversible",
            ),
        ];
        let mut found = Vec::new();
        for file in source_files(&src) {
            if file.ends_with("dialog.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            for (number, line) in text.lines().enumerate() {
                for (words, instead) in &shared {
                    if line.contains(words.as_str()) {
                        let at = format!("{}:{}", file.display(), number + 1);
                        found.push(format!("{at} has {words:?}: use {instead}"));
                    }
                }
            }
        }
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn text_is_wrapped_between_words_and_a_long_word_stays_whole() {
        let ticket = format!("gage-{}", "aB3-_/+=".repeat(40));
        let text = format!(
            "Paste this ticket on the other computer:\n\n{ticket}\n\nThen wait for it to join, which can take a little while."
        );
        let wrapped = wrap_to(&text, 40);
        // The ticket is on one line, as it was given.
        assert!(wrapped.lines().any(|line| line == ticket), "{wrapped}");
        // The rest is no wider than asked.
        for line in wrapped.lines().filter(|line| *line != ticket) {
            assert!(line.chars().count() <= 40, "{line}");
        }
        assert!(wrapped.contains("can take\na little while."), "{wrapped}");
    }

    #[test]
    fn only_the_exact_words_agree() {
        assert!(is_agreement("I AGREE"));
        assert!(is_agreement(" I AGREE\n"));
        for typed in ["", "y", "yes", "i agree", "I AGREEE", "I AGREE not"] {
            assert!(!is_agreement(typed), "{typed:?}");
        }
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
