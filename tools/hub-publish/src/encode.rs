//! How a chunk is stored: one zstd level 3 frame, or its raw bytes when
//! compression barely helps (ADR 0002, "Compression").
//!
//! The frame is what the engine accepts (docs/decisions.md, 2026-12-19 engine
//! download): no dictionary, a window of at most 4 MiB, and a declared content
//! size equal to the chunk's length. A zstd chunk is always smaller than the
//! chunk itself (#50).

use std::io;

use hub_engine::descriptor::Codec;
use zstd::bulk::{Compressor, Decompressor};
use zstd::zstd_safe::{CParameter, DParameter};

/// ADR 0002's compression level.
pub const ZSTD_LEVEL: i32 = 3;
/// The largest window a frame may use: 2^22 bytes, 4 MiB. The engine refuses
/// frames whose header asks for more.
pub const WINDOW_LOG: u32 = 22;

/// A chunk as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub codec: Codec,
    pub bytes: Vec<u8>,
}

/// Whether compressing `len` bytes into `encoded` bytes is worth a zstd
/// object: it must save at least 1/32 of the chunk (about 3%), and at least
/// one byte. Otherwise the decode work isn't worth it, and the chunk is raw.
pub fn worth_compressing(len: usize, encoded: usize) -> bool {
    encoded < len && len - encoded >= len / 32
}

/// Encodes one chunk.
pub fn encode(chunk: &[u8]) -> io::Result<Stored> {
    let mut compressor = Compressor::new(ZSTD_LEVEL)?;
    compressor.set_parameter(CParameter::WindowLog(WINDOW_LOG))?;
    compressor.set_parameter(CParameter::ContentSizeFlag(true))?;
    compressor.set_parameter(CParameter::ChecksumFlag(false))?;
    compressor.set_parameter(CParameter::DictIdFlag(false))?;
    let frame = compressor.compress(chunk)?;
    Ok(if worth_compressing(chunk.len(), frame.len()) {
        Stored {
            codec: Codec::Zstd,
            bytes: frame,
        }
    } else {
        Stored {
            codec: Codec::Raw,
            bytes: chunk.to_vec(),
        }
    })
}

/// Decodes a stored chunk that should be `len` bytes, with the engine's
/// limits: at most `len` bytes out and at most a 4 MiB window. The caller
/// checks the digest.
pub fn decode(codec: Codec, stored: &[u8], len: usize) -> io::Result<Vec<u8>> {
    let out = match codec {
        Codec::Raw => stored.to_vec(),
        Codec::Zstd => {
            if stored.len() > len {
                return Err(io::Error::other("a zstd chunk larger than its data"));
            }
            if zstd::zstd_safe::find_frame_compressed_size(stored) != Ok(stored.len()) {
                return Err(io::Error::other("a zstd chunk must be exactly one frame"));
            }
            let mut decompressor = Decompressor::new()?;
            decompressor.set_parameter(DParameter::WindowLogMax(WINDOW_LOG))?;
            decompressor.decompress(stored, len)?
        }
    };
    if out.len() != len {
        return Err(io::Error::other(format!(
            "decoded {} bytes, expected {len}",
            out.len()
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        blake3::Hasher::new()
            .update(b"encode")
            .finalize_xof()
            .fill(&mut out);
        out
    }

    /// The frame header: magic, then the descriptor byte and window byte.
    fn header(frame: &[u8]) -> (u8, Option<u8>) {
        assert_eq!(frame[..4], [0x28, 0xb5, 0x2f, 0xfd], "zstd magic");
        let fhd = frame[4];
        let single_segment = fhd & 0x20 != 0;
        (fhd, (!single_segment).then_some(frame[5]))
    }

    #[test]
    fn text_is_one_zstd_level_3_frame_with_its_size_and_no_dictionary() {
        let chunk: Vec<u8> = b"hub test app "
            .iter()
            .cycle()
            .take(1 << 20)
            .copied()
            .collect();
        let stored = encode(&chunk).unwrap();
        assert_eq!(stored.codec, Codec::Zstd);
        assert!(stored.bytes.len() < chunk.len() / 10);
        let (fhd, window) = header(&stored.bytes);
        assert_eq!(fhd & 0x03, 0, "no dictionary ID");
        assert_eq!(fhd & 0x04, 0, "no checksum");
        assert_ne!(fhd >> 6, 0, "a content size is declared");
        if let Some(w) = window {
            let log = 10 + (w >> 3) as u32;
            assert!(log <= WINDOW_LOG, "window 2^{log}");
        }
        assert_eq!(
            zstd::zstd_safe::get_frame_content_size(&stored.bytes).ok(),
            Some(Some(chunk.len() as u64))
        );
        assert_eq!(
            zstd::zstd_safe::find_frame_compressed_size(&stored.bytes),
            Ok(stored.bytes.len()),
            "exactly one frame"
        );
        assert_eq!(
            decode(Codec::Zstd, &stored.bytes, chunk.len()).unwrap(),
            chunk
        );
    }

    #[test]
    fn a_four_mib_chunk_keeps_a_window_of_at_most_four_mib() {
        let mut chunk = noise(4 << 20);
        chunk[..1 << 20].fill(b'a');
        let stored = encode(&chunk).unwrap();
        assert_eq!(stored.codec, Codec::Zstd);
        let (_, window) = header(&stored.bytes);
        if let Some(w) = window {
            let log = 10 + (w >> 3) as u32;
            let mantissa = (w & 7) as u64;
            let size = (1u64 << log) + ((1u64 << log) / 8) * mantissa;
            assert!(size <= 4 << 20, "window {size}");
        }
        assert_eq!(
            decode(Codec::Zstd, &stored.bytes, chunk.len()).unwrap(),
            chunk
        );
    }

    #[test]
    fn noise_and_tiny_chunks_are_raw() {
        for chunk in [noise(300_000), b"1.0.0\n".to_vec(), vec![7]] {
            let stored = encode(&chunk).unwrap();
            assert_eq!(stored.codec, Codec::Raw);
            assert_eq!(stored.bytes, chunk);
        }
    }

    #[test]
    fn compression_must_save_a_thirty_second() {
        assert!(worth_compressing(3200, 3100));
        assert!(!worth_compressing(3200, 3101));
        assert!(!worth_compressing(10, 10));
        assert!(worth_compressing(10, 9));
    }

    #[test]
    fn encoding_is_deterministic() {
        let chunk: Vec<u8> = (0..2_000_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(encode(&chunk).unwrap(), encode(&chunk).unwrap());
    }

    #[test]
    fn decoding_refuses_the_wrong_length() {
        let chunk = vec![b'x'; 100_000];
        let stored = encode(&chunk).unwrap();
        assert!(decode(Codec::Zstd, &stored.bytes, 99_999).is_err());
        assert!(decode(Codec::Raw, &chunk, 99_999).is_err());
    }
}
