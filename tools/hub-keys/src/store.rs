//! Where private keys are kept: 1Password, or a folder that is a second copy.
//! Keys travel to and from 1Password's command-line tool (`op`) through
//! pipes, never in a file or a command argument, which other programs can
//! read (<https://www.1password.dev/cli/item-create>).

use std::borrow::Cow;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hub_engine::trust::sig::PublicKey;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Error, Role, Secret, files};

/// Finds a program in `PATH`, with its full path. Windows would also start one
/// from this program's own folder or the current one, and that folder came
/// from a download.
pub fn find_program(name: &str) -> Result<PathBuf, Error> {
    let own = std::env::current_exe().and_then(|p| p.canonicalize()).ok();
    let own = own.as_deref().and_then(Path::parent);
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute() && dir.canonicalize().ok().as_deref() != own)
        .map(|dir| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|file| file.is_file())
        .ok_or_else(|| {
            Error::Options(format!(
                "the program `{name}` isn't installed (docs/keys.md lists what is needed)"
            ))
        })
}

/// Keeps private keys, each under its role and key ID.
pub trait KeyStore {
    fn save(&self, secret: &Secret, public: &PublicKey) -> Result<(), Error>;
    fn load(&self, role: Role, key_id: &str) -> Result<Secret, Error>;
    /// Whether anything is kept under this role and key ID, usable or not.
    fn has(&self, role: Role, key_id: &str) -> Result<bool, Error>;
    /// Saves another service's key and returns the file that reading it back
    /// gives.
    fn keep(&self, extra: &dyn Extra) -> Result<Zeroizing<String>, Error>;
}

/// A key the ceremony makes for another service: a small text file, and a
/// public line to hand over.
pub trait Extra {
    fn title(&self) -> String;
    fn note(&self) -> &'static str;
    fn file(&self) -> &str;
    fn public_line(&self) -> String;
    /// The public line's file name.
    fn public_file(&self) -> String;
    /// Checks that `stored` is this key's file and works with the public line.
    fn prove(&self, stored: &str) -> Result<(), Error>;
}

/// The trial's text is at least this long. The longest real value is a
/// post-quantum backup key's file, about 2,100 characters.
const TRIAL_LEN: usize = 4096;

const PASSWORD: &str = "password";
const KEY_FILE: &str = "key file";
const PUBLIC_KEY: &str = "public key";

#[derive(Serialize)]
struct NewItem<'a> {
    title: &'a str,
    category: &'a str,
    fields: Vec<NewField<'a>>,
}

#[derive(Serialize)]
struct NewField<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    purpose: Option<&'a str>,
    label: &'a str,
    value: &'a str,
}

impl<'a> NewField<'a> {
    fn concealed(id: &'a str, label: &'a str, value: &'a str) -> Self {
        Self {
            id,
            kind: "CONCEALED",
            purpose: None,
            label,
            value,
        }
    }

    fn text(id: &'a str, label: &'a str, value: &'a str) -> Self {
        Self {
            id,
            kind: "STRING",
            purpose: None,
            label,
            value,
        }
    }

    fn purpose(mut self, purpose: &'a str) -> Self {
        self.purpose = Some(purpose);
        self
    }
}

/// Borrows from the reply where it can. A value with an escaped line break
/// can't be borrowed, so parsing leaves an unwiped copy of it in memory.
#[derive(Deserialize)]
struct Item<'a> {
    #[serde(borrow, default)]
    fields: Vec<Field<'a>>,
}

#[derive(Deserialize)]
struct Field<'a> {
    #[serde(borrow, default)]
    label: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    value: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Made {
    id: String,
}

#[derive(Debug, Deserialize)]
struct Vault {
    id: String,
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
}

/// An item in a vault's list, which holds no secrets.
#[derive(Deserialize)]
struct Listed {
    title: String,
}

/// An account `op` can use, as `op account list` gives it.
#[derive(Clone, Debug, Deserialize)]
struct Account {
    url: String,
    email: String,
    user_uuid: String,
    account_uuid: String,
}

impl Account {
    fn is(&self, name: &str) -> bool {
        [&self.url, &self.email, &self.user_uuid, &self.account_uuid]
            .iter()
            .any(|v| v.eq_ignore_ascii_case(name))
    }
}

impl std::fmt::Display for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at {}", self.email, self.url)
    }
}

/// 1Password, through `op`. The master keys and the Development key live in
/// different vaults: only the owner can open the first.
#[derive(Debug)]
pub struct OnePassword {
    op: PathBuf,
    account: Option<Account>,
    master: Option<Vault>,
    development: Option<Vault>,
}

