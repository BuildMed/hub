# ADR 0005: Trust metadata and trust state formats

- **Status:** accepted (orchestrator, 2026-12-19), after the council on PR #55: GPT-6.3 Astra 9/10, Claude Opus 5.5 9/10, Antigravity no score (quota).
- **Decided by:** the engine trust lane, for the chief of staff to confirm. It fills in the wire formats behind ADR 0003 ("Three key pairs", "Recovery") and ADR 0004 ("Who advances trust state", "Before every launch"); it changes neither.
- **Second opinion:** the council on PR #55. GPT-6.3 Astra (Codex Hub) is the different-family seat, and so the required second opinion for this format.

## Decision

### Signatures

- **Algorithm:** minisign, **pre-hashed Ed25519 only** (`ED` signatures from an `Ed` public key). The engine refuses legacy, unhashed Ed25519 (`Ed` signatures) and SLH-DSA (`SL`), which is the default in current minisign and rsign2. Signers pass `-E` (rsign2) or make an Ed25519 key explicitly.
- **Exact bytes:** a signature covers the document's bytes exactly as stored, and the engine never re-serialises a document it verifies. A release record is verified before it is parsed. A root or a key authorisation has to be parsed first, to find the key that verifies it: that parse is bounded (64 KiB, strict schema), and none of its fields is trusted until the signature checks out.
- **Purpose:** the signed trusted comment is exactly one of `buildmed-hub/root/1`, `buildmed-hub/key-auth/1` or `buildmed-hub/release/1`, so a signature for one kind of document can't be used for another.
- **Signature files:** each block is four lines (untrusted comment, signature, trusted comment, global signature), every line ending in `\n`, with no `\r`. A key authorisation's or a release record's `.sig` holds one block. A root's `.sig` holds **one block for version 1** (its own key) and **two for every later version**: the previous root's key first, then its own.
- **Size:** a signature file over 4 KiB is refused before parsing, so an untrusted comment can't bloat the checkpoint. This applies to every root, including those checked only against the embedded history.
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
    { "epoch": 1, "key": "RWQ…", "status": "retired" },
    { "epoch": 2, "key": "RWQ…", "status": "authorised" }
  ]
}
```

- `key` is **this version's** root key. The product root key embedded in the hub is version 1's.
- `epochs` lists every epoch ever authorised, in ascending order, with one key per epoch and no key reused (neither its ID nor its key bytes). The status is `authorised`, `retired` or `revoked`.
- **Each epoch names its full release key**, not only the key ID. A minisign key ID is chosen by whoever makes the key, so an ID alone would let a superseded (perhaps leaked) root key authorise an attacker's key under an existing epoch's ID. ADR 0003 says "key ID"; binding the key is the stricter reading.
- **Rotation:** version *n* + 1 is accepted after version *n* only if it is signed as above, keeps every epoch with the same key, moves no status backwards, and numbers any new epoch above every existing one. The root key may stay the same across versions; both signatures are still required.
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

- It is signed by root `root_version`'s key, and that root must list `epoch` with **this exact key** as `authorised`.
- **New metadata needs an authorisation signed by the current root key** (the newest local root's). After a root key rotation, the publisher re-signs each live key authorisation. Launching still accepts one from any root in the build's verified chain, since those roots are only chain links.
- **Scope:** `products` and `channels` are non-empty, ascending, and parsed with the ID rules of ADR 0002. A record outside them is refused.
- **Expiry** limits only new metadata, like a record's.

### One key per channel (2026-12-30)

Development builds are published unattended, so they have a release key of their own: **epoch 2, authorised for `development` only**, beside epoch 1, authorised for `stable` only. This uses the format as it is. A root may list several `authorised` epochs, each authorisation carries its own scope, and positions are kept per track, so the two never meet. A leaked Development key can't sign `stable`, and revoking its epoch leaves `stable` alone.

- **Why:** the TUF specification asks that "the compromise of roles using highly vulnerable keys should have minimal impact" and limits a delegated role to some of the delegating role's targets ([sections 1.5 and 2.1.2](https://theupdateframework.github.io/specification/latest/)).
- **A wide authorisation is never signed.** Signing a narrower one later doesn't cancel it: hubs accept any authorisation from the current root key until it expires. `hub-keys` refuses to name `development` with another channel.
- **What it doesn't cover:** whoever holds the Development key can sign a Development build that hubs install, until the epoch is revoked. The job's storage token is a separate risk: it can delete or replace any object it may write, though hubs refuse what the keys don't cover.

### Evidence

A build's `.hub\` folder (ADR 0004), and what the hub downloads before installing, are the same set: roots **1 to at least `root_version`, contiguous, in order**, plus the key authorisation and the release record. Carrying newer roots is allowed, and the engine learns from them. Evidence holds at most 1,024 roots. Its roots are verified and saved **before** the key authorisation or the record is even parsed, so a malformed one can't stop a revocation from being learnt. If a root fails partway, the versions verified before it are still saved.

### Trust state files

All three are one JSON file each (schema 1), so a checkpoint is always replaced whole and atomically. Roots are stored as their exact JSON text and their `.sig` text.

| File | Holds |
|---|---|
| Embedded (compiled into the hub) | `root_history` (the hash of every root version), `root` (the newest), `revoked_epochs`, `positions` |
| Anchor, `%ProgramData%\BuildMed\Hub\trust\anchor.json` | `root` (required, so a missing root is a refusal), `revoked_epochs`, `positions` |
| Checkpoint, `%LOCALAPPDATA%\org.buildmed.hub\trust\checkpoint.json` | `root_version` (the highest root version this user's hub has verified above an embedded one, or 0), `roots` (every verified version above the embedded one), `revoked_epochs`, `positions` |

- `positions` has one entry per product, channel, OS and architecture, each giving an epoch and a sequence. `revoked_epochs` is ascending, with no repeats.
- Authorised and retired epochs aren't copied out of the root: the signed root bytes are their only record, so the two can't disagree. This is how the anchor "holds" them in ADR 0004's sense.
- **Setup and self-update (#53, 2026-12-20)** copy the newest embedded root and its signature exactly. Setup checks the signature block count and self-signature of each root it reads. For an existing root at or below the embedded version, its exact JSON must hash to the corresponding history entry. A newer machine root leaves the whole anchor unchanged. Otherwise setup unions revocations, including those in the signed roots, and takes the higher `(epoch, sequence)` for each track. Invalid input or an output over the 4 MiB or 4,096-track limit stops setup with the previous file intact. A missing file is distinct from an empty file.
- **The checkpoint is written only when the engine learns something:** a verified root above the embedded one, or a higher position. With a learnt root it also records that root's version in `root_version` and the epochs it revokes in `revoked_epochs`, so both survive after a hub update embeds the root and the checkpoint drops its bytes. Values from the embedded set or the anchor aren't copied into it, because they are read from their own source every time.
- **Checkpoint roots at or below the embedded version are ignored:** the embedded history settles those versions. So a hub update that embeds the real root replaces a forked copy in the checkpoint, and the next write drops it.
- **Limits are checked before writing:** a checkpoint that wouldn't parse within its read limits (4 MiB, 1,024 roots, 4,096 tracks) is never written, and the engine refuses rather than replacing a good checkpoint with an unreadable one.
- **The anchor's root is verified last,** after the checkpoint's and the evidence's roots, so a build that carries the intermediate versions can reach it.
- **A hub downgrade fails closed.** The checkpoint keeps only roots above the embedded version of the hub that wrote it, but its `root_version` remembers the highest version seen. An older hub that can't reach that version (from its embedded root through the anchor, the checkpoint or a build's own roots) refuses new metadata and launches until it is updated, as ADR 0004's "Missing bytes" rule says. A build that carries the missing roots brings them with it. Updating the hub (or reinstalling the current one) repairs it. Setup also refuses downgrades, and the anchor is never lowered (ADR 0004).

## Stricter readings taken

Where ADR 0003 or 0004 left room, the engine takes the stricter reading:

- **Every root a source holds must verify.** A bad root in the anchor or the checkpoint is an error, not something to skip. A corrupt checkpoint is an error, not a reset, and the engine leaves it as it is.
- **Two different, validly signed roots for one version** stop everything (`RootConflict`).
- **A key authorisation's signing root must list its epoch as `authorised`**, not just as listed.
- **Learnt state is saved before judging,** on both paths. When a root learnt at launch or at download is newer, the checkpoint is raised before the release is judged, and a failure to write it refuses the release or the launch.
- **A missing anchor** counts as "no anchor". It is written only from embedded values, so with no anchor a downgraded hub misses the newer hub's embedded root, revocations and positions; the checkpoint's `root_version` and `revoked_epochs` still make it fail closed for anything that user's hub learnt. Setup writes the anchor (#53). On Windows the hub refuses a machine anchor or protected folder with unsafe ownership or permissions (#54).
- **Concurrent hubs** hold an exclusive file lock in the user's trust folder from the first checkpoint read through verification and every replacement (#54). The lock file stays in place when the checkpoint is renamed. A hub that cannot acquire the lock within ten seconds reports that another hub is busy.
- **Issue times** for verified roots, the key authorisation and the release record must be at or before the local clock for new metadata. Verified roots and their revocations are still learnt before that decision. Offline launch has no clock check.

## Residual risk

- **Same position, different records:** a record at the current position is accepted again (repair), and the floor doesn't record which build held that position. Both records need a valid signature.
- **Local clock:** a misconfigured clock can still cause valid metadata to be refused or expired metadata to be accepted.
- **A leaked current root key** can sign a next root version that clients accept. A client that has seen it then reports `RootConflict` against the real next version until a hub update embeds the real one, since checkpoint roots at or below the embedded version are ignored. If the forked chain in the checkpoint runs past the new embedded version, or a forked root revoked a legitimate epoch (revocations are cumulative, so that one stays in the checkpoint's `revoked_epochs`), the user's checkpoint also has to be reset by a repair path (#56). This is ADR 0003's root-key recovery, not something the client can fix alone.

## Rejected

- **One signature file per signer for roots** (`<version>.old.sig`, `<version>.sig`): it doubles the files in `.hub\` and still needs an order.
- **Copying epoch statuses into the anchor and the checkpoint:** a second copy that could disagree with the signed root.
