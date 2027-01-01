//! Finds personal folder paths in what is about to be published. Rust keeps
//! its sources' paths for panic messages, and stripping leaves them there, so
//! a program built on someone's own PC can say who built it.
//!
//! It errs on the side of refusing. A game's own path that looks like one,
//! such as `/home/menu/icons`, a web address with `/home/` in it or a sentence
//! about `/home/someone` is refused too, and has to be written otherwise.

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
/// No account name is longer, in characters.
const LONGEST_NAME: usize = 256;
/// More separators in a row than any way of escaping them writes.
const MOST_SEPARATORS: usize = 8;
/// The most bytes that deciding about one separator looks at after it, and
/// before it.
const AHEAD: usize = 2 * (2 * MOST_SEPARATORS + "Users".len() + LONGEST_NAME + 2);
const BEHIND: usize = 4;

/// Reads a file from start to end, in pieces of any size, for the first path
/// that names a home folder: `C:\Users\<name>`, `/home/<name>` or
/// `/Users/<name>`, in UTF-8 or UTF-16.
#[derive(Debug, Default)]
pub struct HomeFolder {
    /// What is still needed of what was read, which starts at `offset`.
    bytes: Vec<u8>,
    offset: usize,
    /// How much of `bytes` has been looked at.
    seen: usize,
    found: Option<usize>,
}

impl HomeFolder {
    pub fn read(&mut self, piece: &[u8]) {
        if self.found.is_some() {
            return;
        }
        self.bytes.extend_from_slice(piece);
        self.look(self.bytes.len().saturating_sub(AHEAD));
        let done = self.seen.saturating_sub(BEHIND);
        self.bytes.drain(..done);
        self.offset += done;
        self.seen -= done;
    }

    /// The byte where the first one starts, if there is one.
    pub fn end(mut self) -> Option<usize> {
        self.look(self.bytes.len());
        self.found
    }

    fn look(&mut self, until: usize) {
        let bytes = &self.bytes;
        let found = (self.seen..until).find(|&at| {
            matches!(bytes[at], b'/' | b'\\')
                && [1, 2]
                    .iter()
                    .any(|&width| Text { bytes, width }.names_home(at))
        });
        self.found = self.found.or(found.map(|at| self.offset + at));
        self.seen = self.seen.max(until);
    }
}

fn is_separator(c: u16) -> bool {
    c == u16::from(b'/') || c == u16::from(b'\\')
}

fn ascii(c: u16) -> Option<u8> {
    u8::try_from(c).ok().filter(u8::is_ascii)
}

/// Whether a folder's name can hold `c` on Windows, which is stricter.
fn in_name(c: u16) -> bool {
    ascii(c).is_none_or(|c| !c.is_ascii_control() && !b"<>:\"/\\|?*".contains(&c))
}

/// The bytes read as text whose characters are `width` bytes wide. A byte of a
/// longer UTF-8 character counts as one that isn't ASCII.
struct Text<'a> {
    bytes: &'a [u8],
    width: usize,
}

