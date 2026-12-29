//! The token that a hub issued to this computer.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::client;
use crate::site;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Credential {
    /// The base URL of the hub that issued the token. The token is sent to
    /// no other.
    pub server: String,
    pub token: String,
}

impl Credential {
    /// The credential kept at `path`, or `None` when there is none.
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut credential: Self = serde_json::from_str(&text)?;
                credential.server = client::current(&credential.server).to_string();
                Ok(Some(credential))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Keep the credential at `path`, readable by this user alone.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            site::create_private_dir(dir)?;
        }
        Self::remove(path)?;
        write_private(path, &serde_json::to_string_pretty(self)?)
    }

    pub fn remove(path: &Path) -> io::Result<()> {
        match fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Create the file at `path`, readable by this user alone. The mode applies
/// only to a file that this creates, so there must be none.
///
/// On Windows a file has the permissions of its directory. Those of a user's
/// profile, where the Gage home is, are for the user, administrators, and
/// the system, and administrators can read a file with a mode too.
pub fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// Where the credential is kept.
pub fn path() -> PathBuf {
    site::root().join("secrets").join("credential.json")
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_saved_credential_loads_back_and_only_its_user_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets").join("credential.json");
        assert_eq!(Credential::load(&path).unwrap(), None);
        let credential = Credential {
            server: "http://127.0.0.1:7433".to_string(),
            token: "gage_abc".to_string(),
        };
        credential.save(&path).unwrap();
        // Saved again, it takes the place of the one before.
        credential.save(&path).unwrap();
        assert_eq!(Credential::load(&path).unwrap(), Some(credential));
        #[cfg(unix)]
        {
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
        Credential::remove(&path).unwrap();
        assert_eq!(Credential::load(&path).unwrap(), None);
    }
}
