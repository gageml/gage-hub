//! `message_text(query [, snippet_len])` and `todo_text(query [, snippet_len])`:
//! full-text search over messages and over to-dos.
//!
//! A row is one text that matches, best match first: a message, the title
//! and description of a to-do, or a message in the history of a to-do.
//! SQLite's FTS5 does the search. This gives it the columns and the query
//! syntax of Gage, where words are alternatives unless marked and where no
//! punctuation in a word is an error.

use std::borrow::Cow;
use std::ffi::{CStr, c_int};
use std::marker::PhantomData;

use rusqlite::ffi::{sqlite3_vtab, sqlite3_vtab_cursor};
use rusqlite::types::Value;
use rusqlite::vtab::{
    Context, Filters, IndexConstraintOp, IndexInfo, Module, VTab, VTabConnection, VTabCursor,
};
use rusqlite::{Connection, Error, OptionalExtension, Result, params};

use crate::run::Reader;

const DEFAULT_SNIPPET_CHARS: i64 = 200;

/// The length of a snippet is given in characters, and FTS5 counts words.
const CHARS_PER_WORD: i64 = 6;

/// The most words FTS5 puts in a snippet.
const MAX_WORDS: i64 = 64;

/// What one of the functions searches, and what it gives of a match.
struct Search {
    name: &'static CStr,
    /// The columns of a match, then `score`, `snippet`, and the arguments.
    columns: &'static CStr,
    /// The columns of a match that are read from `rows`, in their order.
    of_match: &'static [&'static str],
    /// The FTS5 table, and its column that a snippet is of. With -1, that
    /// is the column that matches best.
    fts: &'static str,
    snippet_of: c_int,
    /// The table with a row for each one of the FTS5 table, and its column
    /// that has the rowid.
    rows: (&'static str, &'static str),
    /// Whether the tables are in the database of the hub.
    is_of_hub: bool,
    /// What a query may try to filter by, which is done with WHERE.
    filters: &'static [&'static str],
}

const MESSAGE_TEXT: Search = Search {
    name: c"message_text",
    columns: c"CREATE TABLE x (session_id TEXT, line INTEGER, type TEXT, subtype TEXT, \
               score REAL, snippet TEXT, query HIDDEN, snippet_len HIDDEN)",
    of_match: &["session_id", "line", "type", "subtype"],
    fts: "_message_fts",
    snippet_of: 0,
    rows: ("_message", "id"),
    is_of_hub: false,
    filters: &["type", "subtype", "session_id"],
};

const TODO_TEXT: Search = Search {
    name: c"todo_text",
    columns: c"CREATE TABLE x (todo_id TEXT, event_id INTEGER, score REAL, snippet TEXT, \
               query HIDDEN, snippet_len HIDDEN)",
    of_match: &["todo_id", "event_id"],
    fts: "_todo_fts",
    snippet_of: -1,
    rows: ("_todo_fts", "rowid"),
    is_of_hub: true,
    filters: &["status", "project", "todo_id"],
};

impl Search {
    fn score(&self) -> c_int {
        self.of_match.len() as c_int
    }

    fn snippet(&self) -> c_int {
        self.score() + 1
    }

    fn query(&self) -> c_int {
        self.score() + 2
    }

    fn snippet_len(&self) -> c_int {
        self.score() + 3
    }

    fn name(&self) -> Cow<'static, str> {
        self.name.to_string_lossy()
    }
}

/// A search, and what opens the connections that it runs on.
struct Source {
    search: &'static Search,
    reader: Reader,
}

/// Add `message_text` to a connection. It searches through connections of
/// its own, which `reader` opens.
pub fn add_message_text(db: &Connection, reader: Reader) -> Result<()> {
    add(db, &MESSAGE_TEXT, reader)
}

/// Add `todo_text` to a connection, as [`add_message_text`]. The reader
/// must have the database of the hub.
pub fn add_todo_text(db: &Connection, reader: Reader) -> Result<()> {
    add(db, &TODO_TEXT, reader)
}

fn add(db: &Connection, search: &'static Search, reader: Reader) -> Result<()> {
    const MODULE: Module<TextSearch> = Module::eponymous_only_module();
    db.create_module(search.name, &MODULE, Some(Source { search, reader }))
}

