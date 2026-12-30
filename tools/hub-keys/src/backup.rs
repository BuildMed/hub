//! The key that opens the accounts service's encrypted backups: an age X25519
//! identity, in the file `age-keygen` writes. It isn't part of the hub's
//! trust chain; the ceremony makes it for the same reason as the launch key.
//!
//! The encoding is age's (<https://github.com/C2SP/C2SP/blob/main/age.md>,
//! "The X25519 recipient type"), over Bech32 (BIP 173).

use ed25519_compact::x25519::SecretKey;
use zeroize::Zeroizing;

use crate::secret::random;
use crate::store::Extra;
use crate::{Error, time};

const IDENTITY: &str = "age-secret-key-";
const RECIPIENT: &str = "age";
const ALPHABET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

pub struct BackupKey {
    file: Zeroizing<String>,
    recipient: String,
}

fn bad(why: impl std::fmt::Display) -> Error {
    Error::Key(format!("the backup key: {why}"))
}

/// BIP 173's checksum over the prefix and the 5-bit groups.
fn checksum(prefix: &str, groups: &[u8]) -> [u8; 6] {
    const GENERATOR: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
    let high = prefix.bytes().map(|c| c >> 5);
    let low = prefix.bytes().map(|c| c & 31);
    let values = high.chain([0]).chain(low).chain(groups.iter().copied());
    let sum = values.chain([0; 6]).fold(1u32, |sum, value| {
        let top = sum >> 25;
        let next = ((sum & 0x1ff_ffff) << 5) ^ u32::from(value);
        (0..5)
            .filter(|i| (top >> i) & 1 == 1)
            .fold(next, |next, i| next ^ GENERATOR[i])
    }) ^ 1;
    std::array::from_fn(|i| ((sum >> (5 * (5 - i))) & 31) as u8)
}

/// 32 bytes as lower-case Bech32: 51 full groups of 5 bits and a last one
/// padded with zeros.
fn encode(prefix: &str, bytes: &[u8; 32]) -> Zeroizing<String> {
    let bit = |i: usize| bytes.get(i / 8).map_or(0, |b| (b >> (7 - i % 8)) & 1);
    let groups: Zeroizing<Vec<u8>> = Zeroizing::new(
        (0..52)
            .map(|g| (0..5).fold(0, |group, i| (group << 1) | bit(g * 5 + i)))
            .collect(),
    );
    let mut text = Zeroizing::new(String::with_capacity(prefix.len() + 59));
    text.push_str(prefix);
    text.push('1');
    for group in groups.iter().chain(&checksum(prefix, &groups)) {
        text.push(char::from(ALPHABET[usize::from(*group)]));
    }
    text
}

/// The bytes in `text`, only if it is exactly what [`encode`] writes for them.
fn decode(prefix: &str, text: &str) -> Option<Zeroizing<[u8; 32]>> {
    let data = text.strip_prefix(prefix)?.strip_prefix('1')?;
    let mut bytes = Zeroizing::new([0u8; 32]);
    for (g, c) in data.bytes().take(52).enumerate() {
        let group = ALPHABET.iter().position(|a| *a == c)?;
        for i in 0..5 {
            let at = g * 5 + i;
            if let Some(byte) = bytes.get_mut(at / 8) {
                *byte |= ((group >> (4 - i)) as u8 & 1) << (7 - at % 8);
            }
        }
    }
    (*encode(prefix, &bytes) == *text).then_some(bytes)
}

fn recipient(secret: &[u8; 32]) -> Result<String, Error> {
    let public = SecretKey::new(*secret).recover_public_key().map_err(bad)?;
    Ok(encode(RECIPIENT, &public).to_string())
}

impl BackupKey {
    pub const TITLE: &str = "BuildMed backup key";

    pub fn make(now: u64) -> Result<Self, Error> {
        let secret = random::<32>()?;
        let recipient = recipient(&secret)?;
        let mut identity = encode(IDENTITY, &secret);
        identity.make_ascii_uppercase();
        let file = Zeroizing::new(format!(
            "# created: {}\n# public key: {recipient}\n{}\n",
            time::utc_date(now),
            identity.as_str()
        ));
        Ok(Self { file, recipient })
    }
}

impl Extra for BackupKey {
    fn title(&self) -> String {
        Self::TITLE.into()
    }

    fn note(&self) -> &'static str {
        "Opens the accounts service's backups (age). Not encrypted: \"key file\" is the whole \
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

    /// Works the public key out again, from the stored file alone.
    fn prove(&self, stored: &str) -> Result<(), Error> {
        if stored != self.file.as_str() {
            return Err(bad("what 1Password gave back isn't what was saved"));
        }
        let line = stored.lines().find(|l| !l.starts_with('#'));
        let line = Zeroizing::new(line.unwrap_or_default().to_ascii_lowercase());
        let secret = decode(IDENTITY, &line).ok_or_else(|| bad("not an age identity"))?;
        if recipient(&secret)? != self.recipient {
            return Err(bad("the stored key doesn't match the public line"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The specification's example: the identity is 32 bytes of 0x42.
    #[test]
    fn it_agrees_with_ages_specification() {
        let secret = [0x42; 32];
        let identity = encode(IDENTITY, &secret).to_ascii_uppercase();
        assert_eq!(
            identity,
            [
                "AGE-SECRET-KEY-",
                "1GFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPQ4EGAEX"
            ]
            .concat()
        );
        assert_eq!(
            recipient(&secret).unwrap(),
            "age1zvkyg2lqzraa2lnjvqej32nkuu0ues2s82hzrye869xeexvn73equnujwj"
        );
    }

    #[test]
    fn it_reads_back_only_its_own_exact_file() {
        let key = BackupKey::make(1_797_552_000).unwrap();
        key.prove(&key.file).unwrap();
        assert!(
            key.file
                .starts_with("# created: 2026-12-18\n# public key: age1")
        );
        assert_eq!(key.file.lines().count(), 3);
        let other = BackupKey::make(1_797_552_000).unwrap();
        assert!(key.prove(&other.file).is_err());
        assert!(key.prove(key.file.trim_end()).is_err());

        let secret = random::<32>().unwrap();
        let text = encode(IDENTITY, &secret);
        assert_eq!(*decode(IDENTITY, &text).unwrap(), *secret);
        let last = text.chars().last().unwrap();
        let typo = text.trim_end_matches(last).to_owned() + if last == 'q' { "p" } else { "q" };
        for wrong in [
            typo.as_str(),
            &text[..text.len() - 1],
            &format!("{}q", *text),
            "",
        ] {
            assert!(decode(IDENTITY, wrong).is_none());
        }
    }
}
