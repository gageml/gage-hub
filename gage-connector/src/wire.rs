//! What this program and the server say to each other, and the names the
//! server accepts. The server has its own copy of these.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How much content to aim to send in one request. The server takes more,
/// since what has a cursor is sent whole and one message can be long.
pub const MAX_CHUNK: usize = 4 * 1024 * 1024;

/// What the server is told of a session. These are facts about the session
/// where it was found, and nothing here is derived from its content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attrs {
    /// The harness, such as `claude`.
    pub session_type: String,
    /// The layout of the content and its version, such as
    /// `claude-jsonl 1`.
    pub content_format: String,
    /// The name of the site the session is at.
    pub site: String,
    /// What the site is known by whatever it is called, when it has an id.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub site_id: String,
    /// Where the session was found, such as `claude:/home/ada/.claude`.
    pub source: String,
    /// What the agent calls the session. The session id is this, unless it
    /// is a name that another session can have too.
    pub native_id: String,
    pub project: String,
    /// UNIX time in milliseconds.
    pub native_mtime: i64,
    pub native_size: u64,
    /// Where the next content starts, in terms of the collector that sent
    /// the last. A session that is a file needs none, since the size says
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// A session the server holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    pub id: String,
    /// How much of the content the server has, in bytes.
    pub size: u64,
    #[serde(flatten)]
    pub attrs: Attrs,
}

impl Held {
    /// Whether all of the content has arrived.
    pub fn is_whole(&self) -> bool {
        self.size >= self.attrs.native_size
    }
}

/// What a connector tells the hub of how it stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// The version of the program that the connector runs as.
    pub version: String,
    /// What the connector is at.
    pub phase: crate::state::Phase,
}

/// How much of a session's content the server has.
#[derive(Serialize, Deserialize)]
pub struct Size {
    pub size: u64,
}

/// Who a token proves the sender to be.
#[derive(Serialize, Deserialize)]
pub struct Status {
    /// What the hub calls the user.
    pub login: String,
}

/// A request to run a query.
#[derive(Serialize, Deserialize)]
pub struct Query {
    pub sql: String,
    pub format: Format,
}

/// The result of a query.
#[derive(Serialize, Deserialize)]
pub struct Answer {
    /// The rows in the format asked for.
    pub text: String,
    pub rows: usize,
    /// What the reader must know of the result, such as that some sessions
    /// are not searched yet.
    #[serde(default)]
    pub note: Option<String>,
}

/// How the rows of a result are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Table,
    Csv,
    Json,
    NdJson,
    Yaml,
}

impl FromStr for Format {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "table" => Ok(Self::Table),
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "ndjson" => Ok(Self::NdJson),
            "yaml" => Ok(Self::Yaml),
            _ => Err("the formats are table, csv, json, ndjson, and yaml".to_string()),
        }
    }
}

/// Refuse a site name that is empty or more than one line. The error is
/// the reason.
pub fn check_site(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("the site name is empty".to_string());
    }
    if name.contains(['\n', '\r']) {
        return Err(format!("the site name {name:?} has a line break"));
    }
    Ok(())
}

/// The header of a request that names this site, so that the server knows
/// which computer asks before it has sent a session. Its value is a
/// [`display_string`].
pub const SITE: &str = "Gage-Site";

/// The header of a request with what this site is known by whatever it is
/// called. With it, a site that was given another name has its sessions on
/// the server given that name at once.
pub const SITE_ID: &str = "Gage-Site-Id";

/// `text` as a Display String of RFC 9651, the form of a header value for
/// text that is not all ASCII: `%"`, the UTF-8 bytes with `%`, `"`, and
/// each byte that is not printable ASCII as `%` and two lowercase hex
/// digits, and `"`.
pub fn display_string(text: &str) -> String {
    let mut value = String::from("%\"");
    for byte in text.bytes() {
        match byte {
            b'%' | b'"' | 0..=0x1f | 0x7f.. => value.push_str(&format!("%{byte:02x}")),
            _ => value.push(char::from(byte)),
        }
    }
    value.push('"');
    value
}

/// `text` with a `-` for each character that a session id cannot have.
pub fn clean(text: &str) -> String {
    text.replace(
        |c: char| !(c.is_ascii_alphanumeric() || "._-".contains(c)),
        "-",
    )
}

/// Whether `text` is a UUID in its hyphenated form.
pub fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::try_parse(text).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_string_is_ascii_that_says_every_byte() {
        assert_eq!(display_string("MacBook"), r#"%"MacBook""#);
        assert_eq!(display_string("ada@box 2"), r#"%"ada@box 2""#);
        assert_eq!(display_string("füße"), r#"%"f%c3%bc%c3%9fe""#);
        assert_eq!(display_string("50% \"new\""), r#"%"50%25 %22new%22""#);
        assert_eq!(display_string("a\tb"), r#"%"a%09b""#);
    }

    #[test]
    fn an_id_is_made_of_what_the_server_accepts() {
        assert_eq!(clean("a/b c_1.2-é"), "a-b-c_1.2--");
        assert!(is_uuid("0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"));
        assert!(!is_uuid("0a1b2c3d4e5f4a6b8c7d9e0f1a2b3c4d"));
        assert!(!is_uuid("agent-1"));
    }
}
