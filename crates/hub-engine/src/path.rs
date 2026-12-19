//! Canonical relative paths, checked before anything touches the disk (ADR 0002, "Checks before writing anything").

use thiserror::Error;
use unicode_normalization::{UnicodeNormalization, is_nfc};

/// The longest path segment: in UTF-16 code units as written (NTFS) and in
/// NFD (HFS+, which stores names decomposed), and in UTF-8 bytes (ext4, APFS).
pub const MAX_SEGMENT_LEN: usize = 255;
/// The longest relative path, in UTF-16 code units.
pub const MAX_PATH_LEN: usize = 1024;

/// Why a path was refused. IDs have their own [`crate::id::IdError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PathError {
    #[error("the path is empty")]
    Empty,
    #[error("the path is absolute")]
    Absolute,
    #[error("the path names a drive (`C:foo` or `C:/foo`)")]
    Drive,
    #[error("the path is a UNC path")]
    Unc,
    #[error("the path is in a device namespace (`\\\\?\\`, `\\\\.\\` or `\\??\\`)")]
    DeviceNamespace,
    #[error("the path uses `\\`; segments are separated by `/`")]
    Backslash,
    #[error("the path has an empty segment")]
    EmptySegment,
    #[error("the path has a `.` segment")]
    DotSegment,
    #[error("the path has a `..` segment")]
    ParentSegment,
    #[error("a segment is a reserved Windows device name")]
    ReservedName,
    #[error("the path has a `:`, which names an alternate data stream on Windows")]
    Colon,
    #[error("a segment ends in a dot or a space")]
    TrailingDotOrSpace,
    #[error("the path has a control character or one of `<>\"|?*`")]
    InvalidCharacter,
    #[error("the path is not in Unicode normal form C")]
    NotNormalized,
    #[error("the path or one of its segments is too long")]
    TooLong,
    #[error("a segment is `..namedfork`, which opens a resource fork on HFS+ and APFS")]
    NamedFork,
    #[error(
        "a segment looks like an NTFS 8.3 short name (`~` then a digit), which could alias another file"
    )]
    ShortName,
    #[error("a segment folds to a `/`, a `\\`, `.` or `..` (such as a fullwidth solidus)")]
    FoldsToSeparator,
    #[error("the path is under the reserved `.hub` folder")]
    ReservedHubFolder,
}

/// A checked, canonical path relative to a build root, with `/` between segments.
///
/// It can only be built by [`RelativePath::parse`], so holding one proves every
/// ADR 0002 path rule passed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelativePath(String);

impl RelativePath {
    /// Checks `raw` against every ADR 0002 path rule.
    pub fn parse(raw: &str) -> Result<Self, PathError> {
        check_prefix(raw)?;
        if raw.chars().any(is_forbidden_char) {
            return Err(PathError::InvalidCharacter);
        }
        if !is_nfc(raw) {
            return Err(PathError::NotNormalized);
        }
        if utf16_len(raw) > MAX_PATH_LEN {
            return Err(PathError::TooLong);
        }
        for segment in raw.split('/') {
            check_segment(segment)?;
        }
        Ok(Self(raw.to_owned()))
    }

    /// The path as written in the descriptor.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path's segments, in order.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// The key two paths share when a case-insensitive or normalising file
    /// system (NTFS, APFS) would treat them as the same name.
    pub fn folded(&self) -> String {
        fold(&self.0)
    }
}

impl std::fmt::Display for RelativePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Folds case and compatibility forms in Unicode's compatibility caseless
/// order (the Unicode Standard, D146): NFD, case fold, NFKD, case fold, then NFKC. Case
/// folding is upper then lower case until nothing changes, so `ẞ`, `ß` and `ss` meet.
pub(crate) fn fold(s: &str) -> String {
    let once: String = case_fold(s.nfd().collect()).nfkd().collect();
    case_fold(once).nfkc().collect()
}

fn case_fold(mut s: String) -> String {
    loop {
        let next = s.to_uppercase().to_lowercase();
        if next == s {
            return s;
        }
        s = next;
    }
}

