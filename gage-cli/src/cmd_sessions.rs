//! The `session` commands, and choosing sessions.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};
use clap::{Args, Subcommand};
use gage_connector::client::Client;
use gage_connector::collect::{self, Found, Places, Session, Source, select, sources_named};
use gage_connector::config::{self, Config};
use gage_connector::error::guided;
use gage_connector::push::{self, Pushed, Sent, Site};
use gage_connector::site;
use gage_connector::wire::Held;

use crate::cmd_auth;
use crate::error::CliError;
use crate::progress;
use crate::summary;
use crate::table::{
    IdHighlighter, LimitArgs, Sessions, format_elapsed, format_project, format_size,
};

#[derive(Subcommand)]
pub enum SessionCommand {
    /// List available sessions
    ///
    /// Sessions are listed most recent first. A session is as recent as
    /// the last change to it. The first listing of a session reads it, and
    /// later listings do not until it changes.
    List(ListArgs),

    /// Send sessions to hub
    ///
    /// Sends only what the hub lacks, so a push that was cut off
    /// continues when it is run again.
    Push(PushArgs),
}

/// What follows the short line of the option that names a source.
pub const SOURCE_HELP: &str = "A source is a name set under source in the config, SCHEME alone for \
the default directory of that scheme, or SCHEME:PATH. A name is looked up before a scheme. The \
schemes are claude and codex. Without this option the source is the one named \
default, otherwise the only one on this computer. Use 'gage source list' to show sources.";

#[derive(Args)]
pub struct ListArgs {
    /// Session source
    #[arg(
        short,
        long,
        value_name = "SOURCE",
        long_help = format!("Session source\n\n{SOURCE_HELP}\n\nWith --hub, SOURCE is a type of session, such as claude."),
    )]
    source: Option<String>,

    /// List sessions on hub
    #[arg(short = 'H', long)]
    hub: bool,

    /// Filter by project (path or name)
    #[arg(short = 'p', long, value_name = "PROJECT", allow_hyphen_values = true)]
    project: Option<String>,

    /// Show sessions active within SINCE
    ///
    /// SINCE is a duration such as 1h, 30m, or 7d.
    #[arg(long, value_parser = parse_since)]
    since: Option<Duration>,

    /// Only show empty sessions
    #[arg(long, conflicts_with = "hub")]
    empty: bool,

    #[command(flatten)]
    limit: LimitArgs,

    /// Show full session ID
    #[arg(long)]
    full_id: bool,
}

/// A duration as a number and a unit: s, m, h, d, or w.
fn parse_since(text: &str) -> Result<Duration, String> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let seconds = match text.get(digits.len()..) {
        Some("s") => Some(1),
        Some("m") => Some(60),
        Some("h") => Some(60 * 60),
        Some("d") => Some(24 * 60 * 60),
        Some("w") => Some(7 * 24 * 60 * 60),
        _ => None,
    };
    match (digits.parse::<u64>(), seconds) {
        (Ok(count), Some(seconds)) => Ok(Duration::from_secs(count.saturating_mul(seconds))),
        _ => Err("expected a duration such as 30m, 1h, or 7d".to_string()),
    }
}

pub fn run(command: &SessionCommand, client: &Client) -> Result<(), CliError> {
    match command {
        SessionCommand::List(args) if args.hub => Ok(list_stored(client, args)?),
        SessionCommand::List(args) => Ok(list(args)?),
        SessionCommand::Push(args) => push(client, args),
    }
}

/// What the row says while a listing reads sessions.
const READING: &str = "Reading sessions";

/// What a listing with no rows says.
const NONE_FOUND: &str = "No sessions found";

