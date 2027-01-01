//! The Hub Test App's packaging step writes what this tool reads.

use std::path::Path;
use std::process::Command;
use std::{env, fs};

use hub_release::package::Package;

#[path = "../../hub-publish/tests/common/mod.rs"]
mod common;

use common::TempDir;

/// What the step writes for `folder`, which holds a stand-in for the program.
fn describe(folder: &Path, commit: &str) {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
    let step = "import sys; sys.path.insert(0, sys.argv[1]); import package_test_app as p; \
                from pathlib import Path; p.describe(Path(sys.argv[2]), sys.argv[3], 'rustc')";
    let done = Command::new("python3")
        .args(["-I", "-B", "-c", step])
        .args([scripts.as_os_str(), folder.as_os_str(), commit.as_ref()])
        .output()
        .expect("python3 runs");
    assert!(done.status.success(), "{done:?}");
}

#[test]
fn the_test_apps_package_is_read_whole() {
    let dir = TempDir::new("test-app-package");
    let folder = dir.join("app");
    fs::create_dir_all(folder.join("data")).unwrap();
    let program = format!("hub-test-app{}", env::consts::EXE_SUFFIX);
    for (name, text) in [
        (program.as_str(), "program"),
        ("version.txt", "1.0.0\n"),
        ("data/greeting.txt", "Hello"),
    ] {
        fs::write(folder.join(name), text).unwrap();
    }
    describe(&folder, &"c".repeat(40));

    let package = Package::open(&folder, None).unwrap();
    assert_eq!(package.id(), "1.0.0-ccccccc");
    assert_eq!(package.facts.product, "hub-test-app");
    assert_eq!(package.facts.track, "development/windows-x86_64");
    assert_eq!(package.facts.program.path, program);
    assert_eq!(package.files.len(), 3);

    fs::write(folder.join("data/greeting.txt"), "Hullo").unwrap();
    let error = Package::open(&folder, None).unwrap_err().to_string();
    assert!(error.contains("greeting.txt isn't the file"), "{error}");
}
