//! Membership v1, shared with hub-publish. Only the trusted publisher writes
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
