//! `hub-keys`: the key ceremony and its restore test (#17). See docs/keys.md.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use hub_keys::{
    Error, Generated, Lockdown, MIN_PASSWORD_LEN, Options, PRIVATE_DIR, Restored, check_out,
    check_password, generate, utc_date, verify_restore,
};
use zeroize::Zeroize;

const USAGE: &str = "\
Usage:
  hub-keys generate --out <new folder> [--product <id>]... [--channel <id>]... [--valid-days <n>]
  hub-keys verify-restore --private <folder> --public <folder>

generate        Makes the three BuildMed Hub signing keys (the Tauri updater key, the
                product root key and the product release key), all Ed25519, all protected
                by one password you choose. Writes <new folder>/private-keys (for the USB
                stick and the password manager) and <new folder>/public-keys (for the repo).
                Defaults: --product hub-test-app --product medsim --channel stable
                --valid-days 730.
verify-restore  The restore test: opens every key in the private folder with the password,
                checks it matches the public keys, and signs a test message with it.

The password is asked for on the screen and never shown, saved or logged.
The whole procedure is in docs/keys.md.";

#[derive(Debug)]
enum Command {
    Generate { out: PathBuf, options: Options },
    Restore { private: PathBuf, public: PathBuf },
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
        values.push((name.to_owned(), value));
    }
    let v = &mut values;
    let result = match command.as_str() {
        "--help" | "-h" | "help" => return Err(String::new()),
        "generate" => {
            let out = one(v, "out")?.ok_or("`--out` is required: the new folder for the keys")?;
            let mut options = Options::new(now);
            let products = take(v, "product");
            if !products.is_empty() {
                options.products = products;
            }
            let channels = take(v, "channel");
            if !channels.is_empty() {
                options.channels = channels;
            }
            if let Some(days) = one(v, "valid-days")? {
                options.valid_days = days
                    .parse()
                    .map_err(|_| "`--valid-days` must be a whole number".to_owned())?;
            }
            Command::Generate {
                out: out.into(),
                options,
            }
        }
        "verify-restore" => Command::Restore {
            private: one(v, "private")?
                .ok_or("`--private` is required: the folder holding the three .key files")?
                .into(),
            public: one(v, "public")?
                .ok_or("`--public` is required: the folder holding the public keys")?
                .into(),
        },
        other => return Err(format!("unknown command `{other}`")),
    };
    if let Some((name, _)) = values.first() {
        return Err(format!("unknown option `--{name}`"));
    }
    Ok(result)
}

fn ask(prompt: &str) -> Result<String, ExitCode> {
    rpassword::prompt_password(prompt).map_err(|e| {
        eprintln!("hub-keys: couldn't read the password from the screen: {e}");
        ExitCode::FAILURE
    })
}

/// Asks for a new password twice, until both match and it is long enough.
fn new_password() -> Result<String, ExitCode> {
    println!(
        "Choose the key password. Use at least {MIN_PASSWORD_LEN} characters; a password\n\
         manager can make one. Save it in the password manager before you go on.\n\
         Nothing appears on the screen while you type."
    );
    loop {
        let mut first = ask("Key password: ")?;
        if let Err(e) = check_password(&first) {
            first.zeroize();
            println!("{e}. Try again.");
            continue;
        }
        let mut second = ask("The same password again: ")?;
        let same = first == second;
        second.zeroize();
        if same {
            return Ok(first);
        }
        first.zeroize();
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
    match command {
        Command::Generate { out, options } => {
            if let Err(e) = check_out(&out) {
                return fail(&e);
            }
            println!("BuildMed Hub key ceremony\n");
            println!("The keys go in a new folder: {}\n", out.display());
            let mut password = match new_password() {
                Ok(p) => p,
                Err(code) => return code,
            };
            println!("\nMaking the keys. This takes a few seconds...");
            let result = generate(&out, &password, &options);
            password.zeroize();
            match result {
                Ok(g) => {
                    report_generated(&g);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(&e),
            }
        }
        Command::Restore { private, public } => {
            println!("BuildMed Hub restore test\n");
            let mut password = match ask("Key password: ") {
                Ok(p) => p,
                Err(code) => return code,
            };
            let result = verify_restore(&private, &public, &password);
            password.zeroize();
            match result {
                Ok(r) => {
                    report_restored(&r, now());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(&e),
            }
        }
    }
}

fn fail(e: &Error) -> ExitCode {
    eprintln!("\nFAILED: {e}");
    ExitCode::FAILURE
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
    if let Lockdown::NotApplied(why) = &g.lockdown {
        println!(
            "Note: the private folder couldn't be locked to your user ({why}).\n\
             The keys are still protected by the password.\n"
        );
    }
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
            "WARNING: root version 1 expired on {expiry} (UTC). No new release is accepted until\n\
             the root signs a new root version (docs/keys.md, \"Renewing before expiry\")."
        );
    } else if r.expires_at - now < 90 * 86_400 {
        println!(
            "Root version 1 expires on {expiry} (UTC), less than 90 days away. Renew it soon\n\
             (docs/keys.md, \"Renewing before expiry\")."
        );
    } else {
        println!("Root version 1 is valid until {expiry} (UTC).");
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
            Command::Restore { private, public } => {
                assert_eq!(private, PathBuf::from("p"));
                assert_eq!(public, PathBuf::from("q"));
            }
            _ => panic!("verify-restore"),
        }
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
