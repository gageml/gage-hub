//! The parts of the user's Gage config that this program reads, from
//! `<gage home>/config.toml`. Gage reads the same file.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::site;
use anyhow::{Context, anyhow, bail};
use chrono::{DateTime, FixedOffset, Local, SecondsFormat};
use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, Item, Table, Value, value};

use crate::error::guided;
use crate::wire::check_site;

#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    site: SiteConfig,
    /// The sources the user named, each as `SCHEME:PATH` or a scheme
    /// alone.
    pub source: BTreeMap<String, String>,
    pub connect: ConnectConfig,
    pub hub: HubConfig,
}

/// What the user chose for the hub of this computer.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct HubConfig {
    /// Whether the hub runs a connector, which copies the sessions of its
    /// own computer. It does not unless this is set.
    pub connector: bool,
    /// Whether other computers reach the hub at a port of its computer
    /// where they can. They do unless this is set to `false`, and then
    /// they reach it through its relay alone.
    pub direct: bool,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            connector: false,
            direct: true,
        }
    }
}

impl HubConfig {
    /// Write this as the `[hub]` section of the config at `path`, and leave
    /// the rest of the file as the user has it.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        edit(path, |document| {
            document
                .entry("hub")
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()
                .context("hub is not a section")?
                .insert("connector", value(self.connector));
            Ok(())
        })
    }
}

/// What the user chose in setup, and how the connector copies.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ConnectConfig {
    /// The sources whose sessions are copied. All are when this is not set.
    pub sources: Sources,
    /// Only sessions that changed since this time are copied. All are when
    /// it is not set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<FixedOffset>>,
    /// Only sessions that ran in one of these directories, or below one,
    /// are copied. All are when there is none.
    pub include: Vec<String>,
    /// Sessions that ran in one of these directories, or below one, are
    /// not copied, whatever `include` says.
    pub exclude: Vec<String>,
    /// Only sessions that ran in one of these directories are copied, and
    /// not those that ran below one. All are when there is none. These are
    /// the projects that the user selected in setup.
    pub projects: Vec<String>,
    /// How often a source that cannot be watched is looked through for
    /// changes, in seconds.
    pub scan_interval: u64,
    /// How often every source is looked through, also those that are
    /// watched, for what the watch missed, in seconds.
    pub full_scan_interval: u64,
    /// How often the connector tells the hub how it stands, in seconds.
    pub report_interval: u64,
}

/// How often a source that cannot be watched is looked through unless the
/// config says otherwise, in seconds.
pub const SCAN_INTERVAL: u64 = 5;

/// How often every source is looked through unless the config says
/// otherwise, in seconds.
pub const FULL_SCAN_INTERVAL: u64 = 60;

/// How often the connector tells the hub how it stands unless the config
/// says otherwise, in seconds.
pub const REPORT_INTERVAL: u64 = 60;

impl Default for ConnectConfig {
    fn default() -> Self {
        Self {
            sources: Sources::default(),
            since: None,
            include: Vec::new(),
            exclude: Vec::new(),
            projects: Vec::new(),
            scan_interval: SCAN_INTERVAL,
            full_scan_interval: FULL_SCAN_INTERVAL,
            report_interval: REPORT_INTERVAL,
        }
    }
}

impl ConnectConfig {
    /// How often a source that cannot be watched is looked through. It is
    /// a second at the least, so that a zero does not keep the connector
    /// busy.
    pub fn scan_interval(&self) -> Duration {
        Duration::from_secs(self.scan_interval.max(1))
    }

    /// How often every source is looked through, a second at the least.
    pub fn full_scan_interval(&self) -> Duration {
        Duration::from_secs(self.full_scan_interval.max(1))
    }

    /// How often the connector tells the hub how it stands, a second at
    /// the least.
    pub fn report_interval(&self) -> Duration {
        Duration::from_secs(self.report_interval.max(1))
    }
}

/// The sources that the user chose: `"all"`, or a list of names. An empty
/// list is no source.
#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged, expecting = "expected \"all\" or a list of sources")]
pub enum Sources {
    /// Every source, also one that comes later.
    #[default]
    #[serde(with = "all")]
    All,
    Named(Vec<String>),
}

impl Sources {
    /// Whether the source called `name` is chosen.
    pub fn has(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Named(names) => names.iter().any(|n| n == name),
        }
    }

    /// The names that the user gave. There are none for all sources.
    pub fn names(&self) -> &[String] {
        match self {
            Self::All => &[],
            Self::Named(names) => names,
        }
    }
}

/// How [`Sources::All`] is written.
mod all {
    use serde::de::{Deserialize, Deserializer, Error};
    use serde::ser::Serializer;

    const ALL: &str = "all";