fn check_prefix(raw: &str) -> Result<(), PathError> {
    if raw.is_empty() {
        return Err(PathError::Empty);
    }
    let unified = raw.replace('\\', "/");
    if unified.starts_with("//?/") || unified.starts_with("//./") || unified.starts_with("/??/") {
        return Err(PathError::DeviceNamespace);
    }
    if unified.starts_with("//") {
        return Err(PathError::Unc);
    }
    if unified.starts_with('/') {
        return Err(PathError::Absolute);
    }
    let mut chars = raw.chars();
    if let (Some(letter), Some(':')) = (chars.next(), chars.next())
        && letter.is_ascii_alphabetic()
    {
        return Err(PathError::Drive);
    }
    if raw.contains('\\') {
        return Err(PathError::Backslash);
    }
    if raw.contains(':') {
        return Err(PathError::Colon);
    }
    Ok(())
}

fn check_segment(segment: &str) -> Result<(), PathError> {
    match segment {
        "" => return Err(PathError::EmptySegment),
        "." => return Err(PathError::DotSegment),
        ".." => return Err(PathError::ParentSegment),
        _ => {}
    }
    if fold(segment) == "..namedfork" {
        return Err(PathError::NamedFork);
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Err(PathError::TrailingDotOrSpace);
    }
    if segment
        .as_bytes()
        .windows(2)
        .any(|w| w[0] == b'~' && w[1].is_ascii_digit())
    {
        return Err(PathError::ShortName);
    }
    let folded = fold(segment);
    if folded.contains(['/', '\\']) || folded == "." || folded == ".." {
        return Err(PathError::FoldsToSeparator);
    }
    if is_reserved_device_name(segment) {
        return Err(PathError::ReservedName);
    }
    if utf16_len(segment) > MAX_SEGMENT_LEN
        || segment.len() > MAX_SEGMENT_LEN
        || segment.nfd().map(char::len_utf16).sum::<usize>() > MAX_SEGMENT_LEN
    {
        return Err(PathError::TooLong);
    }
    Ok(())
}

/// Windows treats a device name as reserved whatever extension follows it, and
/// ignores spaces before the extension (`NUL .txt` opens `NUL`).
fn is_reserved_device_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .trim_end_matches(' ');
    let upper = stem.to_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let Some(rest) = upper
                .strip_prefix("COM")
                .or_else(|| upper.strip_prefix("LPT"))
            else {
                return false;
            };
            let mut digits = rest.chars();
            matches!(
                (digits.next(), digits.next()),
                (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
            )
        }
    }
}

/// Control characters, the characters Windows can't store, and invisible code points.
fn is_forbidden_char(c: char) -> bool {
    is_invisible(c) || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')
}

