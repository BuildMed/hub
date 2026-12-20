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
- a **release sequence that only goes up within an epoch** (a new epoch starts its own sequence), the issue time and an **expiry**;
- the minimum Hub version;
- the digest and size of the build descriptor.

The signature covers the exact bytes and declares its format and purpose.

### Build descriptor

Immutable, and addressed by its digest. It holds:
- the launch entry point (executable, arguments, working directory). On Windows, arguments are quoted by `CommandLineToArgvW` rules. Unreal parses its own command line (`FCommandLine`, `FParse`), where `\"` is not an escape, so descriptors for Unreal products must not include `"` or a trailing `\` in `entry.arguments`;
- **the container mode:** `full-hash` (the default) or `iostore-runtime-verified` (ADR 0004, "What protects products in a writable Library");
- for each file:
  - its canonical relative path, length and BLAKE3 hash, plus an executable bit where needed;
  - an optional **`size-only`** flag. The list of extensions it may be set on is closed: `.ucas` under `iostore-runtime-verified`, and `.bk2`, `.mp4` and `.wem` in any mode. Extensions are compared ordinally after case folding. The engine rejects a descriptor that sets the flag on any other file. Every other file is fully hashed before every launch (ADR 0004). Adding an extension needs a change to this ADR;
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

For every filesystem operation on the paths ADR 0004 covers ("Safe path handling": the install folder, `%ProgramData%\BuildMed`, the Libraries, and `org.buildmed.hub\` inside the per-user folders), the engine refuses any path with a junction, symlink or other reparse point in **any** component, from the volume root to the target (for per-user folders, from the resolved known folder). It also traverses by handle and never re-resolves a path by name (ADR 0004, "Safe path handling"). Decompression output and window size are bounded.

**Reserved names:** a descriptor may not list any path under `.hub\`. That folder in each build holds only the signed evidence files ADR 0004 names.

### Anti-rollback and offline use

- **Position:** a release's position is (epoch, sequence), compared epoch first. A newly authorised epoch starts its own sequence. The root version is tracked separately, and it only goes up.
- **Accepting:** the highest accepted position is stored per product, channel and platform, apart from the active build (on Windows, see ADR 0004, "Who advances trust state"). A record at the current position is accepted (fresh install, repair), a lower one is refused, and a newer release must have a higher position.
- **Rolling back:** the operator publishes an older build under a new sequence.
- **Expiry and launching:** expiry and the position floor only limit accepting new release metadata. An installed build launches offline from its own signed evidence: the record, the descriptor, the root chain and the key authorisation, stored with the build. Only a **revoked** epoch blocks launching. The build's root chain only proves who signed its key authorisation; whether its epoch and key may still launch is read from the **newest local root**, which must list them as authorised or retired, and from every revocation known locally (ADR 0004, "What protects products in a writable Library"; `docs/decisions.md`: always launch offline).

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