impl OnePassword {
    /// Finds the account and the vaults by name. `master` must be the owner's
    /// own Private vault, which no service account can open, and
    /// `development` must not. Without `account`, there must be only one:
    /// otherwise `op` would pick.
    pub fn connect(
        op: PathBuf,
        account: Option<&str>,
        master: Option<&str>,
        development: Option<&str>,
    ) -> Result<Self, Error> {
        let mut found = Self {
            op,
            account: None,
            master: None,
            development: None,
        };
        found.account = found.choose_account(account)?;
        if let Some(name) = master {
            let vault = found.vault(name)?;
            if vault.kind != "PERSONAL" {
                return Err(Error::Vault(format!(
                    "\"{name}\" isn't your own Private vault (1Password calls it {:?}). The master \
                     keys go only where nobody else and no service account can read them",
                    vault.kind
                )));
            }
            found.master = Some(vault);
        }
        if let Some(name) = development {
            let vault = found.vault(name)?;
            if vault.kind == "PERSONAL" {
                return Err(Error::Vault(format!(
                    "\"{name}\" is a Private vault, which the publishing job can't read. Name the \
                     vault it uses"
                )));
            }
            found.development = Some(vault);
        }
        Ok(found)
    }

    /// Every later call names the account chosen here.
    fn choose_account(&self, name: Option<&str>) -> Result<Option<Account>, Error> {
        let reply = self.run(
            &["account", "list", "--format", "json"],
            None,
            "list its accounts",
        )?;
        let all: Vec<Account> = serde_json::from_slice(&reply)
            .map_err(|_| Error::Vault("couldn't read op's answer about its accounts".into()))?;
        let listed = || {
            let lines: Vec<String> = all.iter().map(|a| format!("\n  {a}")).collect();
            lines.concat()
        };
        let mut hits = all.iter().filter(|a| name.is_none_or(|n| a.is(n)));
        match (name, hits.next(), hits.next()) {
            (_, Some(only), None) => Ok(Some(only.clone())),
            // A service account isn't in the list. It has no Private vault.
            (None, None, _) => Ok(None),
            (None, Some(_), Some(_)) => Err(Error::Vault(format!(
                "1Password has more than one account here. Name the one to use with --account and \
                 its email or address:{}",
                listed()
            ))),
            (Some(name), Some(_), Some(_)) => Err(Error::Vault(format!(
                "\"{name}\" fits more than one 1Password account. Use the other of its email and \
                 address:{}",
                listed()
            ))),
            (Some(name), None, _) => Err(Error::Vault(format!(
                "1Password has no account \"{name}\" here:{}",
                listed()
            ))),
        }
    }

    /// The account in use, for the person to check.
    pub fn account(&self) -> Option<String> {
        self.account.as_ref().map(ToString::to_string)
    }

    fn vault(&self, name: &str) -> Result<Vault, Error> {
        let reply = self.run(
            &["vault", "get", name, "--format", "json"],
            None,
            "open the vault",
        )?;
        serde_json::from_slice(&reply)
            .map_err(|_| Error::Vault("couldn't read op's answer about the vault".into()))
    }

    fn vault_for(&self, role: Role) -> Result<&Vault, Error> {
        let (vault, flag) = match role {
            Role::Development => (&self.development, "--development-vault"),
            Role::Root | Role::Stable | Role::Updater => (&self.master, "--private-vault"),
        };
        vault.as_ref().ok_or_else(|| {
            Error::Options(format!("name the {} key's vault with {flag}", role.name()))
        })
    }

