//! The `upgrade` command: putting a release in place of this program.
//!
//! The release is the archive for this system among the files of a GitHub
//! release. It is checked against the checksums of the release before any
//! of it is used. The new program is then started as the installer starts
//! it, which restarts what runs in the background when the user agrees.

use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use flate2::read::GzDecoder;
use gage_connector::error::guided;
use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::http::header;

use crate::error::CliError;

/// Where the releases are, unless `GAGE_RELEASES` names another place.
const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

/// The system that this program was built for, as the files of a release
/// name it.
const TARGET: &str = env!("GAGE_TARGET");

/// What the program is called in the archive of a release.
const PROGRAM: &str = if cfg!(windows) { "gage.exe" } else { "gage" };

/// The file of a release with the checksum of each of the others.
const CHECKSUMS: &str = "SHA256SUMS";

/// How long the version of the latest release is waited for.
const LATEST_TIME: Duration = Duration::from_secs(10);

/// How long a file of a release may take to arrive.
const DOWNLOAD_TIME: Duration = Duration::from_secs(10 * 60);

/// The most that a file of a release is taken to be.
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;

/// What to do when a release cannot be had.
const BY_HAND: &str = "Check your connection and try again, or install as described at \
                       https://gage.io.";

/// Install `version`, or the latest release, in place of this program,
/// which runs as `installed`, and start it as the installer does.
pub fn run(version: Option<&str>, installed: &str) -> Result<(), CliError> {
    let program = env::current_exe().context("finding this program")?;
    let releases = env::var("GAGE_RELEASES").unwrap_or_else(|_| RELEASES.to_string());
    let version = match version {
        Some(version) => version.trim_start_matches('v').to_string(),
        None => latest(&releases)
            .map_err(|e| guided(format!("the latest release is not known: {e:#}"), BY_HAND))?,
    };
    if version == installed {
        println!("Gage {version} is the latest");
        return Ok(());
    }
    check(&version, installed)?;
    println!("Upgrading Gage from {installed} to {version}");
    let name = format!("gage-{version}-{TARGET}");
    let archive = download(&releases, &version, &name)
        .map_err(|e| guided(format!("Gage {version} was not downloaded: {e:#}"), BY_HAND))?;
    let new = unpacked(&archive, &name)?;
    replace(&program, &new)?;
    println!("Installed Gage {version}");
    Err(start(&program))
}

/// The version of the latest release: where its page leads to. GitHub
/// passes over prereleases here.
fn latest(releases: &str) -> anyhow::Result<String> {
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(LATEST_TIME))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into();
    let url = format!("{releases}/latest");
    let response = agent
        .head(&url)
        .call()
        .context("github.com did not answer")?;
    response
        .headers()
        .get(header::LOCATION)
        .and_then(|location| version_at(location.to_str().ok()?))
        .ok_or_else(|| anyhow!("{url} answered {}", response.status().as_u16()))
}

/// The version whose release page is at `url`.
fn version_at(url: &str) -> Option<String> {
    let (_, version) = url.split_once("/releases/tag/v")?;
    order(version).map(|_| version.to_string())
}

/// What versions are ordered by. A prerelease comes before its release.
/// Two prereleases of one version are not told apart.
fn order(version: &str) -> Option<(Vec<u64>, bool)> {
    let (numbers, is_release) = match version.split_once('-') {
        Some((numbers, _)) => (numbers, false),
        None => (version, true),
    };
    let numbers: Result<Vec<u64>, _> = numbers.split('.').map(str::parse).collect();
    Some((numbers.ok()?, is_release))
}

/// Why this program is not upgraded from `installed` to `version`, when it
/// is not: `version` is not that of a release, or is not a later one. A
/// build that is not a release is upgraded to the release it leads to.
fn check(version: &str, installed: &str) -> anyhow::Result<()> {
    let is_release = !version.is_empty()
        && version.split('.').all(|part| !part.is_empty())
        && version.chars().all(|c| c.is_ascii_digit() || c == '.');
    if !is_release {
        bail!("'{version}' is not the version of a release");
    }
    let (number, is_build) = match installed.split_once('+') {
        Some((number, _)) => (number, true),
        None => (installed, false),
    };
    let is_later = match (order(number), order(version)) {
        (Some(installed), Some(version)) => {
            installed < version || (is_build && installed == version)
        }
        _ => false,
    };
    if !is_later {
        bail!("{version} is not later than the installed {installed}");
    }
    Ok(())
}

