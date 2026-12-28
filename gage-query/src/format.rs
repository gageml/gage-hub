//! Query results as text.

use std::io::{self, Write};
use std::ops::Range;

use gage_store::query::Format;
use serde_json::Value;
use serde_yaml::Mapping;

use crate::run::Rows;

/// `rows` as text. A result with no rows is empty text, or in JSON an empty
/// array.
pub fn render(format: Format, result: &Rows) -> io::Result<String> {
    let mut out = Vec::new();
    match format {
        _ if result.rows.is_empty() && format != Format::Json => {}
        Format::Table => write_table(&mut out, result)?,
        Format::Csv => {
            write_csv(&mut out, result.columns.iter().map(String::as_str))?;
            for row in &result.rows {
                let cells: Vec<String> = row.iter().map(plain).collect();
                write_csv(&mut out, cells.iter().map(String::as_str))?;
            }
        }
        Format::Json => {
            let rows = result.rows.iter().map(|row| object(&result.columns, row));
            writeln!(out, "[{}]", rows.collect::<Vec<_>>().join(","))?;
        }
        Format::NdJson => {
            for row in &result.rows {
                writeln!(out, "{}", object(&result.columns, row))?;
            }
        }
        Format::Yaml => {
            write_yaml_capped(&mut out, result, 0..result.rows.len(), usize::MAX)?;
        }
    }
    String::from_utf8(out).map_err(io::Error::other)
}

/// Write the rows in `range` to `out` as YAML, with `---` between rows, and
/// stop before it would grow past `cap_bytes`. A row is written whole or not
/// at all. Returns the number of rows written, which is zero when the first
/// row alone is over the cap.
pub fn write_yaml_capped(
    out: &mut Vec<u8>,
    result: &Rows,
    range: Range<usize>,
    cap_bytes: usize,
) -> io::Result<usize> {
    let mut written = 0;
    for row in result.rows.get(range).unwrap_or_default() {
        let mark = out.len();
        if written > 0 {
            writeln!(out, "---")?;
        }
        let document: Mapping = result
            .columns
            .iter()
            .zip(row)
            .map(|(name, value)| {
                let value = serde_yaml::to_value(value).map_err(io::Error::other)?;
                Ok((name.as_str().into(), value))
            })
            .collect::<io::Result<_>>()?;
        serde_yaml::to_writer(&mut *out, &document).map_err(io::Error::other)?;
        if out.len() > cap_bytes {
            out.truncate(mark);
            break;
        }
        written += 1;
    }
    Ok(written)
}

/// A value as it reads by itself, which is nothing for a null.
fn plain(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}

/// A row as a JSON object, with its columns in the order of the query.
fn object(columns: &[String], row: &[Value]) -> String {
    let members = columns
        .iter()
        .zip(row)
        .map(|(name, value)| format!("{}:{value}", Value::from(name.as_str())));
    format!("{{{}}}", members.collect::<Vec<_>>().join(","))
}

fn write_csv<'a>(out: &mut Vec<u8>, cells: impl Iterator<Item = &'a str>) -> io::Result<()> {
    let cells = cells.map(|cell| match cell.contains([',', '"', '\n', '\r']) {
        true => format!("\"{}\"", cell.replace('"', "\"\"")),
        false => cell.to_string(),
    });
    writeln!(out, "{}", cells.collect::<Vec<_>>().join(","))
}

fn write_table(out: &mut Vec<u8>, result: &Rows) -> io::Result<()> {
    // A cell can have several lines, which are kept in its column.
    let lines = |text: &str| -> Vec<String> {
        let text = text.replace('\t', "    ");
        let lines: Vec<String> = text.lines().map(String::from).collect();
        if lines.is_empty() {
            vec![String::new()]
        } else {
            lines
        }
    };
    let header: Vec<_> = result.columns.iter().map(|name| lines(name)).collect();
    let rows: Vec<Vec<_>> = result
        .rows
        .iter()
        .map(|row| row.iter().map(|value| lines(&plain(value))).collect())
        .collect();
    let mut widths = vec![0; header.len()];
    for row in std::iter::once(&header).chain(&rows) {
        for (width, cell) in widths.iter_mut().zip(row) {
            let widest = cell.iter().map(|line| line.chars().count()).max();
            *width = widest.unwrap_or(0).max(*width);
        }
    }
    let rule: String = widths
        .iter()
        .map(|width| format!("+{}", "-".repeat(width + 2)))
        .collect();
    writeln!(out, "{rule}+")?;
    for (i, row) in std::iter::once(&header).chain(&rows).enumerate() {
        let height = row.iter().map(Vec::len).max().unwrap_or(0);
        for line in 0..height {
            for (width, cell) in widths.iter().zip(row) {
                let text = cell.get(line).map_or("", String::as_str);
                write!(out, "| {text:width$} ")?;
            }
            writeln!(out, "|")?;
        }
        if i == 0 {
            writeln!(out, "{rule}+")?;
        }
    }
    writeln!(out, "{rule}+")
}
