//! An error that says what to do about it.

use crate::push;

/// An error with guidance on what to do about it. The message is the last
/// part of the one line that reports the error, after the command and any
/// context: it starts in lower case and has no period. The guidance is
/// printed below that line, after a blank line.
#[derive(Debug)]
pub struct Guided {
    message: String,
    /// A sentence that starts with a verb, ends with a period, and has any
    /// command in single quotes.
    pub guidance: String,
}

impl std::fmt::Display for Guided {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Guided {}

/// An error that says `message`, with `guidance` below it.
pub fn guided(message: impl Into<String>, guidance: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Guided {
        message: message.into(),
        guidance: guidance.into(),
    })
}

/// The guidance of `error`, or of what caused it.
pub fn guidance(error: &anyhow::Error) -> Option<&str> {
    error.chain().find_map(|cause| {
        let guided = cause.downcast_ref::<Guided>();
        let guidance = guided.map(|guided| guided.guidance.as_str());
        guidance.or_else(|| cause.downcast_ref::<push::Error>()?.guidance())
    })
}

#[cfg(test)]
mod tests {
    use anyhow::Context;

    use super::*;

    #[test]
    fn guidance_stays_with_an_error_that_is_given_context() {
        let error = Err::<(), _>(guided("--source required", "Use --source to name one"))
            .context("gage session list")
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "gage session list: --source required");
        assert_eq!(guidance(&error), Some("Use --source to name one"));
        assert_eq!(guidance(&anyhow::anyhow!("plain")), None);

        let deleted = anyhow::Error::new(push::Error::Deleted).context("pushing a session");
        assert!(guidance(&deleted).is_some_and(|g| g.contains("'gage connector resume'")));
    }
}
