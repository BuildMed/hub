# ADR 0005: Trust metadata and trust state formats

- **Status:** proposed, 2026-12-19 (#8). It becomes accepted when PR #8's council passes.
- **Decided by:** the engine trust lane, for the chief of staff to confirm. It fills in the wire formats behind ADR 0003 ("Three key pairs", "Recovery") and ADR 0004 ("Who advances trust state", "Before every launch"); it changes neither.
- **Second opinion:** the council on the PR that adds this ADR (GPT-6.3 Astra is the cross-family seat).

## Decision

### Signatures

- **Algorithm:** minisign, **pre-hashed Ed25519 only** (`ED` signatures from an `Ed` public key). The engine refuses legacy, unhashed Ed25519 (`Ed` signatures) and SLH-DSA (`SL`), which is the default in current minisign and rsign2. Signers pass `-E` (rsign2) or make an Ed25519 key explicitly.
- **Exact bytes:** a signature covers the document's bytes exactly as stored. The engine verifies before it parses, and never re-serialises a document it verifies.
- **Purpose:** the signed trusted comment is exactly one of `buildmed-hub/root/1`, `buildmed-hub/key-auth/1` or `buildmed-hub/release/1`, so a signature for one kind of document can't be used for another.
- **Signature files:** each block is four lines (untrusted comment, signature, trusted comment, global signature), every line ending in `\n`, with no `\r`. A key authorisation's or a release record's `.sig` holds one block. A root's `.sig` holds **one block for version 1** (its own key) and **two for every later version**: the previous root's key first, then its own.
- **Public keys** are written as the second line of a minisign `.pub` file, in canonical base64. Key IDs are written as minisign displays them: 16 uppercase hex digits.
- **Test vectors:** `crates/hub-engine/tests/vectors/trust/` holds a signature made by rsign2, an independent implementation, over the release-record vector.

### Root metadata (`roots/<version>.json`)

```json
{
  "schema": 1,
  "version": 2,
  "issued_at": 1797552000,
  "expires_at": 1829088000,
  "key": "RWQ…",
  "epochs": [
    { "epoch": 1, "key_id": "8F2A1C3D4E5B6A79", "status": "retired" },
    { "epoch": 2, "key_id": "0A1B2C3D4E5F6071", "status": "authorised" }
  ]
}
```

- `key` is **this version's** root key. The product root key embedded in the hub is version 1's.
- `epochs` lists every epoch ever authorised, in ascending order, with one key per epoch and no key reused. The status is `authorised`, `retired` or `revoked`.
- **Rotation:** version *n* + 1 is accepted after version *n* only if it is signed as above, keeps every epoch with the same key ID, and moves no status backwards. The root key may stay the same across versions; both signatures are still required.
- **Expiry:** once the newest local root has expired, no new release metadata is accepted. Launching isn't affected.
- **Root history hash:** BLAKE3 of the root's exact JSON bytes.

### Key authorisation (`key-auth.json`)

```json
{
  "schema": 1,
  "root_version": 2,
  "epoch": 2,
  "key": "RWQ…",
  "products": ["hub-test-app"],
  "channels": ["stable"],
  "issued_at": 1797552000,
  "expires_at": 1829088000
}
```

- It is signed by root `root_version`'s key, and that root must list `epoch` with this key's ID as `authorised`.
- **Scope:** `products` and `channels` are non-empty, ascending, and parsed with the ID rules of ADR 0002. A record outside them is refused.
- **Expiry** limits only new metadata, like a record's.

### Evidence

A build's `.hub\` folder (ADR 0004), and what the hub downloads before installing, are the same set: roots **1 to at least `root_version`, contiguous, in order**, plus the key authorisation and the release record. Carrying newer roots is allowed, and the engine learns from them.

### Trust state files

All three are one JSON file each (schema 1), so a checkpoint is always replaced whole and atomically. Roots are stored as their exact JSON text and their `.sig` text.

| File | Holds |
|---|---|
| Embedded (compiled into the hub) | `root_history` (the hash of every root version), `root` (the newest), `revoked_epochs`, `positions` |
| Anchor, `%ProgramData%\BuildMed\Hub\trust\anchor.json` | `root` (required, so a missing root is a refusal), `revoked_epochs`, `positions` |
| Checkpoint, `%LOCALAPPDATA%\org.buildmed.hub\trust\checkpoint.json` | `roots` (every verified version above the embedded one), `revoked_epochs`, `positions` |

- `positions` has one entry per product, channel, OS and architecture, each giving an epoch and a sequence. `revoked_epochs` is ascending, with no repeats.
- Authorised and retired epochs aren't copied out of the root: the signed root bytes are their only record, so the two can't disagree.

## Stricter readings taken

Where ADR 0003 or 0004 left room, the engine takes the stricter reading:

- **Every root a source holds must verify.** A bad root in the anchor or the checkpoint is an error, not something to skip. A corrupt checkpoint is an error, not a reset, and the engine leaves it as it is.
- **Two different, validly signed roots for one version** stop everything (`RootConflict`).
- **A key authorisation's signing root must list its epoch as `authorised`**, not just as listed.
- **Learnt state is saved before judging,** on both paths. When a root learnt at launch or at download is newer, the checkpoint is raised before the release is judged, and a failure to write it refuses the release or the launch.
- **A missing anchor** counts as "no anchor". It is written only from embedded values, so the running hub already holds everything except positions from a newer hub that was then downgraded.

## Residual risk

- **Same position, different records:** a record at the current position is accepted again (repair), and the floor doesn't record which build held that position. Both records need a valid signature.
- **Racing hubs:** two hub processes of the same user can race on the checkpoint: each raises it from what it read, so one raise can be lost. The checkpoint is never lowered below what either process read.
- **Unchecked clocks:** expiry uses the local clock, and issue times in the future aren't refused.

## Rejected

- **One signature file per signer for roots** (`<version>.old.sig`, `<version>.sig`): it doubles the files in `.hub\` and still needs an order.
- **Copying epoch statuses into the anchor and the checkpoint:** a second copy that could disagree with the signed root.
