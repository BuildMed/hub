//! Development reports: what MedSim's Development version writes down about a
//! crash, the computer and a run, for the hub to send if the player said yes.
//!
//! MedSim has no network code. It writes each report as a file into a folder
//! of this user's ([`outbox`]), and the hub checks it, rebuilds it from its
//! own types and sends it. Nothing is written or sent without a yes:
//!
//! - On a yes the hub makes a **ticket**, a random ID, and puts it in the
//!   folder. MedSim reads it once at its start and copies it into all it
//!   writes. Without one it writes no reports.
//! - Only a report with the ticket of now is sent, and only as the account that
//!   the ticket was given to. A no, a sign-out or another account ends it, so
//!   what was written before never goes out under a later yes or as somebody
//!   else's. No clock is involved.

mod answer;
mod outbox;
mod report;
mod sender;
// The trust store's tests on Windows have it too.
#[cfg(test)]
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/common/temp.rs"]
pub(crate) mod temp;

use std::fmt;

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

pub use answer::{Reports, WORDING};
pub use outbox::{MAX_REPORT, Outbox};
pub use report::{Report, Verdict, judge};
pub use sender::Sender;

/// A random ID in its usual form: 32 lowercase hex digits in five groups.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Uuid(String);

impl Uuid {
    /// Version 4 (RFC 9562, section 5.4), from the system's generator. `None`
    /// if that fails.
    pub fn random() -> Option<Self> {
        let mut bytes = [0; 16];
        SystemRandom::new().fill(&mut bytes).ok()?;
        bytes[6] = bytes[6] & 0x0f | 0x40;
        bytes[8] = bytes[8] & 0x3f | 0x80;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Some(Self(format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        )))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let groups = text.split('-').map(str::len);
        let digits = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-');
        (groups.eq([8, 4, 4, 4, 12]) && text.bytes().all(digits)).then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Uuid {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text).ok_or("not a lowercase UUID")
    }
}

impl From<Uuid> for String {
    fn from(id: Uuid) -> Self {
        id.0
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_ids_are_version_4_and_differ() {
        let (a, b) = (Uuid::random().unwrap(), Uuid::random().unwrap());
        assert_ne!(a, b);
        for id in [a, b] {
            assert_eq!(Uuid::parse(id.as_str()), Some(id.clone()));
            assert_eq!(&id.as_str()[14..15], "4");
            assert!(matches!(&id.as_str()[19..20], "8" | "9" | "a" | "b"));
        }
    }

    #[test]
    fn only_the_usual_lowercase_form_is_an_id() {
        let good = "0f8fad5b-d9cb-469f-a165-70867728950e";
        assert!(Uuid::parse(good).is_some());
        for bad in [
            "",
            "0F8FAD5B-D9CB-469F-A165-70867728950E",
            "{0f8fad5b-d9cb-469f-a165-70867728950e}",
            "0f8fad5bd9cb469fa16570867728950e",
            "0f8fad5b-d9cb-469f-a165-70867728950",
            "0f8fad5b-d9cb-469f-a165-70867728950g",
            "0f8fad5b-d9cb-469f-a165-7086772895-e",
            "0f8fad5b-d9cb-469f-a165-70867728950e\n",
            "0f8fad5b/d9cb-469f-a165-70867728950e",
        ] {
            assert_eq!(Uuid::parse(bad), None, "{bad:?}");
        }
    }
}
