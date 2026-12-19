//! Runs the built app the way #19's unattended checks do: staged next to one version's files, with `--print` or
//! `--print-version`, capturing stdout. No dialog opens, so these finish on their own.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXE: &str = env!("CARGO_BIN_EXE_hub-test-app");

/// A scratch folder staged like `scripts/stage-test-app.sh` does: the executable and one version's files.
struct Staged(PathBuf);

impl Staged {
    fn new(version: &str, name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("hub-test-app-print-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("builds")
                .join(version),
            &dir,
        );
        fs::copy(EXE, dir.join(Path::new(EXE).file_name().unwrap())).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        let exe = self.0.join(Path::new(EXE).file_name().unwrap());
        // Started from another folder, as the hub may: the app must not depend on the working directory.
        // Linux refuses to run a file that some process still holds open for writing (ETXTBSY). The tests run in
        // parallel, so another test's `Command` can fork while this test's `fs::copy` still holds the copy open; the
        // forked child keeps that write handle until it execs. Retry briefly instead of failing (#95).
        let mut attempt = 0;
        loop {
            match Command::new(&exe)
                .args(args)
                .current_dir(std::env::temp_dir())
                .output()
            {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 50 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                result => return result.unwrap(),
            }
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy(&path, &target);
        } else {
            fs::copy(&path, target).unwrap();
        }
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn print_version_writes_the_version_alone() {
    for (version, expected) in [("v1", "1.0.0\n"), ("v2", "2.0.0\n")] {
        let staged = Staged::new(version, &format!("version-{version}"));
        let output = staged.run(&["--print-version"]);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), expected);
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn print_writes_what_the_box_shows() {
    let staged = Staged::new("v2", "print");
    let output = staged.run(&["--print"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "Hub Test App\nVersion 2.0.0\n\nHello from version 2 of the Hub Test App.\n\nFiles in data:\n  \
         added-in-v2.txt\n  greeting.txt\n  unchanged.txt\n"
    );
}

#[test]
fn a_broken_build_fails_on_stderr_without_a_dialog() {
    // A broken greeting fails `--print-version` too: it checks the whole build, not only `version.txt`.
    for (file, name) in [
        ("version.txt", "broken-version"),
        ("data/greeting.txt", "broken-greeting"),
    ] {
        let staged = Staged::new("v1", name);
        fs::remove_file(staged.0.join(file)).unwrap();
        let shown = Path::new(file).file_name().unwrap().to_str().unwrap();
        for args in [&["--print-version"][..], &["--print"]] {
            let output = staged.run(args);
            assert_eq!(output.status.code(), Some(1), "{file} {args:?}");
            assert!(output.stdout.is_empty());
            assert!(text(&output.stderr).contains(shown), "{file} {args:?}");
        }
    }
}

#[test]
fn an_unknown_argument_exits_with_code_2() {
    let staged = Staged::new("v1", "unknown");
    for args in [&["--version"][..], &["--print", "extra"]] {
        let output = staged.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(text(&output.stderr).contains("Usage"));
    }
}

/// The executable carries `app.manifest` (build.rs), so Windows treats it as per-monitor DPI aware.
#[cfg(all(windows, target_env = "msvc"))]
#[test]
fn the_executable_embeds_the_dpi_manifest() {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn FindResourceW(module: *mut c_void, name: usize, kind: usize) -> *mut c_void;
        fn SizeofResource(module: *mut c_void, info: *mut c_void) -> u32;
        fn LoadResource(module: *mut c_void, info: *mut c_void) -> *mut c_void;
        fn LockResource(data: *mut c_void) -> *const u8;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }
    const LOAD_LIBRARY_AS_DATAFILE: u32 = 0x2;
    const LOAD_LIBRARY_AS_IMAGE_RESOURCE: u32 = 0x20;
    const RT_MANIFEST: usize = 24;
    const CREATEPROCESS_MANIFEST_RESOURCE_ID: usize = 1;

    let name: Vec<u16> = EXE.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `name` is a NUL-terminated UTF-16 path. The module is loaded as data only, so none of its code runs;
    // the resource pointer is read within its reported size and before the module is freed.
    let manifest = unsafe {
        let module = LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        );
        assert!(!module.is_null(), "can't load {EXE} as data");
        let info = FindResourceW(module, CREATEPROCESS_MANIFEST_RESOURCE_ID, RT_MANIFEST);
        assert!(!info.is_null(), "{EXE} has no embedded manifest");
        let size = SizeofResource(module, info) as usize;
        let data = LockResource(LoadResource(module, info));
        assert!(!data.is_null() && size > 0);
        let bytes = std::slice::from_raw_parts(data, size).to_vec();
        FreeLibrary(module);
        bytes
    };
    let manifest = String::from_utf8_lossy(&manifest);
    assert!(manifest.contains("PerMonitorV2"), "{manifest}");
    assert!(manifest.contains("true/pm"), "{manifest}");
    assert_eq!(
        manifest.matches("<requestedExecutionLevel ").count(),
        1,
        "{manifest}"
    );
}
