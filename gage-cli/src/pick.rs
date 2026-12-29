//! A list to tick rows in, for more rows than fit on a screen. Its first
//! row ticks every row, or clears them all. It looks like the prompts of
//! the dialog (see [`crate::dialog`]), which have no such row.

use std::io::{self, ErrorKind};

use console::{Key, Term, style, truncate_str};

/// Which rows are ticked, and where the user is in the list. Position 0 is
/// the row that ticks or clears all, and row `n` is at position `n + 1`.
struct Picker {
    ticked: Vec<bool>,
    cursor: usize,
    /// The first position that is shown.
    start: usize,
    /// How many positions are shown at once.
    height: usize,
}

impl Picker {
    fn new(ticked: Vec<bool>, height: usize) -> Self {
        Self {
            ticked,
            cursor: 0,
            start: 0,
            height: height.max(1),
        }
    }

    /// How many positions there are.
    fn len(&self) -> usize {
        self.ticked.len() + 1
    }

    fn is_all(&self) -> bool {
        self.ticked.iter().all(|ticked| *ticked)
    }

    fn count(&self) -> usize {
        self.ticked.iter().filter(|ticked| **ticked).count()
    }

    /// Go to `cursor`, or to the end that is nearest to it, and keep it
    /// among the positions that are shown.
    fn go(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.len() - 1);
        if self.cursor < self.start {
            self.start = self.cursor;
        }
        if self.cursor >= self.start + self.height {
            self.start = self.cursor + 1 - self.height;
        }
    }

    /// Tick or clear the row at the cursor. The first row ticks all rows
    /// unless all are ticked, and then clears them.
    fn toggle(&mut self) {
        match self.cursor.checked_sub(1) {
            None => {
                let ticked = !self.is_all();
                self.ticked.fill(ticked);
            }
            Some(row) => {
                if let Some(ticked) = self.ticked.get_mut(row) {
                    *ticked = !*ticked;
                }
            }
        }
    }

    /// What the key does. Returns whether it was Enter.
    fn press(&mut self, key: &Key) -> bool {
        let page = self.height;
        match key {
            Key::ArrowUp | Key::Char('k') => self.go(self.cursor.saturating_sub(1)),
            Key::ArrowDown | Key::Char('j') => self.go(self.cursor + 1),
            Key::PageUp => self.go(self.cursor.saturating_sub(page)),
            Key::PageDown => self.go(self.cursor + page),
            Key::Home => self.go(0),
            Key::End => self.go(usize::MAX),
            Key::Char(' ') => self.toggle(),
            Key::Enter => return true,
            _ => {}
        }
        false
    }
}

/// How the list is drawn: while the user is in it, and once it is left.
enum Stage<'a> {
    Active { problem: Option<&'a str> },
    Done,
    Canceled,
}

/// The lines of the list, each no wider than `width`.
fn frame(
    picker: &Picker,
    prompt: &str,
    labels: &[String],
    noun: &str,
    stage: &Stage,
    width: usize,
) -> Vec<String> {
    let total = picker.ticked.len();
    let summary = format!("{} of {total} {noun}s", picker.count());
    match stage {
        Stage::Done => {
            let bar = style("│").bright().black();
            return vec![
                format!("{}  {prompt}", style("◇").green()),
                format!("{bar}  {}", style(summary).dim()),
                bar.to_string(),
            ];
        }
        Stage::Canceled => {
            let bar = style("│").red();
            return vec![
                format!("{}  {prompt}", style("■").red()),
                bar.to_string(),
                format!("{}", style("└  Canceled").red()),
            ];
        }
        Stage::Active { .. } => {}
    }
    let Stage::Active { problem } = stage else {
        return Vec::new();
    };
    let bar = style("│").cyan();
    let mut lines = vec![format!("{}  {prompt}", style("◆").cyan())];
    // The gutter and the box of a row take six columns.
    let room = width.saturating_sub(7).max(10);
    let shown = picker.start..(picker.start + picker.height).min(picker.len());
    for position in shown {
        let (label, is_ticked) = match position.checked_sub(1) {
            None if picker.is_all() => ("Deselect all", true),
            None => ("Select all", false),
            Some(row) => (
                labels.get(row).map_or("", String::as_str),
                picker.ticked.get(row).copied().unwrap_or(false),
            ),
        };
        let mark = if is_ticked {
            style("◼").green()
        } else {
            style("◻").dim()
        };
        let label = truncate_str(label, room, "…");
        let label = if position == picker.cursor {
            style(label)
        } else {
            style(label).dim()
        };
        // The first row is not a project, and is set apart.
        let label = if position == 0 { label.italic() } else { label };
        lines.push(format!("{bar}  {mark} {label}"));
    }
    let hidden = picker.len() - picker.height.min(picker.len());
    let more = if hidden > 0 {
        "↑/↓ for more · "
    } else {
        ""
    };
    let footer = match problem {
        Some(problem) => style(format!("└  {problem}")).yellow(),
        None => style(format!(
            "└  {more}Space to toggle, Enter to accept · {summary}"
        ))
        .cyan(),
    };
    lines.push(truncate_str(&footer.to_string(), width.saturating_sub(1), "…").to_string());
    lines
}

