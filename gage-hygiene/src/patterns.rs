//! A compiled set of regexes for known shapes of secrets, built from a
//! Betterleaks rule file, or a gitleaks one, which Betterleaks came from.
//! A rule carries a secret group, an entropy floor, keywords that
//! prefilter the text, and allowlists.
//!
//! Of a Betterleaks `filter`, only the entropy floor that it starts with
//! is read. What else a filter would discard is taken for a secret.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use std::sync::OnceLock;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, AhoCorasickKind};
use regex::Regex;
use serde::Deserialize;

pub struct Patterns {
    patterns: Vec<Pattern>,
    /// A pattern with keywords runs only on text that has one of them.
    keywords: Option<Keywords>,
}

impl Patterns {
    /// The patterns of a rule file, but for the rules named in `without`.
    /// A rule without a regex, or with a path condition, is left out,
    /// since no path is given to a rule. So is a rule that finds no secret
    /// of its own (`skipReport`): an id or a host that another rule takes
    /// as a part of its finding. The global allowlist is appended to every
    /// rule's.
    #[cfg(test)]
    pub fn from_rules(text: &str, without: &[&str]) -> Result<Self, RuleError> {
        Self::of(rule_patterns(text, true)?, without)
    }

    /// As [`Patterns::from_rules`], but the regex of a rule is made when
    /// the rule first runs, since making them all takes most of the time
    /// of making the set, and a text admits few rules. A regex that cannot
    /// be used is then not found here: this is for a rule file that a test
    /// reads with `from_rules`.
    pub fn from_tested_rules(text: &str, without: &[&str]) -> Result<Self, RuleError> {
        Self::of(rule_patterns(text, false)?, without)
    }

    fn of(mut patterns: Vec<Pattern>, without: &[&str]) -> Result<Self, RuleError> {
        patterns.retain(|p| !without.contains(&p.name.as_str()));
        let keywords = Keywords::new(&patterns);
        Ok(Self { patterns, keywords })
    }

    #[cfg(test)]
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.patterns.iter().map(|p| p.name.as_str())
    }

    /// Where each secret that the patterns find in `text` is.
    #[cfg(test)]
    pub fn secrets(&self, text: &str) -> Vec<Range<usize>> {
        let admitted = self.admitted(text);
        admitted.into_iter().flat_map(|p| p.find(text)).collect()
    }

    /// The patterns that may match `text`, which are those with one of
    /// their keywords in it.
    pub fn admitted(&self, text: &str) -> Vec<&Pattern> {
        match &self.keywords {
            Some(keywords) => keywords
                .candidates(text)
                .into_iter()
                .map(|i| {
                    self.patterns
                        .get(i)
                        .expect("keyword index came from patterns.len() at build time")
                })
                .collect(),
            None => self.patterns.iter().collect(),
        }
    }
}

/// A compiled matcher for a known shape of secret. The secret is the
/// configured capture group, else the first non-empty capture group, else
/// the whole match; a secret at or below the entropy floor or accepted by
/// an allowlist is not reported.
pub struct Pattern {
    pub name: String,
    /// The regex as it is written for the `regex` crate.
    source: String,
    /// Made when the pattern first runs, or with the pattern.
    regex: OnceLock<Regex>,
    secret_group: Option<usize>,
    entropy: Option<Entropy>,
    allowlists: Vec<Allowlist>,
    keywords: Vec<String>,
}

impl Pattern {
    /// Where the secrets that this pattern finds in `text` are.
    pub fn find(&self, text: &str) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let regex = self.regex.get_or_init(|| {
            Regex::new(&self.source).expect("a test should have found a regex that cannot be used")
        });
        for captures in regex.captures_iter(text) {
            let whole = captures.get(0).expect("group 0 is the match");
            let secret = match self.secret_group {
                Some(group) => captures.get(group),
                None => captures
                    .iter()
                    .skip(1)
                    .flatten()
                    .find(|m| !m.is_empty())
                    .or(Some(whole)),
            };
            let Some(secret) = secret.filter(|m| !m.is_empty()) else {
                continue;
            };
            if let Some(entropy) = self.entropy
                && entropy.is_below(secret.as_str())
            {
                continue;
            }
            let line = line_around(text, whole.start(), whole.end());
            if self
                .allowlists
                .iter()
                .any(|a| a.accepts(secret.as_str(), whole.as_str(), line))
            {
                continue;
            }
            found.push(secret.range());
        }
        found
    }
}

/// The entropy that a secret of a rule has at least.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Entropy {
    floor: f64,
    /// Whether a secret with the entropy of the floor is too low as well.
    at_floor: bool,
}

