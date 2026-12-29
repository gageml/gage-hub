//! The `join` command: having this computer use a hub that runs on another
//! computer, with a ticket that the hub made. And the `leave` command,
//! which has it use that hub no longer.

use std::time::Duration;

use anyhow::{Context, bail};
use gage_connector::config::{self, Config};
use gage_connector::credential::{self, Credential};
use gage_connector::error::guided;
use gage_connector::site;
use gage_net::{PairReply, Ticket};
use tokio::runtime::Runtime;

use crate::cmd_connector;
use crate::cmd_hub;
use crate::error::CliError;
use crate::link::{self, Joined};

/// What to do when a ticket was not taken.
const NEW_TICKET: &str = "Run 'gage hub invite' on the hub computer for a new one.";

/// The ticket in `text`: a ticket alone, or the whole `gage join` line
/// that `gage hub invite` shows, so that whatever the user copied works.
pub fn ticket_in(text: &str) -> Result<Ticket, String> {
    let word = text.split_whitespace().last().unwrap_or_default();
    Ticket::decode(word.trim_matches(['\'', '"']))
}

pub fn run(ticket: &str) -> Result<(), CliError> {
    let ticket = ticket_in(ticket).map_err(|e| {
        guided(
            e,
            "Run 'gage hub invite' on the hub computer and copy the whole ticket.",
        )
    })?;
    // A hub here would issue this computer a token of its own, in place of
    // the one that the other hub issues.
    if cmd_hub::runs_here()? {
        return Err(guided(
            "a hub runs on this computer",
            "Use 'gage hub stop' and 'gage hub uninstall' first.",
        )
        .into());
    }
    let hub = join(ticket)?;
    println!("Joined hub {hub}");
    println!("{}", cmd_connector::next_step());
    Ok(())
}

/// Have this computer use the hub that it joined no longer. The hub still
/// has the computer among those that joined, since it is not told.
pub fn leave() -> Result<(), CliError> {
    let Some(joined) = Joined::load().context("reading the hub that was joined")? else {
        println!("This computer has not joined a hub");
        return Ok(());
    };
    // It would go on with a token that is gone.
    if gage_connector::run::is_running()? {
        return Err(guided(
            "a connector is running",
            "Use 'gage connector stop', or press Ctrl+C where it runs, and run this command again.",
        )
        .into());
    }
    let is_told = forget(&joined)?;
    let hub = short(&joined.hub.id);
    println!("Left hub {hub}");
    if let Err(e) = is_told {
        eprintln!("The hub was not told: {e:#}");
        eprintln!("It still lists this computer. Use 'gage hub remove' there to remove it.");
    }
    Ok(())
}

/// Have this computer use the hub that it `joined` no longer, and tell the
/// hub. Returns why the hub was not told, when it was not. The computer
/// has left either way.
pub fn forget(joined: &Joined) -> anyhow::Result<anyhow::Result<()>> {
    let is_told = tell(joined);
    // The token of another hub, as of one on this computer, is not its.
    let path = credential::path();
    let credential = Credential::load(&path).context("reading the token")?;
    if credential.is_some_and(|credential| credential.server == joined.url()) {
        Credential::remove(&path).context("removing the token")?;
    }
    Joined::remove().context("forgetting the hub")?;
    Ok(is_told)
}

/// How long the hub has to answer a computer that leaves.
const LEAVE_TIME: Duration = Duration::from_secs(10);

/// Ask the hub that this computer `joined` to have it no longer. The hub
/// then answers it no more, and the token that it issued proves nothing.
fn tell(joined: &Joined) -> anyhow::Result<()> {
    // The hub is reached through the pipe, which this program has for as
    // long as it runs when no connector does.
    link::start(false)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(LEAVE_TIME))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("{}{}", joined.url(), gage_hub::net::LEAVE);
    let answer = agent
        .delete(&url)
        .call()
        .context("the hub did not answer")?;
    match answer.status().as_u16() {
        // One that the hub removed before has left already.
        204 | 401 => Ok(()),
        status => bail!("the hub answered {status}"),
    }
}

/// How long the hub has to answer a computer that joins.
const JOIN_TIME: Duration = Duration::from_secs(30);

/// What to do when the hub did not answer. A ticket with a relay reaches
/// the hub from any network, so then the hub or the relay is at fault.
fn no_answer_fix(has_relay: bool) -> &'static str {
    if has_relay {
        "Check that the hub is running: run 'gage hub status' on the hub computer. Then run \
         'gage hub invite' there for a new ticket."
    } else {
        "The two computers may be on different networks, or a firewall is in the way. On the hub \
         computer, run 'gage hub invite' again and answer that the other computer is not always \
         on the same network. Then use the new ticket here."
    }
}

/// Have this computer use the hub that made `ticket`, in place of a hub
/// that it joined before. Returns the start of the id of the hub.
pub fn join(ticket: Ticket) -> anyhow::Result<String> {
    let key = link::key().context("making the key of this computer")?;
    // The hub lists this computer by the name that its sessions carry.
    let name = Config::load(&config::path())
        .and_then(|config| config.site())
        .context("naming this site")?;
    let site_id = site::id().context("making the id of this site")?;
    // A relay that serves only those who are known to it is shown the pass
    // of the ticket first, so that it lets this computer reach the hub.
    let mut ticket = ticket;
    if let Some(relay) = &mut ticket.hub.relay {
        gage_hub::account::show_pass(relay, &key.id(), &name).map_err(|e| {
            guided(
                format!("the relay does not serve this computer: {e}"),
                NEW_TICKET,
            )
        })?;
        // It was good once, and is of no use from here on.
        relay.pass = None;
    }
    let runtime = Runtime::new().context("starting to join")?;
    let fix = no_answer_fix(ticket.hub.relay.is_some());
    let reply = runtime
        .block_on(async {
            let joining = gage_net::join(&key, &ticket, Some(name), Some(site_id));
            tokio::time::timeout(JOIN_TIME, joining).await
        })
        .map_err(|_timed_out| guided("the hub did not answer", fix))?
        .map_err(|e| guided(format!("the hub did not answer: {e}"), fix))?;
    let token = match reply {
        PairReply::Paired { secret, .. } => secret,
        PairReply::Refused(why) => return Err(guided(why, NEW_TICKET)),
    };
    // One that joined before keeps the port of its pipe, which its agents
    // were given.
    let earlier = Joined::load().context("reading the hub that was joined")?;
    let port = match earlier {
        Some(earlier) => earlier.port,
        None => link::free_port().context("finding a port for the pipe to the hub")?,
    };
    let joined = Joined {
        hub: ticket.hub,
        port,
    };
    joined.save().context("recording the hub")?;
    Credential {
        server: joined.url(),
        token,
    }
    .save(&credential::path())
    .context("keeping the token")?;
    Ok(short(&joined.hub.id).to_string())
}

/// The start of an id, which is enough to tell one hub from another.
pub fn short(id: &str) -> &str {
    id.get(..10).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_read_alone_or_from_the_join_command() {
        assert!(ticket_in("").is_err());
        assert!(ticket_in("gage join").is_err());
        // Only the last word is read, so the command is as good as the ticket.
        let alone = ticket_in("nonsense").unwrap_err();
        assert_eq!(ticket_in("  gage join 'nonsense'\n").unwrap_err(), alone);
    }

    #[test]
    fn the_fix_for_no_answer_names_the_relay_only_when_the_ticket_has_none() {
        assert!(no_answer_fix(false).contains("not always"));
        assert!(no_answer_fix(true).contains("gage hub status"));
    }
}