#[repr(C)]
struct TextSearch {
    /// SQLite needs this to be first.
    base: sqlite3_vtab,
    search: &'static Search,
    reader: Reader,
}

// SAFETY: the pointers in `base` are SQLite's. A connection is used by one
// thread at a time, and its tables go with it.
unsafe impl Send for TextSearch {}

// SAFETY: the struct is `repr(C)` and starts with the `sqlite3_vtab` that
// SQLite takes it for.
unsafe impl VTab for TextSearch {
    type Aux = Source;
    type Cursor<'a> = Matches<'a>;

    fn connect(
        _db: &mut VTabConnection,
        source: Option<&Source>,
        _module_name: &str,
        _database_name: &str,
        _table_name: &str,
        _args: &[&str],
    ) -> Result<(Cow<'static, CStr>, Self)> {
        let source = source.ok_or_else(|| Error::ModuleError("no reader".to_string()))?;
        let table = Self {
            base: sqlite3_vtab::default(),
            search: source.search,
            reader: source.reader.clone(),
        };
        Ok((Cow::Borrowed(source.search.columns), table))
    }

    fn best_index(&self, info: &mut IndexInfo) -> Result<bool> {
        let mut arguments = [None, None];
        for (i, constraint) in info.constraints().enumerate() {
            let place = match constraint.column() {
                column if column == self.search.query() => 0,
                column if column == self.search.snippet_len() => 1,
                _ => continue,
            };
            if constraint.operator() != IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ {
                continue;
            }
            if !constraint.is_usable() {
                // An argument comes from a table that this plan reads later.
                return Ok(false);
            }
            if let Some(argument) = arguments.get_mut(place) {
                *argument = Some(i);
            }
        }
        for (i, constraint) in arguments.iter().flatten().enumerate() {
            let mut usage = info.constraint_usage(*constraint);
            usage.set_argv_index(i as c_int + 1);
            usage.set_omit(true);
        }
        info.set_idx_num(arguments.iter().flatten().count() as c_int);
        let is_best_first = {
            let mut orders = info.order_bys();
            let first = orders.next();
            first.is_some_and(|o| o.column() == self.search.score() && o.is_order_by_desc())
                && orders.next().is_none()
        };
        if is_best_first {
            info.set_order_by_consumed(true);
        }
        info.set_estimated_cost(1000.0);
        info.set_estimated_rows(1000);
        Ok(true)
    }

    fn open(&self) -> Result<Matches<'_>> {
        let db = match self.search.is_of_hub {
            true => self.reader.connect_to_hub_db()?,
            false => self.reader.connect()?,
        };
        Ok(Matches {
            base: sqlite3_vtab_cursor::default(),
            search: self.search,
            db,
            query: String::new(),
            words: 0,
            hits: Vec::new(),
            at: 0,
            table: PhantomData,
        })
    }
}

/// The texts that match a query, as SQLite steps through them. Only the
/// place and the score of each are read ahead, since a search for a common
/// word finds many and few are looked at.
#[repr(C)]
struct Matches<'a> {
    /// SQLite needs this to be first.
    base: sqlite3_vtab_cursor,
    search: &'static Search,
    db: Connection,
    query: String,
    words: i64,
    hits: Vec<(i64, f64)>,
    at: usize,
    table: PhantomData<&'a TextSearch>,
}

impl Matches<'_> {
    fn hit(&self) -> Result<(i64, f64)> {
        let hit = self.hits.get(self.at).copied();
        hit.ok_or_else(|| Error::ModuleError("read past the last match".to_string()))
    }
}

