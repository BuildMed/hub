//! The versions a product comes in, and which of them this player can install
//! (`docs/decisions.md`, 2026-12-30).
//!
//! One version of a product is installed at a time. Switching installs the
//! other one into the same product folder, reusing the files they share, and
//! collects the old build as an update would. What the player made lives
//! outside the build (ADR 0004), so a switch keeps it.

use hub_engine::id::Channel;
use hub_engine::licences::Licence;
use serde::{Deserialize, Serialize};

/// "Release" and "Development", as the player sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    Release,
    Development,
}

impl Version {
    pub fn channel(self) -> Channel {
        match self {
            Self::Release => Channel::release(),
            Self::Development => Channel::development(),
        }
    }

    pub fn of(channel: &Channel) -> Option<Self> {
        [Self::Release, Self::Development]
            .into_iter()
            .find(|v| v.channel() == *channel)
    }
}

/// Whether a version can be installed, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    /// The product has no such version yet, for anyone.
    NotYet,
    /// This player's licence doesn't include it.
    NotIncluded,
    /// This player has no current licence for the product.
    NoLicence,
    /// Their licences haven't been read yet.
    Unchecked,
}

impl Availability {
    /// Whether `licences` covers `version` of `product` at `now`. `None` is
    /// a list that hasn't been read.
    pub fn licensed(
        licences: Option<&[Licence]>,
        product: &str,
        version: Version,
        now: i64,
    ) -> Self {
        let Some(licences) = licences else {
            return Self::Unchecked;
        };
        match licences
            .iter()
            .find(|l| l.product == product && l.is_current(now))
        {
            None => Self::NoLicence,
            Some(licence) if version == Version::Development && !licence.development => {
                Self::NotIncluded
            }
            Some(_) => Self::Available,
        }
    }
}

/// Every version of one product, for the webview's picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Versions {
    pub release: Availability,
    pub development: Availability,
}

impl Versions {
    pub fn get(&self, version: Version) -> Availability {
        match version {
            Version::Release => self.release,
            Version::Development => self.development,
        }
    }

    /// The version to offer a player who has neither: Release once it
    /// exists, Development until then.
    pub fn default_version(&self) -> Version {
        if self.release == Availability::NotYet {
            Version::Development
        } else {
            Version::Release
        }
    }
}

/// The version installed, from the build's own record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledVersion {
    pub version: Version,
    /// The build's version text, such as `1.0.0`.
    pub label: String,
}
