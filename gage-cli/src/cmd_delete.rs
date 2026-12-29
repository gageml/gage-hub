//! The `session delete` command: removing sessions from a source on this
//! computer. What the hub has of them stays.

use clap::{ArgGroup, Args};
use gage_connector::collect::{Session, Source};

use crate::cmd_sessions::{self, Lookup, SOURCE_HELP};
use crate::dialog::{self, DialogError, DialogResult};
use crate::error::CliError;
use crate::summary;
use crate::table::short_id;

#[derive(Args)]
#[command(group = ArgGroup::new("what").required(true).args(["ids", "empty"]))]
pub struct DeleteArgs {
    /// Sessions to delete (ID or prefix)
    #[arg(value_name = "SESSION")]
    ids: Vec<String>,

    /// Session source
    #[arg(
        short,
        long,
        value_name = "SOURCE",
        long_help = format!("Session source\n\n{SOURCE_HELP}"),
    )]
    source: Option<String>,

    /// Delete empty sessions
    #[arg(long)]
    empty: bool,

    /// Skip prompts
    #[arg(short, long)]
    yes: bool,
}

pub fn run(args: &DeleteArgs) -> Result<(), CliError> {
    let (source, all) = cmd_sessions::source_sessions(args.source.as_deref())?;
    dialog::run("Delete sessions", || delete_dialog(args, &source, &all))
}

/// Delete the sessions of `source` that `args` names, after they are
/// listed and the user confirms. `all` is every session of the source.
fn delete_dialog(
    args: &DeleteArgs,
    source: &Source,
    all: &[Session],
) -> Result<DialogResult, DialogError> {
    let targets = if args.empty {
        let every: Vec<&Session> = all.iter().collect();
        let kept = summary::of(source, all, &every, "Looking for empty sessions");
        let empty = every
            .into_iter()
            .zip(kept)
            .filter(|(_, k)| k.summary.is_empty);
        empty.map(|(session, _)| session).collect()
    } else {
        find_all(all, &args.ids)?
    };
    if targets.is_empty() {
        return Ok("Nothing to delete".into());
    }

    let total = targets.len();
    cmd_sessions::preview_sessions(source, all, &targets)?;
    dialog::log::remark("Sessions that the hub has stay there.")?;

    dialog::confirm_irreversible(args.yes)?;

    let mut deleted = 0;
    for session in &targets {
        match source.delete(session) {
            Ok(()) => deleted += 1,
            Err(e) => dialog::log::warning(format!("{}: {e:#}", short_id(&session.id)))?,
        }
    }
    if deleted < total {
        return Err(dialog::partial("Deleted", deleted, total, "session"));
    }
    Ok(format!("Deleted {}", dialog::count(deleted, "session")).into())
}

/// The session that each of `prefixes` names, each once. Every one is
/// found before anything is deleted, so that one that is wrong leaves the
/// source as it is. Those that match no session fail the dialog as one
/// list, and any other fault is said on a line of its own first.
fn find_all<'a>(all: &'a [Session], prefixes: &[String]) -> Result<Vec<&'a Session>, DialogError> {
    let mut found: Vec<&Session> = Vec::with_capacity(prefixes.len());
    let mut missing: Vec<&str> = Vec::new();
    let mut errors = 0;
    for prefix in prefixes {
        match cmd_sessions::find(all, prefix) {
            Ok(session) if found.iter().any(|f| f.id == session.id) => {}
            Ok(session) => found.push(session),
            Err(Lookup::NoMatch) => missing.push(prefix),
            Err(lookup) => {
                dialog::log::error(format!("{prefix}: {}", lookup.message(prefix)))?;
                errors += 1;
            }
        }
    }
    if !missing.is_empty() {
        return Err(DialogError::Failed(format!(
            "No sessions match: {}",
            missing.join(", ")
        )));
    }
    if errors > 0 {
        return Err(DialogError::Failed("Unknown sessions".to_string()));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_session_is_found_before_any_is_deleted() {
        let session = |id: &str| Session {
            id: id.to_string(),
            native_id: id.to_string(),
            project: String::new(),
            path: "/x".into(),
            size: 0,
            modified: std::time::SystemTime::UNIX_EPOCH,
        };
        let all = [session("abc1"), session("abd2"), session("xyz3")];
        let named = |prefixes: &[&str]| {
            let prefixes: Vec<String> = prefixes.iter().map(|p| p.to_string()).collect();
            find_all(&all, &prefixes).map(|found| {
                let ids = found.into_iter().map(|s| s.id.as_str());
                ids.collect::<Vec<_>>()
            })
        };
        assert_eq!(
            named(&["x", "abc", "xyz3"]).ok(),
            Some(vec!["xyz3", "abc1"])
        );
        match named(&["x", "q", "zz"]) {
            Err(DialogError::Failed(message)) => assert_eq!(message, "No sessions match: q, zz"),
            _ => panic!("expected the sessions that are missing"),
        }
    }
}
