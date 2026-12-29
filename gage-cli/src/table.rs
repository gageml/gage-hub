//! How a listing and a status are drawn: the table, its colors, the short
//! form of an id with the part that names it alone made bright, and the
//! number of rows shown.

#![allow(dead_code, reason = "some of it is for the commands that are to come")]

use std::io::{self, IsTerminal};
use std::time::SystemTime;

use clap::Args;
use console::style;
use tabled::{
    Table,
    grid::{config::Position, records::RecordsMut},
    settings::{
        Alignment, Color, Span, Style, Width,
        object::{Columns, Object, Rows},
        peaker::Peaker,
        style::BorderColor,
    },
};

const DEFAULT_LIMIT: usize = 20;

#[derive(Args)]
pub struct LimitArgs {
    /// Show more items (repeatable)
    ///
    /// Each use shows another LIMIT items
    #[arg(short, long, action = clap::ArgAction::Count, conflicts_with = "all")]
    more: u8,

    /// Show all items
    #[arg(short, long, conflicts_with_all = ["more", "limit"])]
    all: bool,

    /// Number of items to show (default 20)
    #[arg(short = 'n', long, conflicts_with = "all")]
    limit: Option<usize>,
}

impl LimitArgs {
    /// The number of items to show of `total`.
    pub fn show_count(&self, total: usize) -> usize {
        if self.all {
            total
        } else {
            let limit = self.limit.unwrap_or(DEFAULT_LIMIT);
            (limit + limit * self.more as usize).min(total)
        }
    }

    /// Print a line such as "Showing 20 of 142 sessions (use -m for more,
    /// -a for all)".
    pub fn print_summary(&self, show: usize, total: usize, noun: &str) {
        let plural = if total == 1 {
            noun.to_string()
        } else {
            format!("{noun}s")
        };
        let summary = if show < total {
            if self.limit.is_some() {
                format!("Showing {show} of {total} {plural}")
            } else {
                format!("Showing {show} of {total} {plural} (use -m for more, -a for all)")
            }
        } else {
            format!("Showing {show} {plural}")
        };
        let table = Table::from_iter([[summary]])
            .with(Style::empty())
            .modify(Columns::first(), dim_italic())
            .to_string();
        println!("{table}");
    }
}

/// An id split where it becomes unique: bright yellow over `prefix`, and
/// yellow over `tail`.
fn style_id(prefix: &str, tail: &str) -> String {
    format!(
        "{}{}",
        style(prefix).yellow().bright(),
        style(tail).yellow()
    )
}

/// The whole of an id as a line of a dialog shows it, where no start is
/// marked.
pub fn style_whole_id(id: &str) -> String {
    style(id).yellow().to_string()
}

/// How many characters of an id its short form shows.
const SHORT_ID_CHARS: usize = 8;

/// The short form of `id`.
pub fn short_id(id: &str) -> &str {
    match id.char_indices().nth(SHORT_ID_CHARS) {
        Some((end, _)) => id.get(..end).unwrap_or(id),
        None => id,
    }
}

/// Shows ids with the start that names each alone made bright.
///
/// It is made with every id that a command resolves the start of an id
/// against, and not only those of the rows shown, so that the bright part
/// is what a command accepts.
pub struct IdHighlighter {
    /// In order, so that the neighbors of an id are those it shares the
    /// most with.
    sorted_peers: Vec<String>,
}

impl IdHighlighter {
    pub fn new(peers: impl IntoIterator<Item = String>) -> Self {
        let mut sorted_peers: Vec<String> = peers.into_iter().collect();
        sorted_peers.sort_unstable();
        Self { sorted_peers }
    }

    /// The number of characters in the shortest start of `id` that no
    /// other id has, which is at least 1.
    pub fn unique_prefix_len(&self, id: &str) -> usize {
        let pos = match self.sorted_peers.binary_search_by(|p| p.as_str().cmp(id)) {
            Ok(i) | Err(i) => i,
        };
        let lo = pos.saturating_sub(1);
        let hi = (pos + 2).min(self.sorted_peers.len());
        let neighbors = self.sorted_peers.get(lo..hi).into_iter().flatten();
        let shared = neighbors
            .filter(|peer| peer.as_str() != id)
            .map(|peer| {
                let same = id.chars().zip(peer.chars()).take_while(|(a, b)| a == b);
                same.count()
            })
            .max();
        shared.unwrap_or(0) + 1
    }

