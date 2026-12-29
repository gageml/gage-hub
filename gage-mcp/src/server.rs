//! The MCP server: its tools, its instructions, and the engine the tools
//! ask.

use std::sync::Arc;

use axum::http::request::Parts;
use gage_query::Engine;
use gage_store::User;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};

use crate::tool::MAX_DESCRIPTION_BYTES;
use crate::tools::query;

pub struct GageServer {
    tools: ToolRouter<Self>,
    engine: Arc<Engine>,
}

impl GageServer {
    pub fn new(engine: Arc<Engine>) -> Self {
        let mut tools = ToolRouter::new();
        tools.add_route(query::route());
        Self { tools, engine }
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }
}

/// The user that the HTTP request behind a tool call proved.
pub fn user(context: &RequestContext<RoleServer>) -> Result<User, ErrorData> {
    context
        .extensions
        .get::<Parts>()
        .and_then(|parts| parts.extensions.get::<User>())
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("the request has no user", None))
}

impl ServerHandler for GageServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("gage", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS.trim())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        user(&context)?;
        let call = ToolCallContext::new(self, request, context);
        self.tools.call(call).await
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.list_all()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.get(name).cloned()
    }
}

const INSTRUCTIONS: &str = include_str!("../config/server-instructions.md");
const _: () = assert!(
    INSTRUCTIONS.len() <= MAX_DESCRIPTION_BYTES,
    "server instructions exceed Claude Code's 4096-character cap",
);

#[cfg(test)]
mod tests {
    use super::*;

    /// The instructions reach every host, so they name no one harness.
    #[test]
    fn instructions_name_no_harness_and_every_tool() {
        for word in ["Claude", "ToolSearch", "Codex"] {
            assert!(!INSTRUCTIONS.contains(word), "{word}");
        }
        assert!(INSTRUCTIONS.contains("`query`"));
    }

    /// The help topics that the instructions send a reader to are the topics
    /// of the table.
    #[test]
    fn instructions_name_the_help_topics() {
        let (_, list) = INSTRUCTIONS.split_once("`help` table:").unwrap();
        let (list, _) = list.split_once('.').unwrap();
        let named: Vec<_> = list
            .split([',', ' ', '\n'])
            .filter(|word| !word.is_empty() && *word != "and")
            .collect();
        let topics: Vec<_> = gage_query::help_topics().iter().map(|t| t.topic).collect();
        assert_eq!(named, topics);
    }
}
