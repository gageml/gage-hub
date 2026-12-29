//! The token of this computer: what a hub issued it, which every command
//! that asks the hub sends.

use anyhow::Context;
use gage_connector::client::{Client, not_logged_in};
use gage_connector::credential::{self, Credential};

/// The credential of this computer, or `None` when no hub issued it one.
pub fn load() -> anyhow::Result<Option<Credential>> {
    Credential::load(&credential::path()).context("reading the credential")
}

/// The credential of this computer for the hub that `client` asks. A token
/// is sent only to the hub that issued it, so one of another hub is none.
pub fn credential(client: &Client) -> anyhow::Result<Credential> {
    load()?
        .filter(|credential| credential.server == client.server())
        .ok_or_else(|| not_logged_in(client.server()))
}
