//! `hub-publish`: chunk a build folder and write a signed release into a local
//! output folder (#10), and upload it to R2 within the account budget (#16).
//! Run it on the signing PC; it needs no admin rights.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use hub_publish::budget::{Budget, UsageFile};
use hub_publish::key::SigningKey;
use hub_publish::output::Track;
use hub_publish::prune::{self, Plan, Policy};
use hub_publish::store::{ObjectStore, R2Config, Retry, S3Store};
use hub_publish::upload::{self, UploadReport, UploadRequest};
use hub_publish::{ContainerMode, Launch, Release, With, publish_with};
use zeroize::Zeroize;

const USAGE: &str = "\
Usage: hub-publish --build <folder> --out <folder> --key <minisign secret key file>
         --product <id> --channel <id> --os <windows|macos|linux> --arch <x86_64|aarch64>
         --build-id <id> --version <text> --epoch <n> --sequence <n> --entry <path>
         [--arg <argument>]... [--working-dir <path>]
         [--container-mode <full-hash|iostore-runtime-verified>]
         --min-hub-version <x.y.z> [--issued-at <unix seconds>] [--expires-in-days <n>]
         [--upload --usage <file> [--evidence <folder>] [--credentials <file>]]
       hub-publish upload --out <folder> --product <id> --channel <id> --os <os> --arch <arch>
         --usage <file> [--evidence <folder>] [--credentials <file>]
       hub-publish prune --plan-out <file> [--keep <n>] [--grace-days <n>] [--min-age-days <n>]
         [--credentials <file>]
       hub-publish prune --apply <plan file> [--credentials <file>]

Chunks every file in the build folder (FastCDC, zstd or raw, keyed by BLAKE3), writes the
build descriptor, and signs the release record with the release key. The key file must be a
password-protected minisign Ed25519 secret key outside any Git working tree; the password is
asked for on the terminal and never shown or logged.

Defaults: --container-mode full-hash, --issued-at now,
--expires-in-days 7. Give --issued-at to reproduce a publish byte for byte.