    /// `id` as a listing shows it: whole when `full`, otherwise its short
    /// form. A short form that is not unique is all bright.
    pub fn show(&self, id: &str, full: bool) -> String {
        let shown = if full { id } else { short_id(id) };
        let split = shown
            .char_indices()
            .nth(self.unique_prefix_len(id))
            .map_or(shown.len(), |(i, _)| i);
        let (prefix, tail) = shown.split_at(split);
        style_id(prefix, tail)
    }
}

/// `c` when standard output takes colors, otherwise no color, so that a
/// table that is piped has none in any cell.
fn tty(c: Color) -> Color {
    if console::colors_enabled() {
        c
    } else {
        Color::new("", "")
    }
}

/// The width to fit output to: the columns of the terminal, or `None` when
/// standard output is not one, so that a piped listing has every cell
/// whole.
fn stdout_width() -> Option<usize> {
    io::stdout()
        .is_terminal()
        .then(|| console::Term::stdout().size().1 as usize)
}

fn dim() -> Color {
    tty(Color::new("\x1b[2m", "\x1b[22m"))
}

fn dim_italic() -> Color {
    tty(Color::new("\x1b[2;3m", "\x1b[22;23m"))
}

/// Cuts the widest column first, and never the first, which has the id,
/// when `protect_id` is set.
///
/// The weight of a column scales its width for the comparison: a column of
/// weight 2 is cut only when it is more than twice as wide as one of
/// weight 1, so it ends with twice the width.
struct IdAwarePriority {
    protect_id: bool,
    weights: Vec<usize>,
}

impl IdAwarePriority {
    fn weight_of(&self, col: usize) -> usize {
        self.weights.get(col).copied().unwrap_or(1).max(1)
    }
}

impl Peaker for IdAwarePriority {
    fn peak(&mut self, mins: &[usize], widths: &[usize]) -> Option<usize> {
        widths
            .iter()
            .copied()
            .enumerate()
            .rev()
            .filter(|&(i, _)| !(self.protect_id && i == 0))
            .filter(|&(i, w)| w != 0 && (mins.is_empty() || mins.get(i).is_none_or(|&m| w > m)))
            // Compare w_a / weight_a with w_b / weight_b without division
            .max_by(|&(a, wa), &(b, wb)| (wa * self.weight_of(b)).cmp(&(wb * self.weight_of(a))))
            .map(|(i, _)| i)
    }
}

/// A listing of sessions. The first column has the id, and the second the
/// project.
pub struct Sessions<'a> {
    pub header: &'a [&'a str],
    /// A row for each session. Its project is as [`format_project`] gives
    /// it with no limit.
    pub rows: Vec<Vec<String>>,
    /// The project of each row, as it is recorded.
    pub projects: Vec<String>,
    /// The column that gets twice the width of the others, when there is
    /// one.
    pub wide: Option<usize>,
    /// The columns whose cells are to the right.
    pub right: &'a [usize],
    pub full_id: bool,
}

/// Print a table whose first column has names: the titles in yellow, and
/// each name in cyan.
///
/// On a terminal the table is no wider than the terminal. The widest
/// column is cut first, with `…` for what is cut, and never the names.
pub fn print_names<const N: usize>(header: [&str; N], rows: Vec<[String; N]>) {
    println!("{}", names_table(header, rows, stdout_width()));
}

/// The table that [`print_names`] prints, no wider than `width` when
/// there is one.
fn names_table<const N: usize>(
    header: [&str; N],
    rows: Vec<[String; N]>,
    width: Option<usize>,
) -> String {
    let header = header.map(String::from);
    let mut table = Table::from_iter(std::iter::once(header).chain(rows));
    table
        .with(Style::rounded())
        .modify(Rows::first(), tty(Color::FG_BRIGHT_YELLOW))
        .modify(
            Columns::new(0..1).not(Rows::first()),
            tty(Color::FG_BRIGHT_CYAN),
        );
    if let Some(width) = width {
        let priority = IdAwarePriority {
            protect_id: true,
            weights: Vec::new(),
        };
        table.with(Width::truncate(width).suffix("…").priority(priority));
    }
    table.to_string()
}