/// List the sessions of a source on this computer, latest modified first.
fn list(args: &ListArgs) -> anyhow::Result<()> {
    let config = Config::load(&config::path())?;
    let source = collect::resolve(&config, args.source.as_deref())?;
    let all = sessions_of(&source)?;
    let ids = IdHighlighter::new(all.iter().map(|s| s.id.clone()));
    let project = args.project.as_deref().map(Project::new);
    if let Some(project) = &project
        && !all.iter().any(|s| project.is(&s.project))
    {
        bail!("no project '{}'", project.name);
    }
    let since = args.since.and_then(|d| SystemTime::now().checked_sub(d));
    let mut found: Vec<&Session> = all
        .iter()
        .filter(|s| project.as_ref().is_none_or(|p| p.is(&s.project)))
        .filter(|s| since.is_none_or(|since| s.modified >= since))
        .collect();
    // Whether a session is empty is known only once it is read, so every
    // session is. Otherwise only those shown are.
    let (total, kept) = if args.empty {
        let kept = summary::of(&source, &all, &found, READING);
        let mut is_empty = kept.iter().map(|kept| kept.summary.is_empty);
        found.retain(|_| is_empty.next().unwrap_or(false));
        let mut kept: Vec<_> = kept.into_iter().filter(|k| k.summary.is_empty).collect();
        let total = found.len();
        found.truncate(args.limit.show_count(total));
        kept.truncate(found.len());
        (total, kept)
    } else {
        let total = found.len();
        found.truncate(args.limit.show_count(total));
        (total, summary::of(&source, &all, &found, READING))
    };
    if total == 0 {
        println!("{NONE_FOUND}");
        return Ok(());
    }
    let rows = found.iter().zip(&kept).map(|(session, kept)| {
        let summary = &kept.summary;
        let model = summary.model.as_deref().unwrap_or_default();
        let messages = match kept.error {
            Some(_) => String::new(),
            None => summary.messages.to_string(),
        };
        vec![
            ids.show(&session.id, args.full_id),
            format_project(&session.project, usize::MAX),
            summary.title.clone().unwrap_or_default(),
            source.collector.model_name(model).to_string(),
            format_size(session.size),
            messages,
            format_elapsed(session.modified),
        ]
    });
    Sessions {
        header: &[
            "Id", "Project", "Title", "Model", "Size", "Msgs", "Modified",
        ],
        rows: rows.collect(),
        projects: found.iter().map(|s| s.project.clone()).collect(),
        wide: Some(2),
        right: &[5],
        full_id: args.full_id,
    }
    .print();
    args.limit.print_summary(found.len(), total, "session");
    Ok(())
}

/// A project as `--project` names it: as it is recorded, as a listing
/// shows it, or as its directory.
struct Project<'a> {
    name: &'a str,
    /// The project of the directory that `name` is, when it is one.
    of_directory: Option<String>,
}

impl<'a> Project<'a> {
    fn new(name: &'a str) -> Self {
        let directory = fs::canonicalize(name).ok().filter(|path| path.is_dir());
        let of_directory = directory.map(|path| collect::project_of(&path));
        Self { name, of_directory }
    }

    fn is(&self, project: &str) -> bool {
        project == self.name
            || format_project(project, usize::MAX) == self.name
            || self.of_directory.as_deref() == Some(project)
    }
}

/// List the sessions the server has, of one type when `args` names one,
/// latest modified first.
fn list_stored(client: &Client, args: &ListArgs) -> anyhow::Result<()> {
    let mut held = progress::busy("Reading sessions", || held(client))?;
    let ids = IdHighlighter::new(held.iter().map(|h| h.id.clone()));
    if let Some(wanted) = args.source.as_deref() {
        let types: BTreeSet<String> = held.iter().map(|h| h.attrs.session_type.clone()).collect();
        held.retain(|h| h.attrs.session_type == wanted);
        if held.is_empty() {
            let message = format!("no stored sessions of type '{wanted}'");
            if types.is_empty() {
                bail!(message);
            }
            let types: Vec<_> = types.into_iter().collect();
            let guidance = format!(
                "Use --source with a type that is stored: {}.",
                types.join(", ")
            );
            return Err(guided(message, guidance));
        }
    }
    let modified = |h: &Held| {
        UNIX_EPOCH + Duration::from_millis(u64::try_from(h.attrs.native_mtime).unwrap_or(0))
    };
    if let Some(project) = args.project.as_deref().map(Project::new) {
        held.retain(|h| project.is(&h.attrs.project));
    }
    if let Some(since) = args.since.and_then(|d| SystemTime::now().checked_sub(d)) {
        held.retain(|h| modified(h) >= since);
    }
    held.sort_by_key(|h| Reverse(h.attrs.native_mtime));
    let total = held.len();
    if total == 0 {
        println!("{NONE_FOUND}");
        return Ok(());
    }
    held.truncate(args.limit.show_count(total));
    let rows = held.iter().map(|h| {
        // What is still to arrive of a session is said with its size
        let size = if h.is_whole() {
            format_size(h.size)
        } else {
            let whole = format_size(h.attrs.native_size);
            format!("{} of {whole}", format_size(h.size))
        };
        vec![
            ids.show(&h.id, args.full_id),
            format_project(&h.attrs.project, usize::MAX),
            h.attrs.session_type.clone(),
            h.attrs.site.clone(),
            size,
            format_elapsed(modified(h)),
        ]
    });
    Sessions {
        header: &["Id", "Project", "Type", "Site", "Size", "Modified"],
        rows: rows.collect(),
        projects: held.iter().map(|h| h.attrs.project.clone()).collect(),
        wide: None,
        right: &[],
        full_id: args.full_id,
    }
    .print();
    args.limit.print_summary(held.len(), total, "session");
    Ok(())
}