    /// Runs `op`. Its answers can hold keys, even without `--reveal`, so they
    /// are never shown, and the buffer they end up in is wiped after use;
    /// smaller ones it outgrew while reading are not. Its error messages
    /// aren't shown either when it was given a key.
    fn run(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        what: &str,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let failed = |why: String| Error::Vault(format!("1Password couldn't {what}: {why}"));
        let mut command = Command::new(&self.op);
        command.args(args);
        if let Some(account) = &self.account {
            command.args(["--account", &account.user_uuid]);
        }
        let mut child = command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| failed(format!("its command-line tool `op` didn't start ({e})")))?;
        // Dropping stdin after the write is what tells `op` it has everything.
        let wrote = match (input, child.stdin.take()) {
            (Some(bytes), Some(mut stdin)) => stdin.write_all(bytes),
            _ => Ok(()),
        };
        let out = child
            .wait_with_output()
            .map_err(|e| failed(e.to_string()))?;
        let reply = Zeroizing::new(out.stdout);
        if !out.status.success() || wrote.is_err() {
            let why = if input.is_some() {
                "it refused the item. Unlock 1Password, approve its prompt and try again".into()
            } else {
                String::from_utf8_lossy(&out.stderr).trim().to_owned()
            };
            return Err(failed(why));
        }
        Ok(reply)
    }

    /// Saves an item and returns its ID.
    fn create(&self, vault: &Vault, item: &NewItem<'_>) -> Result<String, Error> {
        // Sized up front: a growing buffer would leave copies behind.
        let mut json = Zeroizing::new(Vec::with_capacity(64 * 1024));
        serde_json::to_writer(&mut *json, item).expect("serialises");
        let reply = self.run(
            &[
                "item", "create", "-", "--vault", &vault.id, "--format", "json",
            ],
            Some(&json),
            "save the item",
        )?;
        serde_json::from_slice(&reply)
            .map(|made: Made| made.id)
            .map_err(|_| Error::Vault("couldn't read op's answer about the new item".into()))
    }

    /// Saves, reads back and deletes a throwaway item in each vault, so a
    /// problem with a vault, a prompt or the format shows before any key exists.
    /// Its values have the shape of the real ones: several lines that end in a
    /// line break, longer than any key, and one long public line.
    pub fn trial(&self) -> Result<(), Error> {
        for vault in [&self.master, &self.development].into_iter().flatten() {
            let password = Secret::password()?;
            let mut file = Zeroizing::new(String::with_capacity(TRIAL_LEN + 64));
            while file.len() < TRIAL_LEN {
                file.push_str(&Secret::password()?);
                file.push('\n');
            }
            let line = file.replace('\n', "");
            let id = self.create(
                vault,
                &NewItem {
                    title: "TEST hub ceremony, safe to delete",
                    category: "PASSWORD",
                    fields: vec![
                        NewField::concealed("password", PASSWORD, &password).purpose("PASSWORD"),
                        NewField::concealed("key_file", KEY_FILE, &file),
                        NewField::text("public_key", PUBLIC_KEY, &line),
                    ],
                },
            )?;
            let back = self.read(vault, &id, [PASSWORD, KEY_FILE, PUBLIC_KEY]);
            // Deleted whatever came back.
            self.run(
                &["item", "delete", &id, "--vault", &vault.id],
                None,
                "delete the test item",
            )?;
            for (back, (field, saved)) in back?.iter().zip([
                (PASSWORD, password.as_str()),
                (KEY_FILE, file.as_str()),
                (PUBLIC_KEY, line.as_str()),
            ]) {
                if back.as_str() != saved {
                    return Err(Error::Vault(format!(
                        "1Password gave back another \"{field}\" than was saved in \"{}\"",
                        vault.name
                    )));
                }
            }
        }
        Ok(())
    }

    /// The titles of a vault's items, archived ones left out.
    fn titles(&self, vault: &Vault) -> Result<Vec<String>, Error> {
        let reply = self.run(
            &[
                "item",
                "list",
                "--vault",
                &vault.id,
                "--format",
                "json",
                "--cache=false",
            ],
            None,
            "list the vault's items",
        )?;
        let items: Vec<Listed> = serde_json::from_slice(&reply)
            .map_err(|_| Error::Vault("couldn't read op's list of items".into()))?;
        Ok(items.into_iter().map(|i| i.title).collect())
    }

    /// Refuses titles that an item in the Private vault already has. An
    /// extra is opened later by its title, which must then name one item.
    /// Returns the signing keys that are already there.
    pub fn check_unused(&self, extras: &[Box<dyn Extra>]) -> Result<Vec<String>, Error> {
        let vault = self.vault_for(Role::Root)?;
        let titles = self.titles(vault)?;
        for extra in extras {
            let title = extra.title();
            if titles.contains(&title) {
                return Err(Error::Vault(format!(
                    "\"{}\" already has an item called \"{title}\". If a stopped ceremony left \
                     it, archive it in 1Password and run this again. If it is in use, stop",
                    vault.name
                )));
            }
        }
        let signing = titles.into_iter().filter(|t| Role::is_title(t));
        Ok(signing.collect())
    }

    /// Reads a field the way its user will: `op read` with its reference.
    /// `op` ends what it prints with a line break of its own.
    fn read_reference(&self, vault: &Vault, title: &str) -> Result<Zeroizing<String>, Error> {
        let reference = format!("op://{}/{title}/{KEY_FILE}", vault.name);
        let reply = self.run(
            &["read", &reference, "--cache=false"],
            None,
            &format!("read \"{reference}\""),
        )?;
        std::str::from_utf8(&reply)
            .map(|text| Zeroizing::new(text.to_owned()))
            .map_err(|_| Error::Vault(format!("\"{reference}\" isn't text")))
    }

    /// Reads fields back by the item's title or ID, from the server, not the
    /// cache.
    fn read<const N: usize>(
        &self,
        vault: &Vault,
        title: &str,
        labels: [&str; N],
    ) -> Result<[Zeroizing<String>; N], Error> {
        let reply = self.run(
            &[
                "item",
                "get",
                title,
                "--vault",
                &vault.id,
                "--format",
                "json",
                "--reveal",
                "--cache=false",
            ],
            None,
            &format!("open \"{title}\""),
        )?;
        let item: Item<'_> = serde_json::from_slice(&reply)
            .map_err(|_| Error::Vault(format!("couldn't read op's answer about \"{title}\"")))?;
        let mut values = Vec::new();
        for label in labels {
            let value = item
                .fields
                .iter()
                .find(|f| f.label.as_deref() == Some(label))
                .and_then(|f| f.value.as_deref())
                .ok_or_else(|| Error::Vault(format!("\"{title}\" has no \"{label}\"")))?;
            values.push(Zeroizing::new(value.to_owned()));
        }
        Ok(values
            .try_into()
            .unwrap_or_else(|_| unreachable!("one value per label")))
    }
}

