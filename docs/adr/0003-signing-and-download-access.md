# ADR 0003: Update signing and download access

- **Status:** accepted, 2026-12-18
- **Decided by:** the owner (key offline on the signing PC with a backup; tester key and Worker; hard $0 cap). Key split set by the chief of staff from the second opinion.
- **Second opinion:** Codex GPT-6.2 Sol, high: agree with changes
- **Development track amendment, 2026-12-30.** A second track beside `stable` (`docs/decisions.md`). No format changed.
- **Download access amendment, 2026-12-20 (#89)**. Claude Opus 5.5 at high effort gave the cross-family second opinion in batch review C of PR #121.

## Decision

### Three key pairs, all generated and kept offline

| Key | Signs | Notes |
|---|---|---|
| **Tauri updater key** | The launcher's own updates | `requireSignedVersion` is on from the first release. Signing by hand uses `--app-version`. |
| **Product root key** | Versioned root metadata that authorises release keys | The launcher embeds this key. |
| **Product release key** | Release records (ADR 0002) | Authorised by the root, with a scope and an expiry. |

### Where the keys live

**Replaced on 2026-12-30 by [ADR 0006](0006-key-custody.md):** four keys, kept in 1Password, each with its own password.

- **Storage:** each private key is password-protected and kept on removable media that the owner's signing PC uses only while signing, with the network unplugged.
- **Backups:** the owner's password manager holds a backup of each encrypted key.
- **Restore test:** a restore is tested before the first release.
- **Minisign format:** Ed25519 is selected explicitly, because current minisign defaults to another algorithm. Test vectors pin the format.

### Recovery

These are defined before the first release:
- **Lost or leaked release key:** the root signs new metadata with a new key epoch, which starts its own sequence. The root marks the old epoch **revoked (leaked key)**, so its builds stop launching, or just **retired (normal rotation)**, so its builds keep launching.
- **Epoch statuses are cumulative:** every root version lists every epoch ever authorised, with its release key ID and status (authorised, retired or revoked). A status only moves forward and an epoch is never dropped, so the newest root alone carries every revocation. Clients refuse a root that breaks this.
- **Root rotation:** each new root is signed by both the old and the new root, and clients apply rotations in order, verifying forward from a root they already trust, never backwards from a newer one.
- **Tauri key rotation:** a bridge release signed by the old key carries the new key, and it is tested from the oldest supported launcher. The updater's static manifest keeps pointing old launchers (those still embedding the old key) at the bridge release until they have crossed it, so a launcher that skipped releases still finds the bridge. If the Tauri key is lost or leaked, players reinstall from GitHub Releases.
- **Trust state on the client:** the engine keeps the newest trusted root (and its bytes), the authorised release-key epochs and the revoked ones apart from product receipts, so uninstalling a product can't reset it. On Windows it has three sources: the values embedded in the hub release, a machine anchor that only the elevated installer writes, and a checkpoint for each user. The engine uses the newest root that verifies forward from the embedded root history (at launch, also counting the build's own roots), the highest positions among the three sources, and the union of their revocations (ADR 0004, "Who advances trust state"). It rejects release records from retired epochs, and stops accepting new updates once the root has expired (launching installed builds still works). Every intermediate root stays published, so a client that missed rotations can step through them in order.

### Download access (Cloudflare Worker, Free plan)

The Worker authorises each GET, HEAD and range request before reading the requested object. The launcher independently checks the signed metadata and chunk hashes. A compromised Worker or bucket can expose or withhold downloads but cannot make the launcher install tampered files.

#### Licence passes and tester keys

The issuer signs a compact v1 JWS with a dedicated online Ed25519 key, separate from the three offline pairs. The Worker accepts at most 1024 ASCII bytes, uses `kid` only to select a public key pinned in `LICENCE_PASS_KEYS`, verifies the original signing input and requires the exact v1 header and claims. An empty map disables passes. Checking locally avoids a call to the issuer for each chunk. A pass must satisfy `0 < exp - iat <= 300` and `iat <= now < exp` in whole Unix seconds. Revocation blocks renewal. Expiry stops new requests immediately and lets an existing stream finish.

