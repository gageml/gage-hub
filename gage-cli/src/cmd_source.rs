//! The `source` commands: the places where sessions are found on this
//! computer, and the names they have.

use std::env;
use std::path::Path;

use clap::Subcommand;
use gage_connector::collect::{self, DEFAULT, Source};
use gage_connector::config::{self, Config};

use crate::dialog::{self, DialogError, DialogResult};
use crate::error::CliError;
use crate::table;

#[derive(Subcommand)]
pub enum SourceCommand {
    /// List sources
    ///
    /// Lists each source by name with the directory its sessions are in,
    /// and marks the one that a command reads when it is given none. A
    /// name is set under source in the config.
    List,

    /// Show or set default source
    ///
    /// Without NAME, prints the source that a command reads when it is
    /// given none. With NAME, makes that source the default. NAME is a
    /// name from "gage source list" or SCHEME:PATH.
    Default {
        /// Source to make the default
        name: Option<String>,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },
}

pub fn run(command: &SourceCommand) -> Result<(), CliError> {
    match command {
        SourceCommand::List => Ok(list()?),
        SourceCommand::Default { name: None, .. } => Ok(show_default()?),
        SourceCommand::Default {
            name: Some(name),
            yes,
        } => dialog::run("Set default source", || set_default(name, *yes)),
    }
}

fn show_default() -> anyhow::Result<()> {
    let config = Config::load(&config::path())?;
    println!("{}", default_name(&config)?);
    Ok(())
}

/// What the default source is called: the first name that has its
/// directory, or `SCHEME:PATH` when no name has.
fn default_name(config: &Config) -> anyhow::Result<String> {
    let default = collect::resolve(config, None)?;
    let named = names(config).into_iter().find(|name| {
        collect::resolve(config, Some(name)).is_ok_and(|source| is_same(&source, &default))
    });
    Ok(named.map_or_else(|| default.url(), str::to_string))
}

/// What the config has for the default when it is the source `name`: what
/// the config has for the name, or `name` when it is a scheme or
/// `SCHEME:PATH`.
fn default_value<'a>(config: &'a Config, name: &'a str) -> &'a str {
    config.source.get(name).map_or(name, String::as_str)
}

fn set_default(name: &str, yes: bool) -> Result<DialogResult, DialogError> {
    let path = config::path();
    let config = Config::load(&path)?;
    let source = collect::resolve(&config, Some(name))?;
    let value = default_value(&config, name);
    if config.source.get(DEFAULT).map(String::as_str) == Some(value) {
        return Ok(format!("Default source is already {name}").into());
    }
    if !yes {
        dialog::log::info(format!(
            "This will make {name} the default source, at {}.",
            shown(&source.root)
        ))?;
    }
    dialog::confirm(yes, true)?;
    config::set(&path, &format!("source.{DEFAULT}"), value, |config| {
        collect::resolve(config, None).map(drop)
    })?;
    Ok(format!("Default source is {name}").into())
}

/// The names of the sources: the agents, then the names the user chose.
fn names(config: &Config) -> Vec<&str> {
    let schemes = collect::schemes();
    let chosen = config.source.keys().map(String::as_str);
    let chosen: Vec<_> = chosen
        .filter(|name| *name != DEFAULT && !schemes.contains(name))
        .collect();
    schemes.into_iter().chain(chosen).collect()
}

/// True when `a` and `b` are the same sessions: of one agent, in one
/// directory.
fn is_same(a: &Source, b: &Source) -> bool {
    a.collector.session_type() == b.collector.session_type() && a.root == b.root
}

fn list() -> anyhow::Result<()> {
    let config = Config::load(&config::path())?;
    table::print_names(["Name", "Path"], rows(&config));
    Ok(())
}

/// What follows the name of the source that a command reads when it is
/// given none.
const IS_DEFAULT: &str = " (default)";

/// The rows of the listing: the agents, then the names the user chose, each
/// with the directory its sessions are in.
fn rows(config: &Config) -> Vec<[String; 2]> {
    let default = collect::resolve(config, None).ok();
    let is_default = |source: &Source| {
        default
            .as_ref()
            .is_some_and(|default| is_same(default, source))
    };
    let mut is_marked = false;
    let mut rows = Vec::new();
    for name in names(config) {
        rows.push(match collect::resolve(config, Some(name)) {
            Ok(source) if is_default(&source) && !is_marked => {
                is_marked = true;
                [format!("{name}{IS_DEFAULT}"), shown(&source.root)]
            }
            Ok(source) => [name.to_string(), shown(&source.root)],
            // What the config has for the name, which is not a source
            Err(_) => [
                name.to_string(),
                config.source.get(name).cloned().unwrap_or_default(),
            ],
        });
    }
    if let (Some(default), false) = (default, is_marked) {
        // A default that no name has the directory of
        rows.push([IS_DEFAULT.trim().to_string(), shown(&default.root)]);
    }
    rows
}

/// `path` with `~` for the home directory, as a person writes it.
pub fn shown(path: &Path) -> String {
    match env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_are_the_agents_then_the_names_with_the_default_marked() {
        let mut config = Config::default();
        let set = |config: &mut Config, name: &str, source: &str| {
            config.source.insert(name.to_string(), source.to_string());
        };
        set(&mut config, DEFAULT, "claude:/w");
        set(&mut config, "old", "other:/c");
        set(&mut config, "work", "claude:/w");
        let rows = rows(&config);
        let names: Vec<_> = rows.iter().map(|[name, _]| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "claude",
                "codex",
                "grok",
                "gemini",
                "cursor",
                "copilot",
                "opencode",
                "pi",
                "antigravity",
                "old",
                "work (default)"
            ]
        );
        let paths: Vec<_> = rows.iter().map(|[_, path]| path.as_str()).collect();
        // What is not a source is shown as the config has it
        assert_eq!(paths.get(9), Some(&"other:/c"));
        assert_eq!(paths.last(), Some(&"/w"));
    }

    #[test]
    fn the_default_is_called_by_its_name_or_as_scheme_and_path() {
        let mut config = Config::default();
        let mut set = |name: &str, source: &str| {
            config.source.insert(name.to_string(), source.to_string());
            default_name(&config).unwrap()
        };
        assert_eq!(set(DEFAULT, "claude:/p/s"), "claude:/p/s");
        assert_eq!(set("work", "claude:/p/s"), "work");
    }

    #[test]
    fn the_default_is_set_to_what_the_config_has_for_a_name() {
        let mut config = Config::default();
        config
            .source
            .insert("work".to_string(), "claude:~/w".to_string());
        assert_eq!(default_value(&config, "work"), "claude:~/w");
        assert_eq!(default_value(&config, "codex"), "codex");
        assert_eq!(default_value(&config, "codex:/c"), "codex:/c");
    }

    #[test]
    fn a_default_that_no_name_has_the_directory_of_has_its_own_row() {
        let mut config = Config::default();
        config
            .source
            .insert(DEFAULT.to_string(), "claude:/p/s".to_string());
        let rows = rows(&config);
        assert_eq!(
            rows.last().unwrap(),
            &["(default)", "/p/s"].map(String::from)
        );
    }
}