/// Have the user tick rows of `labels`, of which those `ticked` are ticked
/// at first. `noun` is what a row is, as `project`. Returns which rows are
/// ticked, at least one. The error is of a Ctrl+C or Escape, after which
/// the list says that it was canceled.
pub fn pick(
    prompt: &str,
    labels: &[String],
    ticked: Vec<bool>,
    noun: &str,
    height: usize,
) -> io::Result<Vec<bool>> {
    let term = Term::stderr();
    let mut picker = Picker::new(ticked, height);
    let mut drawn = 0;
    let mut problem = None;
    let draw = |picker: &Picker, stage: &Stage, drawn: &mut usize| -> io::Result<()> {
        let width = term.size().1 as usize;
        let lines = frame(picker, prompt, labels, noun, stage, width);
        term.clear_last_lines(*drawn)?;
        for line in &lines {
            term.write_line(line)?;
        }
        *drawn = lines.len();
        Ok(())
    };
    term.hide_cursor()?;
    let result = loop {
        draw(&picker, &Stage::Active { problem }, &mut drawn)?;
        problem = None;
        match term.read_key() {
            Ok(Key::Escape) => break Err(io::Error::from(ErrorKind::Interrupted)),
            Ok(key) => {
                if picker.press(&key) {
                    if picker.count() > 0 {
                        break Ok(());
                    }
                    problem = Some("Select at least one, or press Ctrl+C to cancel");
                }
            }
            Err(e) => break Err(e),
        }
    };
    let stage = match &result {
        Ok(()) => Stage::Done,
        Err(_) => Stage::Canceled,
    };
    let drew = draw(&picker, &stage, &mut drawn);
    term.show_cursor()?;
    result.and(drew).map(|()| picker.ticked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_row_ticks_all_rows_or_clears_them() {
        let mut picker = Picker::new(vec![true, false, true], 10);
        picker.press(&Key::Char(' '));
        assert_eq!(picker.ticked, [true, true, true]);
        picker.press(&Key::Char(' '));
        assert_eq!(picker.ticked, [false, false, false]);
    }

    #[test]
    fn a_row_is_ticked_where_the_cursor_is() {
        let mut picker = Picker::new(vec![false, false], 10);
        picker.press(&Key::ArrowDown);
        picker.press(&Key::ArrowDown);
        picker.press(&Key::Char(' '));
        assert_eq!(picker.ticked, [false, true]);
        // The end of the list is as far as the cursor goes.
        picker.press(&Key::ArrowDown);
        assert_eq!(picker.cursor, 2);
        assert!(picker.press(&Key::Enter));
    }

    #[test]
    fn the_cursor_stays_among_the_rows_that_are_shown() {
        let mut picker = Picker::new(vec![true; 20], 5);
        picker.press(&Key::PageDown);
        picker.press(&Key::ArrowDown);
        assert_eq!((picker.cursor, picker.start), (6, 2));
        picker.press(&Key::End);
        assert_eq!((picker.cursor, picker.start), (20, 16));
        picker.press(&Key::Home);
        assert_eq!((picker.cursor, picker.start), (0, 0));
    }

    #[test]
    fn the_list_says_how_many_are_ticked_and_names_the_first_row() {
        let labels = vec![
            "~/a (3 sessions)".to_string(),
            "~/b (1 session)".to_string(),
        ];
        let mut picker = Picker::new(vec![true, true], 10);
        let lines = |picker: &Picker| {
            let stage = Stage::Active { problem: None };
            let lines = frame(picker, "Which projects?", &labels, "project", &stage, 80);
            console::strip_ansi_codes(&lines.join("\n")).to_string()
        };
        let all = lines(&picker);
        assert!(all.contains("◼ Deselect all"), "{all}");
        assert!(all.contains("2 of 2 projects"), "{all}");
        picker.press(&Key::Char(' '));
        let none = lines(&picker);
        assert!(none.contains("◻ Select all"), "{none}");
        assert!(none.contains("◻ ~/a (3 sessions)"), "{none}");
    }
}
