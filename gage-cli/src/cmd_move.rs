//! The `session move` command: moving a session of a source on this
//! computer to another project.

use std::fs;
use std::path::PathBuf;

use clap::Args;
use gage_connector::collect::{Open, Session, Source};

use crate::cmd_sessions::{self, SOURCE_HELP};
use crate::dialog::{self, DialogError, DialogResult};
use crate::error::CliError;
use crate::table::short_id;

#[derive(Args)]
pub struct MoveArgs {
    /// Session to move (ID or prefix)
    session: String,

    /// Project directory to move session to
    dir: PathBuf,

    /// Session source
    #[arg(
        short,
        long,
        value_name = "SOURCE",
        long_help = format!("Session source\n\n{SOURCE_HELP}"),
    )]
    source: Option<String>,

    /// Move session without checking that it is closed
    #[arg(long)]
    force: bool,

    /// Skip prompts
    #[arg(short, long)]
    yes: bool,
}

pub fn run(args: &MoveArgs) -> Result<(), CliError> {
    let (source, all) = cmd_sessions::source_sessions(args.source.as_deref())?;
    dialog::run("Move session", || move_dialog(args, &source, &all))
}

/// Move the session of `source` that `args` names, after the user
/// confirms. `all` is every session of the source.
fn move_dialog(
    args: &MoveArgs,
    source: &Source,
    all: &[Session],
) -> Result<DialogResult, DialogError> {
    let session = cmd_sessions::find(all, &args.session).map_err(|lookup| {
        DialogError::Failed(format!(
            "{}: {}",
            args.session,
            lookup.message(&args.session)
        ))
    })?;
    let id = short_id(&session.id);
    let dir = fs::canonicalize(&args.dir)
        .map_err(|e| DialogError::Failed(format!("{}: {e}", args.dir.display())))?;
    if !args.force {
        match source.is_open(session)? {
            Open::No => {}
            Open::Yes => {
                return Err(DialogError::Failed(format!(
                    "Session {id} is active. Close it and retry."
                )));
            }
            Open::Unknown(why) => {
                dialog::log::warning(format!("Cannot tell whether session is open: {why}"))?;
                return Err(DialogError::Failed(
                    "Confirm the session is not open and use --force to move it".to_string(),
                ));
            }
        }
    }

    dialog::log::remark(format!("Session: {id}"))?;
    dialog::log::remark(format!("To: {}", dir.display()))?;
    dialog::confirm(args.yes, false)?;

    source
        .move_to(session, &dir)
        .map_err(|e| DialogError::Failed(format!("{e:#}")))?;
    Ok(format!("Moved session {id} to {}", dir.display()).into())
}
