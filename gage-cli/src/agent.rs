//! The coding agents as clients of Gage: adding the hub to them as an MCP
//! server, so that they can search the user's sessions.
//!
//! Every agent runs this program as a local server, `gage mcp serve`,
//! which passes what the agent asks to the hub and sends the token of this
//! computer itself. So the settings of an agent hold a command, and never
//! the token or where the hub is.

use std::env;
use std::fs;
use std::path::{self, Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, bail};
use gage_connector::collect::{self, Collector, claude::Claude, codex::Codex};
use gage_connector::config::{self, Config};
use gage_connector::site::gage_home;
use indexmap::IndexMap;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, value};

use crate::program;

/// The name an agent knows the hub by, which is part of the name of each
/// tool: `mcp__gage__query`.
const SERVER_NAME: &str = "gage";

/// What this program is given to run as a local server.
const SERVE: [&str; 2] = ["mcp", "serve"];

/// A coding agent that the hub can be added to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Grok,
    Gemini,
    Cursor,
    Copilot,
    OpenCode,
    Pi,
    Antigravity,
}

/// Whether an agent has Gage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Has {
    /// It runs this program as its server.
    This,
    /// It has Gage in another way: an address that an earlier Gage gave
    /// it, or another program. What it has is said.
    Other(String),
    No,
}

impl Agent {
    const ALL: [Self; 9] = [
        Self::Claude,
        Self::Codex,
        Self::Grok,
        Self::Gemini,
        Self::Cursor,
        Self::Copilot,
        Self::OpenCode,
        Self::Pi,
        Self::Antigravity,
    ];

