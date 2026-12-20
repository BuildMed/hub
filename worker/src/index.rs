//! hub-publish includes this file by path from a separate Cargo workspace.
//! Keep it dependency-free. Only the trusted publisher writes
//! this R2 namespace. Bind the contents to their full key as a check against
//! copying a valid shard to the wrong product, track or object kind.

pub const MAX_BYTES: usize = 256 * 1024;

pub fn key(track: &str, kind: &str, first_byte: u8) -> String {
    format!("membership/v1/{track}/{kind}/{first_byte:02x}")
}

// Rows sorted by raw BLAKE3 digest followed by the latest release expiry
// (big-endian Unix seconds). Lookups never parse a descriptor or scan all rows.
pub fn rows<'a>(key: &str, bytes: &'a [u8]) -> Option<&'a [[u8; 40]]> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let data = bytes.strip_prefix(key.as_bytes())?.strip_prefix(b"\n")?;
    let (rows, tail) = data.as_chunks::<40>();
    (tail.is_empty() && !rows.is_empty()).then_some(rows)
}

pub fn expiry(row: &[u8; 40]) -> u64 {
    u64::from_be_bytes(row[32..].try_into().expect("eight expiry bytes"))
}

/// Only a live row matching the full digest and shard key grants access.
#[cfg(any(test, target_arch = "wasm32"))]
pub fn contains(key: &str, bytes: &[u8], digest: &[u8; 32], now: u64) -> bool {
    let Some(rows) = rows(key, bytes) else {
        return false;
    };
    rows.binary_search_by(|row| row[..32].cmp(digest))
        .is_ok_and(|i| now < expiry(&rows[i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_membership_expires_even_when_the_bytes_are_cached() {
        let key = key("test/stable/windows-x86_64", "chunks", 1);
        let mut bytes = format!("{key}\n").into_bytes();
        bytes.extend_from_slice(&[1; 32]);
        bytes.extend_from_slice(&100u64.to_be_bytes());
        assert!(contains(&key, &bytes, &[1; 32], 99));
        assert!(!contains(&key, &bytes, &[1; 32], 100));
    }
}
