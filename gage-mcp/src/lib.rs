//! The Gage MCP endpoint, served over streamable HTTP.
//!
//! [`service`] is an axum router, which is a tower service, that a server
//! mounts at the path it chooses. Every request must carry a token that the
//! hub issued.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use gage_query::Engine;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::server::GageServer;

mod server;
mod tool;
mod tools;

/// The MCP service, whose tools ask `engine`.
///
/// Each request is served on its own, with no session kept between requests,
/// and a plain call is answered as JSON.
pub fn service(engine: Arc<Engine>) -> Router {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true);
    let server = Arc::new(GageServer::new(Arc::clone(&engine)));
    let mcp = StreamableHttpService::new(
        move || Ok(Arc::clone(&server)),
        NeverSessionManager::default().into(),
        config,
    );
    Router::new()
        .fallback_service(mcp)
        .layer(middleware::from_fn_with_state(engine, authenticate))
}

/// Refuse a request without a token that the hub issued, and leave the
/// user of one that has it in the request's extensions, where a tool finds
/// it.
///
/// The refusal is an HTTP 401 and not an MCP error, because that is what
/// makes a client get its credential again and retry.
async fn authenticate(
    State(engine): State<Arc<Engine>>,
    mut request: Request,
    next: Next,
) -> Response {
    let store = engine.store();
    let user = store.authenticate(request.headers());
    match user.map(|(user, _)| user) {
        Ok(user) => {
            request.extensions_mut().insert(user);
            next.run(request).await
        }
        Err(StatusCode::UNAUTHORIZED) => (StatusCode::UNAUTHORIZED, LOG_IN).into_response(),
        Err(status) => status.into_response(),
    }
}

/// What an agent is told when the hub does not take its token. The agent
/// goes on without Gage otherwise, and its user does not learn of it.
const LOG_IN: &str = "The Gage hub refused the token of this computer, so past sessions cannot \
                      be read. Tell the user this, and that restarting the hub with `gage hub \
                      start --foreground` and then running `gage mcp install` fixes it.";

#[cfg(test)]
mod tests;
