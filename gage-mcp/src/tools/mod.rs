use std::fmt::Display;

use rmcp::ErrorData;
use tracing::error;

pub mod query;

/// Log a failure of the server, and name it to the model without the
/// detail, which can hold paths of the server.
fn internal(action: &str, error: impl Display) -> ErrorData {
    error!(%error, "{action} failed");
    ErrorData::internal_error(format!("{action} failed on the server"), None)
}
