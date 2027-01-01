//! The key that opens the accounts service's encrypted backups. It isn't part
//! of the hub's trust chain; the ceremony makes it because the same person
//! stores it in the same vault.
//!
//! `age-keygen` itself makes the key and works out its public line, through
//! pipes, so no code of ours handles age's format.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use zeroize::Zeroizing;

use crate::Error;
use crate::store::Extra;

/// A post-quantum key, as agreed with the accounts service: backups made
/// today stay closed to a future quantum computer. Age 1.4 makes this kind by
/// default; asking for it by name makes an older one do the same or fail.
const KIND: &str = "-pq";
const PUBLIC_PREFIX: &str = "age1pq1";
const PUBLIC_LEN: usize = 1959;

pub struct BackupKey {
    program: PathBuf,
    file: Zeroizing<String>,
    recipient: String,
}

fn bad(why: impl std::fmt::Display) -> Error {
    Error::Key(format!("the backup key: {why}"))
}

/// Runs `age-keygen`. What it answers can hold the key, so it is wiped after
/// use, and only its exit status is ever shown.
fn run(program: &PathBuf, arg: &str, input: &str) -> Result<Zeroizing<String>, Error> {
    let mut child = Command::new(program)
        .arg(arg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| bad(format!("`age-keygen` didn't start ({e}); install age")))?;
    let mut stdin = child.stdin.take().expect("piped");
    // It may not read its input, which isn't an error.
    let _ = stdin.write_all(input.as_bytes());
    drop(stdin);
    let out = child.wait_with_output().map_err(bad)?;
    let text = Zeroizing::new(out.stdout);
    if !out.status.success() {
        return Err(bad(format!(
            "`age-keygen {arg}` failed; it needs age 1.3 or newer"
        )));
    }
    let text = std::str::from_utf8(&text).map_err(bad)?;
    Ok(Zeroizing::new(text.to_owned()))
}

/// The public line of an identity file, as `age-keygen` works it out.
fn recipient(program: &PathBuf, file: &str) -> Result<String, Error> {
    let line = run(program, "-y", file)?;
    let line = line.trim_end();
    let plain = line
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if line.len() != PUBLIC_LEN || !line.starts_with(PUBLIC_PREFIX) || !plain {
        return Err(bad(
            "`age-keygen` gave another kind of key than was asked for",
        ));
    }
    Ok(line.to_owned())
}

impl BackupKey {
    pub const TITLE: &str = "BuildMed backup key";

    /// Has `program` make a key.
    pub fn make(program: PathBuf) -> Result<Self, Error> {
        let file = run(&program, KIND, "")?;
        let recipient = recipient(&program, &file)?;
        Ok(Self {
            program,
            file,
            recipient,
        })
    }
}

impl Extra for BackupKey {
    fn title(&self) -> String {
        Self::TITLE.into()
    }

    fn note(&self) -> &'static str {
        "Opens the accounts service's backups with age. Not encrypted: \"key file\" is the whole \
         secret."
    }

    fn file(&self) -> &str {
        &self.file
    }

    fn public_line(&self) -> String {
        format!("{}\n", self.recipient)
    }

    fn public_file(&self) -> String {
        "backup-key.public.txt".into()
    }

    /// Has `age-keygen` work the public line out again, from the stored copy.
    fn prove(&self, stored: &str) -> Result<(), Error> {
        if stored != self.file.as_str() {
            return Err(bad("what was read back isn't what was saved"));
        }
        if recipient(&self.program, stored)? != self.recipient {
            return Err(bad("the stored key doesn't match the public line"));
        }
        Ok(())
    }
}
