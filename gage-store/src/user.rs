//! Who the sessions of a store are kept for.

use serde::{Deserialize, Serialize};

/// The number of the one user that a hub is for.
pub const HUB_USER: u64 = 1;

/// A user of the store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    /// The number that the user is kept by, which never changes.
    pub id: u64,
    /// What the user is called.
    pub login: String,
}
