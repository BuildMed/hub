//! Offline verification of the portal's v1 compact JWS. Nothing here fetches keys or logs credentials.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_compact::{PublicKey, Signature};
use serde::{Deserialize, Serialize};

use crate::http::MAX_SAFE;

/// The tracks a pass may name. Each pass opens only the one it was signed for,
/// so a `stable` pass can't read `development`, or the reverse.
const TRACKS: [&str; 2] = ["stable/windows-x86_64", "development/windows-x86_64"];

// Borrowed strings refuse escapes. Serializing in declaration order and comparing
// bytes also rules out whitespace, reordered members and alternate numeric forms.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header<'a> {
    alg: &'a str,
    typ: &'a str,
    kid: &'a str,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Claims<'a> {
    iss: &'a str,
    aud: &'a str,
    sub: &'a str,
    product: &'a str,
    track: &'a str,
    iat: u64,
    exp: u64,
    jti: &'a str,
}

fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

fn id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

pub struct Scope {
    product: String,
    track: &'static str,
}

pub fn verify(token: &str, now: u64, pinned: impl FnOnce(&str) -> Option<String>) -> Option<Scope> {
    if token.len() > 1024 || !token.is_ascii() {
        return None;
    }
    let (input, signature) = token.rsplit_once('.')?;
    let (header, payload) = input.split_once('.')?;
    if payload.is_empty() || payload.contains('.') {
        return None;
    }
    // URL_SAFE_NO_PAD rejects padding and nonzero unused bits.
    let bytes = URL_SAFE_NO_PAD.decode(header).ok()?;
    let h: Header = serde_json::from_slice(&bytes).ok()?;
    if h.alg != "EdDSA"
        || h.typ != "buildmed-licence-pass+jwt"
        || !(1..=32).contains(&h.kid.len())
        || !h.kid.bytes().all(id_byte)
        || serde_json::to_vec(&h).ok()? != bytes
    {
        return None;
    }
    let configured = pinned(h.kid)?;
    let Some(key) = URL_SAFE_NO_PAD
        .decode(configured)
        .ok()
        .and_then(|raw| PublicKey::from_slice(&raw).ok())
    else {
        #[cfg(target_arch = "wasm32")]
        crate::runtime::log_bad_pin(h.kid);
        return None;
    };
    let sig = Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature).ok()?).ok()?;
    key.verify(input.as_bytes(), &sig).ok()?;

    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let c: Claims = serde_json::from_slice(&bytes).ok()?;
    let track = TRACKS.into_iter().find(|known| *known == c.track)?;
    if c.iss != "buildmed-portal"
        || c.aud != "buildmed-download"
        || !uuid(c.sub)
        || !uuid(c.jti)
        || c.jti.as_bytes()[14] != b'4'
        || !matches!(c.jti.as_bytes()[19], b'8'..=b'9' | b'a'..=b'b')
        || !(1..=64).contains(&c.product.len())
        || !c.product.as_bytes()[0].is_ascii_alphanumeric()
        || !c
            .product
            .bytes()
            .all(|b| id_byte(b) && !b.is_ascii_uppercase())
        || c.iat == 0
        || c.iat > now
        || now >= c.exp
        || c.exp > MAX_SAFE
        || c.exp - c.iat > 300
        || serde_json::to_vec(&c).ok()? != bytes
    {
        return None;
    }
    Some(Scope {
        product: c.product.to_owned(),
        track,
    })
}

/// A pass grants access to specific evidence files or to an indexed digest.
pub enum Access {
    Evidence,
    Member { shard: String, digest: [u8; 32] },
}

impl Scope {
    pub fn access(&self, object: &str) -> Option<Access> {
        let (kind, name) = object.split_once('/')?;
        match kind {
            "roots" => {
                let (version, ext) = name.split_once('.')?;
                (matches!(ext, "json" | "sig")
                    && !version.starts_with('0')
                    && version.bytes().all(|b| b.is_ascii_digit())
                    && version.parse::<u64>().is_ok())
                .then_some(Access::Evidence)
            }
            "releases" => {
                let (product, path) = name.split_once('/')?;
                let (track, file) = path.rsplit_once('/')?;
                (product == self.product
                    && track == self.track
                    && matches!(
                        file,
                        "release.json" | "release.sig" | "key-auth.json" | "key-auth.sig"
                    ))
                .then_some(Access::Evidence)
            }
            "chunks" | "descriptors" => {
                if name.len() != 64 || !name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                {
                    return None;
                }
                let mut digest = [0; 32];
                for (i, byte) in digest.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&name[i * 2..i * 2 + 2], 16).ok()?;
                }
                Some(Access::Member {
                    shard: crate::index::key(
                        &format!("{}/{}", self.product, self.track),
                        kind,
                        digest[0],
                    ),
                    digest,
                })
            }
            _ => None,
        }
    }
}