--upload also uploads the release to R2 (the bucket that HUB_R2_BUCKET names): chunks R2 already
holds are adopted with their stored encoding, every object is created with If-None-Match: *
and read back, and the release record goes last. `upload` does the same for a track already
published locally. --usage is the account's usage from Cloudflare's analytics (a usage JSON
file, or the README's GraphQL answer); anything that would cross the budget is refused.
--evidence is the public folder hub-keys wrote, the repo's keys/ folder; without it the roots and
the key's authorisation are read from the output folder.

R2 credentials are read from HUB_R2_ENDPOINT, HUB_R2_ACCESS_KEY_ID,
HUB_R2_SECRET_ACCESS_KEY and HUB_R2_BUCKET, or from a NAME=value file given by
--credentials or HUB_R2_CREDENTIALS, outside any Git working tree. Never on the command line.

`prune` writes a dry-run plan of the chunks and descriptors no supported release needs;
`prune --apply` deletes what a reviewed plan lists, after planning again under the bucket lock.";

#[derive(Debug)]
struct Args {
    build: PathBuf,
    out: PathBuf,
    key: PathBuf,
    release: Release,
    launch: Launch,
    upload: Option<Remote>,
}

/// Where and how to upload.
#[derive(Debug)]
struct Remote {
    usage: PathBuf,
    evidence: Option<PathBuf>,
    credentials: Option<PathBuf>,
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
        if flag == "--upload" {
            values.push(("upload".to_owned(), String::new()));
            continue;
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
    let upload_flags = take("upload").len();
    let arguments = take("arg");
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
    let min_hub_version = required("min-hub-version")?;
    let working_directory = one("working-dir")?;
    let container_mode = match one("container-mode")?.as_deref() {
        None | Some("full-hash") => ContainerMode::FullHash,
        Some("iostore-runtime-verified") => ContainerMode::IostoreRuntimeVerified,
        Some(other) => return Err(format!("`--container-mode` doesn't accept `{other}`")),
    };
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
    let upload = match upload_flags {
        0 => None,
        1 => Some(Remote {
            usage: one("usage")?.ok_or("`--upload` needs `--usage`")?.into(),
            evidence: one("evidence")?.map(PathBuf::from),
            credentials: one("credentials")?.map(PathBuf::from),
        }),
        _ => return Err("`--upload` is given more than once".into()),
    };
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
        upload,
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A subcommand's `--name value` options, each given at most once.
struct Flags(Vec<(String, String)>);

impl Flags {
    fn parse(raw: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut raw = raw;
        let mut values = Vec::new();
        while let Some(flag) = raw.next() {
            if flag == "--help" || flag == "-h" {
                return Err(String::new());
            }
            let name = flag
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument `{flag}`"))?
                .to_owned();
            let value = raw
                .next()
                .ok_or_else(|| format!("`{flag}` needs a value"))?;
            if values.iter().any(|(n, _)| *n == name) {
                return Err(format!("`--{name}` is given more than once"));
            }
            values.push((name, value));
        }
        Ok(Self(values))
    }

    fn take(&mut self, name: &str) -> Option<String> {
        let i = self.0.iter().position(|(n, _)| n == name)?;
        Some(self.0.remove(i).1)
    }

    fn required(&mut self, name: &str) -> Result<String, String> {
        self.take(name)
            .ok_or_else(|| format!("`--{name}` is required"))
    }

    fn number(&mut self, name: &str, default: u64) -> Result<u64, String> {
        match self.take(name) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| format!("`--{name}` must be a whole number")),
        }
    }

    fn done(self) -> Result<(), String> {
        match self.0.first() {
            Some((name, _)) => Err(format!("unknown option `--{name}`")),
            None => Ok(()),
        }
    }
}

/// What a subcommand asked for.
#[derive(Debug)]
enum Command {
    Upload {
        request: UploadRequest,
        usage: PathBuf,
        credentials: Option<PathBuf>,
    },
    PrunePlan {
        out: PathBuf,
        policy: Policy,
        credentials: Option<PathBuf>,
    },
    PruneApply {
        plan: PathBuf,
        credentials: Option<PathBuf>,
    },
}

fn parse_command(name: &str, raw: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut f = Flags::parse(raw)?;
    let credentials = f.take("credentials").map(PathBuf::from);
    let command = match name {
        "upload" => Command::Upload {
            request: UploadRequest {
                out: f.required("out")?.into(),
                track: Track {
                    product: f.required("product")?,
                    channel: f.required("channel")?,
                    os: named("os", f.required("os")?)?,
                    arch: named("arch", f.required("arch")?)?,
                },
                evidence: f.take("evidence").map(PathBuf::from),
                record: None,
                now: now(),
            },
            usage: f.required("usage")?.into(),
            credentials,
        },
        "prune" => match f.take("apply") {
            Some(plan) => Command::PruneApply {
                plan: plan.into(),
                credentials,
            },
            None => {
                let d = Policy::default();
                Command::PrunePlan {
                    out: f.required("plan-out")?.into(),
                    policy: Policy {
                        keep_per_track: f.number("keep", d.keep_per_track as u64)? as usize,
                        grace_days: f.number("grace-days", d.grace_days)?,
                        min_age_days: f.number("min-age-days", d.min_age_days)?,
                    },
                    credentials,
                }
            }
        },
        _ => unreachable!("only known subcommands are parsed"),
    };
    f.done()?;
    Ok(command)
}

fn store(credentials: Option<&Path>) -> Result<S3Store, String> {
    let config = R2Config::load(credentials, |name| std::env::var(name).ok())?;
    eprintln!(
        "hub-publish: R2 bucket {} at {}",
        config.bucket,
        config.endpoint.host_str().unwrap_or_default()
    );
    S3Store::new(config, Retry::default())
}

fn report_upload(r: &UploadReport) {
    println!(
        "Uploaded epoch {} sequence {}: {} objects, {} written ({} bytes){}.",
        r.position.epoch,
        r.position.sequence,
        r.objects,
        r.written,
        r.bytes_written,
        if r.already_current {
            "; R2's current record was already this one"
        } else {
            ""
        }
    );
    println!(
        "Requests: {} Class A, {} Class B, {} free. Account before: {} bytes stored, {} Class A \
         and {} Class B this month, {} KV reads today.",
        r.ops.class_a,
        r.ops.class_b,
        r.ops.free,
        r.usage.storage_bytes,
        r.usage.class_a_this_month,
        r.usage.class_b_this_month,
        r.usage.kv_reads_today
    );
}

fn run_command(command: Command) -> Result<(), String> {
    match command {
        Command::Upload {
            request,
            usage,
            credentials,
        } => {
            let store = store(credentials.as_deref())?;
            let usage = UsageFile(usage);
            let r = upload::upload_at(&store, &usage, &Budget::default(), &request, &now)
                .map_err(|e| e.to_string())?;
            report_upload(&r);
        }
        Command::PrunePlan {
            out,
            policy,
            credentials,
        } => {
            let store = store(credentials.as_deref())?;
            let plan = prune::plan(&store, policy, now()).map_err(|e| e.to_string())?;
            let mut json = serde_json::to_vec_pretty(&plan).expect("serialises");
            json.push(b'\n');
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&out)
                .and_then(|mut f| std::io::Write::write_all(&mut f, &json))
                .map_err(|e| format!("{}: {e}", out.display()))?;
            println!(
                "Plan written to {} (nothing deleted): {} objects, {} bytes; {} to delete, \
                 leaving {} bytes ({}). {} releases kept.",
                out.display(),
                plan.objects,
                plan.bucket_bytes,
                plan.delete.len(),
                plan.bytes_after,
                if plan.under_target {
                    "under the 8 GB budget"
                } else {
                    "STILL OVER the 8 GB budget: keep fewer releases with --keep"
                },
                plan.kept_releases.len()
            );
        }
        Command::PruneApply { plan, credentials } => {
            let bytes = std::fs::read(&plan).map_err(|e| format!("{}: {e}", plan.display()))?;
            let plan: Plan = serde_json::from_slice(&bytes)
                .map_err(|e| format!("{} isn't a prune plan: {e}", plan.display()))?;
            let store = store(credentials.as_deref())?;
            let done = prune::apply(&store, &plan, now()).map_err(|e| e.to_string())?;
            println!(
                "Deleted {} objects ({} bytes). {} planned deletions were skipped because a \
                 release needs them now or they changed.",
                done.deleted,
                done.bytes_freed,
                done.skipped.len()
            );
            for key in done.skipped {
                println!("  kept: {key}");
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut raw = std::env::args().skip(1).peekable();
    if let Some(name) = raw.peek().cloned()
        && (name == "upload" || name == "prune")
    {
        raw.next();
        let command = match parse_command(&name, raw) {
            Ok(c) => c,
            Err(message) if message.is_empty() => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Err(message) => {
                eprintln!("hub-publish {name}: {message}\n\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        return match run_command(command) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("hub-publish {name}: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let args = match parse(raw) {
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
    // The budget and the credentials are checked before the password is asked for.
    let remote = match &args.upload {
        None => None,
        Some(r) => {
            let ready = Budget::default()
                .check(&UsageFile(r.usage.clone()), Default::default(), now())
                .map_err(|e| e.to_string())
                .and_then(|_| store(r.credentials.as_deref()));
            match ready {
                Ok(s) => Some(s),
                Err(e) => {
                    eprintln!("hub-publish: {e}");
                    return ExitCode::FAILURE;
                }
            }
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
    let lookup = remote.as_ref().map(|s| s as &dyn ObjectStore);
    match publish_with(
        &args.build,
        &args.out,
        &args.release,
        &args.launch,
        &key,
        With {
            remote: lookup,
            ..With::default()
        },
    ) {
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
        }
        Err(e) => {
            eprintln!("hub-publish: {e}");
            return ExitCode::FAILURE;
        }
    }
    let (Some(store), Some(r)) = (remote, args.upload) else {
        return ExitCode::SUCCESS;
    };
    let request = UploadRequest {
        out: args.out,
        track: Track {
            product: args.release.product,
            channel: args.release.channel,
            os: args.release.os,
            arch: args.release.arch,
        },
        evidence: r.evidence,
        record: None,
        now: now(),
    };
    match upload::upload_at(
        &store,
        &UsageFile(r.usage),
        &Budget::default(),
        &request,
        &now,
    ) {
        Ok(report) => {
            report_upload(&report);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("hub-publish: published locally, but the upload stopped: {e}");
            eprintln!(
                "Fix the cause, then run `hub-publish upload` with the same track to finish."
            );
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
        --sequence 2 --entry hub-test-app.exe --min-hub-version 0.1.0";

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
            args(&BASE.replace("--min-hub-version 0.1.0", ""))
                .unwrap_err()
                .contains("--min-hub-version")
        );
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

    #[test]
    fn upload_needs_a_usage_file() {
        assert!(
            args(&format!("{BASE} --upload"))
                .unwrap_err()
                .contains("--usage")
        );
        let a = args(&format!("{BASE} --upload --usage u.json --evidence keys")).unwrap();
        let r = a.upload.unwrap();
        assert_eq!(r.usage, PathBuf::from("u.json"));
        assert_eq!(r.evidence, Some(PathBuf::from("keys")));
        assert!(args(BASE).unwrap().upload.is_none());
    }

    fn command(name: &str, s: &str) -> Result<Command, String> {
        parse_command(name, s.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn parses_the_subcommands() {
        let c = command(
            "upload",
            "--out o --product hub-test-app --channel stable --os windows --arch x86_64 --usage u",
        )
        .unwrap();
        assert!(
            matches!(c, Command::Upload { ref request, .. } if request.track.channel == "stable")
        );
        assert!(
            command("upload", "--out o")
                .unwrap_err()
                .contains("--product")
        );
        let c = command("prune", "--plan-out p.json --keep 3").unwrap();
        assert!(
            matches!(c, Command::PrunePlan { policy, .. } if policy.keep_per_track == 3 && policy.grace_days == 14)
        );
        assert!(matches!(
            command("prune", "--apply p.json").unwrap(),
            Command::PruneApply { .. }
        ));
        assert!(
            command("prune", "--apply p --keep 1")
                .unwrap_err()
                .contains("--keep")
        );
        assert!(
            command("prune", "--plan-out a --plan-out b")
                .unwrap_err()
                .contains("more than once")
        );
        // Credentials never come from the command line.
        assert!(
            command("prune", "--plan-out a --secret x")
                .unwrap_err()
                .contains("--secret")
        );
    }
}