impl Entropy {
    fn is_below(self, secret: &str) -> bool {
        let entropy = shannon_entropy(secret);
        entropy < self.floor || self.at_floor && entropy == self.floor
    }

    /// The floor that a Betterleaks filter starts with, when it starts
    /// with one: `entropy(finding["secret"]) < 3.5`, or `<=`.
    fn of_filter(filter: &str) -> Option<Self> {
        let rest = filter
            .trim_start()
            .strip_prefix("entropy(finding[\"secret\"])")?
            .trim_start();
        let (rest, at_floor) = match rest.strip_prefix("<=") {
            Some(rest) => (rest, true),
            None => (rest.strip_prefix('<')?, false),
        };
        let rest = rest.trim_start();
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let floor = rest.get(..end)?.parse().ok()?;
        Some(Self { floor, at_floor })
    }
}

/// The Shannon entropy of `text` in bits per character.
fn shannon_entropy(text: &str) -> f64 {
    let mut counts: BTreeMap<char, usize> = BTreeMap::new();
    let mut total = 0usize;
    for c in text.chars() {
        *counts.entry(c).or_insert(0) += 1;
        total += 1;
    }
    if total == 0 {
        return 0.0;
    }
    let total = total as f64;
    counts
        .values()
        .map(|&n| {
            let p = n as f64 / total;
            -p * p.log2()
        })
        .sum()
}

/// The line of `text` containing the span `start..end`.
fn line_around(text: &str, start: usize, end: usize) -> &str {
    let (before, rest) = text.split_at(start);
    let (_, after) = text.split_at(end);
    let from = before.rfind('\n').map_or(0, |i| i + 1);
    let to = after.find('\n').map_or(text.len(), |i| end + i);
    text.get(from..to).unwrap_or(rest)
}

/// A gitleaks allowlist: a finding it accepts is not a secret. Under
/// `OR`, any listed regex or stopword hit accepts; under `AND`, every
/// listed criterion must hit, and a path criterion never hits because
/// no path is given to a rule.
struct Allowlist {
    target: Target,
    regexes: Vec<Regex>,
    stopwords: Vec<String>,
    all_of: bool,
    has_paths: bool,
}

/// What an allowlist regex is matched against.
#[derive(Clone, Copy)]
enum Target {
    Secret,
    Match,
    Line,
}

impl Allowlist {
    fn accepts(&self, secret: &str, matched: &str, line: &str) -> bool {
        let target = match self.target {
            Target::Secret => secret,
            Target::Match => matched,
            Target::Line => line,
        };
        let regex_hit = self.regexes.iter().any(|r| r.is_match(target));
        let lower = secret.to_lowercase();
        let stopword_hit = self.stopwords.iter().any(|w| lower.contains(w.as_str()));
        if self.all_of {
            !self.has_paths
                && (self.regexes.is_empty() || regex_hit)
                && (self.stopwords.is_empty() || stopword_hit)
                && (!self.regexes.is_empty() || !self.stopwords.is_empty())
        } else {
            regex_hit || stopword_hit
        }
    }
}

/// The keyword prefilter over a set's patterns: one automaton over
/// every keyword, and the patterns each keyword admits.
struct Keywords {
    automaton: AhoCorasick,
    /// Indexed by automaton pattern id: the patterns that list the keyword
    admits: Vec<Vec<usize>>,
    /// The patterns with no keywords, which always run
    always: Vec<usize>,
}

impl Keywords {
    fn new(patterns: &[Pattern]) -> Option<Self> {
        if patterns.iter().all(|p| p.keywords.is_empty()) {
            return None;
        }
        let mut by_keyword: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut always = Vec::new();
        for (i, pattern) in patterns.iter().enumerate() {
            if pattern.keywords.is_empty() {
                always.push(i);
            }
            for keyword in &pattern.keywords {
                by_keyword
                    .entry(keyword.to_lowercase())
                    .or_default()
                    .push(i);
            }
        }
        let (keywords, admits): (Vec<String>, Vec<Vec<usize>>) = by_keyword.into_iter().unzip();
        // Every byte of a file is read here, so the search is the
        // kind that takes one step for a byte. It is not the kind that is
        // chosen for this many keywords, since it takes more memory.
        let automaton = AhoCorasickBuilder::new()
            .kind(Some(AhoCorasickKind::DFA))
            .ascii_case_insensitive(true)
            .build(&keywords)
            .expect("the keywords of a rule are short literals");
        Some(Self {
            automaton,
            admits,
            always,
        })
    }

