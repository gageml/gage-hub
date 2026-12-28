//! Ids of sessions, and of what the server makes itself.
//!
//! A session has the id its agent gave it, as its collector tells it. The
//! server takes that as it is and reads nothing from it.

use uuid::Uuid;

/// Crockford base32 alphabet (lowercase). No I, L, O, U.
const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

const MAX_LEN: usize = 200;

/// Refuse a session id or type that cannot be the name of a directory. The
/// error is the reason.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_LEN || name.starts_with('.') || name.contains(is_other) {
        return Err(format!(
            "{name:?} is not a session id or type: those have letters, digits, '.', '_', and \
             '-', do not start with '.', and have at most {MAX_LEN} characters"
        ));
    }
    Ok(())
}

/// `text` with a `-` for each character that an id cannot have.
pub fn clean(text: &str) -> String {
    text.replace(is_other, "-")
}

fn is_other(c: char) -> bool {
    !(c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// The id as it is shown where space is short: the first part of a UUID,
/// and any other id in full, since its start may be the same for many.
pub fn short(id: &str) -> &str {
    match id.split_once('-') {
        Some((first, _)) if is_uuid(id) => first,
        _ => id,
    }
}

/// An id that [`new_id`] made as it is shown to a person. This much of it is
/// enough to tell it from the others of a user.
pub fn short_new(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// Whether `text` is a UUID in its hyphenated form.
pub fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::try_parse(text).is_ok()
}

/// A new random id.
pub fn new_id() -> String {
    encode(Uuid::new_v4())
}

/// A new random UUID in its hyphenated form, as Claude Code takes for a session.
pub fn new_uuid() -> String {
    Uuid::new_v4().to_string()
}

/// 26 characters of 5 bits. The top two of the 130 bits are zero.
fn encode(uuid: Uuid) -> String {
    let n = uuid.as_u128();
    (0..26)
        .rev()
        .filter_map(|i| CROCKFORD.get(((n >> (5 * i)) & 0x1f) as usize))
        .map(|b| char::from(*b))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    #[test]
    fn a_name_cannot_lead_out_of_its_directory() {
        for name in [UUID, "ses_0a1b2c3d4e5ffAbCdEfGhIjKlM", "review-2026.1"] {
            assert_eq!(check_name(name), Ok(()));
        }
        for name in ["", "..", ".x", "a/b", "a b", "é", &"a".repeat(201)] {
            assert!(check_name(name).is_err(), "{name}");
        }
        assert_eq!(clean("a/b c"), "a-b-c");
    }

    #[test]
    fn only_a_uuid_is_shortened() {
        assert_eq!(short(UUID), "0a1b2c3d");
        for id in ["ses_0a1b2c3d4e5ffAbCdEfGhIjKlM", "review-2026"] {
            assert_eq!(short(id), id);
        }
    }

    #[test]
    fn a_new_id_is_26_characters() {
        assert_eq!(new_id().len(), 26);
        assert_ne!(new_id(), new_id());
    }
}
