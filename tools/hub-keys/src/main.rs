//! `hub-keys`: the key ceremony and its restore test (#17). See docs/keys.md.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use hub_keys::{
    Authorisation, Error, Generated, Kind, Lockdown, MIN_PASSWORD_LEN, Options, PRIVATE_DIR,
    Restored, RootChange, authorise, check_ceremony_password, check_key_file, check_out,
    check_password, generate, generate_key, next_root, utc_date, verify_key, verify_restore,
};
use zeroize::Zeroizing;

const USAGE: &str = "\
Usage:
  hub-keys generate --out <new folder> [--product <id>]... [--channel <id>]... [--valid-days <n>]
  hub-keys generate-key --kind root|release|tauri --out <new folder> [--private <folder>]
  hub-keys verify-restore --private <folder> --public <folder> [--kind root|release|tauri]
  hub-keys next-root --private <folder> --public <folder> --version <next> --out <new folder>
                     [--valid-days <n>] [--new-root <pair folder>] [--new-release <pair folder>]
                     [--retire <epoch>] [--revoke <epoch>]
  hub-keys authorise --private <folder> --public <folder> --epoch <n> --out <new folder>
                     --product <id>... --channel <id>... [--valid-days <n>]

generate        Makes the three BuildMed Hub signing keys (the Tauri updater key, the
                product root key and the product release key), all Ed25519, all protected
                by one password you choose. Writes <new folder>/private-keys (for the USB
                stick and the password manager) and <new folder>/public-keys (for the repo).
                Defaults: --product hub-test-app --product medsim --channel stable
                --valid-days 730. Naming any --product or
                --channel replaces that flag's defaults, so give the full list.
generate-key    Makes and tests one encrypted pair. With --private, it takes the ceremony
                password and checks it against the existing product-root.key first. Without
                it, the pair gets a new password of its own.
next-root       Checks the history, signs the next version and writes new embedded values.
                Use --valid-days to extend expiry (required after expiry). Pair folders come from generate-key.
                A new release key may have its own password; a new root key may not.
authorise       Writes public evidence for hub-publish. Repeat --product and --channel for
                the full scope. Defaults to the current root's expiry. The
                development channel has its own key, so it is never named with another.
verify-restore  The restore test: opens every key in the private folder with the password,
                checks it matches the public keys, and signs a test message with it.

The password is asked for on the screen and never shown, saved or logged.
The whole procedure is in docs/keys.md.";

