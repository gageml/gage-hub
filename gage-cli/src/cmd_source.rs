//! The `source` commands: the places where sessions are found on this
//! computer, and the names they have.

use std::env;
use std::path::Path;

use clap::Subcommand;
use gage_connector::collect::{self, DEFAULT, Source};
use gage_connector::config::{self, Config};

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
}

pub fn run(command: &SourceCommand) -> Result<(), CliError> {
    match command {
        SourceCommand::List => Ok(list()?),
    }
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
        default.as_ref().is_some_and(|default| {
            default.collector.session_type() == source.collector.session_type()
                && default.root == source.root
        })
    };
    let schemes = collect::schemes();
    let chosen = config.source.keys().map(String::as_str);
    let chosen = chosen.filter(|name| *name != DEFAULT && !schemes.contains(name));
    let mut is_marked = false;
    let mut rows = Vec::new();
    for name in schemes.iter().copied().chain(chosen) {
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
        assert_eq!(names, ["claude", "codex", "old", "work (default)"]);
        let paths: Vec<_> = rows.iter().map(|[_, path]| path.as_str()).collect();
        // What is not a source is shown as the config has it
        assert_eq!(paths.get(2), Some(&"other:/c"));
        assert_eq!(paths.last(), Some(&"/w"));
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
