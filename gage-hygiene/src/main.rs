//! `gage-hygiene`: looks in the files of this repository for what must not
//! be published. It is run before a commit (`just hygiene`), and is not a
//! part of what a computer is given.
//!
//! It looks for a secret, by the rules of Betterleaks (see
//! `secrets.rs`), and for what tells of a computer or a person: an
//! address, or a home folder. A URL with a password in it is a secret by
//! those rules. A long random value is taken for a secret whatever is
//! around it, since a key of some services has no shape that a rule could
//! name. For each it writes the file, the line, and what was found. Of a
//! secret it writes the rule and never the secret.
//!
//! With `--staged` it reads what is staged, as git holds it, which is
//! what a commit would take. With paths it reads those files. With
//! neither it reads every file that git has or would take, as it is in
//! the folder.
//!
//! A line that has `hygiene: allow` in it is passed over: that is for
//! what a test uses as an example, and for what is taken for a secret
//! and is none.
//!
//! It ends with 0 when nothing was found, with 1 when something was, and
//! with 2 when it could not read all that it was to read. It never ends
//! with 0 for what it did not read.

use std::io::{self, Write};
use std::process::{Command, ExitCode, Stdio};
use std::sync::LazyLock;
use std::{env, fs, thread};

use regex::Regex;

mod patterns;
mod secrets;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let files = match args.as_slice() {
        [] => in_folder(None),
        [staged] if staged == "--staged" => staged_files(),
        paths => in_folder(Some(paths)),
    };
    let files = match files {
        Ok(files) => files,
        Err(error) => {
            eprintln!("gage-hygiene: {error}");
            return ExitCode::from(2);
        }
    };
    let mut found = false;
    for (path, content) in &files {
        if LEFT_OUT.contains(&path.as_str()) {
            continue;
        }
        for (line, what) in findings(content) {
            println!("{path}:{line}: {what}");
            found = true;
        }
    }
    if found {
        eprintln!("gage-hygiene: none of this may be published");
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// The files that are not read: the rules of Betterleaks, which are full
/// of examples of secrets, and its license, as it publishes them.
const LEFT_OUT: &[&str] = &[
    "gage-hygiene/src/betterleaks.toml",
    "gage-hygiene/src/betterleaks.LICENSE",
];

/// What a line has in it when what is found on it is to be passed over.
const ALLOW: &str = "hygiene: allow";

/// A file and what is read of it. Of a link that is where it leads, since
/// that is what git keeps of it.
type File = (String, Vec<u8>);

/// What git writes for `args`, or why it could not.
fn git(args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("git could not be run: {error}"))?;
    if !output.status.success() {
        return Err(format!("git {} failed", args.first().unwrap_or(&"")));
    }
    Ok(output.stdout)
}

/// The names that git wrote, each ended by a zero byte.
fn names(written: &[u8]) -> Result<Vec<String>, String> {
    written
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| {
            String::from_utf8(name.to_vec())
                .map_err(|error| format!("a file has a name that is not UTF-8: {error}"))
        })
        .collect()
}

/// The files at `paths` as they are in the folder, or every file that git
/// has or would take. A file that git has and the folder has not is
/// passed over: `--staged` reads what git has of it.
fn in_folder(paths: Option<&[String]>) -> Result<Vec<File>, String> {
    let (listed, given) = match paths {
        Some(paths) => (paths.to_vec(), true),
        None => {
            let args = [
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ];
            (names(&git(&args)?)?, false)
        }
    };
    let mut files = Vec::new();
    for path in listed {
        let fail = |error: io::Error| format!("{path}: {error}");
        let kind = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata.file_type(),
            Err(error) if error.kind() == io::ErrorKind::NotFound && !given => continue,
            Err(error) => return Err(fail(error)),
        };
        let content = if kind.is_symlink() {
            let leads_to = fs::read_link(&path).map_err(fail)?;
            leads_to.to_string_lossy().into_owned().into_bytes()
        } else if kind.is_file() {
            fs::read(&path).map_err(fail)?
        } else {
            // A folder: another repository that this one holds
            continue;
        };
        files.push((path, content));
    }
    Ok(files)
}

