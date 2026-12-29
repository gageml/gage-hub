//! The `mcp` commands: giving the coding agents the hub's MCP endpoint.

use std::io::{self, IsTerminal};
use std::time::Duration;

use clap::{Args, Subcommand};
use cliclack as cli;
use gage_connector::client::Client;
use gage_connector::config::{self, Config};
use gage_connector::wire::{SITE, display_string};
use serde_json::{Map, Value, json};

use crate::agent::{self, Agent};
use crate::checks::{Level, Report, tone};
use crate::cmd_auth;
use crate::dialog::{self, DialogError, DialogResult};
use crate::error::CliError;
use crate::table::{StatusLine, StatusRow};

#[derive(Subcommand)]
pub enum McpCommand {
    /// Install Gage MCP in coding agents
    ///
    /// Asks which of the agents that are installed to give the hub to. An
    /// agent has it for every project, in place of one it had before.
    Install(AgentArgs),

    /// Uninstall Gage MCP from coding agents
    ///
    /// Asks which of the agents that are installed to take the hub from.
    /// The agents and what else they have stay.
    Uninstall(AgentArgs),

    /// Show MCP status
    ///
    /// Says whether the hub answers over MCP, and whether each coding
    /// agent has it. Ends with 1 when something is wrong.
    Status,

    /// Print the request headers that carry the token, as JSON
    ///
    /// The agents run this. The output holds the token of this computer.
    #[command(hide = true)]
    Headers,
}

#[derive(Args)]
pub struct AgentArgs {
    /// Agent name (claude, codex)
    #[arg(value_name = "AGENT", conflicts_with = "all")]
    agents: Vec<String>,

    /// All installed agents
    #[arg(short, long)]
    all: bool,

    /// Skip prompts (requires agents or --all)
    #[arg(short, long)]
    yes: bool,
}

pub fn run(command: &McpCommand, client: &Client) -> Result<(), CliError> {
    match command {
        McpCommand::Install(args) => dialog::run("Install MCP", || install(client, args)),
        McpCommand::Uninstall(args) => dialog::run("Uninstall MCP", || uninstall(args)),
        McpCommand::Status => status(client),
        McpCommand::Headers => headers(client),
    }
}

/// How long the hub has to answer a check.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Ask the hub of `client` what an agent asks first, with the token of this
/// computer. The error is what to tell the user.
fn ask(client: &Client) -> Result<(), String> {
    let credential = cmd_auth::credential(client).map_err(|e| e.to_string())?;
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "gage", "version": env!("CARGO_PKG_VERSION")},
        },
    });
    let answer = client
        .agent()
        .post(format!("{}/mcp", client.server()))
        .config()
        .timeout_global(Some(TIMEOUT))
        .build()
        .header("Authorization", format!("Bearer {}", credential.token))
        .header("Accept", "application/json, text/event-stream")
        .send_json(message);
    match answer.map(|answer| answer.status().as_u16()) {
        Ok(200) => Ok(()),
        Ok(401) => Err("Refuses the token of this computer".to_string()),
        Ok(status) => Err(format!("Answered {status}")),
        Err(_) => Err("Not running".to_string()),
    }
}

/// Whether the hub answers over MCP, and whether each agent has it.
fn status(client: &Client) -> Result<(), CliError> {
    report(client).print()
}

/// Whether each agent of this computer has the hub of `client`.
pub fn report(client: &Client) -> Report {
    let wanted = format!("{}/mcp", client.server());
    let row = |label: &str, value: String, level: Level, fix: Option<String>| {
        StatusLine::Row(StatusRow {
            label: label.to_string(),
            value,
            tone: Some(tone(level)),
            fix,
        })
    };
    let mut worst = Level::Ok;
    let mut lines = Vec::new();
    match ask(client) {
        Ok(()) => lines.push(row("Hub", wanted.clone(), Level::Ok, None)),
        Err(why) => {
            worst = Level::Problem;
            let fix = Some("gage hub start --foreground".to_string());
            lines.push(row("Hub", why, Level::Problem, fix));
        }
    }
    let installed = agent::installed();
    if installed.is_empty() {
        lines.push(StatusLine::Row(StatusRow {
            label: "Agents".to_string(),
            value: "No coding agent found".to_string(),
            tone: None,
            fix: None,
        }));
    }
    // An agent that the user left out in setup needs no MCP.
    let chosen = Config::load(&config::path()).map(|config| config.connect.sources);
    let is_chosen = |agent: Agent| {
        chosen
            .as_ref()
            .map_or(true, |chosen| chosen.has(agent.name()))
    };
    for agent in installed {
        let fix = || Some(format!("gage mcp install {}", agent.name()));
        lines.push(match agent.server_url() {
            None if !is_chosen(agent) => StatusLine::Row(StatusRow {
                label: agent.label().to_string(),
                value: "Not installed (not in connect.sources)".to_string(),
                tone: None,
                fix: None,
            }),
            Some(url) if url == wanted => {
                row(agent.label(), "Installed".to_string(), Level::Ok, None)
            }
            Some(url) => {
                worst = Level::Problem;
                let value = format!("Installed for another hub: {url}");
                row(agent.label(), value, Level::Problem, fix())
            }
            None => {
                worst = Level::Problem;
                let value = "Not installed".to_string();
                row(agent.label(), value, Level::Problem, fix())
            }
        });
    }
    let title = match worst {
        Level::Ok => "MCP is working without issues",
        Level::Problem => "MCP has a problem",
    };
    Report {
        title: title.to_string(),
        level: worst,
        lines,
    }
}