    /// The indexes of the patterns that may match `text`.
    fn candidates(&self, text: &str) -> BTreeSet<usize> {
        let mut set: BTreeSet<usize> = self.always.iter().copied().collect();
        for hit in self.automaton.find_overlapping_iter(text) {
            set.extend(
                self.admits
                    .get(hit.pattern().as_usize())
                    .expect("automaton pattern ids index admits one to one"),
            );
        }
        set
    }
}

/// The rule file, as far as the set reads it.
#[derive(Deserialize)]
struct GitleaksConfig {
    #[serde(default)]
    allowlist: Option<GitleaksAllowlist>,
    rules: Vec<GitleaksRule>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitleaksRule {
    id: String,
    regex: Option<String>,
    /// `valueGroup` is what Betterleaks calls it.
    #[serde(alias = "valueGroup")]
    secret_group: Option<usize>,
    entropy: Option<f64>,
    filter: Option<String>,
    #[serde(default)]
    skip_report: bool,
    #[serde(default)]
    keywords: Vec<String>,
    path: Option<String>,
    #[serde(default)]
    allowlists: Vec<GitleaksAllowlist>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitleaksAllowlist {
    regex_target: Option<String>,
    #[serde(default)]
    regexes: Vec<String>,
    #[serde(default)]
    stopwords: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
    condition: Option<String>,
}

/// A rule of a rule file that this build cannot use.
#[derive(Debug)]
pub struct RuleError {
    pub rule: String,
    pub message: String,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rule {}: {}", self.rule, self.message)
    }
}

impl std::error::Error for RuleError {}

/// The patterns of a rule file. With `made`, the regex of each is made
/// here, which finds one that cannot be used.
fn rule_patterns(text: &str, made: bool) -> Result<Vec<Pattern>, RuleError> {
    let config: GitleaksConfig = toml::from_str(text).map_err(|e| RuleError {
        rule: "<file>".to_string(),
        message: e.to_string(),
    })?;
    let global = config
        .allowlist
        .map(|a| compile_allowlist("<global>", &a))
        .transpose()?;
    let mut patterns = Vec::new();
    for rule in config.rules {
        let Some(regex) = rule.regex else {
            continue;
        };
        if rule.path.is_some() || rule.skip_report {
            continue;
        }
        let fail = |message: String| RuleError {
            rule: rule.id.clone(),
            message,
        };
        let source = port_go_regex(&regex);
        let regex = OnceLock::new();
        if made {
            let made = Regex::new(&source).map_err(|e| fail(e.to_string()))?;
            if let Some(group) = rule.secret_group
                && group >= made.captures_len()
            {
                return Err(fail(format!("secretGroup {group} is not a capture group")));
            }
            regex.get_or_init(|| made);
        }
        let mut allowlists = rule
            .allowlists
            .iter()
            .map(|a| compile_allowlist(&rule.id, a))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(global) = &global {
            allowlists.push(Allowlist {
                target: global.target,
                regexes: global.regexes.clone(),
                stopwords: global.stopwords.clone(),
                all_of: global.all_of,
                has_paths: global.has_paths,
            });
        }
        patterns.push(Pattern {
            name: rule.id,
            source,
            regex,
            secret_group: rule.secret_group,
            entropy: rule
                .entropy
                .map(|floor| Entropy {
                    floor,
                    at_floor: true,
                })
                .or_else(|| rule.filter.as_deref().and_then(Entropy::of_filter)),
            allowlists,
            keywords: rule.keywords,
        });
    }
    Ok(patterns)
}

fn compile_allowlist(rule: &str, a: &GitleaksAllowlist) -> Result<Allowlist, RuleError> {
    let fail = |message: String| RuleError {
        rule: rule.to_string(),
        message,
    };
    let target = match a.regex_target.as_deref() {
        None | Some("secret") => Target::Secret,
        Some("match") => Target::Match,
        Some("line") => Target::Line,
        Some(other) => return Err(fail(format!("unknown regexTarget {other:?}"))),
    };
    let all_of = match a.condition.as_deref() {
        None | Some("OR") => false,
        Some("AND") => true,
        Some(other) => return Err(fail(format!("unknown condition {other:?}"))),
    };
    let regexes = a
        .regexes
        .iter()
        .map(|r| Regex::new(&port_go_regex(r)).map_err(|e| fail(format!("allowlist: {e}"))))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Allowlist {
        target,
        regexes,
        stopwords: a.stopwords.iter().map(|w| w.to_lowercase()).collect(),
        all_of,
        has_paths: !a.paths.is_empty(),
    })
}