    pub fn serialize<S: Serializer>(serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(ALL)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            ALL => Ok(()),
            other => Err(D::Error::custom(format!("'{other}' is not '{ALL}'"))),
        }
    }
}

impl ConnectConfig {
    /// Have only sessions that changed since `time` copied.
    pub fn copy_since(&mut self, time: SystemTime) {
        self.since = Some(DateTime::<Local>::from(time).fixed_offset());
    }

    /// Write this as the `[connect]` section of the config at `path`, and
    /// leave the rest of the file as the user has it.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        edit(path, |document| {
            let section = document
                .entry("connect")
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()
                .context("connect is not a section")?;
            match &self.sources {
                Sources::Named(names) => {
                    section.insert("sources", value(names.iter().collect::<Array>()))
                }
                Sources::All => section.remove("sources"),
            };
            match &self.since {
                Some(since) => section.insert(
                    "since",
                    value(since.to_rfc3339_opts(SecondsFormat::Secs, false)),
                ),
                None => section.remove("since"),
            };
            let lists = [
                ("include", &self.include),
                ("exclude", &self.exclude),
                ("projects", &self.projects),
            ];
            for (name, directories) in lists {
                if directories.is_empty() {
                    section.remove(name);
                } else {
                    section.insert(name, value(directories.iter().collect::<Array>()));
                }
            }
            Ok(())
        })
    }
}

/// The settings that `set` takes, besides a source under `source`.
pub const SETTINGS: [&str; 11] = [
    "connect.exclude",
    "connect.full_scan_interval",
    "connect.include",
    "connect.projects",
    "connect.report_interval",
    "connect.scan_interval",
    "connect.since",
    "connect.sources",
    "hub.connector",
    "hub.direct",
    "site.name",
];

/// The error of a `name` that is not one of a setting.
pub fn no_setting(name: &str) -> anyhow::Error {
    guided(
        format!("no setting '{name}'"),
        format!("Use one of: {}, source.<name>.", SETTINGS.join(", ")),
    )
}

/// Give the setting `name` the value `text` in the config at `path`, and
/// leave the rest of the file as the user has it. Nothing is written when
/// the setting cannot have that value, or when `check` refuses the config
/// that would result.
///
/// `text` is taken as the setting needs it: as a string, as a TOML value
/// such as `true` or `["a", "b"]`, or as the one member of a list.
pub fn set(
    path: &Path,
    name: &str,
    text: &str,
    check: impl FnOnce(&Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let is_source = |key: &str| !key.is_empty() && !key.contains('.');
    let Some((section, key)) = name.split_once('.').filter(|(section, key)| {
        SETTINGS.contains(&name) || *section == "source" && is_source(key)
    }) else {
        return Err(no_setting(name));
    };
    let document = read_document(path)?;
    // So that a fault that was there before is not laid on the new value
    toml::from_str::<Config>(&document.to_string())
        .with_context(|| format!("reading {}", path.display()))?;
    let mut refusal = None;
    for value in readings(text) {
        let mut changed = document.clone();
        changed
            .entry(section)
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .with_context(|| format!("{section} is not a section"))?
            .insert(key, Item::Value(value));
        match toml::from_str::<Config>(&changed.to_string()) {
            Ok(config) => {
                check(&config)?;
                return write_document(path, &changed);
            }
            Err(e) => refusal.get_or_insert_with(|| e.message().to_string()),
        };
    }
    bail!("{name} cannot be '{text}': {}", refusal.unwrap_or_default());
}

/// What `text` may stand for, the string first.
fn readings(text: &str) -> Vec<Value> {
    let parsed = text
        .parse::<Value>()
        .ok()
        .filter(|value| !value.is_str() && !value.is_datetime());
    let list = Value::Array(Array::from_iter([text]));
    [Some(Value::from(text)), parsed, Some(list)]
        .into_iter()
        .flatten()
        .collect()
}

/// Change the TOML file at `path` with `change`, which starts with an empty
/// document when there is no file. What it does not touch stays as it is.
pub fn edit(
    path: &Path,
    change: impl FnOnce(&mut DocumentMut) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut document = read_document(path)?;
    change(&mut document).with_context(|| format!("reading {}", path.display()))?;
    write_document(path, &document)
}

/// The TOML file at `path`, or an empty document when there is no file.
fn read_document(path: &Path) -> anyhow::Result<DocumentMut> {
    let reading = || format!("reading {}", path.display());
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(reading),
    };
    text.parse().with_context(reading)
}

