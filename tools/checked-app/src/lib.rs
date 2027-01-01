//! The product's half of the launch check, as small as it can be: enough to
//! test the hub's half (`hub_engine::launch::pass`) with a real process and
//! real pipes. **Not for a real product:** it knows only the throwaway key
//! below, whose private half is in this file, and its pass is made up: the hub
//! looks only at a pass's outline.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_compact::{KeyPair, Seed, Signature};

pub const TRACK: &str = "development/test";

/// The exit code for a refused start, and nothing else.
pub const REFUSED: u8 = 77;

/// A throwaway key pair. Never use it for anything but tests.
pub fn test_key() -> KeyPair {
    KeyPair::from_seed(Seed::new([7; 32]))
}

/// The part of this program's pass that is signed.
fn signed_part(track: &str, nonce: &str) -> String {
    let encode = |text: &str| URL_SAFE_NO_PAD.encode(text);
    format!("{}.{}", encode("test"), encode(&format!("{track} {nonce}")))
}

/// A pass this program takes, if `key` is the right one.
pub fn sign(key: &KeyPair, track: &str, nonce: &str) -> String {
    let signed = signed_part(track, nonce);
    let signature = key.sk.sign(&signed, None);
    format!("{signed}.{}", URL_SAFE_NO_PAD.encode(*signature))
}

/// Whether `line` is a good pass for `nonce`.
pub fn accepts(line: &str, nonce: &str) -> bool {
    let Some((signed, signature)) = line.strip_prefix("pass ").and_then(|p| p.rsplit_once('.'))
    else {
        return false;
    };
    let signature = URL_SAFE_NO_PAD
        .decode(signature)
        .ok()
        .and_then(|s| Signature::from_slice(&s).ok());
    signed == signed_part(TRACK, nonce)
        && signature.is_some_and(|s| test_key().pk.verify(signed, &s).is_ok())
}
