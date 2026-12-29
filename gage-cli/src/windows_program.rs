//! Removing this program on Windows, where the installer gives it a
//! directory of its own and puts that directory on the user's Path.

use std::fs;
use std::io;
use std::path::Path;

use anyhow::{Context, bail};
use windows_registry::{CURRENT_USER, Type};

/// What the name of a program ends with once the installer put another in
/// its place. Windows does not delete a program that runs.
const REPLACED: &str = "old";

/// The program of the applet of an earlier Gage, which the installer put
/// beside this one.
const APPLET: &str = "gage-tray.exe";

/// Remove the program at `program`, which is this one, and what was
/// installed with it. The directory goes when nothing else is in it, and
/// is taken off the user's Path.
pub fn remove(program: &Path) -> anyhow::Result<()> {
    let dir = program.parent().context("finding the directory")?;
    match fs::remove_file(dir.join(APPLET)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("removing {APPLET}"));
        }
        _ => {}
    }
    remove_replaced(dir).with_context(|| format!("cleaning up {}", dir.display()))?;
    self_replace::self_delete_outside_path(dir).context("removing this program")?;
    let is_empty = fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none());
    if is_empty {
        fs::remove_dir(dir).with_context(|| format!("removing {}", dir.display()))?;
    }
    remove_from_path(dir)
}

/// Delete the programs that an upgrade replaced. One that still runs stays.
pub fn remove_replaced(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == REPLACED)
            && let Err(e) = fs::remove_file(&path)
            && e.kind() != io::ErrorKind::PermissionDenied
        {
            return Err(e);
        }
    }
    Ok(())
}

/// Remove `dir` from the directories where the user's shells look for
/// programs, as the installer added it.
fn remove_from_path(dir: &Path) -> anyhow::Result<()> {
    let changing = "changing the user's Path";
    let Some(dir) = dir.to_str() else {
        bail!("{} is not UTF-8", dir.display());
    };
    let key = CURRENT_USER
        .options()
        .read()
        .write()
        .open("Environment")
        .context(changing)?;
    let Ok(value) = key.get_value("Path") else {
        return Ok(());
    };
    let kind = value.ty();
    let path = String::try_from(value).context(changing)?;
    let left = without(&path, dir);
    if left == path {
        return Ok(());
    }
    // The kind says whether names such as %USERPROFILE% are replaced.
    if kind == Type::ExpandString {
        key.set_expand_string("Path", left).context(changing)
    } else {
        key.set_string("Path", left).context(changing)
    }
}

fn without(path: &str, dir: &str) -> String {
    let dir = dir.trim_end_matches('\\');
    let left: Vec<_> = path
        .split(';')
        .filter(|d| !d.trim_end_matches('\\').eq_ignore_ascii_case(dir))
        .collect();
    left.join(";")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_directory_is_removed_from_the_path() {
        let path = r"C:\a;C:\Gage\;%X%\b;";
        assert_eq!(without(path, r"c:\gage"), r"C:\a;%X%\b;");
        assert_eq!(without(path, r"C:\other"), path);
    }
}
