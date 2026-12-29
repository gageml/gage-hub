//! The `status` command: how Gage stands on this computer as a whole. It
//! is what `gage hub status`, `gage connector status`, and `gage mcp status`
//! say, in one box of the color of the worst of them.

use gage_connector::client::Client;
use gage_connector::config::{self, Config};

use crate::checks::{Level, Report};
use crate::cmd_connector;
use crate::cmd_hub;
use crate::cmd_mcp;
use crate::error::CliError;
use crate::table::{StatusLine, StatusRow};

/// The rows of the connector that the hub's part or the end of the box
/// says already.
const SAID_OF_CONNECTOR: [&str; 4] = ["Hub", "Site", "Updated", "Version"];

/// The rows of the hub that the end of the box says.
const SAID_OF_HUB: [&str; 1] = ["Version"];

pub fn run(client: &Client, version: &str) -> Result<(), CliError> {
    report(client, version)?.print()
}

/// How Gage stands on this computer as a whole.
pub fn report(client: &Client, version: &str) -> anyhow::Result<Report> {
    let hub = cmd_hub::report()?;
    let connector = cmd_connector::report()?;
    let mcp = cmd_mcp::report(client);
    let level = hub.level.max(connector.level).max(mcp.level);
    // That the hub does not answer is said once, by the hub's part.
    let said_of_mcp: &[&str] = if hub.level == Level::Problem {
        &["Hub"]
    } else {
        &[]
    };
    let mut lines = without(hub.lines, &SAID_OF_HUB);
    lines.push(StatusLine::Blank);
    // A connector that the hub runs has no service but the hub's, which
    // the hub's part says.
    let in_hub = connector.title.contains("(as hub)");
    let mut said_of_connector = SAID_OF_CONNECTOR.to_vec();
    said_of_connector.extend(in_hub.then_some("Service"));
    lines.extend(without(connector.lines, &said_of_connector));
    lines.push(StatusLine::Blank);
    lines.extend(without(mcp.lines, said_of_mcp).into_iter().map(as_mcp));
    lines.push(StatusLine::Blank);
    let row = |label: &str, value: String| {
        StatusLine::Row(StatusRow {
            label: label.to_string(),
            value,
            tone: None,
            fix: None,
        })
    };
    // A config that cannot be read names no site, and nothing else here
    // reads it.
    let site = Config::load(&config::path()).and_then(|config| config.site());
    lines.extend(site.ok().map(|site| row("Site", site)));
    lines.push(row("Version", version.to_string()));
    let title = match level {
        Level::Ok => "Gage is running without issues",
        Level::Problem => "Gage has a problem",
    };
    Ok(Report {
        title: title.to_string(),
        level,
        lines,
    })
}

/// `lines` without the rows that are labeled as one of `labels`.
fn without(lines: Vec<StatusLine>, labels: &[&str]) -> Vec<StatusLine> {
    let is_said = |line: &StatusLine| match line {
        StatusLine::Row(row) => labels.contains(&row.label.as_str()),
        StatusLine::Heading(_) | StatusLine::Blank => false,
    };
    lines.into_iter().filter(|line| !is_said(line)).collect()
}

/// The row of the hub in what MCP says, labeled as what it is of here,
/// where a row above is the hub.
fn as_mcp(line: StatusLine) -> StatusLine {
    match line {
        StatusLine::Row(row) if row.label == "Hub" => StatusLine::Row(StatusRow {
            label: "MCP".to_string(),
            ..row
        }),
        line => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(label: &str) -> StatusLine {
        StatusLine::Row(StatusRow {
            label: label.to_string(),
            value: String::new(),
            tone: None,
            fix: None,
        })
    }

    #[test]
    fn rows_that_are_said_elsewhere_are_left_out() {
        let lines = vec![row("Connector"), row("Hub"), StatusLine::Blank, row("Site")];
        let left = without(lines, &SAID_OF_CONNECTOR);
        assert_eq!(left, [row("Connector"), StatusLine::Blank]);
    }

    #[test]
    fn the_hub_of_mcp_is_labeled_as_mcp() {
        assert_eq!(as_mcp(row("Hub")), row("MCP"));
        assert_eq!(as_mcp(row("Codex")), row("Codex"));
    }
}
