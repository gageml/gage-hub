//! Requests to a Gage server.

use std::time::Duration;

use anyhow::bail;
use ureq::Agent;

use crate::error::guided;
use crate::wire::{Answer, Query};

/// A request that gets no answer in this time fails.
const TIMEOUT: Duration = Duration::from_secs(60);

/// A Gage server.
pub struct Client {
    server: String,
    agent: Agent,
}

impl Client {
    /// A client of the server at `server`, such as
    /// `http://127.0.0.1:3000`.
    pub fn new(server: &str) -> Self {
        let agent = Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(concat!("gage/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self {
            server: server.trim_end_matches('/').to_string(),
            agent,
        }
    }

    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    /// The server's base URL, without a trailing slash.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Run a query over the sessions that the hub has.
    pub fn query(&self, query: &Query) -> anyhow::Result<Answer> {
        let mut response = self
            .agent
            .post(self.url("query"))
            .send_json(query)
            .map_err(|e| {
                let message = format!("{} did not answer: {e}", self.server);
                guided(message, "Use 'gage hub status' to check the hub.")
            })?;
        let status = response.status().as_u16();
        // A result can be longer than the default limit on an answer.
        let body = response.body_mut().with_config().limit(u64::MAX);
        match status {
            200 => Ok(body.read_json()?),
            401 => Err(not_logged_in(&self.server)),
            // What is wrong with the query
            400 => bail!(body.read_to_string()?),
            status => bail!("{} answered {status}", self.server),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}/v1/{path}", self.server)
    }
}

/// What to do when a hub does not take this computer for one of its
/// sites.
pub const LOG_IN: &str = "Run 'gage init' to set Gage up.";

/// The error of a `server` that does not accept this computer's login.
pub fn not_logged_in(server: &str) -> anyhow::Error {
    guided(format!("not connected to {server}"), LOG_IN)
}

/// The URL as it is kept, without a trailing slash.
pub fn current(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}
