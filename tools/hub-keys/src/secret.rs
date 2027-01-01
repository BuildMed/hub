//! A private key and its password, in memory only.

use std::io::Cursor;

use ct_codecs::{Base64, Base64UrlSafeNoPadding, Decoder, Encoder};
use hub_engine::trust::sig::PublicKey;
use hub_publish::key::SigningKey;
use minisign::{KeyAlgorithm, KeyPair, SecretKeyBox};
use zeroize::Zeroizing;

use crate::{Error, Role};

/// The message a stored key signs to prove it works. Its trusted comment is
/// none of the engine's purposes, so the signature can't stand in for a real
/// document.
const TEST_MESSAGE: &[u8] = b"BuildMed Hub key restore test";
const TEST_COMMENT: &str = "buildmed-hub/restore-test";

/// Byte ranges of minisign's secret key encoding: the KDF's name, its salt,
/// its limits, and everything it encrypts (key number, key and checksum).
const KDF: std::ops::Range<usize> = 2..4;
const SALT: std::ops::Range<usize> = 6..38;
const LIMITS: std::ops::Range<usize> = 38..54;
const ENCRYPTED: std::ops::Range<usize> = 54..158;

/// An encrypted private key and the password that opens it.
pub struct Secret {
    pub role: Role,
    /// The encrypted minisign secret key box, as one line of base64: the form
    /// Tauri's signer reads.
    pub file: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

/// Shows neither the key nor the password.
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secret({})", self.role.name())
    }
}

pub(crate) fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, Error> {
    let mut bytes = Zeroizing::new([0u8; N]);
    getrandom::fill(&mut bytes[..])
        .map_err(|e| Error::Check(format!("the system gave no random bytes: {e}")))?;
    Ok(bytes)
}

fn key_error(role: Role, why: impl std::fmt::Display) -> Error {
    Error::Key(format!("the {} key: {why}", role.name()))
}

impl Secret {
    /// A random password (256 bits), which nobody types.
    pub(crate) fn password() -> Result<Zeroizing<String>, Error> {
        Base64UrlSafeNoPadding::encode_to_string(&random::<32>()?[..])
            .map(Zeroizing::new)
            .map_err(|e| Error::Key(e.to_string()))
    }

    /// Makes a new key with a password of its own. Also returns its public key.
    pub fn make(role: Role) -> Result<(Self, PublicKey), Error> {
        let password = Self::password()?;
        let pair = KeyPair::generate_encrypted_keypair(
            KeyAlgorithm::Ed25519,
            Some(password.as_str().to_owned()),
        )
        .map_err(|e| key_error(role, e))?;
        if !pair.sk.is_encrypted() {
            return Err(key_error(role, "it isn't encrypted"));
        }
        let public = PublicKey::parse(&pair.pk.to_base64()).map_err(|e| key_error(role, e))?;
        let file = pair.sk.to_box(None).map_err(|e| key_error(role, e))?;
        Ok((Self::new(role, file, password)?, public))
    }

    fn new(role: Role, file: SecretKeyBox, password: Zeroizing<String>) -> Result<Self, Error> {
        let text = Zeroizing::new(file.into_string());
        let file = Base64::encode_to_string(text.as_bytes())
            .map(Zeroizing::new)
            .map_err(|e| key_error(role, e))?;
        Ok(Self {
            role,
            file,
            password,
        })
    }

    fn decrypt(&self) -> Result<minisign::SecretKey, Error> {
        let bytes = Base64::decode_to_vec(self.file.trim(), None)
            .map(Zeroizing::new)
            .map_err(|_| key_error(self.role, "not one line of base64"))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| key_error(self.role, "not a minisign secret key"))?;
        // An unencrypted box is refused here, whatever the password.
        SecretKeyBox::from_string(text)
            .and_then(|b| b.into_secret_key(Some(self.password.as_str().to_owned())))
            .map_err(|e| key_error(self.role, e))
    }

    /// Opens it to sign with.
    pub fn open(&self) -> Result<SigningKey, Error> {
        SigningKey::from_minisign(&self.decrypt()?).map_err(|e| key_error(self.role, e))
    }

    /// Opens it, checks it is `public`'s other half, and has it sign a test
    /// message that minisign verifies with `public`.
    pub fn prove(&self, public: &PublicKey) -> Result<SigningKey, Error> {
        let key = self.open()?;
        if key.public_key() != public.as_str() {
            return Err(Error::Check(format!(
                "the stored {} key is {}, not {}",
                self.role.name(),
                key.key_id(),
                public.key_id()
            )));
        }
        verify(
            public.as_str(),
            TEST_MESSAGE,
            &key.sign(TEST_MESSAGE, TEST_COMMENT),
            TEST_COMMENT,
        )
        .map_err(|e| key_error(self.role, e))?;
        Ok(key)
    }

    /// The same key under another password. The minisign crate can only
    /// encrypt a key it has just made, so this applies minisign's own format:
    /// scrypt's output over the key number, the key and the checksum. A person
    /// types this password, so it uses the strongest setting minisign reads
    /// (N = 2^20, r = 8, p = 1; 1 GiB of memory), not the lighter one it writes.
    pub fn with_password(&self, password: Zeroizing<String>) -> Result<Self, Error> {
        let bad = |e: &dyn std::fmt::Display| key_error(self.role, e);
        let mut bytes = Zeroizing::new(self.decrypt()?.to_bytes());
        if bytes.len() != ENCRYPTED.end || &bytes[KDF] != b"Sc" {
            return Err(bad(&"unexpected key format"));
        }
        bytes[LIMITS]
            .copy_from_slice(&[(1u64 << 25).to_le_bytes(), (1u64 << 30).to_le_bytes()].concat());
        bytes[SALT].copy_from_slice(&random::<32>()?[..]);
        let params = scrypt::Params::new(20, 8, 1).map_err(|e| bad(&e))?;
        let mut stream = Zeroizing::new([0u8; 104]);
        scrypt::scrypt(password.as_bytes(), &bytes[SALT], &params, &mut stream[..])
            .map_err(|e| bad(&e))?;
        for (byte, mask) in bytes[ENCRYPTED].iter_mut().zip(stream.iter()) {
            *byte ^= mask;
        }
        let file = minisign::SecretKey::from_bytes(&bytes)
            .and_then(|k| k.to_box(None))
            .map_err(|e| bad(&e))?;
        Self::new(self.role, file, password)
    }
}

/// Verifies a minisign signature and its trusted comment with the minisign
/// crate, which made neither.
pub(crate) fn verify(public: &str, bytes: &[u8], sig: &str, comment: &str) -> Result<(), String> {
    let public = minisign::PublicKey::from_base64(public).map_err(|e| e.to_string())?;
    let sig = minisign::SignatureBox::from_string(sig).map_err(|e| e.to_string())?;
    if sig.trusted_comment().map_err(|e| e.to_string())? != comment {
        return Err("the signature is for something else".into());
    }
    minisign::verify(&public, &sig, Cursor::new(bytes), true, false, false)
        .map_err(|e| e.to_string())
}