A valid pass permits shared `roots/<positive version>.json` and `.sig` files. It also permits `release.json`, `release.sig`, `key-auth.json` and `key-auth.sig` under exactly `releases/<product>/<channel>/<os>-<arch>/`. The Worker matches whole segments. V1 accepts `stable/windows-x86_64` and, since 2026-12-30, `development/windows-x86_64`; a pass opens only the track it names, so the issuer decides who gets Development. Other paths are denied except for the indexed objects below.

Until #90, tester keys remain an alternative with bucket-wide access. Workers KV stores a hash of each key and its status. Revocation takes effect once KV propagates it. The Rust engine keeps tester keys in the OS credential store, outside the webview. Keep bearer credentials out of URLs and logs.

#### Trusted membership index v1

A digest alone cannot identify a product. For `chunks/<digest>` and `descriptors/<digest>`, the Worker looks up the exact digest under the pass's product and track, separately for each object kind. The publisher builds the index from the verified release record and descriptor. This preserves shared content storage and avoids reading and parsing a potentially large descriptor on each download.

| Field | Wire format |
|---|---|
| R2 key | `membership/v1/<product>/<channel>/<os>-<arch>/<kind>/<hh>`, where `kind` is `chunks` or `descriptors` and `hh` is the first digest byte as two lowercase hex digits |
| Header | The full R2 key in ASCII followed by one LF byte, to detect a shard copied into the wrong scope |
| Body | One or more consecutive 40-byte rows, unique and sorted in ascending lexicographic order by raw digest bytes. No separators or trailing bytes |
| Bytes 0–31 | The 32 raw bytes of the BLAKE3 digest |
| Bytes 32–39 | Unsigned 64-bit big-endian Unix seconds, the latest release expiry for this digest within this scope |

Under the bucket lock, `hub-publish upload` merges still-live rows, verifies uploaded content, then writes changed shards conditionally and reads them back before publishing the current release pair. This keeps a previous release downloadable while it is valid. A shard over 256 KiB including its header stops publication. Re-running upload backfills the current release on an existing track.

The Worker denies missing membership, a mismatched header, incomplete rows, oversized shards and rows with `now >= expiry`. It binary-searches the sorted rows. Each isolate caches up to 256 shards and 4 MiB for 30 seconds. Only positive matches skip a fresh read, so a new release is visible immediately. Manual removal may take up to 30 seconds to take effect. Every request independently checks both pass and row expiry.

**R2 write access grants control over download scope.** The index relies on trusted bucket writes and has no separate signature. Anyone who can rewrite membership can grant a pass holder access to another product's content. Restrict writes to the publisher and protect the deployment path. The R2 binding itself cannot be made read-only, so the Worker's reviewed binding declares only `get` and `head`. Bucket-scoped S3 credentials in the Worker would add SigV4 signing to the CPU budget. Publishing credentials stay separate.

#### Streaming and budget

The Worker streams the object's R2 body directly, without buffering, decompressing or hashing it, and issues no presigned links. A tester-key request uses one KV lookup. Serving an object takes one R2 read, plus one R2 read for a pass-authorised chunk or descriptor without a positive cached membership match. A refusal can happen before either read. Measure both cold and warm authenticated 4 MiB requests against the 10 ms CPU limit before rollout and test quota exhaustion (error 1027).

At 100,000 Worker requests a day and at most two reads each, Worker traffic can use 6.2 million of R2's 10 million free monthly Class B operations in 31 days. The Worker cap does not cover storage, writes or operations outside the Worker. The publisher checks account usage including its plan against budgets of 8 GB storage, 500,000 monthly Class A operations, 9 million monthly Class B operations and 80,000 daily KV reads. The Worker alone cannot guarantee a $0 bill.

## Rejected

- **One key for everything:** the launcher and product scopes would be tied together, with no recovery.
- **A CI signing key now:** maybe later, as an online "freshness" key. Releases are still authorised offline.
- **Presigned R2 links:** they can't be capped at $0.
- **Full TUF:** too much for one origin; the root and release split above borrows its ideas.
