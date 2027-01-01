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
    // A Windows PC may only have `python`.
    let runs = |name: &&str| {
        let version = Command::new(name).arg("--version").output();
        version.is_ok_and(|done| done.status.success())
    };
    let python = ["python3", "python"].into_iter().find(runs);
    let done = Command::new(python.expect("Python is installed"))
        .args(["-I", "-B", "-c", step])
        .args([scripts.as_os_str(), folder.as_os_str(), commit.as_ref()])
        .output()
        .expect("Python runs");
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

    // The facts of another version.
    let facts = dir.join("app.build.json");
    let text = fs::read_to_string(&facts).unwrap();
    fs::write(&facts, text.replace("1.0.0", "2.0.0")).unwrap();
    let error = Package::open(&folder, None).unwrap_err().to_string();
    assert!(error.contains("version.txt says"), "{error}");
    fs::write(&facts, text).unwrap();

    fs::write(folder.join("data/greeting.txt"), "Hullo").unwrap();
    let error = Package::open(&folder, None).unwrap_err().to_string();
    assert!(error.contains("greeting.txt isn't the file"), "{error}");
}