/// The archive `name` of the release `version`, once it is as the
/// checksums of the release say.
fn download(releases: &str, version: &str, name: &str) -> anyhow::Result<Vec<u8>> {
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(DOWNLOAD_TIME))
        .build()
        .into();
    let file = format!("{name}.tar.gz");
    let fetch = |file: &str| -> anyhow::Result<Vec<u8>> {
        let url = format!("{releases}/download/v{version}/{file}");
        let mut response = agent.get(&url).call().with_context(|| url.clone())?;
        let body = response.body_mut().with_config().limit(MAX_DOWNLOAD);
        body.read_to_vec().with_context(|| url.clone())
    };
    let checksums = String::from_utf8(fetch(CHECKSUMS)?).context("reading the checksums")?;
    let expected = checksum_of(&checksums, &file)
        .with_context(|| format!("the release has no {file}, so none for this system"))?;
    let archive = fetch(&file)?;
    let actual: String = Sha256::digest(&archive)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        bail!("{file} is damaged: its checksum is not that of the release");
    }
    Ok(archive)
}

/// The checksum of `file` in `checksums`, which has a line for each file
/// as `sha256sum` writes it.
fn checksum_of(checksums: &str, file: &str) -> Option<String> {
    checksums.lines().find_map(|line| {
        let (sum, name) = line.split_once(char::is_whitespace)?;
        // A name that was read as binary has a star before it.
        (name.trim().trim_start_matches('*') == file).then(|| sum.to_lowercase())
    })
}

/// The program in `archive`, which is the archive `name` of a release.
fn unpacked(archive: &[u8], name: &str) -> anyhow::Result<Vec<u8>> {
    let wanted = Path::new(name).join(PROGRAM);
    let mut files = tar::Archive::new(GzDecoder::new(archive));
    for entry in files.entries().context("reading the release")? {
        let mut entry = entry.context("reading the release")?;
        if entry.path().context("reading the release")? == wanted {
            let mut program = Vec::new();
            entry
                .read_to_end(&mut program)
                .context("reading the release")?;
            return Ok(program);
        }
    }
    bail!("the release has no {}", wanted.display())
}

/// Put `new` in place of the program at `program`. The program that runs
/// goes on as it is.
fn replace(program: &Path, new: &[u8]) -> anyhow::Result<()> {
    let dir = program
        .parent()
        .with_context(|| format!("{} is in no directory", program.display()))?;
    // Beside the program, so that it takes its place in one step.
    let partial = dir.join(format!(".gage-upgrade-{}", std::process::id()));
    let written = write_program(&partial, new).and_then(|()| swap(program, &partial));
    if written.is_err() {
        drop(fs::remove_file(&partial));
    }
    written.with_context(|| format!("replacing {}", program.display()))
}

