//! The connector: what reads the sessions of the coding agents on this
//! computer and sends them to a hub.

pub mod client;
pub mod collect;
pub mod config;
pub mod credential;
#[cfg(windows)]
pub mod ending;
pub mod error;
#[cfg(test)]
pub mod fake_server;
pub mod push;
pub mod run;
pub mod site;
pub mod state;
pub mod watch;
pub mod wire;