fn write_document(path: &Path, document: &DocumentMut) -> anyhow::Result<()> {
    let writing = || format!("writing {}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(writing)?;
    }
    fs::write(path, document.to_string()).with_context(writing)
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
struct SiteConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl Config {
    /// The config at `path`. A missing file is an empty config.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("reading {}", path.display()))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// The name of this site: `name` under `[site]` when set, otherwise
    /// `user@hostname`.
    pub fn site(&self) -> anyhow::Result<String> {
        let name = match &self.site.name {
            Some(name) => name.clone(),
            None => default_site(env::var_os(USER).as_deref(), &gethostname::gethostname())
                .context("the user and host are not known: set name under [site] in the config")?,
        };
        check_site(&name).map_err(|reason| anyhow!(reason))?;
        Ok(name)
    }

    /// Every setting that has a value, set or by default, as a TOML table.
    pub fn effective(&self) -> anyhow::Result<toml::Table> {
        let mut config = self.clone();
        config.site.name = Some(self.site()?);
        match toml::Value::try_from(&config).context("listing the config")? {
            toml::Value::Table(table) => Ok(table),
            _ => unreachable!("a config serializes to a TOML table"),
        }
    }
}

/// The variable with the name of the user.
const USER: &str = if cfg!(windows) { "USERNAME" } else { "USER" };

fn default_site(user: Option<&OsStr>, hostname: &OsStr) -> Option<String> {
    let (user, hostname) = (user?.to_str()?, hostname.to_str()?);
    (!user.is_empty() && !hostname.is_empty()).then(|| format!("{user}@{hostname}"))
}

/// Where the config is: `config.toml` in the Gage home.
pub fn path() -> PathBuf {
    site::gage_home().join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> anyhow::Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        Config::load(&path)
    }

    #[test]
    fn the_configured_site_is_used_and_other_settings_are_ignored() {
        let config = load("[store]\npath = \"x\"\n[site]\nname = \"me@work\"\n").unwrap();
        assert_eq!(config.site().unwrap(), "me@work");
    }

    #[test]
    fn the_hub_section_is_saved_beside_what_the_file_has() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "# mine\n[site]\nname = \"me@work\"\n").unwrap();
        let mut hub = HubConfig {
            connector: true,
            ..HubConfig::default()
        };
        hub.save(&path).unwrap();
        let config = Config::load(&path).unwrap();
        assert!(config.hub.connector);
        assert_eq!(config.site().unwrap(), "me@work");
        assert!(fs::read_to_string(&path).unwrap().starts_with("# mine\n"));
        hub.connector = false;
        hub.save(&path).unwrap();
        assert!(!Config::load(&path).unwrap().hub.connector);
    }

    #[test]
    fn the_time_to_copy_since_is_saved_and_loads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let mut connect = ConnectConfig::default();
        connect.copy_since(time);
        connect.save(&path).unwrap();
        let since = Config::load(&path).unwrap().connect.since.unwrap();
        assert_eq!(SystemTime::from(since), time);
    }

    #[test]
    fn saved_choices_load_back_and_leave_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home/config.toml");
        let mut choices = ConnectConfig {
            sources: Sources::Named(vec!["claude".to_string(), "pi".to_string()]),
            since: Some(DateTime::parse_from_rfc3339("2026-11-28T09:30:00+01:00").unwrap()),
            ..ConnectConfig::default()
        };
        choices.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap().connect, choices);

        let rest = "# mine\n[site]\nname = \"work\" # not home\n";
        fs::write(&path, rest).unwrap();
        choices.save(&path).unwrap();
        choices.sources = Sources::Named(vec!["pi".to_string()]);
        choices.since = None;
        choices.include = vec!["~/oss".to_string()];
        choices.exclude = vec!["~/oss/x".to_string()];
        choices.projects = vec!["~/work".to_string()];
        choices.save(&path).unwrap();
        assert!(fs::read_to_string(&path).unwrap().starts_with(rest));
        let config = Config::load(&path).unwrap();
        assert_eq!(config.connect, choices);
        assert_eq!(config.site().unwrap(), "work");
    }

    #[test]
    fn a_setting_is_set_as_its_type_and_the_rest_of_the_file_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home/config.toml");
        let set = |name: &str, text: &str| set(&path, name, text, |_| Ok(()));
        set("site.name", "42").unwrap();
        set("connect.sources", "pi").unwrap();
        set("connect.include", "[\"~/a\", \"~/b\"]").unwrap();
        set("connect.since", "2026-11-28T09:30:00+01:00").unwrap();
        set("connect.scan_interval", "300").unwrap();
        set("source.mine", "claude:/srv/claude").unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.site().unwrap(), "42");
        assert_eq!(config.connect.sources.names(), ["pi"]);
        assert_eq!(config.connect.include, ["~/a", "~/b"]);
        assert!(config.connect.since.is_some());
        assert_eq!(config.connect.scan_interval, 300);
        assert_eq!(config.source["mine"], "claude:/srv/claude");

        let rest = "# mine\n[store]\npath = \"x\" # theirs\n";
        fs::write(&path, rest).unwrap();
        set("site.name", "work").unwrap();
        assert!(fs::read_to_string(&path).unwrap().starts_with(rest));
    }

    #[test]
    fn the_sources_are_all_or_those_in_a_list() {
        let sources = |line: &str| load(&format!("[connect]\n{line}\n")).map(|c| c.connect.sources);
        let named = |names: &[&str]| Sources::Named(names.iter().map(|n| n.to_string()).collect());
        assert_eq!(sources("").unwrap(), Sources::All);
        assert_eq!(sources("sources = \"all\"").unwrap(), Sources::All);
        assert_eq!(sources("sources = []").unwrap(), named(&[]));
        // A list holds names, also of a source called all
        assert_eq!(sources("sources = [\"all\"]").unwrap(), named(&["all"]));
        let error = format!("{:#}", sources("sources = \"pi\"").unwrap_err());
        assert!(error.contains("expected \"all\" or a list"), "{error}");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for (text, wanted) in [
            ("[]", named(&[])),
            ("pi", named(&["pi"])),
            ("all", Sources::All),
        ] {
            set(&path, "connect.sources", text, |_| Ok(())).unwrap();
            assert_eq!(Config::load(&path).unwrap().connect.sources, wanted);
        }
        let table = Config::load(&path).unwrap().effective().unwrap();
        assert_eq!(table["connect"]["sources"].as_str(), Some("all"));
    }

    #[test]
    fn a_setting_that_is_refused_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let set = |name: &str, text: &str| set(&path, name, text, |_| Ok(()));
        for (name, text) in [
            ("site.nmae", "work"),
            ("site", "work"),
            ("store.path", "x"),
            ("source.", "x"),
            ("connect.scan_interval", "often"),
            ("connect.since", "lately"),
        ] {
            let error = set(name, text).unwrap_err().to_string();
            assert!(error.contains(name), "{error}");
        }
        let refused = super::set(&path, "site.name", "work", |_| bail!("no"));
        assert!(refused.is_err());
        assert!(!path.exists());

        fs::write(&path, "[connect]\nsources = 3\n").unwrap();
        let error = format!("{:#}", set("site.name", "work").unwrap_err());
        assert!(error.starts_with("reading "), "{error}");
    }

    #[test]
    fn every_setting_with_a_value_is_listed() {
        let config = load("[site]\nname = \"work\"\n[connect]\nsources = [\"pi\"]\n").unwrap();
        let table = config.effective().unwrap();
        assert_eq!(table["site"]["name"].as_str(), Some("work"));
        assert_eq!(table["connect"]["sources"][0].as_str(), Some("pi"));
        assert!(table["connect"].get("since").is_none());
        assert_eq!(table["hub"]["connector"].as_bool(), Some(false));
        assert_eq!(table["hub"]["direct"].as_bool(), Some(true));
        let config = load("[hub]\nconnector = true\n").unwrap();
        assert!(config.hub.connector);
        // A hub listens at a port unless it is told not to.
        assert!(config.hub.direct);
        assert!(!load("[hub]\ndirect = false\n").unwrap().hub.direct);
    }

    #[test]
    fn the_default_site_is_user_at_hostname() {
        let site =
            |user: Option<&str>, host: &str| default_site(user.map(OsStr::new), host.as_ref());
        assert_eq!(site(Some("ada"), "box").unwrap(), "ada@box");
        assert_eq!(site(None, "box"), None);
        assert_eq!(site(Some(""), "box"), None);
    }

    #[test]
    fn a_site_that_is_not_one_line_is_refused() {
        for name in ["", " ", "a\\nb"] {
            let config = load(&format!("[site]\nname = \"{name}\"\n")).unwrap();
            assert!(config.site().is_err(), "{name:?}");
        }
    }

    #[test]
    fn every_directory_is_copied_unless_the_config_says_otherwise() {
        let config = load("[connect]\nsources = [\"pi\"]\n").unwrap();
        assert!(config.connect.include.is_empty() && config.connect.exclude.is_empty());

        let config =
            load("[connect]\ninclude = [\"~/oss\"]\nexclude = [\"~/oss/x\", \"/srv\"]\n").unwrap();
        assert_eq!(config.connect.include, ["~/oss"]);
        assert_eq!(config.connect.exclude, ["~/oss/x", "/srv"]);
    }

    #[test]
    fn a_missing_config_is_empty_and_a_broken_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load(&dir.path().join("none.toml")).unwrap();
        assert!(config.source.is_empty());
        assert!(load("[site").is_err());
    }
}
