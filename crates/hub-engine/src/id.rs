//! Identifiers that become folder names or are compared byte for byte.

use crate::path::{PathError, RelativePath};

/// The longest ID, in bytes.
pub const MAX_ID_LEN: usize = 64;

/// Checks an ID that becomes one folder name: every ADR 0002 path rule first,
/// then a narrow alphabet (`a`-`z`, `0`-`9`, `-`, `_`, `.`, starting with a
/// letter or digit), so two IDs never differ only by case or normalisation.
fn parse_id(raw: &str) -> Result<String, PathError> {
    let path = RelativePath::parse(raw)?;
    if path.segments().count() != 1 {
        return Err(PathError::IdCharacter);
    }
    let mut bytes = raw.bytes();
    let first_ok = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = bytes
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    if !(first_ok && rest_ok) {
        return Err(PathError::IdCharacter);
    }
    if raw.len() > MAX_ID_LEN {
        return Err(PathError::TooLong);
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
            pub fn parse(raw: &str) -> Result<Self, PathError> {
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
    /// A release channel. One track for now (`docs/decisions.md`), but records carry it.
    Channel
);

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
        assert_eq!(ProductId::parse("MedSim"), Err(PathError::IdCharacter));
        assert_eq!(ProductId::parse("-medsim"), Err(PathError::IdCharacter));
        assert_eq!(ProductId::parse("med sim"), Err(PathError::IdCharacter));
        assert_eq!(ProductId::parse(&"a".repeat(65)), Err(PathError::TooLong));
    }

    #[test]
    fn product_ids_pass_the_path_rules() {
        assert_eq!(ProductId::parse(""), Err(PathError::Empty));
        assert_eq!(ProductId::parse(".."), Err(PathError::ParentSegment));
        assert_eq!(ProductId::parse("con"), Err(PathError::ReservedName));
        assert_eq!(ProductId::parse("nul.app"), Err(PathError::ReservedName));
        assert_eq!(
            ProductId::parse("medsim."),
            Err(PathError::TrailingDotOrSpace)
        );
        assert_eq!(ProductId::parse("c:medsim"), Err(PathError::Drive));
        assert_eq!(ProductId::parse("a/b"), Err(PathError::IdCharacter));
        assert_eq!(ProductId::parse("ab:c"), Err(PathError::Colon));
    }

    #[test]
    fn build_ids_pass_the_same_rules() {
        assert_eq!(
            BuildId::parse("2026.12.18-0a1b2c").unwrap().as_str(),
            "2026.12.18-0a1b2c"
        );
        assert_eq!(BuildId::parse("lpt1"), Err(PathError::ReservedName));
        assert_eq!(BuildId::parse("b."), Err(PathError::TrailingDotOrSpace));
        assert_eq!(BuildId::parse("B1"), Err(PathError::IdCharacter));
    }

    #[test]
    fn channels_pass_the_same_rules() {
        assert_eq!(Channel::parse("stable").unwrap().as_str(), "stable");
        assert_eq!(Channel::parse("aux"), Err(PathError::ReservedName));
        assert_eq!(Channel::parse("Stable"), Err(PathError::IdCharacter));
    }
}
