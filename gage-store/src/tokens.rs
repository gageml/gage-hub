//! The tokens that the hub has issued, each with the user it proves and what
//! is known of the computer it was issued for.
//!
//! A token is kept as one file named for the token's SHA-256 digest, so
//! the directory does not reveal a usable token.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::user::User;

/// The most of a computer's name or of a user agent that is kept. Whoever
/// asks for a token chooses both.
const MAX_TOLD: usize = 200;

/// What is known of the computer that a token was issued for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// What the computer is called, when it said.
    pub name: Option<String>,
    /// The `User-Agent` of the request that asked for the token.
    pub user_agent: Option<String>,
}

impl Origin {
    pub fn computer(name: Option<&str>, user_agent: Option<&str>) -> Self {
        Self {
            name: told(name),
            user_agent: told(user_agent),
        }
    }
}

/// As much of `text` as is kept, when it says anything.
pub(crate) fn told(text: Option<&str>) -> Option<String> {
    let text: String = text?
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TOLD)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// What the file of a token holds.
#[derive(Serialize, Deserialize)]
struct Kept {
    user: User,
    /// UNIX time in milliseconds.
    issued: i64,
    origin: Origin,
}

/// Create `dir` and those above it, for its user alone where the system
/// keeps who may read a directory.
fn create_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)
}

#[derive(Debug)]
pub struct Tokens {
    dir: PathBuf,
}

impl Tokens {
    /// The tokens kept in `dir`, which is created when missing.
    pub fn open(dir: PathBuf) -> io::Result<Self> {
        create_dir(&dir)?;
        Ok(Self { dir })
    }

    /// Issue a new token that proves `user`.
    pub fn issue(&self, user: &User, origin: Origin) -> io::Result<String> {
        let token = format!("gage_{}", random_hex()?);
        let kept = Kept {
            user: user.clone(),
            issued: millis(SystemTime::now()),
            origin,
        };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        options
            .open(self.dir.join(file_name(&id_of(&token))))?
            .write_all(serde_json::to_string(&kept)?.as_bytes())?;
        Ok(token)
    }

    /// The user `token` proves, or `None` when it is not an issued one.
    pub fn user(&self, token: &str) -> io::Result<Option<User>> {
        let path = self.dir.join(file_name(&id_of(token)));
        Ok(read(&path)?.map(|kept| kept.user))
    }

    /// Log out of the login that `token` proves, as its holder asks. It
    /// proves nobody from here on.
    pub fn revoke(&self, token: &str) -> io::Result<()> {
        remove(&self.dir.join(file_name(&id_of(token))))
    }
}

/// What names the login of `token`.
pub fn id_of(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

/// Make the token that `id` names, of those kept in `dir`, prove nothing
/// from here on. It is for one who knows a token by what names it and does
/// not have the token.
pub fn revoke_id(dir: &Path, id: &str) -> io::Result<()> {
    // What names a token is a file of its own, and nothing else is.
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(());
    }
    remove(&dir.join(file_name(id)))
}

fn file_name(id: &str) -> String {
    format!("{id}.json")
}

/// What the file at `path` holds, or `None` when there is no such file or it
/// is not one of a token.
fn read(path: &Path) -> io::Result<Option<Kept>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(&text).ok()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn millis(time: SystemTime) -> i64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

/// 32 random bytes in hex, which nobody can guess.
pub fn random_hex() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    Ok(hex(&bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: u64) -> User {
        User {
            id,
            login: format!("user{id}"),
        }
    }

    fn open(dir: &Path) -> Tokens {
        Tokens::open(dir.join("tokens")).unwrap()
    }

    #[test]
    fn a_token_proves_its_user_and_its_file_does_not_hold_it() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = open(dir.path());
        let before = millis(SystemTime::now());
        let origin = Origin::computer(Some("zinc"), Some("gage/1.0"));
        let token = tokens.issue(&user(1), origin.clone()).unwrap();

        assert_eq!(tokens.user(&token).unwrap(), Some(user(1)));
        let path = tokens.dir.join(file_name(&id_of(&token)));
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&token));
        let kept: Kept = serde_json::from_str(&text).unwrap();
        assert_eq!((&kept.user, &kept.origin), (&user(1), &origin));
        assert!(kept.issued >= before);
    }

    #[test]
    fn what_a_computer_tells_is_kept_short_and_plain() {
        let long = "x".repeat(MAX_TOLD + 50);
        let origin = Origin::computer(Some(" zi\nnc "), Some(&long));
        assert_eq!(origin.name.as_deref(), Some("zinc"));
        assert_eq!(origin.user_agent.map(|agent| agent.len()), Some(MAX_TOLD));
        assert_eq!(Origin::computer(None, Some("  ")).user_agent, None);
    }

    #[test]
    fn a_token_that_is_revoked_proves_nobody_and_nothing_of_it_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = open(dir.path());
        let zinc = Origin::computer(Some("zinc"), None);
        let token = tokens.issue(&user(1), zinc.clone()).unwrap();
        let other = tokens.issue(&user(2), zinc).unwrap();
        tokens.revoke(&token).unwrap();
        assert_eq!(tokens.user(&token).unwrap(), None);
        assert_eq!(tokens.user(&other).unwrap(), Some(user(2)));
        // Logging out again, or of what was never a token, does nothing.
        tokens.revoke(&token).unwrap();
        tokens.revoke("gage_other").unwrap();
        assert_eq!(fs::read_dir(&tokens.dir).unwrap().count(), 1);
    }
}