/// The sessions the hub has.
pub fn held(client: &Client) -> anyhow::Result<Vec<Held>> {
    let credential = cmd_auth::credential(client)?;
    let site = Config::load(&config::path())?.site()?;
    let id = site::id().context("reading the id of this site")?;
    Ok(Site::new(client, &credential.token, &site, None)
        .identified(id)
        .held()?)
}

#[derive(Args)]
pub struct PushArgs {
    /// Session source (default: sources chosen in setup)
    source: Option<String>,

    /// Sessions to send (ID or prefix)
    sessions: Vec<String>,

    /// Send sessions modified in last N days
    #[arg(short, long, value_name = "N", conflicts_with = "sessions")]
    days: Option<u32>,

    /// Send at most N latest sessions
    #[arg(short = 'n', long, value_name = "N", conflicts_with = "sessions")]
    limit: Option<usize>,
}

/// Push the sessions that `args` names or selects, the latest modified
/// first. A session that fails does not stop the others.
fn push(client: &Client, args: &PushArgs) -> Result<(), CliError> {
    let config = Config::load(&config::path())?;
    let sources = sources_named(&config, args.source.as_slice())?;
    let unread = collect::unread(&config);
    if args.source.is_none() && !unread.is_empty() {
        let note = format!("Not read by this version: {}", unread.join(", "));
        eprintln!("{}", console::style(note).dim().for_stderr());
    }
    let mut found = Vec::new();
    for source in &sources {
        let sessions = sessions_of(source)?;
        found.extend(
            sessions
                .into_iter()
                .map(|session| Found { source, session }),
        );
    }
    // A directory that the config leaves out is left out here too, also for
    // a session that is named.
    let places = Places::new(&config);
    found.retain(|found| places.has(found.source, &found.session));
    let chosen = if args.sessions.is_empty() {
        // A choice for this command is in place of the one in setup.
        if let Some(since) = config.connect.since
            && args.days.is_none()
            && args.limit.is_none()
        {
            let since = SystemTime::from(since);
            found.retain(|found| found.session.modified >= since);
        }
        select(found, SystemTime::now(), args.days, args.limit)
    } else {
        named(found, &args.sessions)?
    };
    let credential = cmd_auth::credential(client)?;
    let site_name = config.site()?;
    let site = Site::new(client, &credential.token, &site_name, None)
        .identified(site::id().context("reading the id of this site")?);
    let mut held: HashMap<_, _> = site
        .held()
        .map_err(anyhow::Error::from)?
        .into_iter()
        .map(|h| ((h.attrs.session_type.clone(), h.id.clone()), h))
        .collect();
    let (mut sent, mut relabeled, mut current, mut failed) = (0, 0, 0, 0);
    for Found { source, session } in chosen {
        let session_type = source.collector.session_type().to_string();
        let mut held = held.remove(&(session_type, session.id.clone()));
        match site.push(source, &session, &mut held) {
            Ok(Pushed::Current | Pushed::Waiting(Sent { bytes: 0, .. })) => current += 1,
            Ok(Pushed::Relabeled) => relabeled += 1,
            Ok(Pushed::Sent(content) | Pushed::Waiting(content)) => {
                sent += 1;
                println!("{}  {}  sent {content}", source.name, session.id);
            }
            Err(push::Error::Session(e)) => {
                failed += 1;
                eprintln!("{}  {}  failed: {e:#}", source.name, session.id);
            }
            Err(e) => {
                return Err(anyhow!(e).context(format!("pushing {}", session.id)).into());
            }
        }
    }
    if relabeled > 0 {
        println!("{relabeled} moved to site {site_name}");
    }
    println!("{sent} sent, {current} already current");
    if failed > 0 {
        return Err(anyhow!("{failed} failed").into());
    }
    Ok(())
}

