//! `hub-release`: run by hand on the build PC, once for each build the owner
//! has said yes to.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use hub_keys::{KeyStore, OnePassword, find_program};
use hub_publish::budget::UsageFile;
use hub_publish::store::{R2Config, Retry, S3Store};
use hub_release::development::{self, MIN_HUB_VERSION, Outcome, Request, Services, What};
use hub_release::package;

const USAGE: &str = "\
Usage: hub-release development --package <folder> [--launch-keys <file>] [--min-hub-version <x.y.z>]
       hub-release development --again <build ID> --product <id>
       hub-release development --finish <product>
     each with:
         --out <folder> --public <the repo's keys folder> --usage <file> --vault <name>
         [--account <name>] [--credentials <file>] [--yes <code>]

Publishes one build as the Development version of its product. It runs only when someone starts
it, after the owner has said yes to that build. Without --yes it checks everything, says what it
would do and gives the code to repeat with --yes: the build ID and a part of its digest, so a
yes is to that very build. Nothing is signed or uploaded until then.

--package   A folder from the product's packaging step, with <folder>.files.txt and
            <folder>.build.json beside it. Every file is checked against them.
--again     Publishes an earlier build again: to pull back a bad one, or to sign the current one
            with a new key or before it expires. Players get it as an update.
--finish    Uploads a build that was signed, but whose upload stopped.

--out is hub-publish's output folder: always the same one, outside any Git clone. --usage is the
Cloudflare account's usage and --credentials the storage key's file, as for hub-publish. The
Development key is read from that 1Password vault into memory, never into a file.";

struct Args {
    request: Request,
    usage: PathBuf,
    credentials: Option<PathBuf>,
    vault: String,
    account: Option<String>,
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Args, String> {
    match raw.next().as_deref() {
        Some("development") => {}
        Some("--help" | "-h") | None => return Err(String::new()),
        Some(other) => return Err(format!("unknown command `{other}`")),
    }
    let mut given: Vec<(String, String)> = Vec::new();
    while let Some(flag) = raw.next() {
        if flag == "--help" || flag == "-h" {
            return Err(String::new());
        }
        let name = flag
            .strip_prefix("--")
            .ok_or_else(|| format!("unexpected argument `{flag}`"))?;
        let value = raw
            .next()
            .ok_or_else(|| format!("`{flag}` needs a value"))?;
        if given.iter().any(|(n, _)| n == name) {
            return Err(format!("`{flag}` is given more than once"));
        }
        given.push((name.to_owned(), value));
    }
    let mut take = |name: &str| {
        let at = given.iter().position(|(n, _)| n == name)?;
        Some(given.remove(at).1)
    };
    let what = match (take("package"), take("again"), take("finish")) {
        (Some(folder), None, None) => What::Package {
            folder: folder.into(),
            launch_keys: take("launch-keys")
                .map(|file| package::read_json(file.as_ref()).map_err(|e| e.to_string()))
                .transpose()?,
            min_hub_version: take("min-hub-version").unwrap_or_else(|| MIN_HUB_VERSION.into()),
        },
        (None, Some(build), None) => What::Again {
            product: take("product").ok_or("`--again` needs `--product`")?,
            build,
        },
        (None, None, Some(product)) => What::Finish { product },
        _ => return Err("give one of `--package`, `--again` and `--finish`".into()),
    };
    let mut required = |name: &str| take(name).ok_or_else(|| format!("`--{name}` is required"));
    let args = Args {
        request: Request {
            what,
            out: required("out")?.into(),
            public: required("public")?.into(),
            yes: None,
        },
        usage: required("usage")?.into(),
        vault: required("vault")?,
        credentials: take("credentials").map(PathBuf::from),
        account: take("account"),
    };
    let args = Args {
        request: Request {
            yes: take("yes"),
            ..args.request
        },
        ..args
    };
    match given.first() {
        Some((name, _)) => Err(format!("`--{name}` doesn't belong here")),
        None => Ok(args),
    }
}

fn run(args: &Args) -> Result<(), String> {
    let config = R2Config::load(args.credentials.as_deref(), |name| std::env::var(name).ok())?;
    println!(
        "Bucket: {} at {}",
        config.bucket,
        config.endpoint.host_str().unwrap_or_default()
    );
    let store = S3Store::new(config, Retry::default())?;
    let keys = || -> Result<Box<dyn KeyStore>, hub_keys::Error> {
        let op = find_program("op")?;
        let vault = OnePassword::connect(op, args.account.as_deref(), None, Some(&args.vault))?;
        Ok(Box::new(vault))
    };
    let services = Services {
        store: &store,
        usage: &UsageFile(args.usage.clone()),
        keys: &keys,
        clock: &|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
        },
    };
    match development::run(&args.request, &services, &mut |line| println!("{line}"))
        .map_err(|e| e.to_string())?
    {
        Outcome::Checked(code) => println!(
            "\nEverything checks out. Nothing was signed or uploaded. When the owner has said yes \
             to this build, run the same command again with --yes {code}"
        ),
        Outcome::Published(report) => println!(
            "Published. {} of {} objects were new ({} bytes). Hubs find it at their next check, \
             within an hour.",
            report.written, report.objects, report.bytes_written
        ),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) if message.is_empty() => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("hub-release: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("hub-release: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REST: &str = "--out o --public keys --usage u --vault v";

    fn args(line: &str) -> Result<Args, String> {
        parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn one_thing_at_a_time_and_nothing_unknown() {
        let package = args(&format!("development --package p {REST}")).unwrap();
        assert!(package.request.yes.is_none());
        assert!(matches!(package.request.what, What::Package { .. }));
        let again = format!("development --again 1.0.0-abcdef0 --product medsim {REST} --yes x");
        assert_eq!(args(&again).unwrap().request.yes.as_deref(), Some("x"));
        assert!(args(&format!("development --finish medsim {REST}")).is_ok());
        for bad in [
            "stable --package p",
            "development",
            "development --package p --again b --product x",
            "development --again b",
            "development --package p --package q",
            "development --package p --sequence 4",
            "development --package p --channel stable",
            "development --finish medsim --launch-keys k",
        ] {
            assert!(args(&format!("{bad} {REST}")).is_err(), "{bad}");
        }
        assert!(args("development --package p --out o").is_err());
    }
}
