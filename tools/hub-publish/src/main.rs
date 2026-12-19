//! `hub-publish`: chunk a build folder and write a signed release into a local
//! output folder (#10). Run it on the signing PC; it needs no admin rights.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use hub_publish::key::SigningKey;
use hub_publish::{ContainerMode, Launch, Release, publish};
use zeroize::Zeroize;

const USAGE: &str = "\
Usage: hub-publish --build <folder> --out <folder> --key <minisign secret key file>
         --product <id> --channel <id> --os <windows|macos|linux> --arch <x86_64|aarch64>
         --build-id <id> --version <text> --epoch <n> --sequence <n> --entry <path>
         [--arg <argument>]... [--working-dir <path>]
         [--container-mode <full-hash|iostore-runtime-verified>]
         [--min-hub-version <x.y.z>] [--issued-at <unix seconds>] [--expires-in-days <n>]

Chunks every file in the build folder (FastCDC, zstd or raw, keyed by BLAKE3), writes the
build descriptor, and signs the release record with the release key. The key file must be a
password-protected minisign Ed25519 secret key outside any Git working tree; the password is
asked for on the terminal and never shown or logged.

Defaults: --container-mode full-hash, --min-hub-version 0.1.0, --issued-at now,
--expires-in-days 7. Give --issued-at to reproduce a publish byte for byte.";

#[derive(Debug)]
struct Args {
    build: PathBuf,
    out: PathBuf,
    key: PathBuf,
    release: Release,
    launch: Launch,
}