#[derive(Debug)]
enum Command {
    Generate {
        out: PathBuf,
        options: Options,
    },
    GenerateKey {
        private: Option<PathBuf>,
        out: PathBuf,
        kind: Kind,
    },
    Restore {
        private: PathBuf,
        public: PathBuf,
        kind: Option<Kind>,
    },
    NextRoot {
        private: PathBuf,
        public: PathBuf,
        out: PathBuf,
        change: RootChange,
    },
    Authorise {
        private: PathBuf,
        public: PathBuf,
        out: PathBuf,
        request: Authorisation,
    },
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

type Values = Vec<(String, String)>;

/// Every value given for `--name`, in order, taken out of `values`.
fn take(values: &mut Values, name: &str) -> Vec<String> {
    let (hit, rest): (Vec<_>, Vec<_>) = values.drain(..).partition(|(n, _)| n == name);
    *values = rest;
    hit.into_iter().map(|(_, v)| v).collect()
}

/// The value given for `--name`, if any; given twice is an error.
fn one(values: &mut Values, name: &str) -> Result<Option<String>, String> {
    let mut hits = take(values, name);
    match hits.len() {
        0 => Ok(None),
        1 => Ok(hits.pop()),
        _ => Err(format!("`--{name}` is given more than once")),
    }
}

fn path(v: &mut Values, flag: &str) -> Result<PathBuf, String> {
    one(v, flag)?
        .map(PathBuf::from)
        .ok_or_else(|| format!("`--{flag}` is required"))
}

fn number(v: &mut Values, flag: &str) -> Result<Option<u64>, String> {
    one(v, flag)?
        .map(|s| {
            s.parse()
                .map_err(|_| format!("`--{flag}` must be a whole number"))
        })
        .transpose()
}

fn kind(v: &mut Values) -> Result<Option<Kind>, String> {
    match one(v, "kind")?.as_deref() {
        None => Ok(None),
        Some("root") => Ok(Some(Kind::Root)),
        Some("release") => Ok(Some(Kind::Release)),
        Some("tauri") => Ok(Some(Kind::Tauri)),
        _ => Err("`--kind` must be root, release or tauri".into()),
    }
}

fn parse(mut raw: impl Iterator<Item = String>, now: u64) -> Result<Command, String> {
    let command = raw.next().ok_or_else(String::new)?;
    let mut values = Values::new();
    while let Some(flag) = raw.next() {
        if flag == "--help" || flag == "-h" {
            return Err(String::new());
        }
        let Some(name) = flag.strip_prefix("--") else {
            return Err(format!("unexpected argument `{flag}`"));
        };
        let value = raw
            .next()
            .ok_or_else(|| format!("`{flag}` needs a value"))?;
        if value.is_empty() || value.starts_with("--") {
            return Err(format!("`{flag}` needs a value"));
        }
        values.push((name.to_owned(), value));
    }
    let v = &mut values;
    let result = match command.as_str() {
        "--help" | "-h" | "help" => return Err(String::new()),
        "generate" => {
            let out = path(v, "out")?;
            let mut options = Options::new(now);
            let products = take(v, "product");
            if !products.is_empty() {
                options.products = products;
            }
            let channels = take(v, "channel");
            if !channels.is_empty() {
                options.channels = channels;
            }
            if let Some(days) = number(v, "valid-days")? {
                options.valid_days = days;
            }
            Command::Generate { out, options }
        }
        "generate-key" => Command::GenerateKey {
            private: one(v, "private")?.map(Into::into),
            out: path(v, "out")?,
            kind: kind(v)?.ok_or("`--kind` is required")?,
        },
        "verify-restore" => Command::Restore {
            private: path(v, "private")?,
            public: path(v, "public")?,
            kind: kind(v)?,
        },
        "next-root" => Command::NextRoot {
            private: path(v, "private")?,
            public: path(v, "public")?,
            out: path(v, "out")?,
            change: RootChange {
                version: number(v, "version")?.ok_or("`--version` is required")?,
                valid_days: number(v, "valid-days")?,
                new_root: one(v, "new-root")?.map(Into::into),
                new_release: one(v, "new-release")?.map(Into::into),
                retire: number(v, "retire")?,
                revoke: number(v, "revoke")?,
            },
        },
        "authorise" => {
            let products = take(v, "product");
            let channels = take(v, "channel");
            if products.is_empty() || channels.is_empty() {
                return Err("give the full scope with --product and --channel".into());
            }
            Command::Authorise {
                private: path(v, "private")?,
                public: path(v, "public")?,
                out: path(v, "out")?,
                request: Authorisation {
                    epoch: number(v, "epoch")?.ok_or("`--epoch` is required")?,
                    products,
                    channels,
                    valid_days: number(v, "valid-days")?,
                },
            }
        }
        other => return Err(format!("unknown command `{other}`")),
    };
    if let Some((name, _)) = values.first() {
        return Err(format!("unknown option `--{name}`"));
    }
    Ok(result)
}

fn ask(prompt: &str) -> Result<Zeroizing<String>, ExitCode> {
    rpassword::prompt_password(prompt)
        .map(Zeroizing::new)
        .map_err(|e| {
            eprintln!("hub-keys: couldn't read the password from the screen: {e}");
            ExitCode::FAILURE
        })
}

/// Asks for a new password twice, until both match and it is long enough.
fn new_password() -> Result<Zeroizing<String>, ExitCode> {
    println!(
        "Use at least {MIN_PASSWORD_LEN} characters; a password\n\
         manager can make one. Save it in the password manager before you go on.\n\
         Nothing appears on the screen while you type."
    );
    loop {
        let first = ask("Key password: ")?;
        if let Err(e) = check_password(&first) {
            println!("{e}. Try again.");
            continue;
        }
        let second = ask("The same password again: ")?;
        if first == second {
            return Ok(first);
        }
        println!("The two passwords don't match. Try again.");
    }
}

fn main() -> ExitCode {
    let command = match parse(std::env::args().skip(1), now()) {
        Ok(c) => c,
        Err(message) if message.is_empty() => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("hub-keys: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = preflight(&command, now()) {
        return fail(&e);
    }
    let prompt = match &command {
        Command::Generate { .. } => new_password(),
        Command::GenerateKey { private: None, .. } => new_password(),
        Command::GenerateKey { .. } => ask("Ceremony password: "),
        _ => ask("Key password: "),
    };
    let password = match prompt {
        Ok(p) => p,
        Err(code) => return code,
    };
    // Asked every time, so a key with its own password never needs the root's.
    let release_password = match &command {
        Command::NextRoot { change, .. } if change.new_release.is_some() => {
            match ask("The new release key's password (Enter if it is the same): ") {
                Ok(p) if p.is_empty() => None,
                Ok(p) => Some(p),
                Err(code) => return code,
            }
        }
        _ => None,
    };
    match run(
        command,
        &password,
        release_password.as_ref().map(|p| p.as_str()),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}

fn preflight(command: &Command, now: u64) -> Result<(), Error> {
    let out = match command {
        Command::Generate { out, .. }
        | Command::GenerateKey { out, .. }
        | Command::NextRoot { out, .. }
        | Command::Authorise { out, .. } => out,
        Command::Restore { .. } => return Ok(()),
    };
    check_out(out)?;
    match command {
        Command::NextRoot {
            public,
            private,
            change,
            ..
        } => {
            if let Some(expiry) = change.preflight(public, private, now)? {
                eprintln!(
                    "WARNING: the current root expired on {} (UTC). Check the clock before signing its replacement.",
                    utc_date(expiry)
                );
            }
        }
        Command::Authorise {
            public,
            private,
            request,
            ..
        } => request.preflight(public, private, now)?,
        Command::GenerateKey {
            private: Some(private),
            ..
        } => check_key_file(private, Kind::Root)?,
        _ => {}
    }
    println!("New folder: {}", out.display());
    Ok(())
}

fn run(command: Command, password: &str, release_password: Option<&str>) -> Result<(), Error> {
    match command {
        Command::Generate { out, options } => {
            report_generated(&generate(&out, password, &options)?);
        }
        Command::GenerateKey { out, kind, private } => {
            if let Some(private) = private {
                check_ceremony_password(&private, password)?;
            }
            let (key, lockdown) = generate_key(&out, kind, password)?;
            println!(
                "PASSED. New {kind:?} key {}. Back up {PRIVATE_DIR} on the USB stick and in the password manager.",
                key.id
            );
            report_lockdown(&lockdown);
        }
        Command::Restore {
            private,
            public,
            kind,
        } => {
            if let Some(kind) = kind {
                let key = verify_key(&private, &public, kind, password)?;
                println!("PASSED. Restored {kind:?} key {}.", key.id);
            } else {
                report_restored(&verify_restore(&private, &public, password)?, now());
            }
        }
        Command::NextRoot {
            private,
            public,
            out,
            change,
        } => {
            let root = next_root(
                &public,
                &private,
                &out,
                password,
                release_password,
                now(),
                &change,
            )?;
            println!(
                "Signed root {} with key {}, valid until {} (UTC).",
                root.version(),
                root.key().key_id(),
                utc_date(root.expires_at())
            );
            for e in root.epochs() {
                println!("Epoch {}  {}  {:?}", e.epoch, e.key.key_id(), e.status);
            }
            println!(
                "Run authorise for each live epoch using --public {}",
                out.display()
            );
        }
        Command::Authorise {
            private,
            public,
            out,
            request,
        } => {
            let auth = authorise(&public, &private, &out, password, now(), &request)?;
            println!(
                "Root {} authorised epoch {} until {} (UTC). Publish with --evidence {}",
                auth.root_version(),
                auth.epoch(),
                utc_date(auth.expires_at()),
                out.display()
            );
        }
    }
    Ok(())
}

fn fail(e: &Error) -> ExitCode {
    eprintln!("\nFAILED: {e}");
    ExitCode::FAILURE
}

fn report_lockdown(lockdown: &Lockdown) {
    if let Lockdown::NotApplied(why) = lockdown {
        println!(
            "Note: the private folder couldn't be locked to your user ({why}).\n\
             The keys are still protected by the password.\n"
        );
    }
}

fn report_generated(g: &Generated) {
    println!(
        "\nDone. The restore test passed on the new files.\n\
         \n\
         Key                     Key ID\n\
         Tauri updater key       {}\n\
         Product root key        {}\n\
         Product release key     {}\n\
         \n\
         Root version 1 and the release key's authorisation are valid until {} (UTC).\n\
         Before then, renew them (docs/keys.md, \"Renewing before expiry\").\n",
        g.tauri.id,
        g.root.id,
        g.release.id,
        utc_date(g.expires_at),
    );
    report_lockdown(&g.lockdown);
    let lines = [
        "What to do now:".to_owned(),
        String::new(),
        format!("1. PRIVATE, keep secret: {}", g.private_dir.display()),
        format!("   - Copy the whole {PRIVATE_DIR} folder to the USB stick."),
        "   - In the password manager, make one entry holding the password and the three".into(),
        "     .key files (attach them, or paste each file's text into its own note field).".into(),
        "   - Never put these files in Git, email or chat.".into(),
        String::new(),
        format!("2. PUBLIC, safe to share: {}", g.public_dir.display()),
        "   - Its files go into the repo's keys/ folder in a pull request, or send the".into(),
        "     folder to the chief of staff to do it.".into(),
        String::new(),
        "3. Run the restore test from the USB stick (docs/keys.md, \"Restore test\").".into(),
        String::new(),
        "Public keys, for reference:".into(),
        "  tauri.conf.json plugins.updater.pubkey:".into(),
        format!("    {}", g.tauri_pubkey_config),
        format!("  Product root key:    {}", g.root.public),
        format!("  Product release key: {}", g.release.public),
    ];
    for line in lines {
        println!("{line}");
    }
}

fn report_restored(r: &Restored, now: u64) {
    println!(
        "\nPASSED. Every key opened with the password, matches its public key, and signed a\n\
         test message that verified.\n\
         \n\
         Key                     Key ID\n\
         Tauri updater key       {}\n\
         Product root key        {}\n\
         Product release key     {}\n",
        r.tauri.id, r.root.id, r.release.id,
    );
    let expiry = utc_date(r.expires_at);
    if r.expires_at <= now {
        println!(
            "WARNING: the current root expired on {expiry} (UTC). New releases are blocked.\n\
             See docs/keys.md, \"Renewing before expiry\", for recovery."
        );
    } else if r.expires_at - now < 90 * 86_400 {
        println!(
            "The current root expires on {expiry} (UTC), less than 90 days away. Renew it soon\n\
             (docs/keys.md, \"Renewing before expiry\")."
        );
    } else {
        println!("The current root is valid until {expiry} (UTC).");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Result<Command, String> {
        parse(s.split_whitespace().map(str::to_owned), 1000)
    }

    #[test]
    fn parses_generate_with_defaults_and_overrides() {
        match args("generate --out keys").unwrap() {
            Command::Generate { out, options } => {
                assert_eq!(out, PathBuf::from("keys"));
                assert_eq!(options.products, ["hub-test-app", "medsim"]);
                assert_eq!(options.channels, ["stable"]);
                assert_eq!(options.valid_days, hub_keys::DEFAULT_VALID_DAYS);
                assert_eq!(options.now, 1000);
            }
            _ => panic!("generate"),
        }
        match args("generate --out k --product a --product b --channel beta --valid-days 9")
            .unwrap()
        {
            Command::Generate { options, .. } => {
                assert_eq!(options.products, ["a", "b"]);
                assert_eq!(options.channels, ["beta"]);
                assert_eq!(options.valid_days, 9);
            }
            _ => panic!("generate"),
        }
    }

    #[test]
    fn parses_verify_restore() {
        match args("verify-restore --private p --public q").unwrap() {
            Command::Restore {
                private,
                public,
                kind: None,
            } => {
                assert_eq!(private, PathBuf::from("p"));
                assert_eq!(public, PathBuf::from("q"));
            }
            _ => panic!("verify-restore"),
        }
    }

    #[test]
    fn parses_signing_options() {
        let command = args(
            "next-root --public p --private k --out o --version 3 \
             --new-release r --new-root t --retire 2 --revoke 1",
        )
        .unwrap();
        let Command::NextRoot { change, .. } = command else {
            panic!("next-root")
        };
        assert_eq!(change.version, 3);
        assert_eq!(change.new_release, Some("r".into()));
        assert_eq!(change.new_root, Some("t".into()));
        assert_eq!(change.retire, Some(2));
        assert_eq!(change.revoke, Some(1));
        assert_eq!(change.valid_days, None);
        let command = args(
            "authorise --public p --private k --out o --epoch 3 \
             --product medsim --channel beta --channel stable --valid-days 30",
        )
        .unwrap();
        let Command::Authorise { request, .. } = command else {
            panic!("authorise")
        };
        assert_eq!(request.epoch, 3);
        assert_eq!(request.channels, ["beta", "stable"]);
        assert_eq!(request.valid_days, Some(30));
        assert!(args("authorise --public p --private k --out o --epoch 1").is_err());
        assert!(args("generate-key --kind other --out k").is_err());
    }

    #[test]
    fn refuses_bad_input() {
        assert!(args("generate").unwrap_err().contains("--out"));
        assert!(
            args("generate --out a --out b")
                .unwrap_err()
                .contains("more than once")
        );
        assert!(
            args("generate --out a --colour red")
                .unwrap_err()
                .contains("--colour")
        );
        assert!(
            args("generate --out a --valid-days x")
                .unwrap_err()
                .contains("whole number")
        );
        assert!(
            args("verify-restore --private p")
                .unwrap_err()
                .contains("--public")
        );
        assert!(args("sign").unwrap_err().contains("unknown command"));
        assert!(args("").unwrap_err().is_empty());
    }
}