/// The files that are staged, as git holds them. One that is staged to be
/// deleted has nothing to read.
fn staged_files() -> Result<Vec<File>, String> {
    let args = [
        "diff",
        "--cached",
        "--raw",
        "-z",
        "--no-abbrev",
        "--no-renames",
        "--diff-filter=d",
    ];
    let written = git(&args)?;
    // `:<mode> <mode> <id> <id> <status>`, a zero byte, the name, a zero byte
    let mut parts = written.split(|byte| *byte == 0);
    let mut staged = Vec::new();
    while let Some(change) = parts.next() {
        if change.is_empty() {
            continue;
        }
        let change = String::from_utf8_lossy(change);
        let fields: Vec<&str> = change.split(' ').collect();
        let (Some(mode), Some(id), Some(name)) = (fields.get(1), fields.get(3), parts.next())
        else {
            return Err(format!("git wrote a change that cannot be read: {change}"));
        };
        // Another repository that this one holds is not a file
        if *mode == "160000" {
            continue;
        }
        let name = names(name)?
            .pop()
            .ok_or("git wrote a change without a name")?;
        staged.push((name, id.to_string()));
    }
    let contents = objects(staged.iter().map(|(_, id)| id.as_str()))?;
    Ok(staged
        .into_iter()
        .map(|(name, _)| name)
        .zip(contents)
        .collect())
}

/// What git holds as each of `ids`, in their order.
fn objects<'a>(ids: impl Iterator<Item = &'a str>) -> Result<Vec<Vec<u8>>, String> {
    let ids: Vec<&str> = ids.collect();
    let asked: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let mut git = Command::new("git")
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("git could not be run: {error}"))?;
    let mut input = git.stdin.take().ok_or("git takes no input")?;
    // Written beside the reading, since git answers before it has read all
    let writer = thread::spawn(move || input.write_all(asked.as_bytes()));
    let output = git
        .wait_with_output()
        .map_err(|error| format!("git cat-file: {error}"))?;
    let wrote = writer.join().map_err(|_panic| "git cat-file: not asked")?;
    wrote.map_err(|error| format!("git cat-file: {error}"))?;
    if !output.status.success() {
        return Err("git cat-file failed".to_string());
    }
    // `<id> <kind> <size>`, a line break, the content, a line break
    let mut rest = output.stdout.as_slice();
    let mut contents = Vec::new();
    for id in ids {
        let unread = || format!("git has no content for {id}");
        let end = rest.iter().position(|b| *b == b'\n').ok_or_else(unread)?;
        let (head, after) = rest.split_at(end);
        let head = String::from_utf8_lossy(head);
        let size = head.strip_prefix(id).and_then(|head| {
            let (_kind, size) = head.trim_start().split_once(' ')?;
            size.parse::<usize>().ok()
        });
        let size = size.ok_or_else(unread)?;
        let content = after.get(1..1 + size).ok_or_else(unread)?;
        rest = after.get(size + 2..).ok_or_else(unread)?;
        contents.push(content.to_vec());
    }
    Ok(contents)
}

/// What tells of a computer or a person.
struct Kind {
    name: &'static str,
    find: Regex,
    /// What of it is let through: what a test uses as an example, and
    /// what is no one's.
    allow: Regex,
}

fn kind(name: &'static str, find: &str, allow: &str) -> Kind {
    let regex = |pattern: &str| Regex::new(pattern).expect("a test reads every pattern");
    Kind {
        name,
        find: regex(find),
        allow: regex(&format!("^(?:{allow})$")),
    }
}