/// Which color a status table, or a value in one, has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    Good,
    /// Nothing is wrong, and it is worth seeing. It has a color and no
    /// mark, since a mark would say that something is the matter.
    Note,
    Unsure,
    Bad,
}

impl Tone {
    /// What says the same as the color, for where there is none.
    fn mark(self) -> &'static str {
        match self {
            Self::Good => "✓",
            Self::Note => "",
            Self::Unsure => "!",
            Self::Bad => "✗",
        }
    }

    /// The color of what is not good. What is good is as other text is.
    fn color(self) -> Color {
        match self {
            Self::Good => Color::new("", ""),
            Self::Note | Self::Unsure => tty(Color::FG_YELLOW),
            Self::Bad => tty(Color::FG_RED),
        }
    }
}

/// The columns of a row of a status table that its label and its value do
/// not take: the border, the mark, and the space around each.
const BESIDE_VALUE: usize = 9;

/// The least that a value is wrapped to, however narrow the terminal is.
const MIN_VALUE_WIDTH: usize = 20;

/// A box of how something stands: a title, a blank line, and then a mark,
/// a label, and a value in each row, with no line between rows or columns.
/// The mark and the label of a row have the color of its tone, as has a
/// value that is not good. A row can also be without a tone.
///
/// A row that has a fix is followed by how to fix it, which takes the
/// width of the box and has a blank line before it and one after it.
/// `tone` is the color of the box and of the title, which is bold and in
/// the middle.
///
/// A value that is too long for the terminal goes on in lines of its own
/// column, so that the box keeps its border.
pub fn status_table(title: &str, lines: Vec<StatusLine>, tone: Tone) -> String {
    let blank = || [String::new(), String::new(), String::new()];
    let wide = |text: &str| [text.to_string(), String::new(), String::new()];
    let mut cells = vec![wide(title), blank()];
    // The lines that take the width of the box, the color of those of them
    // that have one, and the tone of each line that is a row.
    let mut spans = vec![0];
    let mut colors = Vec::new();
    let mut tones = Vec::new();
    let mut label_width = 0;
    let count = lines.len();
    for (i, line) in lines.into_iter().enumerate() {
        let is_after_blank = cells
            .last()
            .is_some_and(|cells| cells.iter().all(String::is_empty));
        let row = match line {
            // Two blank lines are as one.
            StatusLine::Blank if is_after_blank => continue,
            StatusLine::Blank => {
                cells.push(blank());
                continue;
            }
            StatusLine::Heading(text) => {
                spans.push(cells.len());
                cells.push(wide(&text));
                continue;
            }
            StatusLine::Row(row) => row,
        };
        tones.push((cells.len(), row.tone));
        label_width = label_width.max(console::measure_text_width(&row.label));
        let mark = row.tone.map_or("", Tone::mark);
        cells.push([mark.to_string(), row.label, row.value]);
        let Some(fix) = row.fix else { continue };
        cells.push(blank());
        // Below the label of the row, and not below its mark. The command
        // has the color of a name.
        spans.extend([cells.len(), cells.len() + 1]);
        cells.push(wide("   To fix run:"));
        colors.push((cells.len(), tty(Color::FG_CYAN)));
        cells.push(wide(&format!("   {fix}")));
        if i + 1 < count {
            cells.push(blank());
        }
    }
    let mut table = Table::from_iter(cells);
    table
        .with(Style::rounded().horizontals([]).remove_vertical())
        .with(BorderColor::filled(tone.color()))
        .modify((0, 0), Alignment::center())
        .modify((0, 0), tty(Color::BOLD) | tone.color());
    if let Some(width) = stdout_width() {
        let width = width.saturating_sub(label_width + BESIDE_VALUE);
        let wrap = Width::wrap(width.max(MIN_VALUE_WIDTH)).keep_words(true);
        for (line, _) in &tones {
            table.modify((*line, 2), wrap.clone());
        }
    }
    for line in spans {
        table.modify((line, 0), Span::column(3));
    }
    for (line, color) in colors {
        table.modify((line, 0), color);
    }
    // A label is as other text is. What is not good has its color in the
    // mark, the label, and the value.
    for (line, tone) in tones {
        let Some(tone) = tone.filter(|tone| *tone != Tone::Good) else {
            continue;
        };
        for column in 0..3 {
            table.modify((line, column), tone.color());
        }
    }
    table.to_string()
}