/// A regex of a rule file ported from Go's RE2 syntax to the `regex` crate's.
/// Go takes a brace that opens no repetition and a bracket inside a
/// class as literals; the crate rejects the first and nests the second.
/// Go's `\w`, `\d`, `\s`, and `\b` are ASCII; the crate's are Unicode,
/// and a Unicode class under a wide repetition exceeds the compiled
/// size limit.
fn port_go_regex(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut rest: &[char] = &chars;
    let mut in_class = false;
    while let Some((&c, tail)) = rest.split_first() {
        if c == '\\'
            && let Some((&next, after)) = tail.split_first()
        {
            let ported = match (in_class, next) {
                (false, 'w') => Some("(?-u:\\w)"),
                (false, 'd') => Some("(?-u:\\d)"),
                (false, 's') => Some("(?-u:\\s)"),
                (false, 'b') => Some("(?-u:\\b)"),
                (false, 'B') => Some("(?-u:\\B)"),
                (true, 'w') => Some("0-9A-Za-z_"),
                (true, 'd') => Some("0-9"),
                (true, 's') => Some("\\t\\n\\x0B\\x0C\\r "),
                _ => None,
            };
            match ported {
                Some(text) => out.push_str(text),
                None => {
                    out.push(c);
                    out.push(next);
                }
            }
            rest = after;
            continue;
        }
        if in_class {
            match c {
                ']' => {
                    in_class = false;
                    out.push(c);
                }
                '[' if tail.first() == Some(&':') => {
                    // A POSIX class, copied through its closing ":]"
                    let close = rest
                        .windows(2)
                        .position(|w| w == [':', ']'])
                        .expect("a POSIX class closes");
                    let (class, after) = rest.split_at(close + 2);
                    out.extend(class);
                    rest = after;
                    continue;
                }
                '[' => out.push_str("\\["),
                '&' | '-' | '~' if tail.first() == Some(&c) && out.ends_with(c) => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
            rest = tail;
            continue;
        }
        match c {
            '[' => {
                in_class = true;
                out.push(c);
                // A leading "^" and then a leading "]" are part of the class
                let mut tail = tail;
                if let Some((&'^', after)) = tail.split_first() {
                    out.push('^');
                    tail = after;
                }
                if let Some((&']', after)) = tail.split_first() {
                    out.push_str("\\]");
                    tail = after;
                }
                rest = tail;
                continue;
            }
            '{' => match repetition_len(rest) {
                Some(len) => {
                    let (repetition, after) = rest.split_at(len);
                    out.extend(repetition);
                    rest = after;
                    continue;
                }
                None => out.push_str("\\{"),
            },
            '}' => out.push_str("\\}"),
            _ => out.push(c),
        }
        rest = tail;
    }
    out
}

/// The length of the repetition `{n}`, `{n,}`, or `{n,m}` that opens
/// `chars`, when one does.
fn repetition_len(chars: &[char]) -> Option<usize> {
    let mut i = 1;
    let digits = |i: &mut usize| {
        let start = *i;
        while chars.get(*i).is_some_and(char::is_ascii_digit) {
            *i += 1;
        }
        *i > start
    };
    if !digits(&mut i) {
        return None;
    }
    if chars.get(i) == Some(&',') {
        i += 1;
        digits(&mut i);
    }
    (chars.get(i) == Some(&'}')).then_some(i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entropy_floor_is_read_from_the_start_of_a_filter() {
        let floor = |filter| Entropy::of_filter(filter).map(|e| (e.floor, e.at_floor));
        assert_eq!(
            floor("entropy(finding[\"secret\"]) < 3.5\n"),
            Some((3.5, false))
        );
        assert_eq!(
            floor("entropy(finding[\"secret\"]) <= 3\n|| tokenRatio(finding[\"secret\"]) >= 0.4"),
            Some((3.0, true))
        );
        assert_eq!(floor("containsAny(finding[\"secret\"], [\"a\"])"), None);
        assert_eq!(floor("entropy(finding[\"match\"]) < 3.5"), None);
    }

    #[test]
    fn a_rule_takes_its_group_and_floor_from_either_kind_of_file() {
        let rules = r#"
[[rules]]
id = "old"
regex = '''(old)-([a-z0-9]{8})'''
secretGroup = 2
entropy = 2.0

[[rules]]
id = "new"
regex = '''(new)-([a-z0-9]{8})'''
valueGroup = 2
filter = '''entropy(finding["secret"]) <= 2.0'''

[[rules]]
id = "part"
regex = '''part-[a-z0-9]{8}'''
skipReport = true
"#;
        let patterns = Patterns::from_rules(rules, &[]).unwrap();
        assert_eq!(patterns.names().collect::<Vec<_>>(), ["old", "new"]);
        let text = "old-a1b2c3d4 new-a1b2c3d4 old-aaaabbbb new-aaaabbbb part-a1b2c3d4";
        assert_eq!(patterns.secrets(text), [4..12, 17..25]);
    }
}
