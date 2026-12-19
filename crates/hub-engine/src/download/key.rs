//! The tester key (ADR 0003, "Download access"): a secret that only the
//! engine holds, sent only to the configured Worker origin.

use std::fmt;

use thiserror::Error;

/// Every tester key starts with this (`worker/README.md`, "Tester keys").
const PREFIX: &str = "bmhub_tk_";
/// 32 random bytes in unpadded base64url.
const BODY_LEN: usize = 43;

/// A tester key in the Worker's format. Its `Debug` output is redacted, it
/// has no `Display`, and nothing in the engine writes it anywhere but the
/// `Authorization` header of a request to the configured Worker origin.
/// Storing it (the OS credential store) is #14's job; this is what #14 hands
/// the engine.
#[derive(Clone, PartialEq, Eq)]
pub struct TesterKey(Box<str>);

/// The text isn't a tester key. It never repeats the text it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("that isn't a BuildMed tester key")]
pub struct InvalidTesterKey;

impl TesterKey {
    pub fn parse(raw: String) -> Result<Self, InvalidTesterKey> {
        let body = raw.strip_prefix(PREFIX).ok_or(InvalidTesterKey)?;
        let base64url = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        if body.len() != BODY_LEN || !body.bytes().all(base64url) {
            return Err(InvalidTesterKey);
        }
        Ok(Self(raw.into_boxed_str()))
    }

    /// The key itself, for the request header only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for TesterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TesterKey(<redacted>)")
    }
}