/// A line of a status table.
#[derive(Debug, Clone, PartialEq)]
pub enum StatusLine {
    Row(StatusRow),
    /// What the rows below it are of, over the width of the box.
    Heading(String),
    Blank,
}

/// A row of a status table.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusRow {
    pub label: String,
    pub value: String,
    /// The tone of a row that says how something stands. A row without one
    /// says what something is, and has no mark.
    pub tone: Option<Tone>,
    /// The command that fixes what the row says is wrong.
    pub fix: Option<String>,
}

/// The column of the project in a listing.
const PROJECT_COL: usize = 1;

impl Sessions<'_> {
    /// Print the listing. The table is cut to the width of the terminal,
    /// and then each project is written again for the width its column
    /// got, which keeps the end of its name.
    pub fn print(self) {
        let header = self.header.iter().map(|title| title.to_string()).collect();
        let col_count = self.header.len();
        let mut table = Table::from_iter(std::iter::once(header).chain(self.rows));
        table
            .with(Style::rounded())
            .modify(Rows::first(), tty(Color::FG_BRIGHT_YELLOW))
            .modify(Columns::new(2..col_count).not(Rows::first()), dim());
        for col in self.right {
            table.modify(Columns::new(*col..col + 1), Alignment::right());
        }
        if let Some(width) = stdout_width() {
            let mut weights = vec![1; col_count];
            if let Some(weight) = self.wide.and_then(|col| weights.get_mut(col)) {
                *weight = 2;
            }
            let priority = IdAwarePriority {
                protect_id: self.full_id,
                weights,
            };
            table.with(Width::truncate(width).suffix("…").priority(priority));
        }
        refit_projects(&mut table, &self.projects);
        println!("{table}");
    }
}

/// Write each project again for the width its column got. A table that
/// fit the terminal has no widths kept, and stays as it is.
fn refit_projects(table: &mut Table, projects: &[String]) {
    let Some(width) = table
        .get_dimension()
        .get_widths()
        .and_then(|w| w.get(PROJECT_COL).copied())
    else {
        return;
    };
    let budgets: Vec<usize> = (0..projects.len())
        .map(|i| {
            let padding = table
                .get_config()
                .get_padding(Position::new(i + 1, PROJECT_COL));
            width.saturating_sub(padding.left.size + padding.right.size)
        })
        .collect();
    let records = table.get_records_mut();
    for (i, (project, budget)) in projects.iter().zip(budgets).enumerate() {
        records.set(
            Position::new(i + 1, PROJECT_COL),
            format_project(project, budget),
        );
    }
}

/// The name of a project as a listing shows it, in no more than
/// `max_chars` characters: without the home directory that nearly every
/// name starts with, and cut in the middle, since its end says the most.
pub fn format_project(name: &str, max_chars: usize) -> String {
    shorten(without_home(name), max_chars)
}

/// `name` without a leading `-home-<user>-` or `-Users-<user>-`. The match
/// is on the shape of the name, so that one written on another computer is
/// shortened the same way.
fn without_home(name: &str) -> &str {
    ["-home-", "-Users-"]
        .iter()
        .find_map(|prefix| {
            let rest = name.strip_prefix(prefix)?;
            let (user, project) = rest.split_once('-')?;
            (!user.is_empty() && !project.is_empty()).then_some(project)
        })
        .unwrap_or(name)
}

