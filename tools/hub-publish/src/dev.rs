//! A development source with throwaway keys (#18): everything a debug build
//! of the hub needs to install from a local folder, with no real key.
//!
//! [`DevKeys::generate`] makes a root key and a release key in memory; they
//! are never written anywhere and are gone when dropped, so nothing signed
//! with them can be extended later. [`DevKeys::write_trust`] writes root
//! version 1 and the release key's authorisation into the output folder,
//! under the object keys the hub fetches (`hub_engine::download::Track`),
//! and returns the embedded trust values the hub's development config names.
//! Publish the build with [`DevKeys::release`] as usual.
//!
//! Where the real roots and key authorisations are uploaded is #16's and
//! #17's; this module is for development and tests only.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use hub_engine::download::Track;
use serde_json::json;

use crate::key::SigningKey;

const ROOT: &str = "buildmed-hub/root/1";
const KEY_AUTH: &str = "buildmed-hub/key-auth/1";

/// A throwaway root key and release key.
pub struct DevKeys {
    root: SigningKey,
    release: SigningKey,
}

fn throwaway() -> SigningKey {
    let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .expect("a fresh Ed25519 key pair");
    SigningKey::from_minisign(&pair.sk).expect("a fresh key is usable")
}

impl DevKeys {
    pub fn generate() -> Self {
        Self {
            root: throwaway(),
            release: throwaway(),
        }
    }

    /// The release key, for [`crate::publish`] at epoch 1.
    pub fn release(&self) -> &SigningKey {
        &self.release
    }

    /// Writes `roots/1.json` and `.sig` into `out`, and one authorisation for
    /// all of `tracks` as each track's `key-auth.json` and `.sig`, valid from
    /// `issued_at` to `expires_at` (Unix seconds). Returns the embedded trust
    /// values (`embedded.json`).
    pub fn write_trust(
        &self,
        out: &Path,
        tracks: &[Track],
        issued_at: u64,
        expires_at: u64,
    ) -> io::Result<Vec<u8>> {
        let root = serde_json::to_vec_pretty(&json!({
            "schema": 1,
            "version": 1,
            "issued_at": issued_at,
            "expires_at": expires_at,
            "key": self.root.public_key(),
            "epochs": [{ "epoch": 1, "key": self.release.public_key(), "status": "authorised" }],
        }))?;
        let root_sig = self.root.sign(&root, ROOT);
        let products: BTreeSet<_> = tracks.iter().map(|t| t.product.as_str()).collect();
        let channels: BTreeSet<_> = tracks.iter().map(|t| t.channel.as_str()).collect();
        let auth = serde_json::to_vec_pretty(&json!({
            "schema": 1,
            "root_version": 1,
            "epoch": 1,
            "key": self.release.public_key(),
            "products": products,
            "channels": channels,
            "issued_at": issued_at,
            "expires_at": expires_at,
        }))?;
        let auth_sig = self.root.sign(&auth, KEY_AUTH);

        let roots = out.join("roots");
        create_plain_dir(out, &roots)?;
        write_new(&roots.join("1.json"), &root)?;
        write_new(&roots.join("1.sig"), root_sig.as_bytes())?;
        for track in tracks {
            let mut dir = out.to_owned();
            dir.extend(track.prefix().split('/'));
            create_plain_dir(out, &dir)?;
            write_new(&dir.join("key-auth.json"), &auth)?;
            write_new(&dir.join("key-auth.sig"), auth_sig.as_bytes())?;
        }

        let embedded = serde_json::to_vec_pretty(&json!({
            "schema": 1,
            "root_history": [blake3::hash(&root).to_hex().to_string()],
            "root": {
                "json": String::from_utf8(root).expect("JSON is UTF-8"),
                "sig": root_sig,
            },
            "revoked_epochs": [],
            "positions": [],
        }))?;
        Ok(embedded)
    }
}

/// Creates `dir` under `out`, refusing a link at `out` or anywhere below it.
fn create_plain_dir(out: &Path, dir: &Path) -> io::Result<()> {
    let refuse_link = |path: &Path| -> io::Result<()> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::other(format!(
                "{} is a link; the development source refuses links",
                path.display()
            ))),
            _ => Ok(()),
        }
    };
    refuse_link(out)?;
    let rest = dir.strip_prefix(out).map_err(io::Error::other)?;
    let mut path = out.to_owned();
    for part in rest.components() {
        path.push(part);
        refuse_link(&path)?;
        match std::fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(e) => return Err(e),
        }
        refuse_link(&path)?;
    }
    Ok(())
}

/// Writes a new file, never through an existing file or link: run the
/// development source into a fresh folder.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::options()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    file.write_all(bytes)
}
