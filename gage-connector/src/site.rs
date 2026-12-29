//! This computer as a site: where Gage keeps its files, and what the site
//! is known by.
//!
//! What the connector keeps is under `connector` in the Gage home, by what
//! becomes of it, as the hub keeps its own:
//!
//! ```text
//! data/site-id   what this site is known by, whatever it is called
//! secrets/       the token that the hub issued to this computer
//! cache/         what is read from the sessions, and can be read again
//! run/           what is so only while a connector runs
//! ```
//!
//! Only the user of the computer can read what is under `connector`.

use std::env;
use std::fs::{self, DirBuilder};
use std::io::{self, ErrorKind};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The Gage home directory: `GAGE_HOME` when set, otherwise
/// `.gage` in the user's home directory.
pub fn gage_home() -> PathBuf {
    if let Some(home) = env::var_os("GAGE_HOME") {
        PathBuf::from(home)
    } else {
        let home = env::home_dir().expect("the user should have a home directory");
        home.join(".gage")
    }
}

/// Where the connector keeps what it has.
pub fn root() -> PathBuf {
    gage_home().join("connector")
}

/// Create `dir` and those above it that are missing, for its user alone
/// where the system keeps who may read a directory. One that is there is
/// made to be for its user alone.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Where the connector keeps what it reads from the sessions, which it can
/// read again. The directory of the connector is made for its user alone.
pub fn cache_dir() -> io::Result<PathBuf> {
    create_private_dir(&root())?;
    Ok(root().join("cache"))
}

/// What this site is known by, whatever it is called: an id that is made
/// once and kept at `<gage_home>/connector/data/site-id`. A site that is
/// given another name is still the site it was.
pub fn id() -> io::Result<String> {
    let path = root().join("data").join("site-id");
    match fs::read_to_string(&path) {
        Ok(id) => Ok(id.trim().to_string()),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let id = uuid::Uuid::new_v4().to_string();
            create_private_dir(&root())?;
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(&path, &id)?;
            Ok(id)
        }
        Err(e) => Err(e),
    }
}