    /// The name of its source.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Grok => "grok",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Copilot => "copilot",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Antigravity => "antigravity",
        }
    }

    /// What the user calls it.
    pub fn label(self) -> &'static str {
        collect::label(self.name())
    }

    /// The programs that the agent is run as. Most have the name of the
    /// source.
    fn programs(self) -> Vec<&'static str> {
        match self {
            Self::Cursor => vec!["cursor-agent"],
            Self::Antigravity => vec!["agy", "antigravity"],
            agent => vec![agent.name()],
        }
    }

    fn is_installed(self) -> bool {
        self.programs()
            .iter()
            .any(|name| program::find(name).is_some())
    }

    /// Add Gage for this user, so that every project has it, in place of
    /// what was added before.
    pub fn add_server(self) -> anyhow::Result<()> {
        let gage = env::current_exe().context("finding this program")?;
        let command = serve_command(&gage, named_home()?.as_deref())?;
        match self {
            Self::Claude => {
                // `claude mcp add-json` may refuse a name that is taken. The
                // removal fails when no server was added before, which is
                // the state the add needs.
                self.remove_named(&["mcp", "remove", "--scope", "user"])?;
                let config = claude_entry(&command).to_string();
                let args = ["mcp", "add-json", "--scope", "user", SERVER_NAME, &config];
                self.checked(&args.map(str::to_string))
            }
            Self::Codex | Self::Grok => add_to_toml(&self.config()?, &command),
            agent => {
                for path in agent.configs()? {
                    add_to_json(&path, agent.servers_key(), &agent.entry(&command))?;
                }
                Ok(())
            }
        }
    }

    /// Run the command of the agent that removes a server, for the name
    /// that Gage has there. It fails for a name that is not there, which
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

    /// Remove Gage. What was not added is as good as removed, which the
    /// commands of the agents call a failure.
    pub fn remove_server(self) -> anyhow::Result<()> {
        match self {
            Self::Claude => self.remove_named(&["mcp", "remove", "--scope", "user"]),
            Self::Codex | Self::Grok => {
                let path = self.config()?;
                if path.exists() {
                    remove_from_config(&path)?;
                }
                Ok(())
            }
            agent => {
                for path in agent.configs()? {
                    if path.exists() {
                        remove_from_json(&path, agent.servers_key())?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Whether the settings of the agent have Gage, and as this program.
    pub fn has_gage(self) -> Has {
        match self {
            Self::Claude => {
                let entry = claude_config().and_then(|path| json_entry(&path, "mcpServers"));
                as_program(entry.as_ref().and_then(command_of).as_deref())
            }
            Self::Codex | Self::Grok => {
                let path = self.config().ok();
                let command = toml_entry(path.as_deref(), "command");
                // What an earlier Gage added reaches a hub by its address.
                let url = || toml_entry(path.as_deref(), "url");
                as_program(command.or_else(url).as_deref())
            }
            agent => {
                let Ok(paths) = agent.configs() else {
                    return Has::No;
                };
                let entries = paths
                    .iter()
                    .filter_map(|p| json_entry(p, agent.servers_key()));
                let mut has = Has::No;
                for entry in entries {
                    match as_program(command_of(&entry).as_deref()) {
                        Has::This => return Has::This,
                        other @ Has::Other(_) => has = other,
                        Has::No => {}
                    }
                }
                has
            }
        }
    }

    /// The file of the agent that names its servers, for one that keeps
    /// them in TOML.
    fn config(self) -> anyhow::Result<PathBuf> {
        match self {
            Self::Codex => codex_config(),
            agent => Ok(agent.root()?.join("config.toml")),
        }
    }

    /// Where the agent keeps its files, as its source knows it.
    fn root(self) -> anyhow::Result<PathBuf> {
        let (sources, _) = collect::known(&Config::default());
        let source = sources.into_iter().find(|s| s.name == self.name());
        let source = source.with_context(|| format!("finding the home of {}", self.label()))?;
        Ok(source.root)
    }

    /// The files of the agent that name its servers, for one that keeps
    /// them in JSON. The first is written when there is none.
    fn configs(self) -> anyhow::Result<Vec<PathBuf>> {
        Ok(match self {
            Self::Gemini => vec![self.root()?.join("settings.json")],
            Self::Cursor => vec![self.root()?.join("mcp.json")],
            Self::Copilot => vec![self.root()?.join("mcp-config.json")],
            Self::Pi => vec![self.root()?.join("mcp.json")],
            Self::OpenCode => {
                let dir = match env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
                    Some(dir) => PathBuf::from(dir),
                    None => env::home_dir()
                        .context("finding the home directory")?
                        .join(".config"),
                };
                // OpenCode reads either, and a user has one of them.
                let dir = dir.join("opencode");
                let with_comments = dir.join("opencode.jsonc");
                if with_comments.exists() {
                    vec![with_comments]
                } else {
                    vec![dir.join("opencode.json")]
                }
            }
            Self::Antigravity => {
                // Its root is the one of Gemini CLI, which it shares.
                let root = self.root()?;
                let mut paths = vec![root.join("config").join("mcp_config.json")];
                // The editor reads its own, where it is installed.
                let editor = root.join("antigravity");
                if editor.is_dir() {
                    paths.push(editor.join("mcp_config.json"));
                }
                paths
            }
            Self::Claude | Self::Codex | Self::Grok => Vec::new(),
        })
    }

    /// The key under which the JSON of the agent names its servers.
    fn servers_key(self) -> &'static str {
        match self {
            Self::OpenCode => "mcp",
            _ => "mcpServers",
        }
    }

    /// What the JSON of the agent has for a local server that is run as
    /// `command`.
    fn entry(self, command: &[String]) -> Value {
        let (program, args) = command
            .split_first()
            .map_or((None, &[][..]), |(p, a)| (Some(p), a));
        match self {
            Self::OpenCode => json!({"type": "local", "command": command, "enabled": true}),
            Self::Copilot => {
                json!({"type": "local", "command": program, "args": args, "tools": ["*"]})
            }
            // Pi shows the tools of a server as its own only when it is told to.
            Self::Pi => json!({"command": program, "args": args, "exposure": "direct"}),
            _ => json!({"command": program, "args": args}),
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

/// Whether an agent that runs `command` for Gage runs this program, or
/// another copy of it that is there, as one that was built from source
/// beside one that was installed.
fn as_program(command: Option<&str>) -> Has {
    let Some(command) = command else {
        return Has::No;
    };
    let path = Path::new(command);
    let is_gage = path
        .file_stem()
        .is_some_and(|name| name == env!("CARGO_BIN_NAME"));
    if is_gage && path.is_file() {
        Has::This
    } else {
        Has::Other(command.to_string())
    }
}

/// The program that the `entry` of a server runs: its command, or the
/// first part of one that is a list. One that reaches a server by its
/// address has that in its place, so that it is said.
fn command_of(entry: &Value) -> Option<String> {
    let command = match entry.get("command") {
        Some(Value::String(command)) => Some(command.clone()),
        Some(Value::Array(parts)) => parts.first()?.as_str().map(str::to_string),
        _ => None,
    };
    let url = || {
        entry
            .get("url")
            .or(entry.get("serverUrl"))?
            .as_str()
            .map(str::to_string)
    };
    command.or_else(url)
}

/// What an agent runs to have this program as a local server: the program
/// at `gage`, the Gage home `home` when one is named, and what it is to do.
fn serve_command(gage: &Path, home: Option<&Path>) -> anyhow::Result<Vec<String>> {
    let text = |path: &Path| {
        let text = path.to_str().map(str::to_string);
        text.with_context(|| format!("{} is not UTF-8", path.display()))
    };
    let mut command = vec![text(gage)?];
    if let Some(home) = home {
        command.extend(["--gage-home".to_string(), text(home)?]);
    }
    command.extend(SERVE.map(str::to_string));
    Ok(command)
}

/// What Claude Code keeps for a local server that is run as `command`.
fn claude_entry(command: &[String]) -> Value {
    let (program, args) = command
        .split_first()
        .map_or((None, &[][..]), |(program, args)| (Some(program), args));
    json!({"type": "stdio", "command": program, "args": args})
}

/// The entry of the hub in the JSON file at `path`, under `key`, when it
/// has one.
fn json_entry(path: &Path, key: &str) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    let config: Value = serde_json::from_str(&text).ok()?;
    config.get(key)?.get(SERVER_NAME).cloned()
}

/// What the TOML file at `path` has for `key` of the hub, when it has it.
fn toml_entry(path: Option<&Path>, key: &str) -> Option<String> {
    let text = fs::read_to_string(path?).ok()?;
    let config: DocumentMut = text.parse().ok()?;
    let server = config.get("mcp_servers")?.get(SERVER_NAME)?;
    Some(server.get(key)?.as_str()?.to_string())
}

/// An object of JSON with its keys in the order of the file, and each
/// value as the file has it, so that writing it back changes nothing that
/// was not meant to change.
type Object = IndexMap<String, Box<RawValue>>;

/// The JSON file at `path` as an object, or an empty one when there is no
/// file. A file with comments is not read, since writing it would lose
/// them.
fn read_json(path: &Path) -> anyhow::Result<Object> {
    let text = match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => return Ok(Object::new()),
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Object::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_str(&text).map_err(|_not_json| {
        anyhow::anyhow!(
            "{} is not plain JSON, so it was left as it is. Add a server named {SERVER_NAME} \
             there by hand",
            path.display()
        )
    })
}

fn write_json(path: &Path, config: &Object) -> anyhow::Result<()> {
    let writing = || format!("writing {}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(writing)?;
    }
    let mut text = serde_json::to_string_pretty(config).with_context(writing)?;
    text.push('\n');
    fs::write(path, text).with_context(writing)
}

/// `servers` as the value of a key of the file: indented as what is one
/// level in.
fn nested(servers: &Object) -> anyhow::Result<Box<RawValue>> {
    let text = serde_json::to_string_pretty(servers).context("writing the servers")?;
    let text = text.replace('\n', "\n  ");
    RawValue::from_string(text).context("writing the servers")
}

/// The servers that `config` names under `key`.
fn servers_of(config: &Object, key: &str, path: &Path) -> anyhow::Result<Object> {
    match config.get(key) {
        Some(servers) => serde_json::from_str(servers.get())
            .map_err(|_not_object| anyhow::anyhow!("{key} in {} is not an object", path.display())),
        None => Ok(Object::new()),
    }
}

/// Put `entry` as the hub in the JSON file at `path`, under `key`. What
/// else the file has is kept as it is.
fn add_to_json(path: &Path, key: &str, entry: &Value) -> anyhow::Result<()> {
    let mut config = read_json(path)?;
    let mut servers = servers_of(&config, key, path)?;
    let entry = serde_json::to_string_pretty(entry).context("writing the server")?;
    let entry = RawValue::from_string(entry.replace('\n', "\n  ")).context("writing the server")?;
    servers.insert(SERVER_NAME.to_string(), entry);
    config.insert(key.to_string(), nested(&servers)?);
    write_json(path, &config)
}

/// Remove the hub from the JSON file at `path`, under `key`.
fn remove_from_json(path: &Path, key: &str) -> anyhow::Result<()> {
    let mut config = read_json(path)?;
    let mut servers = servers_of(&config, key, path)?;
    if servers.shift_remove(SERVER_NAME).is_some() {
        config.insert(key.to_string(), nested(&servers)?);
        write_json(path, &config)?;
    }
    Ok(())
}

/// Put the hub in the TOML file at `path` as a local server that is run as
/// `command`. What an earlier Gage set to reach a hub by its address is
/// removed, and what else the user has set for the server is kept.
fn add_to_toml(path: &Path, command: &[String]) -> anyhow::Result<()> {
    let (program, args) = command.split_first().context("no command")?;
    config::edit(path, |document| {
        let entry = server_entry(document)?;
        entry.remove("url");
        entry.remove("http_headers_helper");
        entry.remove("bearer_token_file");
        entry.insert("command", value(program));
        entry.insert("args", value(args.iter().collect::<Array>()));
        Ok(())
    })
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
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{}, and {last}", rest.join(", ")),
        _ => names.join(""),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_is_given_this_program_to_run_as_a_local_server() {
        let gage = Path::new("/bin/gage");
        let command = serve_command(gage, None).unwrap();
        assert_eq!(command, ["/bin/gage", "mcp", "serve"]);
        let named = serve_command(gage, Some(Path::new("/my gage"))).unwrap();
        assert_eq!(
            named,
            ["/bin/gage", "--gage-home", "/my gage", "mcp", "serve"]
        );

        assert_eq!(
            claude_entry(&command),
            json!({"type": "stdio", "command": "/bin/gage", "args": ["mcp", "serve"]})
        );
        assert_eq!(
            Agent::Gemini.entry(&command),
            json!({"command": "/bin/gage", "args": ["mcp", "serve"]})
        );
        assert_eq!(
            Agent::OpenCode.entry(&command),
            json!({"type": "local", "command": ["/bin/gage", "mcp", "serve"], "enabled": true})
        );
        assert_eq!(
            Agent::Copilot.entry(&command),
            json!({"type": "local", "command": "/bin/gage", "args": ["mcp", "serve"], "tools": ["*"]})
        );
        assert_eq!(Agent::Pi.entry(&command)["exposure"], json!("direct"));
    }

    #[test]
    fn the_hub_is_put_in_a_json_file_beside_what_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep/mcp.json");
        let entry = json!({"command": "/bin/gage", "args": ["mcp", "serve"]});
        // A file that is not there is made
        add_to_json(&path, "mcpServers", &entry).unwrap();
        assert_eq!(json_entry(&path, "mcpServers"), Some(entry.clone()));

        fs::write(
            &path,
            r#"{"theme": "dark", "mcpServers": {"other": {"command": "x"}, "gage": {"url": "http://old"}}}"#,
        )
        .unwrap();
        add_to_json(&path, "mcpServers", &entry).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        // The keys stay in the order that the file had them.
        assert!(
            text.find("theme").unwrap() < text.find("mcpServers").unwrap(),
            "{text}"
        );
        assert!(
            text.find("other").unwrap() < text.find("gage").unwrap(),
            "{text}"
        );
        let config: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(config["theme"], "dark");
        assert_eq!(config["mcpServers"]["other"]["command"], "x");
        assert_eq!(config["mcpServers"]["gage"], entry);

        remove_from_json(&path, "mcpServers").unwrap();
        assert_eq!(json_entry(&path, "mcpServers"), None);
        let config: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(config["mcpServers"]["other"]["command"], "x");
    }

    #[test]
    fn a_json_file_with_comments_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.jsonc");
        let text = "{\n  // mine\n  \"mcp\": {}\n}\n";
        fs::write(&path, text).unwrap();
        let refused = add_to_json(&path, "mcp", &json!({}))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("not plain JSON"), "{refused}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn codex_and_grok_are_given_the_program_in_place_of_an_address() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let earlier = [
            "model = \"x\"",
            "",
            "[mcp_servers.gage]",
            "url = \"http://old/mcp\"",
            "http_headers_helper = \"gage mcp headers\"",
            "bearer_token_file = \"/t\"",
            "timeout = 30",
            "",
            "[mcp_servers.other]",
            "command = \"y\"",
            "",
        ];
        fs::write(&path, earlier.join("\n")).unwrap();
        let command = ["/bin/gage", "mcp", "serve"].map(str::to_string);
        add_to_toml(&path, &command).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("model = \"x\""), "{text}");
        assert!(text.contains("timeout = 30"), "{text}");
        assert!(text.contains("command = \"/bin/gage\""), "{text}");
        assert!(text.contains("args = [\"mcp\", \"serve\"]"), "{text}");
        assert!(text.contains("[mcp_servers.other]"), "{text}");
        for gone in ["url", "http_headers_helper", "bearer_token_file"] {
            assert!(!text.contains(gone), "{text}");
        }
        let command = toml_entry(Some(&path), "command");
        assert_eq!(command.as_deref(), Some("/bin/gage"));

        remove_from_config(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("gage"), "{text}");
        assert!(text.contains("[mcp_servers.other]"), "{text}");
    }

    #[test]
    fn what_an_agent_has_for_gage_is_this_program_another_or_none() {
        assert_eq!(as_program(None), Has::No);
        // A program that is gone, and one that is not Gage
        assert_eq!(
            as_program(Some("/nowhere/gage")),
            Has::Other("/nowhere/gage".to_string())
        );
        assert_eq!(
            as_program(Some("/bin/sh")),
            Has::Other("/bin/sh".to_string())
        );
        let dir = tempfile::tempdir().unwrap();
        let gage = dir.path().join(env!("CARGO_BIN_NAME"));
        fs::write(&gage, "").unwrap();
        assert_eq!(as_program(gage.to_str()), Has::This);
        // What reaches a server by its address is said by that.
        let entry = json!({"url": "http://old/mcp"});
        assert_eq!(command_of(&entry).as_deref(), Some("http://old/mcp"));
        let entry = json!({"command": ["/bin/gage", "mcp", "serve"]});
        assert_eq!(command_of(&entry).as_deref(), Some("/bin/gage"));
    }
}
