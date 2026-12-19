//! Per-file content-defined chunking: FastCDC v2020 with ADR 0002's
//! parameters. The chunker belongs to the publisher, not the format, so the
//! engine never re-chunks; what is pinned here is what keeps chunk keys stable
//! from one publish to the next, so unchanged data is never stored twice.

use std::io::{self, Read};

use fastcdc::v2020::{Normalization, StreamCDC};

/// The smallest chunk FastCDC cuts. A file no longer than this is one chunk.
pub const MIN_CHUNK: usize = 256 * 1024;
/// The average chunk FastCDC aims for.
pub const AVG_CHUNK: usize = 1024 * 1024;
/// The largest chunk: the engine's `MAX_CHUNK_LEN`.
pub const MAX_CHUNK: usize = 4 * 1024 * 1024;
/// ADR 0002's normalisation level.
pub const NORMALISATION: Normalization = Normalization::Level1;

const _: () = assert!(MAX_CHUNK as u64 == hub_engine::descriptor::MAX_CHUNK_LEN);

/// The chunks of `source` in order, each 1 to [`MAX_CHUNK`] bytes. An empty
/// source has none.
pub fn chunks<R: Read>(source: R) -> impl Iterator<Item = io::Result<Vec<u8>>> {
    StreamCDC::with_level(source, MIN_CHUNK, AVG_CHUNK, MAX_CHUNK, NORMALISATION)
        .map(|chunk| chunk.map(|c| c.data).map_err(io::Error::from))
}

#[cfg(test)]
mod tests {
    //! Test vectors pinning the chunker. They catch a `fastcdc` upgrade (or a
    //! parameter change) that would move cut points and so change every
    //! chunk key: the gear table and masks are pinned by value, and the cut
    //! points of a fixed input are checked against a byte-at-a-time
    //! reference written from the FastCDC 2020 paper, and pinned by value.

    use super::*;
    use fastcdc::v2020::{MASKS, get_gear_with_seed, select_masks};

    /// Bytes no chunker can predict, made from a label.
    fn noise(label: &str, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        blake3::Hasher::new()
            .update(label.as_bytes())
            .finalize_xof()
            .fill(&mut out);
        out
    }

    fn lengths(data: &[u8]) -> Vec<usize> {
        chunks(data).map(|c| c.unwrap().len()).collect()
    }

    /// FastCDC v2020 one byte at a time, as the paper gives it: skip the
    /// minimum, test the strict mask up to the average, the relaxed mask up to
    /// the maximum, and cut at the maximum if neither hits.
    fn reference_lengths(data: &[u8]) -> Vec<usize> {
        let (gear, _) = get_gear_with_seed(0);
        let (mask_s, mask_l) = select_masks(AVG_CHUNK, NORMALISATION);
        let mut out = Vec::new();
        let mut rest = data;
        while !rest.is_empty() {
            let end = rest.len().min(MAX_CHUNK);
            let mut cut = end;
            if end > MIN_CHUNK {
                let center = AVG_CHUNK.min(end);
                let mut hash = 0u64;
                for (i, &byte) in rest.iter().enumerate().take(end).skip(MIN_CHUNK) {
                    hash = (hash << 1).wrapping_add(gear[byte as usize]);
                    let mask = if i < center { mask_s } else { mask_l };
                    if hash & mask == 0 {
                        cut = i;
                        break;
                    }
                }
            }
            out.push(cut);
            rest = &rest[cut..];
        }
        out
    }

    #[test]
    fn the_gear_table_is_fastcdc_2020s_default() {
        let (gear, gear_ls) = get_gear_with_seed(0);
        assert_eq!(gear.len(), 256);
        assert_eq!(gear[0], 0x3b5d3c7d207e37dc);
        assert_eq!(gear[1], 0x784d68ba91123086);
        assert_eq!(gear[255], 0xaabd2b2a451504e1, "the last entry");
        let bytes: Vec<u8> = gear.iter().flat_map(|g| g.to_le_bytes()).collect();
        assert_eq!(
            blake3::hash(&bytes).to_hex().as_str(),
            "9af822d1e10df25d0157a43ccd0a73b56d1c1d0a5d77acb4e6e979522d0fe149",
            "the whole table"
        );
        assert!(gear.iter().zip(gear_ls.iter()).all(|(g, l)| *l == g << 1));
    }

    #[test]
    fn the_masks_are_level_1_around_one_mib() {
        let (mask_s, mask_l) = select_masks(AVG_CHUNK, NORMALISATION);
        assert_eq!(mask_s, MASKS[21]);
        assert_eq!(mask_l, MASKS[19]);
        assert_eq!(mask_s, 0x0000d91767537000);
        assert_eq!(mask_l, 0x0000d91707537000);
    }

    #[test]
    fn cut_points_match_the_paper_and_are_pinned() {
        let data = noise("hub-publish fastcdc vector", 24 * 1024 * 1024 + 12_345);
        let got = lengths(&data);
        assert_eq!(got, reference_lengths(&data), "against the reference");
        assert_eq!(got.iter().sum::<usize>(), data.len());
        assert!(got.iter().all(|&n| n <= MAX_CHUNK));
        assert!(got[..got.len() - 1].iter().all(|&n| n > MIN_CHUNK));
        assert_eq!(got, PINNED, "pinned cut points");
    }

    #[test]
    fn data_that_never_cuts_is_cut_at_the_maximum() {
        let data = vec![0u8; 2 * MAX_CHUNK + 7];
        assert_eq!(lengths(&data), vec![MAX_CHUNK, MAX_CHUNK, 7]);
        assert_eq!(reference_lengths(&data), vec![MAX_CHUNK, MAX_CHUNK, 7]);
    }

    #[test]
    fn a_file_no_longer_than_the_minimum_is_one_chunk() {
        for len in [1, 5, MIN_CHUNK - 1, MIN_CHUNK] {
            assert_eq!(lengths(&noise("small", len)), vec![len], "{len}");
        }
        assert!(lengths(&[]).is_empty(), "an empty file has no chunks");
    }

    #[test]
    fn an_edit_moves_only_nearby_cut_points() {
        let data = noise("shift", 16 * 1024 * 1024);
        let mut edited = data.clone();
        edited.splice(5_000_000..5_000_000, *b"an inserted run of bytes");
        let digests = |d: &[u8]| -> Vec<blake3::Hash> {
            chunks(d).map(|c| blake3::hash(&c.unwrap())).collect()
        };
        let before = digests(&data);
        let after = digests(&edited);
        let kept = after.iter().filter(|d| before.contains(d)).count();
        assert!(
            kept + 2 >= before.len(),
            "kept {kept} of {} chunks",
            before.len()
        );
    }

    /// Cut lengths of `noise("hub-publish fastcdc vector", 24 MiB + 12,345)`.
    const PINNED: &[usize] = &[
        1156071, 2582439, 2486718, 796627, 415247, 1667452, 348411, 1099781, 607847, 1249293,
        1341245, 1140609, 1985357, 1122606, 1501891, 2254356, 1104952, 372582, 1442246, 502439,
    ];
}
