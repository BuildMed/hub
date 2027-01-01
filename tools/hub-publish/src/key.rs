//! The release key (ADR 0003): read from a password-protected minisign secret
//! key file, and used to sign release records in the format the engine
//! verifies (ADR 0005, "Signatures").
//!
//! The `minisign` crate reads and decrypts the key file. Signing is done here
//! with deterministic Ed25519 (RFC 8032), because minisign's signer adds random
//! noise and the publisher's output must be the same bytes every time.
//!
//! Nothing here prints, logs or formats the secret key or the password.

use std::fmt;
use std::path::{Path, PathBuf};

use blake2::{Blake2b512, Digest};
use ct_codecs::{Base64, Decoder, Encoder};
use ed25519_compact::{PublicKey, SecretKey};
use zeroize::Zeroize;

/// Byte offsets in minisign's secret key encoding: algorithm (2), KDF (2),
/// checksum algorithm (2), salt (32), opslimit (8), memlimit (8), key number
/// (8), secret key (64), checksum (32).
const KEYNUM: std::ops::Range<usize> = 54..62;
const SECRET: std::ops::Range<usize> = 62..126;
const ENCODED_LEN: usize = 158;

/// Why the release key couldn't be read.
#[derive(Debug)]
pub enum KeyError {
    /// The file is inside a Git working tree. Release keys live outside the repo.
    InRepo,
    /// The password is empty, so the key isn't really password-protected.
    EmptyPassword,
    /// The file can't be read.
    Io(std::io::Error),
    /// Not a password-protected Ed25519 minisign secret key, or the wrong password.
    /// The message comes from minisign and never holds key material.
    Key(String),
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InRepo => write!(
                f,
                "the key file is inside a Git working tree; keep release keys outside the repo"
            ),
            Self::EmptyPassword => write!(
                f,
                "the password is empty; release keys must be password-protected"
            ),
            Self::Io(e) => write!(f, "couldn't read the key file: {e}"),
            Self::Key(message) => write!(f, "couldn't open the key: {message}"),
        }
    }
}

impl std::error::Error for KeyError {}

/// A decrypted Ed25519 release key. Its `Debug` shows only the key ID, and
/// `ed25519-compact` wipes the secret when it is dropped.
pub struct SigningKey {
    /// Minisign's key number, little-endian, as stored in `.pub` and `.sig` files.
    keynum: [u8; 8],
    secret: SecretKey,
    /// The key file it was read from, resolved, if it came from one.
    source: Option<PathBuf>,
    /// That file's length and BLAKE3 digest, to spot copies and links of it.
    fingerprint: Option<(u64, blake3::Hash)>,
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SigningKey({})", self.key_id())
    }
}

