//! Checking a fetched object before any of it is used (ADR 0002).

use crate::descriptor::{ChunkRef, Codec, MAX_CHUNK_LEN};
use crate::digest::Blake3Digest;

/// The largest zstd window a chunk may ask for: 2^22 bytes, 4 MiB, the
/// largest chunk. A frame whose header asks for more is refused before it
/// is decoded.
pub const MAX_WINDOW_LOG: u32 = 22;
const _: () = assert!(1 << MAX_WINDOW_LOG == MAX_CHUNK_LEN);

/// What a fetched object must be.
#[derive(Debug, Clone)]
pub(crate) enum Expect {
    /// A build descriptor: exactly these bytes, by length and digest.
    Descriptor { size: u64, blake3: Blake3Digest },
    /// A chunk, stored with its codec and encoded length.
    Chunk(ChunkRef),
}

impl Expect {
    /// The stored object's exact length.
    pub(crate) fn stored_len(&self) -> u64 {
        match self {
            Expect::Descriptor { size, .. } => *size,
            Expect::Chunk(chunk) => chunk.encoded_length(),
        }
    }
}

/// The fetched object didn't match its signed description.
#[derive(Debug)]
pub(crate) struct Mismatch;

/// Decodes `stored` and checks it, returning the decoded bytes. Decoding
/// writes at most the declared length and uses at most a 4 MiB window.
pub(crate) fn check(expect: &Expect, stored: Vec<u8>) -> Result<Vec<u8>, Mismatch> {
    if stored.len() as u64 != expect.stored_len() {
        return Err(Mismatch);
    }
    let (decoded, length, blake3) = match expect {
        Expect::Descriptor { size, blake3 } => (stored, *size, *blake3),
        Expect::Chunk(chunk) => {
            let decoded = match chunk.codec() {
                Codec::Raw => stored,
                Codec::Zstd => decompress(&stored, chunk.length())?,
            };
            (decoded, chunk.length(), chunk.blake3())
        }
    };
    let digest = Blake3Digest::from(*blake3::hash(&decoded).as_bytes());
    if decoded.len() as u64 != length || digest != blake3 {
        return Err(Mismatch);
    }
    Ok(decoded)
}

/// Decodes a stored chunk exactly as staging checks it: `stored` must be
/// the chunk's encoding under `codec`, decode with at most a 4 MiB window to
/// `length` bytes (1 to the maximum chunk length), and hash to `blake3`;
/// and its stored length must be one a descriptor allows (a zstd chunk no
/// longer than the chunk itself).
/// Returns the decoded bytes, or `None` if staging would refuse the object.
/// The publisher (#10) uses this before it reuses a stored chunk.
pub fn decode_chunk(
    codec: Codec,
    stored: Vec<u8>,
    length: u64,
    blake3: Blake3Digest,
) -> Option<Vec<u8>> {
    // The same bounds a descriptor puts on a chunk (descriptor.rs).
    let encoded = stored.len() as u64;
    let bounded = match codec {
        Codec::Raw => encoded == length,
        Codec::Zstd => encoded > 0 && encoded <= length,
    };
    if length == 0 || length > MAX_CHUNK_LEN || !bounded {
        return None;
    }
    let chunk = ChunkRef::new(blake3, length, codec, stored.len() as u64);
    check(&Expect::Chunk(chunk), stored).ok()
}

fn decompress(stored: &[u8], length: u64) -> Result<Vec<u8>, Mismatch> {
    use zstd::zstd_safe::{self, DParameter};
    // One frame, whose window and declared size (if any) are within bounds.
    // One-shot decoding below uses its output buffer as the window, so zstd
    // wouldn't apply `WindowLogMax` itself; the frame header is checked here.
    let window = frame_window(stored).ok_or(Mismatch)?;
    if window > MAX_CHUNK_LEN || zstd_safe::find_frame_compressed_size(stored) != Ok(stored.len()) {
        return Err(Mismatch);
    }
    match zstd_safe::get_frame_content_size(stored) {
        Ok(Some(declared)) if declared != length => return Err(Mismatch),
        Ok(_) => {}
        Err(_) => return Err(Mismatch),
    }
    // A descriptor's chunk lengths are at most MAX_CHUNK_LEN (checked when
    // parsed), so this allocation is bounded.
    debug_assert!(length <= MAX_CHUNK_LEN);
    let mut decoder = zstd::bulk::Decompressor::new().map_err(|_| Mismatch)?;
    decoder
        .set_parameter(DParameter::WindowLogMax(MAX_WINDOW_LOG))
        .map_err(|_| Mismatch)?;
    // The output buffer's capacity is the bound: zstd fails rather than grow it.
    let mut out = Vec::with_capacity(length as usize);
    decoder
        .decompress_to_buffer(stored, &mut out)
        .map_err(|_| Mismatch)?;
    Ok(out)
}

/// The zstd frame magic number, little-endian.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// The window size a zstd frame's header declares (RFC 8878, 3.1.1.1), or
/// `None` if it isn't a plain zstd frame. A frame using a dictionary is
/// refused too: chunks never use one.
fn frame_window(frame: &[u8]) -> Option<u64> {
    if frame.get(..4)? != ZSTD_MAGIC {
        return None;
    }
    let descriptor = *frame.get(4)?;
    let single_segment = descriptor & 0x20 != 0;
    let reserved = descriptor & 0x08 != 0;
    let dictionary = descriptor & 0x03 != 0;
    if reserved || dictionary {
        return None;
    }
    if single_segment {
        // The window is the content size, which the header must then give.
        return zstd::zstd_safe::get_frame_content_size(frame).ok()?;
    }
    let byte = *frame.get(5)?;
    let base = 1u64 << (10 + u32::from(byte >> 3));
    Some(base + base / 8 * u64::from(byte & 7))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_chunk_applies_the_descriptor_bounds() {
        let chunk = vec![b'z'; 64];
        let digest = Blake3Digest::from(*blake3::hash(&chunk).as_bytes());
        let frame = zstd::bulk::compress(&chunk, 3).unwrap();
        assert_eq!(
            decode_chunk(Codec::Zstd, frame.clone(), 64, digest).as_deref(),
            Some(&chunk[..])
        );
        assert_eq!(
            decode_chunk(Codec::Raw, chunk.clone(), 64, digest).as_deref(),
            Some(&chunk[..])
        );
        assert_eq!(decode_chunk(Codec::Raw, chunk.clone(), 0, digest), None);
        // A frame longer than its chunk, which no descriptor may name.
        let tiny = vec![b'z'; 4];
        let tiny_digest = Blake3Digest::from(*blake3::hash(&tiny).as_bytes());
        let long_frame = zstd::bulk::compress(&tiny, 3).unwrap();
        assert!(long_frame.len() > tiny.len());
        assert_eq!(decode_chunk(Codec::Zstd, long_frame, 4, tiny_digest), None);
    }

    #[test]
    fn frame_windows_are_read_from_the_header() {
        let mut frame = ZSTD_MAGIC.to_vec();
        frame.extend([0x00, 0x60]); // exponent 12: 4 MiB
        assert_eq!(frame_window(&frame), Some(4 << 20));
        frame[5] = 0x61; // 4 MiB + 1/8
        assert_eq!(frame_window(&frame), Some((4 << 20) + (512 << 10)));
        frame[4] = 0x01; // a dictionary ID
        assert_eq!(frame_window(&frame), None);
        frame[4] = 0x08; // the reserved bit
        assert_eq!(frame_window(&frame), None);
        assert_eq!(frame_window(&[0x50, 0x2a, 0x4d, 0x18, 0, 0]), None);
    }
}
