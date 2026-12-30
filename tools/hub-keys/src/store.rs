//! Where private keys are kept: 1Password, or a folder that is a second copy.
//! Keys travel to and from 1Password's command-line tool (`op`) through
//! pipes, never in a file or a command argument, which other programs can
//! read (<https://www.1password.dev/cli/item-create>).

use std::borrow::Cow;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use hub_engine::trust::sig::PublicKey;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Error, Role, Secret, files};

/// Keeps private keys, each under its role and key ID.
pub trait KeyStore {
    fn save(&self, secret: &Secret, public: &PublicKey) -> Result<(), Error>;
    fn load(&self, role: Role, key_id: &str) -> Result<Secret, Error>;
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

/// Borrows from the reply where it can, so the reply's wiped buffer stays the
/// only copy.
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

#[derive(Deserialize)]
struct Vault {
    id: String,
    #[serde(rename = "type", default)]
    kind: String,
}

/// 1Password, through `op`. The master keys and the Development key live in
/// different vaults: only the owner can open the first.
#[derive(Debug)]
pub struct OnePassword {
    op: PathBuf,
    master: Option<String>,
    development: Option<String>,
}

impl OnePassword {
    /// Finds the vaults by name. `master` must be the owner's own Private
    /// vault, which no service account can open, and `development` must not.
    pub fn connect(
        op: PathBuf,
        master: Option<&str>,
        development: Option<&str>,
    ) -> Result<Self, Error> {
        let mut found = Self {
            op,
            master: None,
            development: None,
        };
        if let Some(name) = master {
            let vault = found.vault(name)?;
            if vault.kind != "PERSONAL" {
                return Err(Error::Vault(format!(
                    "\"{name}\" isn't your own Private vault (1Password calls it {:?}). The master \
                     keys go only where nobody else and no service account can read them",
                    vault.kind
                )));
            }
            found.master = Some(vault.id);
        }
        if let Some(name) = development {
            let vault = found.vault(name)?;
            if vault.kind == "PERSONAL" {
                return Err(Error::Vault(format!(
                    "\"{name}\" is a Private vault, which the publishing job can't read. Name the \
                     vault it uses"
                )));
            }
            found.development = Some(vault.id);
        }
        Ok(found)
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

    fn vault_for(&self, role: Role) -> Result<&str, Error> {
        let (vault, flag) = match role {
            Role::Development => (&self.development, "--development-vault"),
            Role::Root | Role::Stable | Role::Updater => (&self.master, "--private-vault"),
        };
        vault.as_deref().ok_or_else(|| {
            Error::Options(format!("name the {} key's vault with {flag}", role.name()))
        })
    }

    /// Runs `op`. Its answers can hold keys, even without `--reveal`, so they
    /// are wiped after use and never shown; nor are its error messages when
    /// it was given a key.
    fn run(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        what: &str,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let failed = |why: String| Error::Vault(format!("1Password couldn't {what}: {why}"));
        let mut child = Command::new(&self.op)
            .args(args)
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
    fn create(&self, vault: &str, item: &NewItem<'_>) -> Result<String, Error> {
        // Sized up front: a growing buffer would leave copies behind.
        let mut json = Zeroizing::new(Vec::with_capacity(64 * 1024));
        serde_json::to_writer(&mut *json, item).expect("serialises");
        let reply = self.run(
            &["item", "create", "-", "--vault", vault, "--format", "json"],
            Some(&json),
            "save the item",
        )?;
        serde_json::from_slice(&reply)
            .map(|made: Made| made.id)
            .map_err(|_| Error::Vault("couldn't read op's answer about the new item".into()))
    }

    /// Saves, reads back and deletes a throwaway item in each vault, so a
    /// problem with a vault, a prompt or the format shows before any key exists.
    pub fn trial(&self) -> Result<(), Error> {
        for vault in [&self.master, &self.development].into_iter().flatten() {
            let value = Secret::password()?;
            let id = self.create(
                vault,
                &NewItem {
                    title: "TEST hub ceremony, safe to delete",
                    category: "PASSWORD",
                    fields: vec![NewField::concealed("key_file", KEY_FILE, &value)],
                },
            )?;
            let back = self.read(vault, &id, [KEY_FILE]);
            // Deleted whatever came back.
            self.run(
                &["item", "delete", &id, "--vault", vault],
                None,
                "delete the test item",
            )?;
            if *back?[0] != *value {
                return Err(Error::Vault(
                    "1Password gave back something else than was saved".into(),
                ));
            }
        }
        Ok(())
    }

    /// Reads fields back by the item's title, from the server, not the cache.
    fn read<const N: usize>(
        &self,
        vault: &str,
        title: &str,
        labels: [&str; N],
    ) -> Result<[Zeroizing<String>; N], Error> {
        let reply = self.run(
            &[
                "item",
                "get",
                title,
                "--vault",
                vault,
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

    fn keep(&self, extra: &dyn Extra) -> Result<Zeroizing<String>, Error> {
        let vault = self.vault_for(Role::Root)?;
        let (title, line) = (extra.title(), extra.public_line());
        self.create(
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
        let [file] = self.read(vault, &title, [KEY_FILE])?;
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

    fn keep(&self, _: &dyn Extra) -> Result<Zeroizing<String>, Error> {
        Err(Error::Options(
            "a second copy holds only the hub's keys".into(),
        ))
    }
}