// SAFETY: the struct is `repr(C)` and starts with the `sqlite3_vtab_cursor`
// that SQLite takes it for.
unsafe impl VTabCursor for Matches<'_> {
    fn filter(&mut self, _idx_num: c_int, _idx_str: Option<&CStr>, args: &Filters) -> Result<()> {
        let search = self.search;
        let usage = |problem: &str| {
            let name = search.name();
            Error::ModuleError(format!("{name}(query [, snippet_len]): {problem}"))
        };
        let mut args = args.iter();
        let query = args
            .next()
            .and_then(|value| value.as_str().ok())
            .ok_or_else(|| usage("query must be text"))?;
        let chars = match args.next() {
            None => DEFAULT_SNIPPET_CHARS,
            Some(value) => value
                .as_i64()
                .ok()
                .filter(|chars| *chars > 0)
                .ok_or_else(|| usage("snippet_len must be a positive integer"))?,
        };
        self.query = fts5_query(query, search.filters).map_err(|problem| usage(&problem))?;
        self.words = (chars / CHARS_PER_WORD).clamp(1, MAX_WORDS);
        self.at = 0;
        self.hits = self
            .db
            .prepare_cached(&format!(
                "SELECT rowid, -rank FROM {fts} WHERE {fts} MATCH ? ORDER BY rank",
                fts = search.fts
            ))?
            .query_map([&self.query], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_>>()?;
        Ok(())
    }

    fn next(&mut self) -> Result<()> {
        self.at += 1;
        Ok(())
    }

    fn eof(&self) -> bool {
        self.at >= self.hits.len()
    }

    fn column(&self, ctx: &mut Context, column: c_int) -> Result<()> {
        let (id, score) = self.hit()?;
        let search = self.search;
        if column == search.score() {
            return ctx.set_result(score);
        }
        if column == search.snippet() {
            let snippet: Option<String> = self
                .db
                .prepare_cached(&format!(
                    "SELECT snippet({fts}, {of}, '«', '»', '…', ?) FROM {fts} \
                     WHERE {fts} MATCH ? AND rowid = ?",
                    fts = search.fts,
                    of = search.snippet_of
                ))?
                .query_row(params![self.words, self.query, id], |row| row.get(0))
                .optional()?;
            return ctx.set_result(&snippet);
        }
        let name = usize::try_from(column)
            .ok()
            .and_then(|column| search.of_match.get(column));
        let Some(name) = name else {
            return ctx.set_result(&None::<String>);
        };
        let (rows, key) = search.rows;
        let value: Option<Value> = self
            .db
            .prepare_cached(&format!("SELECT {name} FROM {rows} WHERE {key} = ?"))?
            .query_row([id], |row| row.get(0))
            .optional()?;
        ctx.set_result(&value)
    }

    fn rowid(&self) -> Result<i64> {
        Ok(self.hit()?.0)
    }
}

/// A query in Gage's syntax as one for FTS5. The error says what is wrong.
/// `filters` are the names that a query may try to filter by.
fn fts5_query(query: &str, filters: &[&str]) -> std::result::Result<String, String> {
    let mut tokens = tokens(query, filters)?.into_iter().peekable();
    let found = group(&mut tokens)?;
    match tokens.next() {
        Some(_) => Err("a ) has no (".to_string()),
        None => found.ok_or_else(|| "query has no word to find".to_string()),
    }
}

#[derive(Debug, PartialEq)]
enum Token {
    Open,
    Close,
    And,
    Or,
    /// What follows must be there.
    Must,
    /// What follows must not be there.
    Not,
    /// A word or a phrase, quoted for FTS5. `None` has nothing to find, as
    /// a word of only punctuation has.
    Term(Option<String>),
}

fn tokens(query: &str, filters: &[&str]) -> std::result::Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut rest = query.trim_start();
    while let Some(first) = rest.chars().next() {
        let after = rest.get(first.len_utf8()..).unwrap_or_default();
        let starts_term = after.starts_with(|c: char| !c.is_whitespace() && c != ')');
        let (token, left) = match first {
            '(' => (Token::Open, after),
            ')' => (Token::Close, after),
            '+' if starts_term => (Token::Must, after),
            '-' if starts_term => (Token::Not, after),
            '"' => {
                let (phrase, left) = after
                    .split_once('"')
                    .ok_or_else(|| "a \" is not closed".to_string())?;
                (Token::Term(quoted(phrase)), left)
            }
            _ => {
                let end = rest.find(|c: char| c.is_whitespace() || "()\"".contains(c));
                let (word, left) = rest.split_at(end.unwrap_or(rest.len()));
                let token = match word {
                    "AND" => Token::And,
                    "OR" => Token::Or,
                    "NOT" => Token::Not,
                    _ => {
                        if let Some((name, value)) = word.split_once(':')
                            && filters.contains(&name)
                        {
                            return Err(format!(
                                "query searches text alone. Use WHERE {name} = '{value}'"
                            ));
                        }
                        Token::Term(match word.strip_suffix('*') {
                            Some(start) => quoted(start).map(|start| format!("{start}*")),
                            None => quoted(word),
                        })
                    }
                };
                (token, left)
            }
        };
        tokens.push(token);
        rest = left.trim_start();
    }
    Ok(tokens)
}

