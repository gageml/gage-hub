//! The coding agents as clients of Gage: adding the hub to them as an MCP
//! server, so that they can search the user's sessions.

use std::env;
use std::fs;
use std::path::{self, Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, bail};
use gage_connector::collect::{Collector, claude::Claude, codex::Codex};
use gage_connector::config;
use gage_connector::site::gage_home;
use serde_json::{Value, json};
use toml_edit::{DocumentMut, Item, Table, TableLike, value};

use crate::program;

/// The name an agent knows the hub by, which is part of the name of each
/// tool: `mcp__gage__query`.
const SERVER_NAME: &str = "gage";

/// A coding agent that the hub can be added to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// The name of its source, which is also that of its program.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    /// What the user calls it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    fn is_installed(self) -> bool {
        program::find(self.name()).is_some()
    }

    /// Add the hub at `server` for this user, so that every project has it,
    /// in place of one added before.
    pub fn add_server(self, server: &str) -> anyhow::Result<()> {
        let gage = env::current_exe().context("finding this program")?;
        let home = named_home()?;
        let home = home.as_deref();
        match self {
            Self::Claude => {
                // `claude mcp add-json` may refuse a name that is taken. The
                // removal fails when no server was added before, which is
                // the state the add needs.
                self.remove_named(&["mcp", "remove", "--scope", "user"])?;
                let config = server_config(&gage, server, home)?.to_string();
                let args = ["mcp", "add-json", "--scope", "user", SERVER_NAME, &config];
                self.checked(&args.map(str::to_string))
            }
            Self::Codex => self.add_to_codex(&gage, server, home),
        }
    }

    /// Run the command of the agent that removes a server, for the name
    /// that the hub has there. It fails for a name that is not there, which
    /// is as good.
    fn remove_named(self, command: &[&str]) -> anyhow::Result<()> {
        let args: Vec<_> = command
            .iter()
            .chain([&SERVER_NAME])
            .map(|s| s.to_string())
            .collect();
        self.run(&args)?;
        Ok(())
    }

    /// Add the hub to the config of Codex, whose `mcp add` has no option
    /// for a command that gives headers.
    fn add_to_codex(self, gage: &Path, server: &str, home: Option<&Path>) -> anyhow::Result<()> {
        let output = self.run(&["--version".to_string()])?;
        let version = String::from_utf8_lossy(&output.stdout);
        if !can_run_headers_command(&version) {
            bail!(
                "version 0.{CODEX_MINOR} or later is needed, and this is {}",
                version.trim()
            );
        }
        let headers = headers_command(gage, server, home)?;
        add_to_codex_config(&codex_config()?, server, &headers)
    }

    /// Remove the hub. One that was not added is as good as removed, which
    /// the commands of the agents call a failure.
    pub fn remove_server(self) -> anyhow::Result<()> {
        match self {
            Self::Claude => self.remove_named(&["mcp", "remove", "--scope", "user"]),
            Self::Codex => {
                let path = codex_config()?;
                if path.exists() {
                    remove_from_config(&path)?;
                }
                Ok(())
            }
        }
    }

    /// The address of the hub that the settings of the agent have, or
    /// `None` when they have none.
    pub fn server_url(self) -> Option<String> {
        match self {
            Self::Claude => {
                let text = fs::read_to_string(claude_config()?).ok()?;
                let config: Value = serde_json::from_str(&text).ok()?;
                let server = config.get("mcpServers")?.get(SERVER_NAME)?;
                Some(server.get("url")?.as_str()?.to_string())
            }
            Self::Codex => {
                let text = fs::read_to_string(codex_config().ok()?).ok()?;
                let config: DocumentMut = text.parse().ok()?;
                let server = config.get("mcp_servers")?.get(SERVER_NAME)?;
                Some(server.get("url")?.as_str()?.to_string())
            }
        }
    }

    fn checked(self, args: &[String]) -> anyhow::Result<()> {
        let output = self.run(args)?;
        if !output.status.success() {
            bail!(
                "{} mcp failed: {}",
                self.name(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    fn run(self, args: &[String]) -> anyhow::Result<Output> {
        // On Windows a script is run only by its whole name.
        let program = program::find(self.name()).unwrap_or_else(|| self.name().into());
        Command::new(program)
            .args(args)
            .output()
            .with_context(|| format!("running {}", self.name()))
    }
}

/// The agents that are installed.
pub fn installed() -> Vec<Agent> {
    let agents = Agent::ALL.into_iter();
    agents.filter(|agent| agent.is_installed()).collect()
}

/// The agent of this name, when there is one.
pub fn named(name: &str) -> Option<Agent> {
    Agent::ALL.into_iter().find(|agent| agent.name() == name)
}

/// The names of the agents, as a sentence lists them.
pub fn names() -> String {
    let names: Vec<_> = Agent::ALL.into_iter().map(Agent::name).collect();
    names.join(" and ")
}

/// Where Claude Code keeps the servers of the user: beside its directory,
/// or in it when the user named another.
fn claude_config() -> Option<PathBuf> {
    match env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(_) => Some(Claude.default_root()?.join(".claude.json")),
        None => Some(env::home_dir()?.join(".claude.json")),
    }
}

fn codex_config() -> anyhow::Result<PathBuf> {
    let home = Codex.default_root().context("finding the Codex home")?;
    Ok(home.join("config.toml"))
}

/// The first minor version of Codex 0 that can run a command for headers.
/// Earlier ones ignore the setting, and would be refused by the hub.
const CODEX_MINOR: u32 = 148;

/// Whether the Codex that says `version`, such as `codex-cli 0.178.0`, can
/// run a command for headers.
fn can_run_headers_command(version: &str) -> bool {
    let number = version.split_whitespace().last().unwrap_or_default();
    let mut parts = number.split('.').map(|part| part.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(0), Some(minor)) => minor >= CODEX_MINOR,
        (Some(_), _) => true,
        (None, _) => false,
    }
}

/// The Gage home that this program was told to use in place of the one it
/// has otherwise, when it was told. An agent is told the same, since it
/// runs the command for the headers with few of its own variables, or with
/// none that say where the home is.
fn named_home() -> anyhow::Result<Option<PathBuf>> {
    match env::var_os("GAGE_HOME") {
        Some(_) => Ok(Some(
            path::absolute(gage_home()).context("finding the Gage home")?,
        )),
        None => Ok(None),
    }
}

/// Put the hub in the Codex config at `path`. What else the user or Codex
/// has set for it is kept, such as which tools need no approval.
fn add_to_codex_config(path: &Path, server: &str, headers: &str) -> anyhow::Result<()> {
    config::edit(path, |document| {
        let entry = server_entry(document)?;
        entry.insert("url", value(format!("{server}/mcp")));
        entry.insert("http_headers_helper", value(headers));
        Ok(())
    })
}

/// The section of the hub in the config `document` of an agent that keeps
/// its servers under `mcp_servers`, made when there is none.
fn server_entry(document: &mut DocumentMut) -> anyhow::Result<&mut dyn TableLike> {
    let mut servers = Table::new();
    servers.set_implicit(true);
    let servers = document
        .entry("mcp_servers")
        .or_insert(Item::Table(servers))
        .as_table_like_mut()
        .context("mcp_servers is not a section")?;
    servers
        .entry(SERVER_NAME)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .with_context(|| format!("mcp_servers.{SERVER_NAME} is not a section"))
}

/// Remove the hub from the config at `path` of an agent that keeps its
/// servers under `mcp_servers`.
fn remove_from_config(path: &Path) -> anyhow::Result<()> {
    config::edit(path, |document| {
        if let Some(servers) = document
            .get_mut("mcp_servers")
            .and_then(Item::as_table_like_mut)
        {
            servers.remove(SERVER_NAME);
        }
        Ok(())
    })
}

/// The shell command that prints the headers of a request to the hub at
/// `server`: `mcp headers` of this program, with the Gage home `home` when
/// one is named. An agent runs it, so its settings never hold the token.
fn headers_command(gage: &Path, server: &str, home: Option<&Path>) -> anyhow::Result<String> {
    let gage = gage
        .to_str()
        .with_context(|| format!("{} is not UTF-8", gage.display()))?;
    let command = |arguments: &str| {
        format!(
            "{} --server {} {arguments}",
            shell_quote(gage),
            shell_quote(server)
        )
    };
    let Some(home) = home else {
        return Ok(command("mcp headers"));
    };
    let home = home
        .to_str()
        .with_context(|| format!("{} is not UTF-8", home.display()))?;
    if cfg!(windows) {
        // The shell of Windows cannot set a variable for one command.
        return Ok(command(&format!(
            "--gage-home {} mcp headers",
            shell_quote(home)
        )));
    }
    Ok(format!(
        "GAGE_HOME={} {}",
        shell_quote(home),
        command("mcp headers")
    ))
}

/// What Claude Code keeps about the hub. It names the command that gives
/// the token and never holds the token itself.
fn server_config(gage: &Path, server: &str, home: Option<&Path>) -> anyhow::Result<Value> {
    Ok(json!({
        "type": "http",
        "url": format!("{server}/mcp"),
        "headersHelper": headers_command(gage, server, home)?,
    }))
}

/// `text` as one word of a shell command.
#[cfg(windows)]
fn shell_quote(text: &str) -> String {
    // The shell is cmd.exe for one agent and bash for another. Both take
    // this, and Windows takes either slash. A path cannot have a quotation
    // mark.
    format!("\"{}\"", text.replace('\\', "/"))
}

/// `text` as one word of a shell command.
#[cfg(unix)]
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_command_for_the_headers_is_one_word_for_each_part() {
        let gage = Path::new("/opt/my apps/it's");
        assert_eq!(
            headers_command(gage, "http://h:1", None).unwrap(),
            r"'/opt/my apps/it'\''s' --server 'http://h:1' mcp headers"
        );
        assert_eq!(
            headers_command(gage, "http://h:1", Some(Path::new("/my gage"))).unwrap(),
            r"GAGE_HOME='/my gage' '/opt/my apps/it'\''s' --server 'http://h:1' mcp headers"
        );
    }

    #[cfg(unix)]
    #[test]
    fn claude_is_given_the_address_and_the_command_and_no_token() {
        let config = server_config(Path::new("/bin/gage"), "http://h:1", None).unwrap();
        assert_eq!(
            config,
            json!({
                "type": "http",
                "url": "http://h:1/mcp",
                "headersHelper": "'/bin/gage' --server 'http://h:1' mcp headers",
            })
        );
    }

    #[test]
    fn codex_is_given_the_hub_and_keeps_what_else_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "model = \"x\"\n\n[mcp_servers.other]\ncommand = \"y\"\n",
        )
        .unwrap();
        add_to_codex_config(&path, "http://h:1", "gage mcp headers").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("model = \"x\""), "{text}");
        assert!(text.contains("[mcp_servers.other]"), "{text}");
        assert!(
            text.contains(
                "[mcp_servers.gage]\nurl = \"http://h:1/mcp\"\nhttp_headers_helper = \"gage mcp \
                 headers\"\n"
            ),
            "{text}"
        );
        remove_from_config(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("gage"), "{text}");
        assert!(text.contains("[mcp_servers.other]"), "{text}");
    }

    #[test]
    fn codex_runs_a_command_for_headers_from_a_version_on() {
        assert!(can_run_headers_command("codex-cli 0.178.0"));
        assert!(can_run_headers_command("codex-cli 0.148.0"));
        assert!(!can_run_headers_command("codex-cli 0.147.9"));
        assert!(can_run_headers_command("codex-cli 1.0.0"));
        assert!(!can_run_headers_command("unknown"));
    }
}
