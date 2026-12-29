//! How the copying stands, as the connector says it for `gage connector
//! status` to read.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::site;

/// How the copying stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum Phase {
    Starting,
    /// The hub has `done` of `total` sessions, and the rest is sent.
    Copying {
        done: usize,
        total: usize,
    },
    /// The hub has all sessions but those that `failed`.
    UpToDate {
        total: usize,
        failed: usize,
    },
    /// The hub cannot be reached. It is tried again.
    Offline,
    /// The connector was at something and has not gone on for a while. It
    /// ends itself when that lasts, so that what keeps it running starts it
    /// again.
    NotResponding,
    Stopped,
    /// It cannot go on until the user corrects what `reason` says.
    Failed {
        reason: String,
    },
}

/// What the connector says of itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub phase: Phase,
    /// The version of the program that the connector runs as.
    pub version: String,
    /// The hub that it copies to.
    pub server: String,
    pub site: String,
    /// When this was saved, in UNIX seconds.
    pub updated: i64,
    /// Whether the connector runs in the hub of this computer, and not as
    /// a program of its own.
    #[serde(default)]
    pub in_hub: bool,
}

impl Activity {
    /// What a connector that is about to start says. `in_hub` is whether
    /// the hub of this computer runs it.
    pub fn new(version: &str, server: &str, site: &str, in_hub: bool) -> Self {
        Self {
            phase: Phase::Starting,
            version: version.to_string(),
            server: server.to_string(),
            site: site.to_string(),
            updated: 0,
            in_hub,
        }
    }

    /// What the connector last said, or `None` when none ever ran.
    pub fn load() -> io::Result<Option<Self>> {
        match fs::read_to_string(path()) {
            Ok(text) => Ok(serde_json::from_str(&text).ok()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Say that the copying stands as `phase`. The file is whole under
    /// another name before it has its own, so that a reader finds all of it.
    pub fn save(&self, phase: Phase) -> io::Result<()> {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let said = Self {
            phase,
            updated: since.map_or(0, |since| since.as_secs() as i64),
            ..self.clone()
        };
        let path = path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let partial = path.with_extension("json.partial");
        fs::write(&partial, serde_json::to_string_pretty(&said)?)?;
        fs::rename(partial, path)
    }
}

/// Where the connector says how the copying stands.
fn path() -> PathBuf {
    site::root().join("run").join("activity.json")
}