/// The sessions at `source`, the latest modified first.
pub fn sessions_of(source: &Source) -> anyhow::Result<Vec<Session>> {
    source
        .sessions()
        .with_context(|| format!("looking for sessions in {}", source.root.display()))
}

/// The one session for each of `prefixes` whose id starts with it.
fn named<'a>(mut found: Vec<Found<'a>>, prefixes: &[String]) -> anyhow::Result<Vec<Found<'a>>> {
    let mut chosen = Vec::new();
    for prefix in prefixes {
        let is_match = |f: &Found| f.session.id.starts_with(prefix.as_str());
        // Named before, by the same or a longer prefix
        if chosen.iter().any(is_match) && !found.iter().any(is_match) {
            continue;
        }
        let mut matches = (0..found.len()).filter(|i| found.get(*i).is_some_and(is_match));
        match (matches.next(), matches.next()) {
            (Some(i), None) => chosen.push(found.remove(i)),
            (None, _) => bail!("no session matches '{prefix}'"),
            (Some(_), Some(_)) => bail!("more than one session matches '{prefix}'"),
        }
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn source() -> Source {
        collect::known(&Config::default()).0.remove(0)
    }

    fn found<'a>(source: &'a Source, id: &str, modified: SystemTime) -> Found<'a> {
        Found {
            source,
            session: Session {
                id: id.to_string(),
                native_id: id.to_string(),
                project: "p".to_string(),
                path: PathBuf::new(),
                size: 1,
                modified,
            },
        }
    }

    fn ids(found: &[Found]) -> Vec<String> {
        found.iter().map(|f| f.session.id.clone()).collect()
    }

    #[test]
    fn a_session_is_named_by_a_start_that_only_it_has() {
        let source = source();
        let named = |prefixes: &[&str]| {
            let found = ["abc", "abd", "x"]
                .map(|id| found(&source, id, SystemTime::now()))
                .into();
            let prefixes: Vec<_> = prefixes.iter().map(|p| p.to_string()).collect();
            named(found, &prefixes).map(|found| ids(&found))
        };
        assert_eq!(named(&["x", "abc"]).unwrap(), ["x", "abc"]);
        assert_eq!(named(&["x", "x"]).unwrap(), ["x"]);
        assert!(named(&["ab"]).is_err());
        assert!(named(&["y"]).is_err());
    }

    #[test]
    fn since_is_a_number_and_a_unit() {
        let secs = |text| parse_since(text).map(|d| d.as_secs());
        assert_eq!(secs("90s"), Ok(90));
        assert_eq!(secs("30m"), Ok(30 * 60));
        assert_eq!(secs("1h"), Ok(3600));
        assert_eq!(secs("7d"), Ok(7 * 86400));
        assert_eq!(secs("2w"), Ok(14 * 86400));
        for text in ["", "7", "d", "7 d", "7days", "-1d", "1.5h"] {
            assert!(parse_since(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_project_is_named_as_recorded_as_shown_or_by_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = fs::canonicalize(dir.path()).unwrap();
        let of_dir = path
            .to_string_lossy()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        let name = path.to_string_lossy().into_owned();
        assert!(Project::new(&name).is(&of_dir));
        assert!(!Project::new(&name).is("-home-ada-Code-gage"));
        assert!(Project::new("-home-ada-Code-gage").is("-home-ada-Code-gage"));
        assert!(Project::new("Code-gage").is("-home-ada-Code-gage"));
        assert!(!Project::new("gage").is("-home-ada-Code-gage"));
    }
}
