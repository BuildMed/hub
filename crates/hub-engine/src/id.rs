//! Identifiers that become folder names or are compared byte for byte.

use thiserror::Error;

use crate::path::{PathError, RelativePath};

/// The longest ID, in bytes.
pub const MAX_ID_LEN: usize = 64;

/// Why a product ID, build ID or channel was refused. Kept apart from
/// [`PathError`] so code that matches errors can tell a bad ID from a bad
/// path (#50).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum IdError {
    /// The ID fails a path rule, which every ID must pass first.
    #[error(transparent)]
    Path(#[from] PathError),
    #[error(
        "the ID may hold only `a`-`z`, `0`-`9`, `-`, `_` and `.`, and must start with a letter or digit"
    )]
    Character,
    #[error("the ID is longer than {MAX_ID_LEN} bytes")]
    TooLong,
}

/// Checks an ID that becomes one folder name: every ADR 0002 path rule first,
/// then a narrow alphabet (`a`-`z`, `0`-`9`, `-`, `_`, `.`, starting with a
/// letter or digit), so two IDs never differ only by case or normalisation.
fn parse_id(raw: &str) -> Result<String, IdError> {
    let path = RelativePath::parse(raw)?;
    if path.segments().count() != 1 {
        return Err(IdError::Character);
    }
    let mut bytes = raw.bytes();
    let first_ok = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = bytes
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    if !(first_ok && rest_ok) {
        return Err(IdError::Character);
    }
    if raw.len() > MAX_ID_LEN {
        return Err(IdError::TooLong);
    }
    Ok(raw.to_owned())
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Checks `raw` against the path rules and the ID alphabet.
            pub fn parse(raw: &str) -> Result<Self, IdError> {
                parse_id(raw).map(Self)
            }

            /// The ID as written.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(
    /// A product's ID, which names its folder in the Library (ADR 0004).
    ProductId
);
id_type!(
    /// An immutable build's ID, which names `builds\<buildId>\` (ADR 0004).
    BuildId
);
id_type!(
    /// A release channel. The hub offers two, [`Channel::release`] and
    /// [`Channel::development`] (`docs/decisions.md`, 2026-12-30); records may
    /// name any.
    Channel
);

impl Channel {
    /// `stable`: the versions players see as "Release".
    pub fn release() -> Self {
        Self("stable".into())
    }

    /// `development`: unfinished builds, for licences that include them.
    pub fn development() -> Self {
        Self("development".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_ids_are_lowercase_folder_names() {
        assert_eq!(
            ProductId::parse("hub-test-app").unwrap().as_str(),
            "hub-test-app"
        );
        assert_eq!(ProductId::parse("medsim").unwrap().as_str(), "medsim");
        assert_eq!(ProductId::parse("MedSim"), Err(IdError::Character));
        assert_eq!(ProductId::parse("-medsim"), Err(IdError::Character));
        assert_eq!(ProductId::parse("med sim"), Err(IdError::Character));
        assert_eq!(ProductId::parse(&"a".repeat(65)), Err(IdError::TooLong));
    }

    #[test]
    fn product_ids_pass_the_path_rules() {
        let path = |e| Err(IdError::Path(e));
        assert_eq!(ProductId::parse(""), path(PathError::Empty));
        assert_eq!(ProductId::parse(".."), path(PathError::ParentSegment));
        assert_eq!(ProductId::parse("con"), path(PathError::ReservedName));
        assert_eq!(ProductId::parse("nul.app"), path(PathError::ReservedName));
        assert_eq!(
            ProductId::parse("medsim."),
            path(PathError::TrailingDotOrSpace)
        );
        assert_eq!(ProductId::parse("c:medsim"), path(PathError::Drive));
        assert_eq!(ProductId::parse("a/b"), Err(IdError::Character));
        assert_eq!(ProductId::parse("ab:c"), path(PathError::Colon));
    }

    #[test]
    fn build_ids_pass_the_same_rules() {
        assert_eq!(
            BuildId::parse("2026.12.18-0a1b2c").unwrap().as_str(),
            "2026.12.18-0a1b2c"
        );
        assert_eq!(
            BuildId::parse("lpt1"),
            Err(IdError::Path(PathError::ReservedName))
        );
        assert_eq!(
            BuildId::parse("b."),
            Err(IdError::Path(PathError::TrailingDotOrSpace))
        );
        assert_eq!(BuildId::parse("B1"), Err(IdError::Character));
    }

    #[test]
    fn channels_pass_the_same_rules() {
        for channel in [Channel::release(), Channel::development()] {
            assert_eq!(Channel::parse(channel.as_str()), Ok(channel));
        }
        assert_eq!(
            Channel::parse("aux"),
            Err(IdError::Path(PathError::ReservedName))
        );
        assert_eq!(Channel::parse("Stable"), Err(IdError::Character));
    }

    #[test]
    fn an_id_error_is_told_apart_from_a_path_error_in_a_document() {
        use crate::error::Problem;
        assert_eq!(
            Problem::from(IdError::Character),
            Problem::Id(IdError::Character)
        );
        assert_ne!(
            Problem::from(IdError::Path(PathError::Empty)),
            Problem::Path(PathError::Empty)
        );
    }
}
