//! The `hub-keys` command. The owner's steps are in docs/keys.md.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use hub_keys::{
    BackupKey, COPIED, Change, Copy, DEVELOPMENT_DAYS, Error, Extra, LaunchKey, Lockdown,
    OnePassword, Role, Snapshot, Why, authorise, ceremony, check_out, check_passphrase,
    find_program, restore, second_copy, service_keys, test_keys, utc_date,
};
use zeroize::Zeroizing;

const USAGE: &str = "\
Usage:
  hub-keys ceremony    --out <new folder> --development-vault <vault> [--launch-key <name>]
                       [--backup-key]
  hub-keys test        --public <folder> [--role <role>]... [--copy <folder>]
  hub-keys replace     --public <folder> --out <new folder> --role <role>...
                       --why planned|leaked --version <next> [--valid-days <n>]
  hub-keys renew       --public <folder> --out <new folder> --version <next> --valid-days <n>
  hub-keys authorise   --public <folder> --out <new folder> --role stable|development
                       [--days <n>] [--product <id>]...
  hub-keys second-copy --public <folder> --out <new folder>
  hub-keys restore     --public <folder> --copy <folder>
  hub-keys service-keys --out <new folder> [--launch-key <name>] [--backup-key]

A role is root, stable, development or updater. --public is the newest public folder: the
repo's keys/, or the keys folder an earlier command wrote.

ceremony     Makes the four signing keys and the first root, once. With --launch-key it also
             makes the launch pass key, and with --backup-key the accounts service's
             backup key, which needs age installed.
test         Opens every stored key, checks it against the public folder and has it sign.
replace      Makes new keys for the roles named. planned: what the old key signed keeps
             starting. leaked: it stops starting.
renew        Makes the root last longer.
authorise    Lets a release key go on publishing. Development lasts 90 days at most.
second-copy  Copies the root, stable and updater keys to a folder, under a passphrase.
restore      Puts the keys 1Password no longer has back into it, from a second copy.
service-keys Makes another launch pass key or backup key, to replace one.