/// Whether the folder `path` (absolute, links resolved) is inside a Git
/// working tree: a `.git` folder or file in it or any folder above it. Pass
/// a folder: below a file, the probe fails as "not a directory" on Unix. An error reading
/// one counts as an error, not as "no".
pub fn in_git_tree(path: &Path) -> std::io::Result<bool> {
    for dir in path.ancestors() {
        if dir.join(".git").try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

impl SigningKey {
    /// Reads and decrypts a password-protected minisign secret key file that
    /// lies outside any Git working tree. The whole file may be wrapped in
    /// base64, as `hub-keys` stores it and Tauri reads it.
    pub fn from_file(path: &Path, password: &str) -> Result<Self, KeyError> {
        if password.is_empty() {
            return Err(KeyError::EmptyPassword);
        }
        let full = std::fs::canonicalize(path).map_err(KeyError::Io)?;
        let folder = full.parent().unwrap_or(&full);
        if in_git_tree(folder).map_err(KeyError::Io)? {
            return Err(KeyError::InRepo);
        }
        let mut text = std::fs::read(&full).map_err(KeyError::Io)?;
        let fingerprint = (text.len() as u64, blake3::hash(&text));
        if let Some(inner) = std::str::from_utf8(&text)
            .ok()
            .and_then(|s| Base64::decode_to_vec(s.trim(), None).ok())
        {
            text.zeroize();
            text = inner;
        }
        let parsed = std::str::from_utf8(&text)
            .map_err(|_| KeyError::Key("not a minisign secret key file".into()))
            .and_then(|s| {
                minisign::SecretKeyBox::from_string(s).map_err(|e| KeyError::Key(e.to_string()))
            });
        text.zeroize();
        let key = parsed?
            .into_secret_key(Some(password.to_owned()))
            .map_err(|e| KeyError::Key(e.to_string()))?;
        let mut key = Self::from_minisign(&key)?;
        key.source = Some(full);
        key.fingerprint = Some(fingerprint);
        Ok(key)
    }

    /// The key file's length and BLAKE3 digest, if it came from one.
    pub fn source_fingerprint(&self) -> Option<(u64, blake3::Hash)> {
        self.fingerprint
    }

    /// The key file this key was read from, resolved, if any.
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    /// Takes the key out of a decrypted minisign secret key.
    pub fn from_minisign(key: &minisign::SecretKey) -> Result<Self, KeyError> {
        if key.algorithm() != minisign::KeyAlgorithm::Ed25519 {
            return Err(KeyError::Key(
                "not an Ed25519 key; the hub accepts only Ed25519 (ADR 0005)".into(),
            ));
        }
        if key.is_encrypted() {
            return Err(KeyError::Key("the key is still encrypted".into()));
        }
        let mut bytes = key.to_bytes();
        let result = if bytes.len() != ENCODED_LEN {
            Err(KeyError::Key("unexpected secret key length".into()))
        } else {
            let keynum: [u8; 8] = bytes[KEYNUM].try_into().expect("8 bytes");
            SecretKey::from_slice(&bytes[SECRET])
                .ok()
                .filter(|sk| sk.validate_public_key(&sk.public_key()).is_ok())
                .map(|secret| Self {
                    keynum,
                    secret,
                    source: None,
                    fingerprint: None,
                })
                .ok_or_else(|| KeyError::Key("corrupted secret key".into()))
        };
        bytes.zeroize();
        result
    }

    /// The key ID as minisign displays it: 16 uppercase hex digits.
    pub fn key_id(&self) -> String {
        self.keynum
            .iter()
            .rev()
            .map(|b| format!("{b:02X}"))
            .collect()
    }

    fn public(&self) -> PublicKey {
        self.secret.public_key()
    }

    /// The public key as the second line of a minisign `.pub` file.
    pub fn public_key(&self) -> String {
        let mut bin = b"Ed".to_vec();
        bin.extend_from_slice(&self.keynum);
        bin.extend_from_slice(self.public().as_ref());
        Base64::encode_to_string(&bin).expect("base64")
    }

    /// A minisign signature file over `bytes`: one pre-hashed Ed25519 (`ED`)
    /// block whose trusted comment is `trusted_comment`. The same key and
    /// input always give the same signature.
    pub fn sign(&self, bytes: &[u8], trusted_comment: &str) -> String {
        assert!(
            !trusted_comment.contains(['\r', '\n']),
            "one line of trusted comment"
        );
        let prehash = Blake2b512::digest(bytes);
        let signature = self.secret.sign(prehash, None);
        let mut bin = b"ED".to_vec();
        bin.extend_from_slice(&self.keynum);
        bin.extend_from_slice(signature.as_ref());
        let global = self.secret.sign(
            [signature.as_ref(), trusted_comment.as_bytes()].concat(),
            None,
        );
        format!(
            "untrusted comment: signature from BuildMed Hub release key {}\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            self.key_id(),
            Base64::encode_to_string(&bin).expect("base64"),
            Base64::encode_to_string(global.as_ref()).expect("base64"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_engine::trust::sig::{PublicKey as EnginePublicKey, Purpose, SigError, verify};

    fn throwaway() -> SigningKey {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        SigningKey::from_minisign(&pair.sk).unwrap()
    }

    #[test]
    fn the_engine_verifies_what_it_signs() {
        let key = throwaway();
        let public = EnginePublicKey::parse(&key.public_key()).unwrap();
        assert_eq!(public.key_id().to_string(), key.key_id());
        let doc = br#"{"schema": 1}"#;
        let sig = key.sign(doc, Purpose::Release.trusted_comment());
        assert_eq!(
            verify(&public, Purpose::Release, doc, sig.as_bytes()),
            Ok(())
        );
        assert_eq!(
            verify(&public, Purpose::KeyAuth, doc, sig.as_bytes()),
            Err(SigError::Purpose)
        );
        assert_eq!(
            verify(&public, Purpose::Release, b"{}", sig.as_bytes()),
            Err(SigError::Invalid)
        );
    }

    #[test]
    fn minisign_itself_verifies_what_it_signs() {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        let key = SigningKey::from_minisign(&pair.sk).unwrap();
        assert_eq!(pair.pk.to_base64(), key.public_key());
        let sig = key.sign(b"release", "buildmed-hub/release/1");
        let sig = minisign::SignatureBox::from_string(&sig).unwrap();
        assert!(sig.is_prehashed());
        minisign::verify(
            &pair.pk,
            &sig,
            std::io::Cursor::new(b"release"),
            true,
            false,
            false,
        )
        .unwrap();
    }

    #[test]
    fn debug_shows_only_the_key_id() {
        let key = throwaway();
        assert_eq!(format!("{key:?}"), format!("SigningKey({})", key.key_id()));
    }
}
