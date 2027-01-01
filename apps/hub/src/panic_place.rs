//! Where a UI panic happened, as two small numbers: a file's position in
//! [`SOURCES`] and a line in it. This is all the webview tells the Tauri
//! process about a panic (`docs/crash-reports.md`, "The webview").
//!
//! Both sides compile this file: the UI turns a panic's compile-time
//! location into the numbers ([`find`]), and the Tauri process, which
//! doesn't trust the webview, turns them back only if this build's sources
//! have that line ([`name`]).

const ROOT: &str = "apps/hub/src/";

macro_rules! sources {
    ($($file:literal),+ $(,)?) => {
        /// The UI's source files and how many lines each has. The text itself
        /// is only read while compiling.
        const SOURCES: &[(&str, u16)] = &[$(($file, const { lines(include_str!($file)) })),+];
    };
}

// A test fails if a file is missing here.
sources![
    "account.rs",
    "bridge.rs",
    "confirm.rs",
    "demo.rs",
    "format.rs",
    "install.rs",
    "licences.rs",
    "main.rs",
    "manage.rs",
    "panic_place.rs",
    "products.rs",
    "settings.rs",
    "tester_key.rs",
    "window_controls.rs",
];

const fn lines(text: &str) -> u16 {
    let bytes = text.as_bytes();
    let (mut at, mut lines) = (0, 0);
    while at < bytes.len() {
        if bytes[at] == b'\n' {
            lines += 1;
        }
        at += 1;
    }
    lines
}

/// The numbers for a panic location in the UI's own sources; `None` for one
/// in a dependency or the standard library.
#[allow(dead_code)] // Only the UI calls it.
pub fn find(file: &str, line: u32) -> Option<(u8, u16)> {
    let file = file.replace('\\', "/");
    let (before, name) = file.rsplit_once(ROOT)?;
    if !(before.is_empty() || before.ends_with('/')) {
        return None;
    }
    let index = SOURCES.iter().position(|(source, _)| *source == name)?;
    Some((u8::try_from(index).ok()?, u16::try_from(line).ok()?))
}

/// The place those numbers stand for, as `apps/hub/src/<file>:<line>`, or
/// `None` if this build has no such line.
#[allow(dead_code)] // Only the Tauri process calls it.
pub fn name((file, line): (u8, u16)) -> Option<String> {
    let (source, lines) = SOURCES.get(usize::from(file))?;
    (1..=*lines)
        .contains(&line)
        .then(|| format!("{ROOT}{source}:{line}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ui_source_is_listed() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../src");
        let mut files: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        let listed: Vec<&str> = SOURCES.iter().map(|(file, _)| *file).collect();
        assert_eq!(files, listed);
    }

    #[test]
    fn our_places_survive_the_trip() {
        for path in [
            "apps/hub/src/main.rs",
            r"apps\hub\src\main.rs",
            r"D:\a b\hub\apps\hub\src\main.rs",
        ] {
            let place = find(path, 30).expect(path);
            assert_eq!(name(place).as_deref(), Some("apps/hub/src/main.rs:30"));
        }
    }

    #[test]
    fn other_places_have_no_numbers() {
        for path in [
            "/home/x/.cargo/registry/src/leptos-0.8.23/src/main.rs",
            "apps/hub/src-tauri/src/main.rs",
            "notapps/hub/src/main.rs",
            "apps/hub/src/private name.rs",
            "main.rs",
            "",
        ] {
            assert_eq!(find(path, 1), None, "{path}");
        }
    }

    #[test]
    fn numbers_that_are_no_line_of_ours_are_refused() {
        for (index, (_, lines)) in SOURCES.iter().enumerate() {
            let file = u8::try_from(index).unwrap();
            assert!(*lines > 0);
            assert!(name((file, 1)).is_some() && name((file, *lines)).is_some());
            assert_eq!(name((file, 0)), None);
            assert_eq!(name((file, lines + 1)), None);
            assert_eq!(name((file, u16::MAX)), None);
        }
        let past = u8::try_from(SOURCES.len()).unwrap();
        assert_eq!(name((past, 1)), None);
        assert_eq!(name((u8::MAX, 1)), None);
    }
}