/// Control characters (category Cc), bidi and line separators, and every
/// Unicode default-ignorable code point. HFS+ and casefolding ext4 drop the
/// ignorable ones from names (so `.hu\u{ad}b` would open `.hub`), and in text
/// shown to people they can disguise what it says.
pub(crate) fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_canonical_relative_path() {
        let path = RelativePath::parse("Windows/MedSim.exe").unwrap();
        assert_eq!(path.as_str(), "Windows/MedSim.exe");
    }

    #[test]
    fn rejects_an_absolute_path() {
        assert_eq!(RelativePath::parse("/etc/passwd"), Err(PathError::Absolute));
    }

    fn refused(raw: &str) -> PathError {
        RelativePath::parse(raw).expect_err(raw)
    }

    #[test]
    fn rejects_a_path_starting_with_a_backslash() {
        assert_eq!(refused("\\Windows\\System32"), PathError::Absolute);
    }

    #[test]
    fn rejects_drive_relative_and_drive_absolute_paths() {
        assert_eq!(refused("C:foo"), PathError::Drive);
        assert_eq!(refused("c:/foo"), PathError::Drive);
        assert_eq!(refused("Z:"), PathError::Drive);
    }

    #[test]
    fn rejects_unc_paths() {
        assert_eq!(refused("\\\\server\\share\\a.exe"), PathError::Unc);
        assert_eq!(refused("//server/share/a.exe"), PathError::Unc);
    }

    #[test]
    fn rejects_device_namespace_paths() {
        assert_eq!(refused("\\\\?\\C:\\a.exe"), PathError::DeviceNamespace);
        assert_eq!(refused("\\\\.\\PhysicalDrive0"), PathError::DeviceNamespace);
        assert_eq!(refused("//?/C:/a.exe"), PathError::DeviceNamespace);
        assert_eq!(refused("//./pipe/x"), PathError::DeviceNamespace);
        assert_eq!(refused("\\??\\C:\\a.exe"), PathError::DeviceNamespace);
    }

    #[test]
    fn rejects_a_backslash_inside_a_path() {
        assert_eq!(refused("Windows\\MedSim.exe"), PathError::Backslash);
    }

    #[test]
    fn rejects_parent_segments() {
        assert_eq!(refused(".."), PathError::ParentSegment);
        assert_eq!(refused("a/../../b"), PathError::ParentSegment);
        assert_eq!(refused("a/.."), PathError::ParentSegment);
    }

    #[test]
    fn rejects_empty_and_current_directory_segments() {
        assert_eq!(refused(""), PathError::Empty);
        assert_eq!(refused("a//b"), PathError::EmptySegment);
        assert_eq!(refused("a/"), PathError::EmptySegment);
        assert_eq!(refused("./a"), PathError::DotSegment);
        assert_eq!(refused("a/./b"), PathError::DotSegment);
    }

    #[test]
    fn rejects_reserved_windows_names_with_or_without_an_extension() {
        for name in [
            "CON",
            "con",
            "Prn",
            "AUX",
            "NUL",
            "COM1",
            "com9",
            "COM0",
            "LPT1",
            "lpt9",
            "LPT0",
            "COM\u{b9}",
            "LPT\u{b2}",
            "COM\u{b3}",
            "CONIN$",
            "conout$",
        ] {
            assert_eq!(refused(name), PathError::ReservedName, "{name}");
            assert_eq!(
                refused(&format!("a/{name}.txt")),
                PathError::ReservedName,
                "{name}.txt"
            );
            assert_eq!(
                refused(&format!("{name}.tar.gz/b")),
                PathError::ReservedName,
                "{name}.tar.gz"
            );
        }
        assert_eq!(refused("NUL .txt"), PathError::ReservedName);
    }

    #[test]
    fn allows_names_that_only_start_like_reserved_ones() {
        for ok in [
            "CONFIG.ini",
            "console",
            "COM10",
            "LPT",
            "NULL.txt",
            "auxiliary/a",
            "COMA",
        ] {
            assert!(RelativePath::parse(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn rejects_alternate_data_streams() {
        assert_eq!(refused("a.exe:Zone.Identifier"), PathError::Colon);
        assert_eq!(refused("dir/a.txt::$DATA"), PathError::Colon);
    }

    #[test]
    fn rejects_names_ending_in_a_dot_or_a_space() {
        assert_eq!(refused("a."), PathError::TrailingDotOrSpace);
        assert_eq!(refused("dir./a"), PathError::TrailingDotOrSpace);
        assert_eq!(refused("a "), PathError::TrailingDotOrSpace);
        assert_eq!(refused("dir /a"), PathError::TrailingDotOrSpace);
        assert_eq!(refused("..."), PathError::TrailingDotOrSpace);
    }

    #[test]
    fn rejects_characters_windows_cannot_store() {
        for bad in [
            "a<b", "a>b", "a\"b", "a|b", "a?b", "a*b", "a\u{0}b", "a\u{1f}b", "a\u{7f}b",
            "a\u{85}b",
        ] {
            assert_eq!(refused(bad), PathError::InvalidCharacter, "{bad:?}");
        }
    }

    #[test]
    fn rejects_paths_not_in_unicode_normal_form_c() {
        // "e" followed by a combining acute accent; the NFC form is U+00E9.
        assert_eq!(refused("caf\u{65}\u{301}.txt"), PathError::NotNormalized);
        assert!(RelativePath::parse("caf\u{e9}.txt").is_ok());
    }

    #[test]
    fn rejects_overlong_paths_and_segments() {
        assert_eq!(refused(&"a".repeat(256)), PathError::TooLong);
        assert!(RelativePath::parse(&"a".repeat(255)).is_ok());
        let deep = vec!["abcdefgh"; 120].join("/");
        assert_eq!(refused(&deep), PathError::TooLong);
    }

    #[test]
    fn folded_keys_match_across_case_and_normalisation() {
        let key = |s: &str| RelativePath::parse(s).unwrap().folded();
        assert_eq!(key("Readme.TXT"), key("README.txt"));
        assert_eq!(key("Stra\u{df}e"), key("STRASSE"));
        assert_eq!(key("\u{ff21}\u{ff22}c.txt"), key("abc.TXT"));
        assert_eq!(key("\u{e5}ngstr\u{f6}m"), key("\u{c5}NGSTR\u{d6}M"));
        assert_eq!(key("\u{fb01}le"), key("FILE"));
        assert_eq!(key("Stra\u{1e9e}e.txt"), key("Stra\u{df}e.txt"));
        assert_eq!(key("Stra\u{1e9e}e.txt"), key("strasse.TXT"));
        assert_eq!(key("x\u{345}\u{ff9e}.txt"), key("x\u{3b9}\u{ff9e}.txt"));
        assert_ne!(key("a/b"), key("a/c"));
    }

    #[test]
    fn rejects_names_shaped_like_ntfs_short_names() {
        assert_eq!(refused("PROGRA~1"), PathError::ShortName);
        assert_eq!(refused("dir/LONGFI~12.TXT"), PathError::ShortName);
        assert!(RelativePath::parse("notes~draft.txt").is_ok());
        assert!(RelativePath::parse("backup~").is_ok());
    }

    #[test]
    fn rejects_code_points_that_hfs_plus_ignores() {
        for bad in [
            "a\u{200c}b",
            "a\u{200d}b",
            "a\u{200e}b",
            "a\u{202e}b",
            "a\u{206a}b",
            "a\u{feff}b",
            "a\u{200b}b",
        ] {
            assert_eq!(refused(bad), PathError::InvalidCharacter, "{bad:?}");
        }
    }

    #[test]
    fn folding_twice_changes_nothing() {
        for raw in [
            "Stra\u{1e9e}e",
            "Stra\u{df}e",
            "\u{fb01}le",
            "\u{ff21}b",
            "\u{3a3}\u{3c2}",
            "I\u{130}i\u{131}",
        ] {
            let once = RelativePath::parse(raw).unwrap().folded();
            assert_eq!(fold(&once), once, "{raw}");
        }
    }

    #[test]
    fn rejects_default_ignorable_code_points() {
        for bad in [
            ".hu\u{ad}b",
            "a\u{34f}b",
            "a\u{61c}b",
            "a\u{180e}b",
            "a\u{2066}b",
            "a\u{fe0f}b",
            "a\u{e0001}b",
            "a\u{1d173}b",
        ] {
            assert_eq!(refused(bad), PathError::InvalidCharacter, "{bad:?}");
        }
    }

    #[test]
    fn caps_a_segment_at_255_utf8_bytes() {
        assert_eq!(refused(&"\u{e9}".repeat(128)), PathError::TooLong);
        assert!(RelativePath::parse(&"\u{e9}".repeat(127)).is_ok());
    }

    #[test]
    fn rejects_a_segment_that_folds_to_a_separator_or_dot_segment() {
        assert_eq!(
            refused("Windows\u{ff0f}HubTestApp.exe"),
            PathError::FoldsToSeparator
        );
        assert_eq!(refused("a\u{ff3c}b"), PathError::FoldsToSeparator);
        assert_eq!(refused("\u{ff0e}\u{ff0e}"), PathError::FoldsToSeparator);
        assert_eq!(refused("dir/\u{ff0e}"), PathError::FoldsToSeparator);
    }

    #[test]
    fn rejects_a_named_fork_segment() {
        // `file/..namedfork/rsrc` opens a file's resource fork on HFS+ and APFS (#50).
        assert_eq!(refused("a.app/..namedfork/rsrc"), PathError::NamedFork);
        assert_eq!(refused("a/..NamedFork"), PathError::NamedFork);
        assert_eq!(refused("..namedfork"), PathError::NamedFork);
        assert!(RelativePath::parse("..namedforks").is_ok());
    }

    #[test]
    fn caps_a_segment_at_255_utf16_units_in_nfd_for_hfs_plus() {
        // U+01D6 is one UTF-16 unit and two UTF-8 bytes in NFC, three units in NFD (#50).
        assert_eq!(refused(&"\u{1d6}".repeat(86)), PathError::TooLong);
        assert!(RelativePath::parse(&"\u{1d6}".repeat(85)).is_ok());
    }

    /// `fold` mixes std's case tables with `unicode-normalization`'s. Two hub
    /// builds on different tables could disagree on whether two names collide
    /// (#50; `docs/decisions.md`). `Cargo.lock` pins the normalisation tables;
    /// this fails on an upgrade until someone has read what the new version
    /// changes and updated the decision. std's tables follow the toolchain.
    #[test]
    fn the_normalisation_tables_are_the_reviewed_version() {
        assert_eq!(unicode_normalization::UNICODE_VERSION, (18, 0, 0));
    }
}
