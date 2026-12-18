# ADR 0002: Signed manifests of content-defined chunks

- **Status:** accepted, 2026-12-18
- **Decided by:** the owner (chunked from day one). Parameters set by the chief of staff from the second opinion.
- **Second opinion:** Codex GPT-6.2 Sol, high: agree with changes

## Decision

### Release record

Signed and short-lived. It binds:
- the schema version, product, channel, OS and architecture;
- the immutable build ID and the human-readable version;
- the signing key ID and epoch;
- a **release sequence that only goes up**, the issue time and an **expiry**;
- the minimum Hub version;
- the digest and size of the build descriptor.

The signature covers the exact bytes and declares its format and purpose.

### Build descriptor

Immutable, and addressed by its digest. It holds:
- the launch entry point (executable, arguments, working directory);
- for each file:
  - its canonical relative path, length and BLAKE3 hash, plus an executable bit where needed;
  - its ordered chunk references, each giving the decoded BLAKE3 digest and length, the codec and the encoded length.

Offsets come from the lengths. Where a chunk is stored is kept separate from what the chunk is.

### Chunking

- **Algorithm:** per-file FastCDC v2020, with a 256 KiB minimum, 1 MiB target and 4 MiB maximum, normalisation level 1, and the default gear table pinned with test vectors.
- **Small files:** a file smaller than the minimum is one chunk.
- **Compression:** each chunk is compressed on its own with zstd level 3, or stored raw when compression barely saves anything.
- **Publisher's choice:** the chunker belongs to the publisher, not the format. The launcher never re-chunks.
- **Stored objects are immutable:** a stored chunk is keyed by its decoded BLAKE3 digest, and **its first encoding is permanent**. The publisher creates objects with a conditional write (`If-None-Match: *`). When an object already exists, the publisher reads its codec and encoded length and uses those in the new descriptor. It never overwrites the object, so older descriptors stay valid when the encoder changes.

### Checks before writing anything

The launcher rejects, in file paths, product IDs, launch paths and working directories alike:
- unknown schema versions and inconsistent lengths;
- absolute, drive-relative (`C:foo`), UNC and device-namespace (`\\?\`, `\\.\`) paths, and `..` segments;
- reserved Windows names (`CON`, `NUL`, `COM1` …, with or without an extension), alternate data streams (`:`), and names ending in a dot or a space;
- two paths that are the same after case folding and Unicode normalisation.

While installing, repairing and deleting, the engine refuses to follow junctions, symlinks or other reparse points inside a product folder. Decompression output and window size are bounded.

### Anti-rollback and offline use

- **Sequence:** the highest accepted sequence is stored per product, channel, platform and epoch, apart from the active build.
- **Rolling back:** the operator publishes an older build under a new sequence.
- **Expiry:** expiry only limits accepting new release metadata. An installed build and its receipt keep working offline (`docs/decisions.md`: always launch offline).

## Still to prove (milestone 1 tickets)

- **Chunk benchmarks:** measure FastCDC against fixed 1 MiB chunks on real MedSim builds:
  - two clean builds of the same revision;
  - an asset change, a shader change and a code change.

  Record the bytes downloaded, object count, decode time and staging space. Treat `-basedonreleaseversion` keeping IoStore byte offsets stable as **unverified** until this benchmark shows it.
- **Retention:**
  - upload and verify every object before a release that refers to them is published;
  - never garbage-collect chunks that a supported release or an in-progress download refers to;
  - keep the bucket under 10 GB.
- **Licences:** generate them from the shipping targets.

## Crates and licences

| Crate | Licence |
|---|---|
| `fastcdc` (publisher only) | MIT |
| `zstd` / `zstd-safe` | BSD-3-Clause |
| `zstd-sys` | BSD-3-Clause and BSD-2-Clause |
| `blake3` | Apache-2.0 option |
| `minisign-verify` | MIT |
| `reqwest` | MIT or Apache-2.0 |
| `tokio` | MIT |

## Rejected

- **Whole-file downloads first:** would need a format migration later.
- **bsdiff:** uses too much memory.
- **librsync and casync:** LGPL.
- **Epic BuildPatchServices:** needs an Unreal-based launcher.