impl Text<'_> {
    fn at(&self, at: usize) -> Option<u16> {
        let low = *self.bytes.get(at)?;
        match self.width {
            1 => Some(low.into()),
            _ => Some(u16::from_le_bytes([low, *self.bytes.get(at + 1)?])),
        }
    }

    fn before(&self, at: usize) -> Option<u8> {
        ascii(self.at(at.checked_sub(self.width)?)?)
    }

    fn skip_separators(&self, mut at: usize) -> usize {
        for _ in 0..MOST_SEPARATORS {
            if !self.at(at).is_some_and(is_separator) {
                break;
            }
            at += self.width;
        }
        at
    }

    /// The name from `at` on, in lowercase if it is ASCII, and where it ends.
    fn name(&self, at: usize) -> (String, usize) {
        let mut text = Vec::new();
        while let Some(c) = self.at(at + text.len() * self.width)
            && text.len() < LONGEST_NAME
            && in_name(c)
        {
            text.push(c);
        }
        let end = at + text.len() * self.width;
        (String::from_utf16_lossy(&text), end)
    }

    /// Whether a path to somebody's home folder starts at the separator `at`.
    /// What stands before it says nothing: compilers put texts next to each
    /// other without a gap, and a path can follow `file://` or `PATH=`.
    fn names_home(&self, at: usize) -> bool {
        let on_drive = self.before(at) == Some(b':')
            && self
                .before(at - self.width)
                .is_some_and(|b| b.is_ascii_alphabetic());
        let (folder, end) = self.name(self.skip_separators(at));
        // Windows doesn't tell `users` from `Users`. In a web address it is the
        // name of an API's list.
        let windows = on_drive || self.at(at) == Some(u16::from(b'\\'));
        let homes = folder == "home"
            || folder == "Users"
            || (windows && folder.eq_ignore_ascii_case("users"));
        if !homes || !self.at(end).is_some_and(is_separator) {
            return false;
        }
        let (name, end) = self.name(self.skip_separators(end));
        let mut name = name.as_str();
        if !self.at(end).is_some_and(is_separator) {
            // The end of the path: a text may close around it.
            name = name.trim_end_matches([' ', '\'', '`', ')', ']', '}', '.', ',', ';', '!']);
        }
        // These begin a placeholder, such as `%USERNAME%`, `{name}` or `$USER`.
        // On Linux a hidden folder there isn't a person's.
        !name.trim_matches('.').is_empty()
            && !name.starts_with([' ', '%', '{', '$'])
            && (windows || !name.starts_with('.'))
            && !NOBODY.contains(&name.to_lowercase().as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn home_folder(bytes: &[u8]) -> Option<usize> {
        let mut whole = HomeFolder::default();
        whole.read(bytes);
        let whole = whole.end();
        for size in [1, 7, 600] {
            let mut pieces = HomeFolder::default();
            bytes.chunks(size).for_each(|piece| pieces.read(piece));
            assert_eq!(pieces.end(), whole, "in pieces of {size}");
        }
        whole
    }

    #[test]
    fn home_folders_are_found_however_they_are_written() {
        for path in [
            r"C:\Users\ann\src\main.rs",
            r"d:\\users\\Ann Lee\\x.rs",
            "C:/Users/ann/.cargo/registry/src/a.rs",
            "/home/ann/src/a.rs",
            "/Users/ann/src/a.rs",
            "/home/ann",
            r"C:\Users\ann",
            r"C:\Users\Åsa\src\a.rs",
            r"C:\Users\Zoë",
            "/home/łukasz/a.rs",
            r"C:\Users\Ann O'Lee (work)\a.rs",
            r"C:\Users\李\a.rs",
            r"C:\Users\User Smith",
            "C:/Users/[dev]/repo",
            "file:///home/ann/src",
            "PATH=/bin:/home/ann/bin",
            "src/main.rs/home/ann/.cargo/src",
            r"\\server\Users\ann\a",
            r"\\server\users\ann\src",
            r"C:\Users\.ann\src",
            "/usr/home/ann/",
            "/home/menu/icons/play.png",
            "https://example.com/home/ann/",
        ] {
            for after in ["\0more", "\" is missing", ": not found", ""] {
                let mut bytes = b"MZ\x90\0 panicked at ".to_vec();
                let at = bytes.len();
                bytes.extend(path.bytes().chain(after.bytes()));
                let found = home_folder(&bytes).expect(path);
                assert!((at..at + path.len()).contains(&found), "{path}: {found}");

                let mut bytes = b"MZ\x90\0".to_vec();
                bytes.extend(wide(path).into_iter().chain(wide(after)));
                assert!(home_folder(&bytes).is_some(), "{path} in UTF-16");
                // At an odd byte too.
                bytes.insert(0, 1);
                assert!(home_folder(&bytes).is_some(), "{path} in UTF-16");
            }
        }
    }

    #[test]
    fn one_far_into_a_file_is_found_where_it_is() {
        let mut bytes = vec![b'/'; 3_000];
        bytes.push(b' ');
        bytes.extend(b"/home/ann/a");
        bytes.extend(vec![0; 3_000]);
        assert_eq!(home_folder(&bytes), Some(3_001));
    }

    #[test]
    fn nobody_in_particular_is_fine() {
        for text in [
            r"C:\Users\runneradmin\.cargo\registry\a.rs",
            r"C:\Users\Public\Documents\a",
            r"C:\Users\Public",
            "/home/runner/work/a.rs",
            "started in '/home/runner'.",
            "/rustc/0123456789abcdef/library/core/src/a.rs",
            "home/.cargo/registry/src/a.rs",
            "https://api.example.com/users/ann/repos",
            "/home/",
            "the /home/ folder",
            "/home/../etc",
            "/home/%s/a",
            "/home/<name>/a",
            r"C:\Users\",
            r"C:\Users\%USERNAME%\a",
            r"C:\Users\{name}\a",
            "",
        ] {
            assert_eq!(home_folder(text.as_bytes()), None, "{text}");
            assert_eq!(home_folder(&wide(text)), None, "{text}");
        }
    }
}