/// An OS or architecture by the name the release record uses.
fn named<T: serde::de::DeserializeOwned>(name: &str, v: String) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(v.clone()))
        .map_err(|_| format!("`--{name}` doesn't accept `{v}`"))
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut values: Vec<(String, String)> = Vec::new();
    while let Some(flag) = raw.next() {
        if flag == "--help" || flag == "-h" {
            return Err(String::new());
        }
        if !flag.starts_with("--") {
            return Err(format!("unexpected argument `{flag}`"));
        }
        let value = raw
            .next()
            .ok_or_else(|| format!("`{flag}` needs a value"))?;
        values.push((flag[2..].to_owned(), value));
    }
    let mut take = |name: &str| -> Vec<String> {
        let (hit, rest): (Vec<_>, Vec<_>) = values.drain(..).partition(|(n, _)| n == name);
        values = rest;
        hit.into_iter().map(|(_, v)| v).collect()
    };
    let mut one = |name: &str| -> Result<Option<String>, String> {
        let mut hits = take(name);
        match hits.len() {
            0 => Ok(None),
            1 => Ok(hits.pop()),
            _ => Err(format!("`--{name}` is given more than once")),
        }
    };
    let mut required = |name: &str| one(name)?.ok_or_else(|| format!("`--{name}` is required"));
    let number = |name: &str, v: String| {
        v.parse::<u64>()
            .map_err(|_| format!("`--{name}` must be a whole number"))
    };

    let build = required("build")?.into();
    let out = required("out")?.into();
    let key = required("key")?.into();
    let product = required("product")?;
    let channel = required("channel")?;
    let os = named("os", required("os")?)?;
    let arch = named("arch", required("arch")?)?;
    let build_id = required("build-id")?;
    let version = required("version")?;
    let epoch = number("epoch", required("epoch")?)?;
    let sequence = number("sequence", required("sequence")?)?;
    let executable = required("entry")?;
    let working_directory = one("working-dir")?;
    let container_mode = match one("container-mode")?.as_deref() {
        None | Some("full-hash") => ContainerMode::FullHash,
        Some("iostore-runtime-verified") => ContainerMode::IostoreRuntimeVerified,
        Some(other) => return Err(format!("`--container-mode` doesn't accept `{other}`")),
    };
    let min_hub_version = one("min-hub-version")?.unwrap_or_else(|| "0.1.0".into());
    let issued_at = match one("issued-at")? {
        Some(v) => number("issued-at", v)?,
        None => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "the clock is before 1970".to_owned())?
            .as_secs(),
    };
    let days = match one("expires-in-days")? {
        Some(v) => number("expires-in-days", v)?,
        None => 7,
    };
    let expires_at = days
        .checked_mul(86_400)
        .and_then(|s| issued_at.checked_add(s))
        .ok_or("`--expires-in-days` is too large")?;
    let arguments = take("arg");
    if let Some((name, _)) = values.first() {
        return Err(format!("unknown option `--{name}`"));
    }
    Ok(Args {
        build,
        out,
        key,
        release: Release {
            product,
            channel,
            os,
            arch,
            build_id,
            version,
            epoch,
            sequence,
            issued_at,
            expires_at,
            min_hub_version,
        },
        launch: Launch {
            executable,
            arguments,
            working_directory,
            container_mode,
        },
    })
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) if message.is_empty() => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("hub-publish: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut password = match rpassword::prompt_password("Release key password: ") {
        Ok(p) => p,
        Err(e) => {
            eprintln!("hub-publish: couldn't read the password from the terminal: {e}");
            return ExitCode::FAILURE;
        }
    };
    let key = SigningKey::from_file(&args.key, &password);
    password.zeroize();
    let key = match key {
        Ok(key) => key,
        Err(e) => {
            eprintln!("hub-publish: {e}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!("hub-publish: signing with release key {}", key.key_id());
    match publish(&args.build, &args.out, &args.release, &args.launch, &key) {
        Ok(s) => {
            println!(
                "Published {} files ({} bytes) as {} chunks; {} new chunk objects ({} bytes) written.",
                s.files, s.total_bytes, s.chunks, s.chunks_written, s.stored_bytes_written
            );
            println!(
                "Descriptor: descriptors/{} ({} bytes)",
                s.descriptor.to_hex(),
                s.descriptor_len
            );
            println!("Record:     {}", s.record.display());
            println!("Signature:  {}", s.signature.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("hub-publish: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(str::to_owned))
    }

    const BASE: &str = "--build b --out o --key k --product hub-test-app --channel stable \
        --os windows --arch x86_64 --build-id 2026.12.19-v1 --version 1.0.0 --epoch 1 \
        --sequence 2 --entry hub-test-app.exe";

    #[test]
    fn parses_the_required_options_and_defaults() {
        let a = args(&format!("{BASE} --issued-at 1000")).unwrap();
        assert_eq!(a.release.sequence, 2);
        assert_eq!(a.release.issued_at, 1000);
        assert_eq!(a.release.expires_at, 1000 + 7 * 86_400);
        assert_eq!(a.release.min_hub_version, "0.1.0");
        assert_eq!(a.launch.container_mode, ContainerMode::FullHash);
        assert!(a.launch.arguments.is_empty());
    }

    #[test]
    fn collects_repeated_arguments_in_order() {
        let a = args(&format!("{BASE} --arg one --arg two --working-dir data")).unwrap();
        assert_eq!(a.launch.arguments, ["one", "two"]);
        assert_eq!(a.launch.working_directory.as_deref(), Some("data"));
    }

    #[test]
    fn refuses_bad_input() {
        assert!(args("--build b").unwrap_err().contains("--out"));
        assert!(
            args(&format!("{BASE} --os Windows"))
                .unwrap_err()
                .contains("more than once")
        );
        assert!(
            args(&BASE.replace("windows", "Windows"))
                .unwrap_err()
                .contains("--os")
        );
        assert!(
            args(&format!("{BASE} --colour red"))
                .unwrap_err()
                .contains("--colour")
        );
        assert!(
            args(&BASE.replace("--epoch 1", "--epoch one"))
                .unwrap_err()
                .contains("--epoch")
        );
        assert!(
            args(&format!("{BASE} --entry"))
                .unwrap_err()
                .contains("needs a value")
        );
    }
}
