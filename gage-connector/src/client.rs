//! Requests to a Gage server.

use std::time::Duration;

use anyhow::{Context, bail};
use ureq::Agent;

use crate::error::guided;
use crate::wire::{Answer, Query, Status};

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

    /// Ask the hub who `token` proves. `None` is a refusal, which is also
    /// the answer when no token is sent.
    pub fn status(&self, token: Option<&str>) -> anyhow::Result<Option<String>> {
        let url = self.url("auth");
        let mut request = self.agent.get(&url);
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let mut response = request
            .call()
            .with_context(|| format!("{} did not answer", self.server))?;
        match response.status().as_u16() {
            200 => Ok(Some(response.body_mut().read_json::<Status>()?.login)),
            401 => Ok(None),
            status => bail!("{url} answered {status}"),
        }
    }

    /// Run a query over the sessions of the user that `token` proves.
    pub fn query(&self, token: &str, query: &Query) -> anyhow::Result<Answer> {
        let mut response = self
            .agent
            .post(self.url("query"))
            .header("Authorization", format!("Bearer {token}"))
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

/// What to do when a hub does not take the token of this computer, or the
/// computer has none.
pub const LOG_IN: &str = "Stop the hub of this computer and run 'gage hub start --foreground'. The hub issues the token when it starts.";

/// The error of a `server` that does not take this computer's token.
pub fn not_logged_in(server: &str) -> anyhow::Error {
    guided(
        format!("{server} does not take the token of this computer"),
        LOG_IN,
    )
}

/// The URL as it is kept, without a trailing slash.
pub fn current(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}