Keys are kept in 1Password: development in --development-vault, the others in your Private vault
(--private-vault, \"Private\" by default). The
1Password app must be unlocked, with its command-line tool turned on. If it has more than one
account, name one with --account <email or address>. Keys are never shown or written to a file,
except a second copy, which is encrypted.";

struct Vaults {
    account: Option<String>,
    private: String,
    development: Option<String>,
}

impl Vaults {
    /// Opens only the vaults that `roles` need.
    fn open(&self, roles: &[Role]) -> Result<OnePassword, Error> {
        let development = roles.contains(&Role::Development);
        let master = roles.iter().any(|r| *r != Role::Development);
        if development && self.development.is_none() {
            return Err(Error::Options(
                "name the development key's vault with --development-vault".into(),
            ));
        }
        OnePassword::connect(
            find_program("op")?,
            self.account.as_deref(),
            master.then_some(self.private.as_str()),
            self.development.as_deref().filter(|_| development),
        )
    }
}

enum Command {
    Ceremony {
        out: PathBuf,
        launch: Option<String>,
        backup: bool,
    },
    Test {
        public: PathBuf,
        roles: Vec<Role>,
        copy: Option<PathBuf>,
    },
    Change {
        public: PathBuf,
        out: PathBuf,
        change: Change,
    },
    Authorise {
        public: PathBuf,
        out: PathBuf,
        role: Role,
        days: Option<u64>,
        products: Option<Vec<String>>,
    },
    SecondCopy {
        public: PathBuf,
        out: PathBuf,
    },
    Restore {
        public: PathBuf,
        copy: PathBuf,
    },
    ServiceKeys {
        out: PathBuf,
        launch: Option<String>,
        backup: bool,
    },
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `--name value` options, in order.
struct Flags(Vec<(String, String)>);

impl Flags {
    fn all(&mut self, name: &str) -> Vec<String> {
        let (hit, rest): (Vec<_>, Vec<_>) = self.0.drain(..).partition(|(n, _)| n == name);
        self.0 = rest;
        hit.into_iter().map(|(_, v)| v).collect()
    }

    fn one(&mut self, name: &str) -> Result<Option<String>, String> {
        let mut hits = self.all(name);
        match hits.len() {
            0 => Ok(None),
            1 => Ok(hits.pop()),
            _ => Err(format!("`--{name}` is given more than once")),
        }
    }

    fn required(&mut self, name: &str) -> Result<String, String> {
        self.one(name)?
            .ok_or_else(|| format!("`--{name}` is required"))
    }

    fn number(&mut self, name: &str) -> Result<Option<u64>, String> {
        self.one(name)?
            .map(|s| {
                s.parse()
                    .map_err(|_| format!("`--{name}` must be a whole number"))
            })
            .transpose()
    }

    fn roles(&mut self) -> Result<Vec<Role>, String> {
        self.all("role")
            .iter()
            .map(|r| {
                Role::parse(r).ok_or_else(|| {
                    "`--role` must be root, stable, development or updater".to_owned()
                })
            })
            .collect()
    }
}

/// An empty message means "show the help".
fn parse(mut raw: impl Iterator<Item = String>) -> Result<(Command, Vaults), String> {
    let command = raw.next().ok_or_else(String::new)?;
    let mut flags = Flags(Vec::new());
    while let Some(flag) = raw.next() {
        if flag == "--help" || flag == "-h" {
            return Err(String::new());
        }
        let name = flag
            .strip_prefix("--")
            .ok_or_else(|| format!("unexpected argument `{flag}`"))?;
        if name == "backup-key" {
            flags.0.push((name.to_owned(), String::new()));
            continue;
        }
        let value = raw
            .next()
            .filter(|v| !v.is_empty() && !v.starts_with("--"))
            .ok_or_else(|| format!("`{flag}` needs a value"))?;
        flags.0.push((name.to_owned(), value));
    }
    let f = &mut flags;
    let vaults = Vaults {
        account: f.one("account")?,
        private: f.one("private-vault")?.unwrap_or_else(|| "Private".into()),
        development: f.one("development-vault")?,
    };
    let command = match command.as_str() {
        "--help" | "-h" | "help" => return Err(String::new()),
        "ceremony" => Command::Ceremony {
            out: f.required("out")?.into(),
            launch: f.one("launch-key")?,
            backup: f.one("backup-key")?.is_some(),
        },
        "test" => {
            let copy = f.one("copy")?.map(PathBuf::from);
            let mut roles = f.roles()?;
            if roles.is_empty() {
                roles = match copy {
                    Some(_) => COPIED.to_vec(),
                    None => Role::ALL.to_vec(),
                };
            }
            Command::Test {
                public: f.required("public")?.into(),
                roles,
                copy,
            }
        }
        name @ ("replace" | "renew") => {
            let public = f.required("public")?.into();
            let out = f.required("out")?.into();
            let version = f.number("version")?;
            let valid_days = f.number("valid-days")?;
            let (replace, why) = if name == "replace" {
                let roles: BTreeSet<Role> = f.roles()?.into_iter().collect();
                if roles.is_empty() {
                    return Err("`--role` is required".into());
                }
                let why = match f.required("why")?.as_str() {
                    "planned" => Why::Planned,
                    "leaked" => Why::Leaked,
                    _ => return Err("`--why` must be planned or leaked".into()),
                };
                (roles, why)
            } else {
                if valid_days.is_none() {
                    return Err("`--valid-days` is required".into());
                }
                (BTreeSet::new(), Why::Planned)
            };
            Command::Change {
                public,
                out,
                change: Change {
                    replace,
                    why,
                    version,
                    valid_days,
                },
            }
        }
        "authorise" => {
            let roles = f.roles()?;
            let [role] = roles[..] else {
                return Err("give one `--role`".into());
            };
            let products = f.all("product");
            Command::Authorise {
                public: f.required("public")?.into(),
                out: f.required("out")?.into(),
                role,
                days: f.number("days")?,
                products: (!products.is_empty()).then_some(products),
            }
        }
        "second-copy" => Command::SecondCopy {
            public: f.required("public")?.into(),
            out: f.required("out")?.into(),
        },
        "restore" => Command::Restore {
            public: f.required("public")?.into(),
            copy: f.required("copy")?.into(),
        },
        "service-keys" => {
            let launch = f.one("launch-key")?;
            let backup = f.one("backup-key")?.is_some();
            if launch.is_none() && !backup {
                return Err("name `--launch-key`, `--backup-key` or both".into());
            }
            Command::ServiceKeys {
                out: f.required("out")?.into(),
                launch,
                backup,
            }
        }
        other => return Err(format!("unknown command `{other}`")),
    };
    match flags.0.first() {
        Some((name, _)) => Err(format!("this command has no option `--{name}`")),
        None => Ok((command, vaults)),
    }
}

/// Says what is about to happen and waits for the word `yes`.
fn confirm(plan: &[String]) -> Result<(), Error> {
    println!("This will:");
    for line in plan {
        println!("  - {line}");
    }
    print!("\nType yes to go on: ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let read = std::io::stdin().lock().read_line(&mut answer);
    if read.is_err() || answer.trim() != "yes" {
        return Err(Error::Options("stopped; nothing was changed".into()));
    }
    println!();
    Ok(())
}

fn passphrase(prompt: &str) -> Result<Zeroizing<String>, Error> {
    rpassword::prompt_password(prompt)
        .map(Zeroizing::new)
        .map_err(|e| Error::Options(format!("couldn't read the passphrase: {e}")))
}

fn new_passphrase() -> Result<Zeroizing<String>, Error> {
    println!(
        "Choose a passphrase for this copy, and keep it apart from both the copy and 1Password.\n\
         Nothing appears while you type."
    );
    let first = passphrase("Passphrase: ")?;
    check_passphrase(&first)?;
    if passphrase("The same again: ")? != first {
        return Err(Error::Options("the two passphrases differ".into()));
    }
    Ok(first)
}

/// The keys for other services that were asked for.
fn extras(launch: Option<&str>, backup: bool) -> Result<Vec<Box<dyn Extra>>, Error> {
    let mut extras: Vec<Box<dyn Extra>> = Vec::new();
    if let Some(kid) = launch {
        extras.push(Box::new(LaunchKey::make(kid)?));
    }
    if backup {
        extras.push(Box::new(BackupKey::make(find_program("age-keygen")?)?));
    }
    Ok(extras)
}

fn save_plan(extras: &[Box<dyn Extra>]) -> impl Iterator<Item = String> {
    extras
        .iter()
        .map(|extra| format!("Save a new \"{}\" in your own vault", extra.title()))
}

fn print_public(extras: &[Box<dyn Extra>]) {
    for extra in extras {
        print!("\n{}, public line:\n{}", extra.title(), extra.public_line());
    }
}

/// The 1Password account in use. Whoever makes keys must see which it is.
fn account(keys: &OnePassword) -> Result<String, Error> {
    let account = keys.account().ok_or_else(|| {
        Error::Options(
            "1Password's command-line tool knows no account. In the 1Password app, turn on \
             Settings, Developer, Integrate with 1Password CLI"
                .into(),
        )
    })?;
    Ok(format!("Use the 1Password account {account}"))
}

const TRIAL: &str = "Save a test item, read it back and delete it, in each vault";

fn describe(s: &Snapshot, now: u64) {
    let root = s.root();
    println!(
        "Root version {}, valid until {} (UTC)\n",
        root.version(),
        utc_date(root.expires_at())
    );
    println!(
        "{:<12} {:<18} {:<7} May publish until",
        "Key", "ID", "Epoch"
    );
    for role in Role::ALL {
        let Some(key) = s.key(role) else { continue };
        let epoch = s.live(role).map(|(n, _)| n.to_string());
        let until = s.authorisation(role).map(|a| utc_date(a.expires_at()));
        println!(
            "{:<12} {:<18} {:<7} {}",
            role.name(),
            key.key_id().to_string(),
            epoch.as_deref().unwrap_or("-"),
            until.as_deref().unwrap_or("-")
        );
    }
    if root.expires_at() < now + 90 * 86_400 {
        println!("\nWARNING: the root has less than 90 days left. Renew it (docs/keys.md).");
    }
}

fn wrote(out: &Path, s: &Snapshot, now: u64) {
    println!("\nDone. Public files, safe to share: {}\n", out.display());
    describe(s, now);
    println!(
        "\nThe updater key for tauri.conf.json's plugins.updater.pubkey:\n{}",
        s.updater_config()
    );
}

fn run(command: Command, vaults: &Vaults, now: u64) -> Result<(), Error> {
    let say = &mut |line: String| println!("{line}");
    match command {
        Command::Ceremony {
            out,
            launch,
            backup,
        } => {
            check_out(&out)?;
            let keys = vaults.open(&Role::ALL)?;
            let extras = extras(launch.as_deref(), backup)?;
            let mut plan = vec![
                account(&keys)?,
                TRIAL.into(),
                "Make four new signing keys: root, stable, development and updater".to_owned(),
                format!(
                    "Save root, stable and updater in your own vault \"{}\"",
                    vaults.private
                ),
                format!(
                    "Save development in \"{}\", which the publishing job can read",
                    vaults.development.as_deref().unwrap_or_default()
                ),
            ];
            plan.extend(save_plan(&extras));
            plan.push(format!("Write only public files to {}", out.display()));
            for title in keys.check_unused(&extras)? {
                plan.push(format!(
                    "Leave \"{title}\" alone, which is there already. This makes a SEPARATE set of \
                     keys, which hubs using that one won't accept"
                ));
            }
            confirm(&plan)?;
            keys.trial()?;
            println!("The test items came back unchanged and are deleted.\n");
            let snapshot = ceremony(&keys, &out, &extras, now, say).inspect_err(|_| {
                eprintln!(
                    "\nThe ceremony didn't finish, so nothing uses the keys saved above, if any. \
                     Archive those items in 1Password, then run it again."
                );
            })?;
            wrote(&out, &snapshot, now);
            print_public(&extras);
        }
        Command::ServiceKeys {
            out,
            launch,
            backup,
        } => {
            check_out(&out)?;
            let keys = vaults.open(&[Role::Root])?;
            let extras = extras(launch.as_deref(), backup)?;
            let mut plan = vec![account(&keys)?, TRIAL.into()];
            plan.extend(save_plan(&extras));
            plan.push(format!("Write only public lines to {}", out.display()));
            keys.check_unused(&extras)?;
            confirm(&plan)?;
            keys.trial()?;
            service_keys(&keys, &out, &extras, say)?;
            println!("\nDone. Public files, safe to share: {}", out.display());
            print_public(&extras);
        }
        Command::Test {
            public,
            roles,
            copy,
        } => {
            let snapshot = Snapshot::read(&public)?;
            match copy {
                Some(dir) => {
                    let copy = Copy::new(dir, passphrase("The copy's passphrase: ")?);
                    test_keys(&copy, &snapshot, &roles, say)?;
                }
                None => test_keys(&vaults.open(&roles)?, &snapshot, &roles, say)?,
            }
            println!("\nPASSED.\n");
            describe(&snapshot, now);
        }
        Command::Change {
            public,
            out,
            change,
        } => {
            check_out(&out)?;
            let snapshot = Snapshot::read(&public)?;
            let changes = change.check(&snapshot, now)?;
            let mut roles: Vec<Role> = change.replace.iter().copied().collect();
            roles.push(Role::Root);
            let keys = vaults.open(&roles)?;
            let mut plan = vec![account(&keys)?];
            plan.extend(changes);
            confirm(&plan)?;
            let next = change.apply(snapshot, &keys, now, say)?;
            next.write(&out)?;
            wrote(&out, &next, now);
        }
        Command::Authorise {
            public,
            out,
            role,
            days,
            products,
        } => {
            check_out(&out)?;
            let snapshot = Snapshot::read(&public)?;
            let keys = vaults.open(&[Role::Root])?;
            let lasts = match (days, role) {
                (Some(days), _) => format!("{days} days from now"),
                (None, Role::Development) => format!("{DEVELOPMENT_DAYS} days from now"),
                (None, _) => "as long as the root".into(),
            };
            let mut plan = vec![
                account(&keys)?,
                format!(
                    "Let the {} key publish for {lasts}, in place of its current permission",
                    role.name()
                ),
            ];
            if let Some(products) = &products {
                plan.push(format!("Let it publish only {}", products.join(" and ")));
            }
            confirm(&plan)?;
            let next = authorise(snapshot, &keys, role, products, days, now)?;
            next.write(&out)?;
            wrote(&out, &next, now);
        }
        Command::SecondCopy { public, out } => {
            check_out(&out)?;
            let snapshot = Snapshot::read(&public)?;
            let keys = vaults.open(&COPIED)?;
            confirm(&[
                account(&keys)?,
                format!(
                    "Copy the root, stable and updater keys from 1Password to {}, under a \
                     passphrase you choose",
                    out.display()
                ),
            ])?;
            let lockdown = second_copy(&keys, &snapshot, &out, new_passphrase()?, say)?;
            if let Lockdown::NotApplied(why) = lockdown {
                println!(
                    "\nThis drive can't limit the folder to your user ({why}), which is normal \
                     for a USB stick. The passphrase protects the keys."
                );
            }
            println!("\nDone. The copy is in {}", out.display());
        }
        Command::Restore { public, copy } => {
            let snapshot = Snapshot::read(&public)?;
            let keys = vaults.open(&COPIED)?;
            confirm(&[
                account(&keys)?,
                "Check the root, stable and updater keys in 1Password".into(),
                format!(
                    "Check those it no longer has in the copy, and save them in your own vault \
                     \"{}\"",
                    vaults.private
                ),
            ])?;
            let copy = Copy::new(copy, passphrase("The copy's passphrase: ")?);
            restore(&copy, &keys, &snapshot, say)?;
            println!("\nDone. All three are in 1Password, and they work.");
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let (command, vaults) = match parse(std::env::args().skip(1)) {
        Ok(parsed) => parsed,
        Err(message) if message.is_empty() => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("hub-keys: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(command, &vaults, now()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("\nFAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Result<Command, String> {
        parse(s.split_whitespace().map(str::to_owned)).map(|(command, _)| command)
    }

    #[test]
    fn parses_each_command() {
        assert!(matches!(
            args("ceremony --out o --development-vault V --backup-key --launch-key launch-x").unwrap(),
            Command::Ceremony { launch: Some(kid), backup: true, .. } if kid == "launch-x"
        ));
        assert!(matches!(
            args("test --public p").unwrap(),
            Command::Test { roles, copy: None, .. } if roles == Role::ALL
        ));
        assert!(matches!(
            args("test --public p --copy c").unwrap(),
            Command::Test { roles, .. } if roles == COPIED
        ));
        let Command::Change { change, .. } = args(
            "replace --public p --out o --role development --role root --why leaked --version 3",
        )
        .unwrap() else {
            panic!("replace")
        };
        assert_eq!(change.replace, [Role::Root, Role::Development].into());
        assert_eq!((change.why, change.version), (Why::Leaked, Some(3)));
        assert!(matches!(
            args("authorise --public p --out o --role development --days 30").unwrap(),
            Command::Authorise {
                role: Role::Development,
                days: Some(30),
                products: None,
                ..
            }
        ));
    }

    #[test]
    fn refuses_bad_input() {
        for (line, says) in [
            ("ceremony", "--out"),
            ("ceremony --out a --out b", "more than once"),
            ("ceremony --out a --colour red", "--colour"),
            ("replace --public p --out o --why leaked", "--role"),
            ("replace --public p --out o --role stable", "--why"),
            (
                "replace --public p --out o --role beta --why leaked",
                "--role",
            ),
            (
                "replace --public p --out o --role stable --why leaked --version x",
                "whole number",
            ),
            ("renew --public p --out o --version 2", "--valid-days"),
            // Which channel a key signs isn't an option.
            (
                "authorise --public p --out o --role development --channel stable",
                "--channel",
            ),
            (
                "authorise --public p --out o --role stable --role development",
                "one",
            ),
            ("test --public", "needs a value"),
            ("sign", "unknown command"),
        ] {
            let error = args(line).err().unwrap_or_default();
            assert!(error.contains(says), "{line}: {error}");
        }
        assert!(args("").err().unwrap().is_empty());
    }
}
