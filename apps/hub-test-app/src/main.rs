//! Hub Test App: the tiny product milestone 1 installs, updates, verifies, launches and uninstalls (#9).
//!
//! The executable is the same in every version. What changes between versions is the data next to it, from
//! `builds/v<N>/` in this crate: `version.txt` and the files under `data/`. When launched, the app shows its
//! version, its greeting and the files in its `data` folder, so a tester can see that an update replaced, added
//! and removed the right files. On Windows it shows them in a message box; elsewhere it prints them.
//!
//! The app finds its files next to its own executable, never through the working directory or its arguments,
//! so it works however the hub launches it (#50, "Working directory").
//!
//! For unattended checks (#19) it takes one optional argument and then shows no dialog: `--print-version` writes
//! the version alone to stdout, and `--print` writes what the box would show. Both check the whole build first:
//! each exits with code 0, or writes the problem to stderr and exits with code 1 if the build is broken. An unknown argument exits with code 2. On Windows
//! the app has no console, so the caller captures stdout (a pipe or a file); nothing shows in a console window.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The app's name, shown as the window title.
const NAME: &str = "Hub Test App";
/// The file that holds the build's version, at the build root.
const VERSION_FILE: &str = "version.txt";
/// The folder of data files whose set changes between versions.
const DATA_DIR: &str = "data";
/// The data file whose text changes between versions.
const GREETING_FILE: &str = "greeting.txt";
/// The longest version string the app accepts.
const MAX_VERSION_LEN: usize = 64;
/// The largest greeting the app shows, in bytes.
const MAX_GREETING_LEN: u64 = 4096;

/// What the app was asked to do, from its arguments.
#[derive(Debug, PartialEq)]
enum Mode {
    /// No arguments: show the build in a message box (Windows) or print it.
    Show,
    /// `--print`: write what the box would show to stdout, with no dialog.
    Print,
    /// `--print-version`: write the version alone to stdout, with no dialog.
    PrintVersion,
}

/// Reads the arguments after the program name, or names the one it doesn't know.
fn mode(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<Mode, String> {
    let mode = match args.next() {
        None => return Ok(Mode::Show),
        Some(arg) if arg == "--print" => Mode::Print,
        Some(arg) if arg == "--print-version" => Mode::PrintVersion,
        Some(arg) => return Err(format!("unknown argument {arg:?}")),
    };
    match args.next() {
        None => Ok(mode),
        Some(arg) => Err(format!("unexpected argument {arg:?}")),
    }
}

fn main() -> ExitCode {
    let mode = match mode(std::env::args_os().skip(1)) {
        Ok(mode) => mode,
        Err(problem) => {
            eprintln!("{NAME}: {problem}\nUsage: hub-test-app [--print | --print-version]");
            return ExitCode::from(2);
        }
    };
    if mode != Mode::Show {
        return print(&mode);
    }
    match build_root().and_then(|root| describe(&root)) {
        // A build that can't show its version fails too, so the exit code never reports a launch nobody saw.
        Ok(text) if show(NAME, &text, false) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(problem) => {
            show(
                &format!("{NAME}: broken build"),
                &format!("{NAME} can't start: {problem}"),
                true,
            );
            ExitCode::FAILURE
        }
    }
}

/// Writes the build's description or version to stdout, or the problem to stderr, with no dialog.
fn print(mode: &Mode) -> ExitCode {
    use std::io::Write;
    let root = match build_root() {
        Ok(root) => root,
        Err(problem) => return print_problem(&problem),
    };
    // The whole build is checked in both modes, so `--print-version` never passes a build a launch would fail on.
    let text = describe(&root).and_then(|description| match mode {
        Mode::PrintVersion => read_version(&root.join(VERSION_FILE)),
        _ => Ok(description),
    });
    match text {
        Ok(text) => {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{text}").and_then(|()| out.flush()).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(problem) => print_problem(&problem),
    }
}

fn print_problem(problem: &str) -> ExitCode {
    eprintln!("{NAME} can't start: {problem}");
    ExitCode::FAILURE
}

/// The folder that holds the running executable: the root of the installed build.
fn build_root() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("can't find its own executable: {e}"))?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("its executable {} has no parent folder", exe.display()))
}

/// What the app shows for the build at `root`, or why the build is broken.
fn describe(root: &Path) -> Result<String, String> {
    let version = read_version(&root.join(VERSION_FILE))?;
    let data = root.join(DATA_DIR);
    let greeting = read_small_text(&data.join(GREETING_FILE), MAX_GREETING_LEN)?;
    let files = data_files(&data)?;
    let mut text = format!(
        "{NAME}\nVersion {version}\n\n{}\n\nFiles in {DATA_DIR}:",
        greeting.trim_end()
    );
    for file in files {
        text.push_str("\n  ");
        text.push_str(&file);
    }
    Ok(text)
}