fn write_program(path: &Path, content: &[u8]) -> io::Result<()> {
    fs::write(path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Have the file at `new` be the program at `program`.
#[cfg(not(windows))]
fn swap(program: &Path, new: &Path) -> io::Result<()> {
    fs::rename(new, program)
}

/// Have the file at `new` be the program at `program`. Windows does not
/// replace a program that runs, but lets it have another name. Those of
/// earlier upgrades are deleted when they run no longer.
#[cfg(windows)]
fn swap(program: &Path, new: &Path) -> io::Result<()> {
    if let Some(dir) = program.parent() {
        drop(crate::windows_program::remove_replaced(dir));
    }
    let mut old = program.as_os_str().to_owned();
    // A name that no earlier upgrade left, of which one may still run.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_millis());
    old.push(format!(".{}-{now}.old", std::process::id()));
    fs::rename(program, &old)?;
    fs::rename(new, program).inspect_err(|_| {
        // The program that runs has its name back.
        drop(fs::rename(&old, program));
    })
}

/// Become the program at `program`, which was just installed, as the
/// installer starts it. Returns only why that did not work.
#[cfg(unix)]
fn start(program: &Path) -> CliError {
    use std::os::unix::process::CommandExt;

    let error = std::process::Command::new(program).arg("installed").exec();
    anyhow!(error)
        .context(format!("starting {}", program.display()))
        .into()
}

/// Run the program at `program`, which was just installed, as the
/// installer starts it, and end as it ends.
#[cfg(not(unix))]
fn start(program: &Path) -> CliError {
    match std::process::Command::new(program)
        .arg("installed")
        .status()
    {
        Ok(status) if status.success() => CliError::exit(0),
        Ok(status) => CliError::exit(status.code().unwrap_or(1).clamp(1, 255) as u8),
        Err(e) => anyhow!(e)
            .context(format!("starting {}", program.display()))
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    #[test]
    fn only_a_later_release_is_installed() {
        assert!(check("0.3.0", "0.2.9").is_ok());
        assert!(check("0.10.0", "0.9.0").is_ok());
        // A release in place of a build that leads to it, or of its
        // prerelease.
        assert!(check("0.3.0", "0.3.0+dev.abc1234").is_ok());
        assert!(check("0.3.0", "0.3.0-rc.1").is_ok());
        for (version, installed) in [
            ("0.2.0", "0.3.0"),
            ("0.3.0", "0.3.0"),
            ("0.2.0", "0.3.0+pre.abc1234"),
        ] {
            let refused = check(version, installed).unwrap_err().to_string();
            assert!(refused.contains("not later"), "{refused}");
        }
        for version in ["", "latest", "0.3.0-rc.1", "0..3", "0.3.0+dev.abc"] {
            let refused = check(version, "0.1.0").unwrap_err().to_string();
            assert!(
                refused.contains("not the version of a release"),
                "{refused}"
            );
        }
    }

    #[test]
    fn the_version_is_read_from_where_the_page_leads() {
        let at = |url| version_at(url);
        assert_eq!(
            at("https://github.com/gageml/gage-hub/releases/tag/v0.2.0").as_deref(),
            Some("0.2.0")
        );
        assert_eq!(at("https://github.com/gageml/gage-hub/releases"), None);
        assert_eq!(at("https://github.com/login"), None);
    }

    #[test]
    fn the_checksum_of_a_file_is_read_from_its_line() {
        let sums = "AB12  gage-1.0.0-a.tar.gz\ncd34 *gage-1.0.0-b.tar.gz\n";
        let of = |file| checksum_of(sums, file);
        assert_eq!(of("gage-1.0.0-a.tar.gz").as_deref(), Some("ab12"));
        assert_eq!(of("gage-1.0.0-b.tar.gz").as_deref(), Some("cd34"));
        assert_eq!(of("gage-1.0.0-c.tar.gz"), None);
    }

    #[test]
    fn the_program_is_taken_from_the_archive_and_put_in_place() {
        let name = "gage-1.0.0-test";
        let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (file, content) in [("README.md", "read me"), (PROGRAM, "new program")] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            let path = Path::new(name).join(file);
            builder
                .append_data(&mut header, path, content.as_bytes())
                .unwrap();
        }
        let mut archive = builder.into_inner().unwrap();
        archive.flush().unwrap();
        let archive = archive.finish().unwrap();
        assert_eq!(unpacked(&archive, name).unwrap(), b"new program");
        let missing = unpacked(&archive, "gage-other").unwrap_err().to_string();
        assert!(missing.contains("has no"), "{missing}");

        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join(PROGRAM);
        fs::write(&program, "old program").unwrap();
        replace(&program, b"new program").unwrap();
        assert_eq!(fs::read(&program).unwrap(), b"new program");
        // Nothing of the upgrade is left beside it.
        let left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().starts_with(".gage-upgrade"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
}