fn quoted(text: &str) -> Option<String> {
    text.contains(char::is_alphanumeric)
        .then(|| format!("\"{}\"", text.replace('"', " ")))
}

/// Read up to the end of the query or a `)`, which is left. Returns `None`
/// when there is nothing to find.
///
/// Terms joined by AND are one alternative. When a term is marked as one
/// that must be there, the alternatives no longer decide what matches, and
/// FTS5 cannot use them for the score alone, so they are left out.
fn group(
    tokens: &mut std::iter::Peekable<std::vec::IntoIter<Token>>,
) -> std::result::Result<Option<String>, String> {
    let (mut must, mut any, mut not) = (Vec::new(), Vec::<String>::new(), Vec::new());
    let mut joins_last = false;
    while let Some(token) = tokens.next_if(|token| *token != Token::Close) {
        let mut token = Some(token);
        let mut mark = None;
        match token {
            Some(Token::And) => {
                joins_last = true;
                continue;
            }
            Some(Token::Or) => {
                joins_last = false;
                continue;
            }
            Some(Token::Must | Token::Not) => {
                mark = token;
                token = tokens.next();
            }
            _ => {}
        }
        let found = match token {
            Some(Token::Term(term)) => term,
            Some(Token::Open) => {
                let found = group(tokens)?;
                if tokens.next() != Some(Token::Close) {
                    return Err("a ( is not closed".to_string());
                }
                found.map(|found| format!("({found})"))
            }
            _ => return Err("an operator has nothing after it".to_string()),
        };
        let joins = std::mem::take(&mut joins_last);
        let Some(found) = found else { continue };
        match mark {
            Some(Token::Not) => not.push(found),
            Some(_) => must.push(found),
            None => match any.last_mut() {
                Some(last) if joins => *last = format!("{last} AND {found}"),
                _ => any.push(found),
            },
        }
    }
    let found = if must.is_empty() {
        any.join(" OR ")
    } else {
        must.join(" AND ")
    };
    if found.is_empty() {
        return match not.is_empty() {
            true => Ok(None),
            false => Err("query only excludes. Add a word to find".to_string()),
        };
    }
    Ok(Some(if not.is_empty() {
        found
    } else {
        format!("({found}) NOT ({})", not.join(" OR "))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_keeps_its_meaning() {
        for (query, expected) in [
            ("refactor cache", r#""refactor" OR "cache""#),
            ("refactor AND cache", r#""refactor" AND "cache""#),
            ("a b AND c OR d", r#""a" OR "b" AND "c" OR "d""#),
            ("+refactor +cache maybe", r#""refactor" AND "cache""#),
            ("refactor -cache", r#"("refactor") NOT ("cache")"#),
            ("a NOT (b c)", r#"("a") NOT (("b" OR "c"))"#),
            (
                r#"+"prepared plan" +(x y)"#,
                r#""prepared plan" AND ("x" OR "y")"#,
            ),
            (
                "gage-mesh text.rs & it's",
                r#""gage-mesh" OR "text.rs" OR "it's""#,
            ),
            ("tele* mcp::tool", r#""tele"* OR "mcp::tool""#),
        ] {
            let found = fts5_query(query, MESSAGE_TEXT.filters);
            assert_eq!(found.as_deref(), Ok(expected), "{query}");
        }
    }

    #[test]
    fn a_query_that_cannot_be_run_says_why() {
        for (query, why) in [
            ("", "no word"),
            ("-- &", "no word"),
            ("-cache", "only excludes"),
            ("\"open", "not closed"),
            ("(a b", "not closed"),
            ("a)", "has no ("),
            ("a AND +", "no word"),
            ("+type:user x", "WHERE type = 'user'"),
        ] {
            match fts5_query(query, MESSAGE_TEXT.filters) {
                Err(message) => assert!(message.contains(why), "{query}: {message}"),
                // A mark with nothing after it is punctuation.
                Ok(found) => assert_eq!((query, &*found), ("a AND +", "\"a\"")),
            }
        }
    }
}