static KINDS: LazyLock<Vec<Kind>> = LazyLock::new(|| {
    vec![
        // Let through: this computer, any address, the addresses that are
        // for examples, and the version of the Windows controls
        kind(
            "address of a computer",
            r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b",
            r"127(?:\.[0-9]{1,3}){3}|0\.0\.0\.0|10\.0\.0\.1|192\.0\.2\.[0-9]{1,3}|198\.51\.100\.[0-9]{1,3}|203\.0\.113\.[0-9]{1,3}|6\.0\.0\.0",
        ),
        // Of the longer kind of address, with `::` in it or all its parts.
        // Let through: the addresses that are for examples, and what has
        // no digit, which is a path of Rust
        kind(
            "address of a computer",
            r"(?i)\b(?:[0-9a-f]{1,4}:){1,6}(?::[0-9a-f]{1,4}){1,6}\b|\b(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}\b",
            r"(?i)2001:db8:.*|[^0-9]*",
        ),
        // Let through: the addresses that are for examples, and a package
        // at its version, as a lockfile writes it
        kind(
            "address of a person",
            r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+",
            r"[^@]+@(?:[a-z0-9-]+\.)*example\.(?:com|org|net)|[^@]+@users\.noreply\.github\.com|[^@]+@[0-9]+\.[0-9]+\.[0-9]+(?:[.-][A-Za-z0-9.-]+)?",
        ),
        // Let through: the users of the tests
        kind(
            "home folder of a user",
            r"(?:/home/|/Users/|/var/home/|[A-Za-z]:\\+Users\\+)[A-Za-z0-9._-]+|/root/", // hygiene: allow
            r".*[/\\](?:ada|a)",
        ),
    ]
});

/// What a long random value is told as, in the place of a rule.
const RANDOM: &str = "long-random-value";

/// The fewest letters and digits that are taken for a random value.
const RANDOM_LENGTH: usize = 32;

/// Where each long random value in `text` starts: letters and digits alone,
/// of both cases, as a key is that has no other shape. A digest in
/// hexadecimal has one case. What has `+`, `/`, `-`, or `_` in it or next to
/// it is passed over, which is a name, a path, or data in base64.
fn random_values(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let (mut start, mut plain) = (None, true);
    let (mut upper, mut lower, mut digit) = (false, false, false);
    // One past the end, so that a value at the end of the text is ended
    for (at, byte) in text.bytes().chain(*b" ").enumerate() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'-' | b'_') {
            if start.is_none() {
                start = Some(at);
                (plain, upper, lower, digit) = (true, false, false, false);
            }
            plain &= byte.is_ascii_alphanumeric();
            upper |= byte.is_ascii_uppercase();
            lower |= byte.is_ascii_lowercase();
            digit |= byte.is_ascii_digit();
        } else if let Some(from) = start.take()
            && plain
            && upper
            && lower
            && digit
            && at - from >= RANDOM_LENGTH
        {
            found.push(from);
        }
    }
    found
}

