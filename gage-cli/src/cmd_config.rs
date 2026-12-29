//! The `config` command: showing and editing the Gage config.

use std::env;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus};

use anyhow::{Context, anyhow};
use clap::{Args, Subcommand};
use gage_connector::collect::sources_named;
use gage_connector::config::{self, Config};
use toml::{Table, Value};

use crate::error::CliError;

#[derive(Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    command: ConfigCommand,
}

#[derive(Subcommand)]
pub enum ConfigCommand {
    /// List configuration
    ///
    /// Every setting that has a value is printed as "name = value": the
    /// value that the config file gives it, or the default when the file
    /// does not set it.
    List,

    /// Show config value
    ///
    /// NAME is dotted, as printed by "gage config list". A string prints
    /// without quotes; any other value prints as it appears in config.toml.
    Get {
        /// Value name
        name: String,
    },

    /// Set config value
    ///
    /// NAME is dotted, as printed by "gage config list". A list is given
    /// as in config.toml, such as '["claude", "pi"]', or as its one member.
    /// connect.sources is also "all", and '[]' is no source.
    /// The rest of the config file stays as it is.
    Set {
        /// Value name
        name: String,

        /// New value
        value: String,
    },

    /// Edit config file in system editor
    ///
    /// Opens config file in $VISUAL or $EDITOR, creating it if absent.
    /// Config file is ~/.gage/config.toml, or $GAGE_HOME/config.toml when
    /// GAGE_HOME is set.
    Edit,
}

pub fn run(args: &ConfigArgs) -> Result<(), CliError> {
    match &args.command {
        ConfigCommand::List => list(),
        ConfigCommand::Get { name } => get(name),
        ConfigCommand::Set { name, value } => set(name, value),
        ConfigCommand::Edit => edit(),
    }
}

fn list() -> Result<(), CliError> {
    let effective = Config::load(&config::path())?.effective()?;
    for (name, value) in leaves(&effective) {
        println!("{name} = {value}");
    }
    Ok(())
}

fn get(name: &str) -> Result<(), CliError> {
    let effective = Config::load(&config::path())?.effective()?;
    let Some((_, value)) = leaves(&effective).into_iter().find(|(n, _)| n == name) else {
        if config::SETTINGS.contains(&name) {
            return Err(anyhow!("{name} is not set").into());
        }
        return Err(config::no_setting(name).into());
    };
    match value {
        Value::String(s) => println!("{s}"),
        other => println!("{other}"),
    }
    Ok(())
}

fn set(name: &str, value: &str) -> Result<(), CliError> {
    config::set(&config::path(), name, value, |config| {
        config.site()?;
        // Fails for a source that there is not
        sources_named(config, &[])?;
        Ok(())
    })?;
    get(name)
}

/// The editor to use when the user names none.
const EDITOR: &str = if cfg!(windows) { "notepad" } else { "vi" };

fn edit() -> Result<(), CliError> {
    let path = config::path();
    if !path.exists() {
        config::edit(&path, |_| Ok(()))?;
    }
    let editor = env::var("VISUAL")
        .or_else(|_| env::var("EDITOR"))
        .unwrap_or_else(|_| EDITOR.to_string());
    let status =
        run_editor(&editor, &path).with_context(|| format!("starting the editor {editor}"))?;
    if !status.success() {
        return Err(anyhow!("the editor ended with {status}").into());
    }
    // So that a mistake is known now, and not when the hub reads it
    Config::load(&path)?.site()?;
    Ok(())
}

/// Run `editor` on the file at `path` and wait for it. `editor` is a
/// program, which may have spaces in its path, or a program with its
/// arguments, such as `code --wait`.
fn run_editor(editor: &str, path: &Path) -> io::Result<ExitStatus> {
    match Command::new(editor).arg(path).status() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        result => return result,
    }
    let mut words = editor.split_whitespace();
    let program = words.next().ok_or(io::ErrorKind::NotFound)?;
    Command::new(program).args(words).arg(path).status()
}

/// Flattens a table to `(dotted.name, value)` pairs in key order.
fn leaves(table: &Table) -> Vec<(String, &Value)> {
    let mut out = Vec::new();
    collect_leaves(&mut out, table, "");
    out
}

fn collect_leaves<'a>(out: &mut Vec<(String, &'a Value)>, table: &'a Table, prefix: &str) {
    for (key, value) in table {
        let name = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Table(inner) => collect_leaves(out, inner, &name),
            leaf => out.push((name, leaf)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_editor_runs_with_its_arguments_or_from_a_path_with_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        assert!(run_editor("true", &file).unwrap().success());
        assert!(run_editor("test -n", &file).unwrap().success());
        assert!(!run_editor("test -e", &file).unwrap().success());
        assert!(run_editor("no-such-editor --wait", &file).is_err());
        assert!(run_editor(" ", &file).is_err());

        let spaced = dir.path().join("my editor");
        std::fs::copy("/bin/sh", &spaced).unwrap();
        std::fs::write(&file, "exit 0\n").unwrap();
        // A program that another test starts at this moment still has the
        // copy open for writing, and what is open so cannot be run.
        let ran = (0..200).find_map(|_| {
            let ran = run_editor(spaced.to_str().unwrap(), &file).ok();
            if ran.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            ran
        });
        assert!(ran.unwrap().success());
    }

    #[test]
    fn leaves_flatten_every_setting_to_a_dotted_name() {
        let table: Table =
            "[site]\nname = \"work\"\n[connect]\nreport_interval = 60\ninclude = []\n"
                .parse()
                .unwrap();
        let names: Vec<String> = leaves(&table).into_iter().map(|(n, _)| n).collect();
        assert_eq!(
            names,
            ["connect.include", "connect.report_interval", "site.name"]
        );
    }
}