/// Reads `version.txt`: one line of printable ASCII, at most [`MAX_VERSION_LEN`] characters.
fn read_version(path: &Path) -> Result<String, String> {
    let text = read_small_text(path, MAX_VERSION_LEN as u64 + 2)?;
    let version = text.strip_suffix('\n').unwrap_or(&text);
    let valid = !version.is_empty()
        && version.len() <= MAX_VERSION_LEN
        && version.bytes().all(|b| b.is_ascii_graphic());
    if valid {
        Ok(version.to_owned())
    } else {
        Err(format!(
            "{} must hold one version of printable ASCII and nothing else",
            path.display()
        ))
    }
}

/// Reads a UTF-8 text file of at most `max_len` bytes.
fn read_small_text(path: &Path, max_len: u64) -> Result<String, String> {
    let fail = |e: &dyn std::fmt::Display| format!("can't read {}: {e}", path.display());
    let length = fs::metadata(path).map_err(|e| fail(&e))?.len();
    if length > max_len {
        return Err(fail(&format!("it is {length} bytes, more than {max_len}")));
    }
    let bytes = fs::read(path).map_err(|e| fail(&e))?;
    String::from_utf8(bytes).map_err(|e| fail(&e))
}

/// The names of the entries in the data folder, sorted. Folders end in `/`.
fn data_files(data: &Path) -> Result<Vec<String>, String> {
    let fail = |e: std::io::Error| format!("can't list {}: {e}", data.display());
    let mut names = Vec::new();
    for entry in fs::read_dir(data).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let mut name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().map_err(fail)?.is_dir() {
            name.push('/');
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// Shows `text` in a message box with an OK button, and returns whether it could.
#[cfg(windows)]
fn show(title: &str, text: &str, error: bool) -> bool {
    use std::ffi::c_void;

    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_ICONINFORMATION: u32 = 0x0000_0040;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    // NUL ends a Windows string, so drop any inside the text rather than cut it short.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16()
            .filter(|&unit| unit != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    let (text, title) = (wide(text), wide(title));
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that live until the call returns, and a null owner
    // window is allowed. It returns 0 only if the box couldn't be shown.
    let shown = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | icon,
        )
    };
    shown != 0
}

/// Prints `text`, to stdout or to stderr for an error, and returns whether it could.
#[cfg(not(windows))]
fn show(title: &str, text: &str, error: bool) -> bool {
    use std::io::Write;
    if error {
        writeln!(std::io::stderr(), "{title}\n\n{text}").is_ok()
    } else {
        writeln!(std::io::stdout(), "{text}").is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_engine::path::RelativePath;
    use std::collections::{BTreeMap, BTreeSet};

    /// The data files of one version, from `builds/<version>/` in this crate.
    fn build(version: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("builds")
            .join(version)
    }

    /// Every file under `root`, by its `/`-separated path relative to `root`, with its bytes.
    fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let relative = path.strip_prefix(root).unwrap();
                    let parts: Vec<_> = relative.iter().map(|p| p.to_str().unwrap()).collect();
                    out.insert(parts.join("/"), fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    /// A scratch folder holding a copy of `builds/<version>/`, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn copy_of(version: &str, name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("hub-test-app-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for (path, bytes) in files(&build(version)) {
                let target = dir.join(&path);
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::write(target, bytes).unwrap();
            }
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The VC runtime is linked statically (`build.rs`), so a clean Windows PC without the VC++ redistributable
    /// can run the app. The test binary is linked the same way as the app.
    #[cfg(all(windows, target_env = "msvc"))]
    #[test]
    fn the_vc_runtime_dll_is_not_loaded() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleW(name: *const u16) -> *mut std::ffi::c_void;
        }
        for dll in [
            "vcruntime140.dll",
            "vcruntime140_1.dll",
            "vcruntime140d.dll",
        ] {
            let name: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `name` is a NUL-terminated UTF-16 string that lives until the call returns.
            let handle = unsafe { GetModuleHandleW(name.as_ptr()) };
            assert!(handle.is_null(), "{dll} is loaded");
        }
    }

    #[test]
    fn arguments_choose_the_mode() {
        let mode_of = |args: &[&str]| mode(args.iter().map(std::ffi::OsString::from));
        assert_eq!(mode_of(&[]), Ok(Mode::Show));
        assert_eq!(mode_of(&["--print"]), Ok(Mode::Print));
        assert_eq!(mode_of(&["--print-version"]), Ok(Mode::PrintVersion));
        for bad in [
            &["--version"][..],
            &["print"],
            &["--print", "--print"],
            &["--print-version", "x"],
            &[""],
        ] {
            assert!(mode_of(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn shows_version_greeting_and_data_files() {
        assert_eq!(
            describe(&build("v1")).unwrap(),
            "Hub Test App\nVersion 1.0.0\n\nHello from version 1 of the Hub Test App.\n\nFiles in data:\n  \
             greeting.txt\n  removed-in-v2.txt\n  unchanged.txt"
        );
        assert_eq!(
            describe(&build("v2")).unwrap(),
            "Hub Test App\nVersion 2.0.0\n\nHello from version 2 of the Hub Test App.\n\nFiles in data:\n  \
             added-in-v2.txt\n  greeting.txt\n  unchanged.txt"
        );
    }

    #[test]
    fn a_missing_or_malformed_version_is_a_broken_build() {
        let scratch = Scratch::copy_of("v1", "version");
        let version = scratch.0.join(VERSION_FILE);
        for bad in [
            "",
            "\n",
            "1.0.0\n\n",
            "1.0 beta\n",
            "1.0.0\r\n",
            "\u{e9}\n",
            &"9".repeat(MAX_VERSION_LEN + 1),
        ] {
            fs::write(&version, bad).unwrap();
            assert!(describe(&scratch.0).is_err(), "{bad:?}");
        }
        fs::write(&version, "1.0.0").unwrap();
        assert!(describe(&scratch.0).unwrap().contains("Version 1.0.0\n"));
        fs::remove_file(&version).unwrap();
        assert!(describe(&scratch.0).unwrap_err().contains(VERSION_FILE));
    }

    #[test]
    fn a_missing_or_oversized_greeting_is_a_broken_build() {
        let scratch = Scratch::copy_of("v1", "greeting");
        let greeting = scratch.0.join(DATA_DIR).join(GREETING_FILE);
        fs::write(&greeting, vec![b'a'; MAX_GREETING_LEN as usize + 1]).unwrap();
        assert!(describe(&scratch.0).unwrap_err().contains("more than"));
        fs::remove_file(&greeting).unwrap();
        assert!(describe(&scratch.0).unwrap_err().contains(GREETING_FILE));
    }

    /// The two versions give the tracer bullet (#19) an update that keeps, changes, adds and removes files.
    #[test]
    fn version_2_changes_adds_and_drops_files() {
        let (v1, v2) = (files(&build("v1")), files(&build("v2")));
        let unchanged: Vec<_> = v1.keys().filter(|k| v2.get(*k) == Some(&v1[*k])).collect();
        let changed: Vec<_> = v1
            .keys()
            .filter(|k| v2.get(*k).is_some_and(|b| *b != v1[*k]))
            .collect();
        let dropped: Vec<_> = v1.keys().filter(|k| !v2.contains_key(*k)).collect();
        let added: Vec<_> = v2.keys().filter(|k| !v1.contains_key(*k)).collect();
        assert_eq!(unchanged, ["data/unchanged.txt"]);
        assert_eq!(changed, ["data/greeting.txt", "version.txt"]);
        assert_eq!(dropped, ["data/removed-in-v2.txt"]);
        assert_eq!(added, ["data/added-in-v2.txt"]);
    }

    /// Every file passes the descriptor's path rules (ADR 0002), and none collides with what staging adds.
    #[test]
    fn build_files_are_valid_descriptor_paths() {
        for version in ["v1", "v2"] {
            let mut folded = BTreeSet::new();
            for (path, bytes) in files(&build(version)) {
                let parsed =
                    RelativePath::parse(&path).unwrap_or_else(|e| panic!("{version}/{path}: {e}"));
                assert!(
                    folded.insert(parsed.folded()),
                    "{version}/{path} collides with another file"
                );
                // Compared after case folding, as the engine compares paths. The first segment covers both a
                // file and a folder that would clash with `.hub` or with a file staging adds.
                let folded_path = parsed.folded();
                let first = folded_path.split('/').next().unwrap();
                for reserved in [
                    ".hub",
                    "hub-test-app",
                    "hub-test-app.exe",
                    "third-party-notices.txt",
                ] {
                    assert_ne!(first, reserved, "{version}/{path} clashes with {reserved}");
                }
                // Line endings must not depend on the checkout (.gitattributes), or the builds aren't repeatable.
                assert!(
                    !bytes.contains(&b'\r'),
                    "{version}/{path} has a carriage return"
                );
            }
        }
    }
}
