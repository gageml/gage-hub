//! Finding secrets in text.
//!
//! The rules are those of Betterleaks, in `betterleaks.toml` as
//! Betterleaks publishes it (`config/betterleaks.toml` of a release). To
//! take a later set of rules, replace that file. `betterleaks.LICENSE` is
//! the license that they are published under.

use std::ops::Range;
use std::sync::LazyLock;

use crate::patterns::Patterns;

/// Rules that are not used. Each takes a value near a word such as `key`,
/// `token`, `user`, or `password` for a secret, whatever its shape, and most
/// of those are not secrets.
const LEFT_OUT: &[&str] = &["generic-api-key", "generic-username", "generic-password"];

/// The rules, as Betterleaks publishes them.
const RULE_FILE: &str = include_str!("betterleaks.toml");

static RULES: LazyLock<Patterns> = LazyLock::new(|| {
    Patterns::from_tested_rules(RULE_FILE, LEFT_OUT)
        .expect("a test should have found a rule that cannot be used")
});

/// A secret that was found in a text.
#[derive(Debug, PartialEq)]
pub struct Secret {
    /// The name of the rule that found it.
    pub rule: &'static str,
    /// Where it is in the text.
    pub at: Range<usize>,
}

/// Each secret in `text`, which is read as it is written, in the order
/// they are in.
pub fn secrets(text: &str) -> Vec<Secret> {
    let mut secrets: Vec<Secret> = Vec::new();
    for pattern in RULES.admitted(text) {
        let found = pattern.find(text).into_iter();
        secrets.extend(found.map(|at| Secret {
            rule: &pattern.name,
            at,
        }));
    }
    secrets.sort_by_key(|secret| (secret.at.start, secret.at.end));
    secrets
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made here of parts, so that no scanner takes this file to have a
    /// secret. None of these was ever a credential.
    fn anthropic_key() -> String {
        ["sk-ant-", "api03-FAKE-KEY-NOT-REAL-FAKE-KEY-NOT-REAL-FAKE-KEY-NOT-REAL-FAKE-KEY-NOT-REAL-THIS-KEY-IS-FAKE-FAKE", "AA"].concat()
    }

    fn aws_key() -> String {
        ["AKIA", "NOTAREALKEYXFAKE"].concat()
    }

    #[test]
    fn the_secrets_of_a_text_are_told_with_their_rules_in_order() {
        let (aws, key) = (aws_key(), anthropic_key());
        let text = format!("let a = \"{key}\";\nlet b = \"{aws}\";\nlet c = \"plain\";\n");
        let found = secrets(&text);
        let rules: Vec<&str> = found.iter().map(|s| s.rule).collect();
        assert_eq!(rules, ["anthropic-api-key", "aws-access-token"]);
        assert_eq!(text.get(found[0].at.clone()), Some(key.as_str()));
        assert_eq!(text.get(found[1].at.clone()), Some(aws.as_str()));
        assert!(secrets("let c = \"plain\";\n").is_empty());
    }

    #[test]
    fn every_rule_can_be_used_and_the_generic_ones_are_left_out() {
        // The regex of each rule is made here, and by its first use elsewhere
        let rules = Patterns::from_rules(RULE_FILE, LEFT_OUT).unwrap();
        let names: Vec<&str> = rules.names().collect();
        assert_eq!(names, RULES.names().collect::<Vec<_>>());
        assert!(names.len() > 400, "{}", names.len());
        assert!(names.contains(&"anthropic-api-key"));
        assert!(names.contains(&"generic-credential-uri"));
        for generic in LEFT_OUT {
            assert!(!names.contains(generic), "{generic}");
        }
    }
}
