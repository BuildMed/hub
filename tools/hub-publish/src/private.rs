//! Finds personal folder paths in what is about to be published. Rust keeps
//! its sources' paths for panic messages, and stripping leaves them there, so
//! a program built on someone's own PC can say who built it.

/// Folder names that say nothing about anyone: GitHub's build machines, the
/// folders every PC has, and what documentation writes.
const NOBODY: [&str; 9] = [
    "runner",
    "runneradmin",
    "public",
    "default",
    "shared",
    "user",
    "username",
    "name",
    "you",
];
const LONGEST_NAME: usize = 64;

/// Where `bytes` first names a home folder, as `C:\Users\<name>\`,
/// `/home/<name>/` or `/Users/<name>/`, in UTF-8 or UTF-16.
pub fn home_folder(bytes: &[u8]) -> Option<usize> {
    bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| is_separator(**b))
        .map(|(at, _)| at)
        .find(|at| {
            let narrow = Text { bytes, width: 1 };
            let wide = Text { bytes, width: 2 };
            narrow.names_home(*at) || wide.names_home(*at)
        })
}

fn is_separator(b: u8) -> bool {
    matches!(b, b'/' | b'\\')
}

/// The bytes read as text whose characters are `width` bytes wide.
struct Text<'a> {
    bytes: &'a [u8],
    width: usize,
}

impl Text<'_> {
    /// The ASCII character at byte `at`, if there is one.
    fn at(&self, at: usize) -> Option<u8> {
        let high_is_zero = self.width == 1 || self.bytes.get(at + 1) == Some(&0);
        self.bytes
            .get(at)
            .copied()
            .filter(|b| b.is_ascii() && high_is_zero)
    }

    fn before(&self, at: usize) -> Option<u8> {
        self.at(at.checked_sub(self.width)?)
    }

    fn skip_separators(&self, mut at: usize) -> usize {
        while self.at(at).is_some_and(is_separator) {
            at += self.width;
        }
        at
    }

    /// The characters from `at` up to the next separator, which must come.
    fn part(&self, at: usize) -> Option<(String, usize)> {
        let mut text = String::new();
        for i in 0..=LONGEST_NAME {
            let here = at + i * self.width;
            match self.at(here)? {
                b if is_separator(b) => return (!text.is_empty()).then_some((text, here)),
                b if b.is_ascii_alphanumeric() || b"-_. ~$".contains(&b) => text.push(b.into()),
                _ => return None,
            }
        }
        None
    }

    /// Whether a path to somebody's home folder starts at the separator `at`.
    fn names_home(&self, at: usize) -> bool {
        let before = self.before(at);
        let on_drive = before == Some(b':')
            && self
                .before(at - self.width)
                .is_some_and(|b| b.is_ascii_alphabetic());
        // In the middle of a longer path or a web address otherwise.
        let starts = before.is_none_or(|b| {
            !b.is_ascii_alphanumeric() && !is_separator(b) && !b":.-_~%})]".contains(&b)
        });
        if !on_drive && !starts {
            return false;
        }
        let Some((folder, end)) = self.part(self.skip_separators(at)) else {
            return false;
        };
        let homes = if on_drive {
            folder.eq_ignore_ascii_case("users")
        } else {
            folder == "home" || folder == "Users"
        };
        homes
            && self
                .part(self.skip_separators(end))
                .is_some_and(|(name, _)| !NOBODY.contains(&name.to_ascii_lowercase().as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn home_folders_are_found_however_they_are_written() {
        for path in [
            r"C:\Users\ann\src\main.rs",
            r"d:\\users\\Ann Lee\\x.rs",
            "C:/Users/ann/.cargo/registry/src/a.rs",
            "/home/ann/src/a.rs",
            "/Users/ann/src/a.rs",
        ] {
            let mut bytes = b"MZ\x90\0 panicked at ".to_vec();
            let at = bytes.len();
            bytes.extend(path.bytes().chain(*b"\0more"));
            let found = home_folder(&bytes).expect(path);
            assert!((at..at + 3).contains(&found), "{path}: {found}");

            let mut bytes = b"MZ\x90\0".to_vec();
            bytes.extend(wide(path));
            assert!(home_folder(&bytes).is_some(), "{path} in UTF-16");
            // At an odd byte too.
            bytes.insert(0, 1);
            assert!(home_folder(&bytes).is_some(), "{path} in UTF-16");
        }
    }

    #[test]
    fn nobody_in_particular_is_fine() {
        for text in [
            r"C:\Users\runneradmin\.cargo\registry\a.rs",
            r"C:\Users\Public\Documents\a",
            "/home/runner/work/a.rs",
            "/rustc/0123456789abcdef/library/core/src/a.rs",
            "home/.cargo/registry/src/a.rs",
            "https://example.com/home/ann/",
            "https://api.example.com/users/ann/repos",
            "https://example.com/Users/ann/",
            "/usr/home/ann/",
            "/home/",
            "/home/ann",
            r"C:\Users\",
            "",
        ] {
            assert_eq!(home_folder(text.as_bytes()), None, "{text}");
            assert_eq!(home_folder(&wide(text)), None, "{text}");
        }
    }
}