/// `name` cut to `max_chars` characters: a quarter of them from its start,
/// then `…`, then the rest from its end.
fn shorten(name: &str, max_chars: usize) -> String {
    let count = name.chars().count();
    if count <= max_chars {
        return name.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let head_len = max_chars / 4;
    let tail_len = max_chars - head_len - 1;
    let head: String = name.chars().take(head_len).collect();
    let tail: String = name.chars().skip(count - tail_len).collect();
    format!("{head}…{tail}")
}

/// How long ago `time` was, in the largest unit that gives at least 1.
pub fn format_elapsed(time: SystemTime) -> String {
    elapsed(time, SystemTime::now())
}

fn elapsed(time: SystemTime, now: SystemTime) -> String {
    let Ok(since) = now.duration_since(time) else {
        return "future".to_string();
    };
    match since.as_secs() {
        secs if secs < 60 => format!("{secs}s ago"),
        secs if secs < 3600 => format!("{}m ago", secs / 60),
        secs if secs < 86400 => format!("{}h ago", secs / 3600),
        secs => format!("{}d ago", secs / 86400),
    }
}

/// A size in the largest decimal unit that gives at least 1.
pub fn format_size(bytes: u64) -> String {
    const KB: u64 = 1_000;
    const MB: u64 = 1_000_000;
    const GB: u64 = 1_000_000_000;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} kB", bytes as f64 / KB as f64)
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_table_of_names_is_cut_to_the_width_and_keeps_its_names() {
        let rows = || {
            vec![[
                "ada@box".to_string(),
                "0.6.0+dev.60bc408.dirty".to_string(),
                "Up to date (2566 sessions)".to_string(),
            ]]
        };
        let header = ["Name", "Version", "Connector"];
        let whole = names_table(header, rows(), None);
        let whole = console::strip_ansi_codes(&whole);
        assert!(whole.contains("0.6.0+dev.60bc408.dirty"), "{whole}");
        let cut = names_table(header, rows(), Some(40));
        let cut = console::strip_ansi_codes(&cut);
        for line in cut.lines() {
            assert!(console::measure_text_width(line) <= 40, "{cut}");
        }
        assert!(cut.contains("ada@box") && cut.contains('…'), "{cut}");
    }

    #[test]
    fn a_status_table_has_a_title_and_then_a_row_for_each_value() {
        let row = |label: &str, value: &str, tone| StatusRow {
            label: label.to_string(),
            value: value.to_string(),
            tone,
            fix: None,
        };
        let rows = vec![
            row("Login", "ada at http://x", Some(Tone::Good)),
            row("Connector", "Not running", Some(Tone::Bad)),
            row("Icon", "System tray", None),
        ];
        let rows = rows.into_iter().map(StatusLine::Row).collect();
        let table = status_table("Gage has a problem", rows, Tone::Bad);
        let table = console::strip_ansi_codes(&table);
        let lines: Vec<_> = table.lines().collect();
        assert_eq!(
            lines,
            [
                "╭───────────────────────────────╮",
                "│      Gage has a problem       │",
                "│                               │",
                "│ ✓  Login      ada at http://x │",
                "│ ✗  Connector  Not running     │",
                "│    Icon       System tray     │",
                "╰───────────────────────────────╯",
            ]
        );
    }

    #[test]
    fn a_heading_is_above_its_rows_and_two_blank_lines_are_one() {
        let row = |label: &str, value: &str| {
            StatusLine::Row(StatusRow {
                label: label.to_string(),
                value: value.to_string(),
                tone: Some(Tone::Good),
                fix: None,
            })
        };
        let lines = vec![
            row("Login", "ada"),
            StatusLine::Blank,
            StatusLine::Blank,
            StatusLine::Heading("Claude".to_string()),
            row("MCP", "gage"),
        ];
        let table = status_table("Gage is fine", lines, Tone::Good);
        let table = console::strip_ansi_codes(&table);
        let lines: Vec<_> = table.lines().collect();
        assert_eq!(
            lines,
            [
                "╭────────────────╮",
                "│  Gage is fine  │",
                "│                │",
                "│ ✓  Login  ada  │",
                "│                │",
                "│ Claude         │",
                "│ ✓  MCP    gage │",
                "╰────────────────╯",
            ]
        );
    }

    #[test]
    fn a_fix_is_below_its_row_with_a_blank_line_on_each_side() {
        let row = |label: &str, value: &str, tone, fix: Option<&str>| StatusRow {
            label: label.to_string(),
            value: value.to_string(),
            tone: Some(tone),
            fix: fix.map(str::to_string),
        };
        let fix = Some("gage connector restart");
        let rows = vec![
            row("Connector", "Not responding", Tone::Bad, fix),
            row("Version", "1.0.0", Tone::Good, None),
        ];
        let wrapped = |rows: &[StatusRow]| rows.iter().cloned().map(StatusLine::Row).collect();
        let table = status_table("Gage has a problem", wrapped(&rows), Tone::Bad);
        let table = console::strip_ansi_codes(&table);
        let lines: Vec<_> = table.lines().collect();
        assert_eq!(
            lines,
            [
                "╭──────────────────────────────╮",
                "│      Gage has a problem      │",
                "│                              │",
                "│ ✗  Connector  Not responding │",
                "│                              │",
                "│    To fix run:               │",
                "│    gage connector restart    │",
                "│                              │",
                "│ ✓  Version    1.0.0          │",
                "╰──────────────────────────────╯",
            ]
        );
        // The last row has no blank line after its fix.
        let table = status_table("Gage has a problem", wrapped(&rows[..1]), Tone::Bad);
        let table = console::strip_ansi_codes(&table);
        assert_eq!(table.lines().count(), 8);
    }

    fn highlighter(ids: &[&str]) -> IdHighlighter {
        IdHighlighter::new(ids.iter().map(|id| id.to_string()))
    }

    #[test]
    fn the_unique_start_of_an_id_is_one_past_what_it_shares_with_a_neighbor() {
        let ids = highlighter(&["abc123", "abd456", "xyz789"]);
        assert_eq!(ids.unique_prefix_len("abc123"), 3);
        assert_eq!(ids.unique_prefix_len("abd456"), 3);
        assert_eq!(ids.unique_prefix_len("xyz789"), 1);
        assert_eq!(highlighter(&["only"]).unique_prefix_len("only"), 1);
    }

    #[test]
    fn an_id_is_shown_short_unless_all_of_it_is_asked_for() {
        console::set_colors_enabled(false);
        let id = "0123456789abcdef";
        let ids = highlighter(&[id]);
        assert_eq!(ids.show(id, false), "01234567");
        assert_eq!(ids.show(id, true), id);
        assert_eq!(short_id("abc"), "abc");
    }

    #[test]
    fn a_project_loses_the_home_directory_and_then_its_middle() {
        assert_eq!(format_project("-home-ada-Code-gage", 25), "Code-gage");
        assert_eq!(format_project("-Users-ada-Code-gage", 25), "Code-gage");
        assert_eq!(format_project("-tmp-scratch", 25), "-tmp-scratch");
        assert_eq!(format_project("-home-ada", 25), "-home-ada");
        assert_eq!(
            format_project("-home-ada-Code-gage-example", 12),
            "Cod…-example"
        );
        assert_eq!(format_project("-home-ada-Code", 0), "");
    }

    #[test]
    fn the_rows_shown_are_the_limit_and_as_many_again_for_each_more() {
        let limit = |more, all, limit| LimitArgs { more, all, limit };
        assert_eq!(limit(0, false, None).show_count(100), 20);
        assert_eq!(limit(2, false, None).show_count(100), 60);
        assert_eq!(limit(1, false, Some(5)).show_count(100), 10);
        assert_eq!(limit(0, true, None).show_count(100), 100);
        assert_eq!(limit(0, false, None).show_count(3), 3);
    }

    #[test]
    fn a_time_is_how_long_ago_it_was() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let ago = |secs| elapsed(now - Duration::from_secs(secs), now);
        assert_eq!(ago(7), "7s ago");
        assert_eq!(ago(7 * 60), "7m ago");
        assert_eq!(ago(13 * 3600), "13h ago");
        assert_eq!(ago(3 * 86400), "3d ago");
        assert_eq!(elapsed(now + Duration::from_secs(5), now), "future");
    }

    #[test]
    fn a_size_is_in_the_largest_unit_that_fits() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(454_900), "454.9 kB");
        assert_eq!(format_size(1_700_000), "1.7 MB");
        assert_eq!(format_size(2_500_000_000), "2.5 GB");
    }
}
