//! Makes a development source for a debug build of the hub (#18): publishes
//! a build folder with throwaway keys, writes the roots and key
//! authorisation beside it, and writes the embedded trust values and a
//! development config. The keys are never saved.
//!
//! ```sh
//! cargo run -p hub-publish --example dev-source -- <build folder> <scratch folder> [<library>]
//! ```
//!
//! The scratch folder (outside any Git working tree) gets `publish\` (the
//! source), `embedded.json`, `trust\` and `dev-config.json`; with a Library
//! path the config also moves the Library and `state\` into the scratch
//! folder, so nothing needs admin. Use a fresh scratch folder each time: the
//! keys are new on every run. Start the hub with
//! `--dev-config <scratch>/dev-config.json`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use hub_engine::download::Track;
use hub_engine::id::{Channel, ProductId};
use hub_engine::record::{Arch, Os};
use hub_publish::dev::DevKeys;
use hub_publish::{ContainerMode, Launch, Release, publish};
use serde_json::json;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !(2..=3).contains(&args.len()) {
        eprintln!("usage: dev-source <build folder> <scratch folder> [<library>]");
        std::process::exit(2);
    }
    let build = PathBuf::from(&args[0]);
    let scratch = PathBuf::from(&args[1]);
    let library = args.get(2).map(PathBuf::from);
    if let Err(e) = run(&build, &scratch, library.as_deref()) {
        eprintln!("dev-source: {e}");
        std::process::exit(1);
    }
}

fn run(build: &Path, scratch: &Path, library: Option<&Path>) -> Result<(), String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let out = scratch.join("publish");
    // New throwaway roots each run: an old source or checkpoint would conflict.
    for old in [out.clone(), scratch.join("trust")] {
        if old.exists() {
            return Err(format!(
                "{} already exists; use a fresh scratch folder",
                old.display()
            ));
        }
    }
    let track = Track {
        product: ProductId::parse("hub-test-app").expect("valid"),
        channel: Channel::parse("stable").expect("valid"),
        os: Os::Windows,
        arch: Arch::X86_64,
    };
    let keys = DevKeys::generate();
    let release = Release {
        product: "hub-test-app".into(),
        channel: "stable".into(),
        os: track.os,
        arch: track.arch,
        build_id: "2026.12.19-dev1".into(),
        version: "1.0.0".into(),
        epoch: 1,
        sequence: 1,
        issued_at: now - 60,
        expires_at: now + 7 * 86_400,
        min_hub_version: "0.1.0".into(),
    };
    let launch = Launch {
        executable: "hub-test-app.exe".into(),
        arguments: Vec::new(),
        working_directory: None,
        container_mode: ContainerMode::FullHash,
    };
    let summary =
        publish(build, &out, &release, &launch, keys.release()).map_err(|e| e.to_string())?;
    let embedded = keys
        .write_trust(&out, &[track], now - 60, now + 30 * 86_400)
        .map_err(|e| e.to_string())?;
    std::fs::write(scratch.join("embedded.json"), embedded).map_err(|e| e.to_string())?;
    let mut config = json!({
        "source": { "folder": out },
        "embedded": scratch.join("embedded.json"),
        "trust": scratch.join("trust"),
    });
    if let Some(library) = library {
        config["library"] = json!(library);
        config["state"] = json!(scratch.join("state"));
    }
    let config_path = scratch.join("dev-config.json");
    std::fs::write(
        &config_path,
        serde_json::to_vec_pretty(&config).expect("JSON"),
    )
    .map_err(|e| e.to_string())?;
    println!(
        "dev-source: published {} files ({} bytes) into {}\ndev-source: start the hub with --dev-config {}",
        summary.files,
        summary.total_bytes,
        out.display(),
        config_path.display()
    );
    Ok(())
}
