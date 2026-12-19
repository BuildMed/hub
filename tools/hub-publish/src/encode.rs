//! How a chunk is stored: one zstd level 3 frame, or its raw bytes when
//! compression barely helps (ADR 0002, "Compression").
//!
//! The frame is what the engine accepts (docs/decisions.md, 2026-12-19 engine
//! download): no dictionary, a window of at most 4 MiB, and a declared content
//! size equal to the chunk's length. A zstd chunk is always smaller than the
//! chunk itself (#50).

use std::io;

use hub_engine::descriptor::Codec;
use hub_engine::digest::Blake3Digest;
use zstd::bulk::Compressor;
use zstd::zstd_safe::CParameter;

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
/// object: it must save at least 1/32 of the chunk (about 3%, rounded up), and
/// so at least one byte. Otherwise the decode work isn't worth it, and the
/// chunk is raw.
pub fn worth_compressing(len: usize, encoded: usize) -> bool {
    encoded < len && len - encoded >= len.div_ceil(32)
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

/// Decodes a stored chunk with the engine's own staging check
/// (`hub_engine::download::decode_chunk`): one frame, a window of at most
/// 4 MiB, a declared size equal to `len`, and the digest `blake3`. `None`
/// means the hub would refuse the object.
pub fn decode(codec: Codec, stored: &[u8], len: usize, blake3: &blake3::Hash) -> Option<Vec<u8>> {
    hub_engine::download::decode_chunk(
        codec,
        stored.to_vec(),
        len as u64,
        Blake3Digest::from(*blake3.as_bytes()),
    )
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

    fn accepted(stored: &Stored, chunk: &[u8]) -> bool {
        decode(
            stored.codec,
            &stored.bytes,
            chunk.len(),
            &blake3::hash(chunk),
        )
        .as_deref()
            == Some(chunk)
    }

    #[test]
    fn text_is_one_zstd_frame_the_engine_accepts() {
        let chunk: Vec<u8> = b"hub test app "
            .iter()
            .cycle()
            .take(1 << 20)
            .copied()
            .collect();
        let stored = encode(&chunk).unwrap();
        assert_eq!(stored.codec, Codec::Zstd);
        let fhd = stored.bytes[4];
        assert_eq!(fhd & 0x07, 0, "no dictionary ID and no checksum");
        assert_eq!(
            zstd::zstd_safe::get_frame_content_size(&stored.bytes).ok(),
            Some(Some(chunk.len() as u64))
        );
        assert!(accepted(&stored, &chunk));
    }

    #[test]
    fn a_four_mib_chunk_is_accepted_by_the_engine() {
        let mut chunk = noise(4 << 20);
        chunk[..1 << 20].fill(b'a');
        let stored = encode(&chunk).unwrap();
        assert_eq!(stored.codec, Codec::Zstd);
        assert!(accepted(&stored, &chunk));
    }

    /// The zstd output is pinned, so CI on Windows, macOS and Linux proves
    /// the same frame on each.
    #[test]
    fn the_frame_for_a_fixed_input_is_pinned() {
        let chunk: Vec<u8> = (0..2_000_000u32).map(|i| (i % 251) as u8).collect();
        let stored = encode(&chunk).unwrap();
        assert_eq!(stored.codec, Codec::Zstd);
        assert_eq!(blake3::hash(&stored.bytes).to_hex().as_str(), PINNED_FRAME);
    }

    const PINNED_FRAME: &str = "1642f5fa4ea77f45aba8da75d7d419553e999bbf538d38edbc1cfde9bad43a31";

    #[test]
    fn noise_and_tiny_chunks_are_raw() {
        for chunk in [noise(300_000), b"1.0.0\n".to_vec(), vec![7]] {
            let stored = encode(&chunk).unwrap();
            assert_eq!(stored.codec, Codec::Raw);
            assert_eq!(stored.bytes, chunk);
            assert!(accepted(&stored, &chunk));
        }
    }

    #[test]
    fn compression_must_save_a_thirty_second_rounded_up() {
        assert!(worth_compressing(3200, 3100));
        assert!(!worth_compressing(3200, 3101));
        assert!(!worth_compressing(63, 62), "one byte of 63 is under 1/32");
        assert!(worth_compressing(63, 61));
        assert!(!worth_compressing(10, 10));
        assert!(worth_compressing(10, 9));
    }

    #[test]
    fn a_frame_asking_for_a_window_over_four_mib_is_refused() {
        // 1,000 bytes of `a` in a frame whose header asks for a 4.5 MiB window
        // (from the council, round 1). zstd's one-shot decoder would decode it.
        let frame = [
            0x28, 0xb5, 0x2f, 0xfd, 0x40, 0x61, 0xe8, 0x02, 0x43, 0x1f, 0x00, 0x61,
        ];
        let chunk = vec![b'a'; 1000];
        assert_eq!(zstd::bulk::decompress(&frame, 1000).unwrap(), chunk);
        assert_eq!(
            decode(Codec::Zstd, &frame, 1000, &blake3::hash(&chunk)),
            None
        );
    }
}
