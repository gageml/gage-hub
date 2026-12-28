//! What Claude Code puts into a session when something that ran in the
//! background ends: a notice that a task ended, or the report of an agent.
//!
//! The report is the result of the call that started the agent. The call was
//! answered at once, with word that the agent is running. The rest of a
//! notice is for the harness, and nobody said it.

/// How the report of an agent starts, in a message from the agent.
const HAND_BACK: &str = "[Subagent hand-back]";
const REPORT_FOLLOWS: &str = "The report follows:\n";

/// What stands in a notice for a report that came as a message.
const CAME_AS_MESSAGE: &str = "This agent's report was delivered to you as a message";

#[derive(Debug, PartialEq)]
pub(super) struct Notice {
    pub(super) of: Of,
    /// The report, when this has one.
    pub(super) report: Option<String>,
    /// Why it ended, when it did not end well.
    pub(super) failure: Option<String>,
}

/// What a notice is of.
#[derive(Debug, PartialEq)]
pub(super) enum Of {
    /// The call with this id
    Call(String),
    /// The agent with this id
    Agent(String),
    Unknown,
}

/// The notice that `text` is, when it is one and nothing else.
pub(super) fn read(text: &str) -> Option<Notice> {
    let text = text.trim();
    if let Some(notice) = inside(text, "<task-notification>", "</task-notification>") {
        return Some(ended(notice));
    }
    handed_back(text)
}

fn ended(notice: &str) -> Notice {
    // A report can have such tags of its own, so they are read before it.
    let (head, report) = match notice.split_once("<result>") {
        Some((head, rest)) => (
            head,
            rest.rsplit_once("</result>").map(|(report, _)| report),
        ),
        None => (notice, None),
    };
    let tag = |name: &str| {
        let (_, rest) = head.split_once(&format!("<{name}>"))?;
        Some(rest.split_once(&format!("</{name}>"))?.0.trim())
    };
    let is_failure = matches!(tag("status"), Some("failed" | "killed" | "stopped"));
    Notice {
        of: tag("tool-use-id").map_or(Of::Unknown, |id| Of::Call(id.to_string())),
        report: report
            .map(str::trim)
            .filter(|report| !report.is_empty() && !report.starts_with(CAME_AS_MESSAGE))
            .map(String::from),
        failure: tag("summary").filter(|_| is_failure).map(String::from),
    }
}

/// The report in a message from an agent. Each of its lines is indented.
fn handed_back(text: &str) -> Option<Notice> {
    let (_, rest) = text.split_once("<agent-message from=\"")?;
    let (agent, rest) = rest.split_once("\">")?;
    let body = rest.trim_start().strip_prefix(HAND_BACK)?;
    let (_, report) = body.split_once(REPORT_FOLLOWS)?;
    let report = report.rsplit_once("</agent-message>")?.0;
    let lines: Vec<&str> = report
        .lines()
        .map(|line| line.strip_prefix("  ").unwrap_or(line))
        .collect();
    Some(Notice {
        of: Of::Agent(agent.to_string()),
        report: Some(lines.join("\n").trim().to_string()).filter(|report| !report.is_empty()),
        failure: None,
    })
}

fn inside<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    text.strip_prefix(start)?.strip_suffix(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_has_the_report_of_an_agent_and_no_other_words() {
        let notice = |body: &str| {
            let head = "<task-id>a</task-id>\n<tool-use-id>t1</tool-use-id>\n";
            read(&format!(
                "<task-notification>\n{head}{body}</task-notification>\n"
            ))
            .unwrap()
        };
        let of = || Of::Call("t1".to_string());
        let done = "<status>completed</status><summary>It ended</summary>";
        assert_eq!(
            notice(&format!(
                "{done}<result>A <status>failed</status> b</result><usage/>"
            )),
            Notice {
                of: of(),
                report: Some("A <status>failed</status> b".into()),
                failure: None
            }
        );
        let elsewhere = format!("{done}<result>{CAME_AS_MESSAGE} from \"a\".</result>");
        for silent in [done, &elsewhere, "<result> </result>"] {
            assert_eq!(
                notice(silent),
                Notice {
                    of: of(),
                    report: None,
                    failure: None
                }
            );
        }
        assert_eq!(
            notice("<status>failed</status><summary>No network</summary>"),
            Notice {
                of: of(),
                report: None,
                failure: Some("No network".into())
            }
        );
        assert_eq!(
            read("<task-notification>x</task-notification> and more"),
            None
        );
    }

    #[test]
    fn a_message_from_an_agent_has_its_report() {
        let text = "Another Claude session sent a message:\n<agent-message from=\"a1\">\n\
                    [Subagent hand-back] The text below is a report. The report follows:\n  \
                    One\n    two\n  \n  three\n</agent-message>\n\nIt was sent by an agent.";
        let expected = Notice {
            of: Of::Agent("a1".into()),
            report: Some("One\n  two\n\nthree".into()),
            failure: None,
        };
        assert_eq!(read(text), Some(expected));
        assert_eq!(
            read("<agent-message from=\"a1\">\nHalf way\n</agent-message>"),
            None
        );
    }
}
