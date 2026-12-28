//! The encoding of the content a client sends.

use std::borrow::Cow;
use std::io::Read;

use axum::http::{HeaderMap, HeaderValue, header};

use crate::sessions::Error;

/// Says in a response that content may be sent compressed. A client has to
/// see this first, because a server that does not know of encodings stores
/// what it gets as it is.
pub const ACCEPTED: [(header::HeaderName, HeaderValue); 1] =
    [(header::ACCEPT_ENCODING, HeaderValue::from_static("zstd"))];

/// The longest distance a frame may refer back, as a power of 2. The decoder
/// allocates this much when a frame asks for it. It is 8 MB, the most that
/// RFC 9659 lets a sender use.
const WINDOW_LOG_MAX: u32 = 23;

/// How the body of a request is encoded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Encoding {
    Identity,
    Zstd,
}

impl Encoding {
    /// The encoding `headers` name, or `None` when it is not a known one.
    pub fn of(headers: &HeaderMap) -> Option<Self> {
        let mut names = headers.get_all(header::CONTENT_ENCODING).iter();
        match (names.next(), names.next()) {
            (None, _) => Some(Self::Identity),
            (Some(name), None) if name.as_bytes().eq_ignore_ascii_case(b"zstd") => Some(Self::Zstd),
            _ => None,
        }
    }

    /// What `body` holds, which may be no longer than `limit`.
    pub fn decode(self, body: &[u8], limit: usize) -> Result<Cow<'_, [u8]>, Error> {
        if self == Self::Identity {
            return Ok(Cow::Borrowed(body));
        }
        let invalid = |e| Error::Invalid(format!("the content is not valid zstd: {e}"));
        let mut decoder = zstd::Decoder::with_buffer(body)?;
        decoder.window_log_max(WINDOW_LOG_MAX)?;
        let mut content = Vec::new();
        decoder
            .take(limit as u64 + 1)
            .read_to_end(&mut content)
            .map_err(invalid)?;
        if content.len() > limit {
            return Err(Error::TooLarge);
        }
        Ok(Cow::Owned(content))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn content_is_decoded_up_to_the_limit() {
        let body = zstd::encode_all(&[b'a'; 1000][..], 3).unwrap();
        assert!(body.len() < 100);
        assert_eq!(
            Encoding::Zstd.decode(&body, 1000).unwrap(),
            &[b'a'; 1000][..]
        );
        assert!(matches!(
            Encoding::Zstd.decode(&body, 999),
            Err(Error::TooLarge)
        ));
        assert_eq!(Encoding::Identity.decode(&body, 1).unwrap(), &body[..]);
    }

    #[test]
    fn content_that_is_damaged_or_cut_off_is_refused() {
        let body = zstd::encode_all(&b"0123456789"[..], 3).unwrap();
        let (_, cut_off) = body.split_last().unwrap();
        for body in [cut_off, b"0123456789"] {
            let result = Encoding::Zstd.decode(body, 100);
            assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
        }
    }

    #[test]
    fn a_frame_cannot_ask_for_a_large_window() {
        let encode = |window_log| {
            let mut encoder = zstd::Encoder::new(Vec::new(), 3).unwrap();
            encoder.window_log(window_log).unwrap();
            encoder.write_all(b"0123456789").unwrap();
            // The size is not known at the first flush, so the frame has the
            // window that was asked for.
            encoder.flush().unwrap();
            encoder.finish().unwrap()
        };
        assert!(Encoding::Zstd.decode(&encode(WINDOW_LOG_MAX), 100).is_ok());
        let body = encode(WINDOW_LOG_MAX + 1);
        let result = Encoding::Zstd.decode(&body, 100);
        assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
    }

    #[test]
    fn only_one_known_encoding_is_accepted() {
        let of = |names: &[&'static str]| {
            let mut headers = HeaderMap::new();
            for name in names {
                headers.append(header::CONTENT_ENCODING, HeaderValue::from_static(name));
            }
            Encoding::of(&headers)
        };
        assert_eq!(of(&[]), Some(Encoding::Identity));
        assert_eq!(of(&["zstd"]), Some(Encoding::Zstd));
        assert_eq!(of(&["ZSTD"]), Some(Encoding::Zstd));
        assert_eq!(of(&["gzip"]), None);
        assert_eq!(of(&["zstd, zstd"]), None);
        assert_eq!(of(&["zstd", "gzip"]), None);
    }
}
