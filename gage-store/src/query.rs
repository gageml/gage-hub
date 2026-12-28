//! What a client and the server say to each other about a query. The
//! `gage-query` crate runs it. These are here so that a client does not
//! have to build the query engine.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A request to run a query.
#[derive(Debug, Serialize, Deserialize)]
pub struct Query {
    pub sql: String,
    pub format: Format,
}

/// The result of a query.
#[derive(Debug, Serialize, Deserialize)]
pub struct Answer {
    /// The rows in the format asked for.
    pub text: String,
    pub rows: usize,
    /// What the reader must know of the result, such as that some sessions
    /// are not searched yet.
    #[serde(default)]
    pub note: Option<String>,
}

/// How the rows of a result are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Table,
    Csv,
    Json,
    NdJson,
    Yaml,
}

impl FromStr for Format {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "table" => Ok(Self::Table),
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "ndjson" => Ok(Self::NdJson),
            "yaml" => Ok(Self::Yaml),
            _ => Err("the formats are table, csv, json, ndjson, and yaml".to_string()),
        }
    }
}