fn install(client: &Client, args: &AgentArgs) -> Result<DialogResult, DialogError> {
    // An agent that has the hub and no token to send is refused.
    cmd_auth::credential(client)?;
    let chosen = chosen(
        args,
        "Which agents do you want to install Gage MCP in?",
        true,
    )?;
    let is_asked = args.agents.is_empty() && !args.all;
    // The agents that were picked from a list need no second question.
    if !is_asked {
        if !args.yes {
            cli::log::info(format!(
                "This will install Gage MCP in {}.",
                labels(&chosen)
            ))?;
        }
        dialog::confirm_prompt(args.yes, "Continue?", true)?;
    }
    // One agent after the other, each named while it is at it: an agent
    // takes a few seconds to take the server.
    let mut failed = 0;
    for agent in &chosen {
        let spinner = cli::spinner();
        spinner.start(format!("Installing Gage MCP in {}", agent.label()));
        let added = agent.add_server(client.server());
        spinner.clear();
        // What worked is in the count at the end. What did not is said.
        if let Err(e) = added {
            failed += 1;
            cli::log::error(format!("Not installed in {}: {e:#}", agent.label()))?;
        }
    }
    if failed > 0 {
        return Err(dialog::partial(
            "Installed Gage MCP in",
            chosen.len() - failed,
            chosen.len(),
            "agent",
        ));
    }
    let agents = dialog::count(chosen.len(), "agent");
    Ok(format!("Installed Gage MCP in {agents}").into())
}

fn uninstall(args: &AgentArgs) -> Result<DialogResult, DialogError> {
    let chosen = chosen(
        args,
        "Which agents do you want to uninstall Gage MCP from?",
        false,
    )?;
    let is_asked = args.agents.is_empty() && !args.all;
    if !is_asked {
        if !args.yes {
            cli::log::info(format!(
                "This will uninstall Gage MCP from {}.",
                labels(&chosen)
            ))?;
        }
        dialog::confirm_prompt(args.yes, "Continue?", false)?;
    }
    let mut failed = 0;
    for agent in &chosen {
        if let Err(e) = agent.remove_server() {
            failed += 1;
            cli::log::error(format!("Not uninstalled from {}: {e:#}", agent.label()))?;
        }
    }
    if failed > 0 {
        let verb = "Uninstalled Gage MCP from";
        let total = chosen.len();
        return Err(dialog::partial(verb, total - failed, total, "agent"));
    }
    let agents = dialog::count(chosen.len(), "agent");
    Ok(format!("Uninstalled Gage MCP from {agents}").into())
}

/// What the user calls each of `agents`, with commas between.
fn labels(agents: &[Agent]) -> String {
    let labels: Vec<_> = agents.iter().map(|agent| agent.label()).collect();
    labels.join(", ")
}

/// The agents that a command is for: those named, all that are installed,
/// or those the user picks from a list. `initial` is whether the agents are
/// selected when the list opens.
fn chosen(args: &AgentArgs, question: &str, initial: bool) -> Result<Vec<Agent>, DialogError> {
    let installed = agent::installed();
    if installed.is_empty() {
        return Err(DialogError::Failed("No coding agent found".to_string()));
    }
    if args.all {
        return Ok(installed);
    }
    if !args.agents.is_empty() {
        return args
            .agents
            .iter()
            .map(|name| named(name, &installed))
            .collect();
    }
    // Nobody can pick from a list.
    if args.yes {
        return Err(DialogError::Failed(
            "Name the agents, or pass --all".to_string(),
        ));
    }
    if !io::stdin().is_terminal() {
        return Err(DialogError::Failed(
            "stdin is not a terminal; name the agents or pass --all, with --yes".to_string(),
        ));
    }
    let selected = if initial {
        installed.clone()
    } else {
        Vec::new()
    };
    let mut prompt = cli::multiselect(question)
        .initial_values(selected)
        .required(true);
    for agent in &installed {
        prompt = prompt.item(*agent, agent.label(), "");
    }
    Ok(prompt.interact()?)
}

/// The agent of this name, which has to be installed.
fn named(name: &str, installed: &[Agent]) -> Result<Agent, DialogError> {
    let Some(agent) = agent::named(name) else {
        return Err(DialogError::Failed(format!(
            "No agent is named {name}. They are {}",
            agent::names()
        )));
    };
    if !installed.contains(&agent) {
        return Err(DialogError::Failed(format!(
            "{} is not installed",
            agent.label()
        )));
    }
    Ok(agent)
}

fn headers(client: &Client) -> Result<(), CliError> {
    let credential = cmd_auth::credential(client)?;
    // The token is sent whether or not the site has a name.
    let site = Config::load(&config::path()).and_then(|config| config.site());
    println!("{}", header_json(&credential.token, site.ok().as_deref()));
    Ok(())
}

/// The headers of a request of a coding agent: the token, and the name of
/// this site, so that the hub knows which computer the agent is on.
fn header_json(token: &str, site: Option<&str>) -> Value {
    let mut headers = Map::new();
    headers.insert(
        "Authorization".to_string(),
        format!("Bearer {token}").into(),
    );
    if let Some(site) = site {
        headers.insert(SITE.to_string(), display_string(site).into());
    }
    headers.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headers_are_strings_by_name() {
        assert_eq!(
            header_json("s", None).to_string(),
            r#"{"Authorization":"Bearer s"}"#
        );
        assert_eq!(
            header_json("s", Some("büro")).to_string(),
            r#"{"Authorization":"Bearer s","Gage-Site":"%\"b%c3%bcro\""}"#
        );
    }
}