/// The line of each thing found in `content`, counted from 1, and what it
/// is. Zero bytes are taken out before it is read, so that text with two
/// bytes to a letter is read as well.
fn findings(content: &[u8]) -> Vec<(usize, String)> {
    let without_zeros: Vec<u8>;
    let content = if content.contains(&0) {
        without_zeros = content.iter().copied().filter(|b| *b != 0).collect();
        &without_zeros
    } else {
        content
    };
    let text = String::from_utf8_lossy(content);
    let mut found: Vec<(usize, String)> = secrets::secrets(&text)
        .into_iter()
        .map(|secret| (secret.at.start, format!("secret: {}", secret.rule)))
        .collect();
    let random = random_values(&text).into_iter();
    found.extend(random.map(|at| (at, format!("secret: {RANDOM}"))));
    for kind in KINDS.iter() {
        for at in kind.find.find_iter(&text) {
            if !kind.allow.is_match(at.as_str()) {
                found.push((at.start(), format!("{}: {}", kind.name, at.as_str())));
            }
        }
    }
    found.sort();
    let (mut line, mut read) = (1, 0);
    let mut findings = Vec::new();
    for (at, what) in found {
        let between = text.get(read..at).unwrap_or_default();
        line += between.bytes().filter(|byte| *byte == b'\n').count();
        read = at;
        let before = text.get(..at).unwrap_or_default();
        let after = text.get(at..).unwrap_or_default();
        let start = before.rfind('\n').map_or(0, |at| at + 1);
        let end = after.find('\n').map_or(text.len(), |end| at + end);
        if text.get(start..end).is_some_and(|l| l.contains(ALLOW)) {
            continue;
        }
        findings.push((line, what));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    // What is looked for is made here of parts, so that this file has
    // none of it.

    fn aws_key() -> String {
        ["AKIA", "NOTAREALKEYXFAKE"].concat()
    }

    fn address(parts: [u8; 4]) -> String {
        parts.map(|part| part.to_string()).join(".")
    }

    fn found(content: &str) -> Vec<(usize, String)> {
        findings(content.as_bytes())
    }

    fn whats(content: &str) -> Vec<String> {
        found(content).into_iter().map(|(_, what)| what).collect()
    }

    #[test]
    fn a_secret_is_told_by_its_line_and_its_rule() {
        let aws = aws_key();
        let content = format!("one\ntwo {aws}\r\n\nfour {aws} and {aws}\n");
        let secret = || "secret: aws-access-token".to_string();
        assert_eq!(
            found(&content),
            [(2, secret()), (4, secret()), (4, secret())]
        );
    }

    #[test]
    fn what_is_found_on_a_line_that_allows_it_is_passed_over() {
        let (aws, address) = (aws_key(), address([8, 8, 4, 4]));
        let content = format!("a {aws} {address} // hygiene: allow\nb {aws}\n// hygiene: allow\n");
        assert_eq!(
            found(&content),
            [(2, "secret: aws-access-token".to_string())]
        );
    }

    #[test]
    fn text_with_nothing_private_has_no_finding() {
        let content = "let password = read();\nuse a::b;\nat 10:20:30 on 2026-01-02\nv1.2.3\n";
        assert_eq!(found(content), []);
    }

    /// A key of 50 letters and digits, as some services give.
    fn random_key() -> String {
        [
            "RBZNejFHF4kQ",
            "lEPwefqNV7X3C",
            "m8TzYw2Ho",
            "p39CaB61dKsU5vGx",
        ]
        .concat()
    }

    #[test]
    fn a_long_random_value_is_a_secret_whatever_is_around_it() {
        let key = random_key();
        let content = format!("{key}\nX_API_SECRET={key}\nsecret: \"{key}\",\nsee ({key}).\n{key}");
        let secret = || format!("secret: {RANDOM}");
        let lines: Vec<_> = (1..=5).map(|line| (line, secret())).collect();
        assert_eq!(found(&content), lines);
    }

    #[test]
    fn a_name_a_digest_and_data_are_not_a_long_random_value() {
        let key = random_key();
        let short = key.get(..RANDOM_LENGTH - 1).unwrap();
        let content = format!(
            "{short}\n{}\n{}\nsha512-{key}\n{key}+{key}/{key}==\na_name_{key}\n/a/{key}\n",
            key.to_lowercase(),
            key.to_uppercase(),
        );
        assert_eq!(found(&content), []);
    }

    #[test]
    fn text_with_two_bytes_to_a_letter_is_read() {
        let content: Vec<u8> = aws_key().bytes().flat_map(|byte| [byte, 0]).collect();
        assert_eq!(findings(&content).len(), 1);
    }

    #[test]
    fn the_address_of_a_computer_is_found_but_for_those_of_examples() {
        let public = address([8, 8, 4, 4]);
        let home = address([10, 0, 0, 7]);
        let long = ["fe80", "", "1ff", "fe23"].join(":");
        let content = format!(
            "{public} {home} {long} {} {} {} {} {}",
            address([127, 0, 0, 1]),
            address([0, 0, 0, 0]),
            address([10, 0, 0, 1]),
            address([192, 0, 2, 44]),
            ["2001", "db8", "", "1"].join(":"),
        );
        let told = |address: &str| format!("address of a computer: {address}");
        assert_eq!(whats(&content), [told(&public), told(&home), told(&long)]);
    }

    #[test]
    fn the_address_of_a_person_is_found_but_for_those_of_examples() {
        let (real, robot) = (
            ["bob", "mail.org"].join("@"),
            ["noreply", "mail.org"].join("@"),
        );
        let content = format!(
            "{real} {robot} {} {} {}",
            ["ada", "example.com"].join("@"),
            ["ada", "db.example.org"].join("@"),
            ["1+ada", "users.noreply.github.com"].join("@"),
        );
        let told = |address: &str| format!("address of a person: {address}");
        assert_eq!(whats(&content), [told(&real), told(&robot)]);
    }

    #[test]
    fn a_package_at_its_version_is_not_the_address_of_a_person() {
        let at = |name: &str, version: &str| [name, version].join("@");
        let real = at("bob", "1.2.org");
        let content = format!(
            "{} {} {real}",
            at("react", "19.2.7"),
            at("/core", "2.0.0-beta.1"),
        );
        assert_eq!(whats(&content), [format!("address of a person: {real}")]);
    }

    #[test]
    fn the_home_folder_of_a_user_is_found_but_for_those_of_the_tests() {
        let on = |root: &str, user: &str| [root, user].concat();
        let content = format!(
            "{} {} {} {}src {} {} {}",
            on("/home/", "bob/src"),
            on("/Users/", "bob"),
            on(r"C:\Users\", "bob"),
            on("/root", "/"),
            on("/home/", "ada/src"),
            on("/Users/", "a"),
            on("/home/", "adam"),
        );
        let told = |folder: &str| format!("home folder of a user: {folder}");
        assert_eq!(
            whats(&content),
            [
                told(&on("/home/", "bob")),
                told(&on("/Users/", "bob")),
                told(&on(r"C:\Users\", "bob")),
                told(&on("/root", "/")),
                told(&on("/home/", "adam")),
            ]
        );
    }

    #[test]
    fn what_git_holds_is_read_by_its_size() {
        // As `git cat-file --batch` answers: the content may hold a line
        // break, and is followed by one
        let dir = tempdir();
        let run = |args: &[&str]| {
            let status = Command::new("git").args(args).current_dir(&dir).status();
            assert!(status.unwrap().success(), "{args:?}");
        };
        run(&["init", "--quiet"]);
        fs::write(format!("{dir}/one"), "a\nb\n").unwrap();
        fs::write(format!("{dir}/two"), "").unwrap();
        run(&["add", "one", "two"]);
        let ids = |name: &str| {
            let output = Command::new("git")
                .args(["rev-parse", &format!(":{name}")])
                .current_dir(&dir)
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        let (one, two) = (ids("one"), ids("two"));
        let here = env::current_dir().unwrap();
        // The only test that is run in another folder
        env::set_current_dir(&dir).unwrap();
        let contents = objects([one.as_str(), two.as_str(), one.as_str()].into_iter());
        let staged = staged_files();
        env::set_current_dir(here).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            contents.unwrap(),
            [b"a\nb\n".to_vec(), Vec::new(), b"a\nb\n".to_vec()]
        );
        assert_eq!(
            staged.unwrap(),
            [
                ("one".to_string(), b"a\nb\n".to_vec()),
                ("two".to_string(), Vec::new())
            ]
        );
    }

    fn tempdir() -> String {
        let dir = env::temp_dir().join(format!("gage-hygiene-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }
}