impl KeyStore for OnePassword {
    fn save(&self, secret: &Secret, public: &PublicKey) -> Result<(), Error> {
        let title = secret.role.title(&public.key_id().to_string());
        let note = "A BuildMed Hub signing key, encrypted with this item's password. Keep the \
                    title as it is. What it's for and how to replace it: docs/keys.md in the hub \
                    repository.";
        let vault = self.vault_for(secret.role)?;
        self.create(
            vault,
            &NewItem {
                title: &title,
                category: "PASSWORD",
                fields: vec![
                    NewField::concealed("password", PASSWORD, &secret.password).purpose("PASSWORD"),
                    NewField::concealed("key_file", KEY_FILE, &secret.file),
                    NewField::text("public_key", PUBLIC_KEY, public.as_str()),
                    NewField::text("notesPlain", "notesPlain", note).purpose("NOTES"),
                ],
            },
        )
        .map(drop)
    }

    fn load(&self, role: Role, key_id: &str) -> Result<Secret, Error> {
        let vault = self.vault_for(role)?;
        let [password, file] = self.read(vault, &role.title(key_id), [PASSWORD, KEY_FILE])?;
        Ok(Secret {
            role,
            file,
            password,
        })
    }

    fn has(&self, role: Role, key_id: &str) -> Result<bool, Error> {
        let titles = self.titles(self.vault_for(role)?)?;
        Ok(titles.contains(&role.title(key_id)))
    }

    fn keep(&self, extra: &dyn Extra) -> Result<Zeroizing<String>, Error> {
        let vault = self.vault_for(Role::Root)?;
        let (title, line) = (extra.title(), extra.public_line());
        let id = self.create(
            vault,
            &NewItem {
                title: &title,
                category: "PASSWORD",
                fields: vec![
                    NewField::concealed("key_file", KEY_FILE, extra.file()),
                    NewField::text("public_key", PUBLIC_KEY, line.trim_end()),
                    NewField::text("notesPlain", "notesPlain", extra.note()).purpose("NOTES"),
                ],
            },
        )?;
        let [file] = self.read(vault, &id, [KEY_FILE])?;
        // Nothing finds these by ID later, so their reference must work too.
        let named = self.read_reference(vault, &title)?;
        if named.trim_end() != file.trim_end() {
            return Err(Error::Vault(format!(
                "`op read` gives something else for \"{title}\" than the item holds"
            )));
        }
        Ok(file)
    }
}

/// A second copy: a folder of keys, all under one passphrase. It is made once
/// and only read afterwards.
pub struct Copy {
    dir: PathBuf,
    passphrase: Zeroizing<String>,
}

impl Copy {
    pub fn new(dir: PathBuf, passphrase: Zeroizing<String>) -> Self {
        Self { dir, passphrase }
    }

    fn file(role: Role, key_id: &str) -> String {
        format!("{}-{key_id}.key", role.name())
    }
}

impl KeyStore for Copy {
    fn save(&self, secret: &Secret, public: &PublicKey) -> Result<(), Error> {
        let name = Self::file(secret.role, &public.key_id().to_string());
        let copy = secret.with_password(self.passphrase.clone())?;
        files::write_private(&self.dir.join(name), copy.file.as_bytes())
    }

    fn load(&self, role: Role, key_id: &str) -> Result<Secret, Error> {
        let path = self.dir.join(Self::file(role, key_id));
        let file = std::fs::read_to_string(&path)
            .map(Zeroizing::new)
            .map_err(|e| Error::Io(path, e))?;
        Ok(Secret {
            role,
            file,
            password: self.passphrase.clone(),
        })
    }

    fn has(&self, role: Role, key_id: &str) -> Result<bool, Error> {
        Ok(self.dir.join(Self::file(role, key_id)).exists())
    }

    fn keep(&self, _: &dyn Extra) -> Result<Zeroizing<String>, Error> {
        Err(Error::Options(
            "a second copy holds only the hub's keys".into(),
        ))
    }
}
