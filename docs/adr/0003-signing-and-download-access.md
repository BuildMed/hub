# ADR 0003: Update signing and download access

- **Status:** accepted, 2026-12-18
- **Decided by:** the owner (key offline on the signing PC with a backup; tester key and Worker; hard $0 cap). Key split set by the chief of staff from the second opinion.
- **Second opinion:** Codex GPT-6.2 Sol, high: agree with changes

## Decision

### Three key pairs, all generated and kept offline

| Key | Signs | Notes |
|---|---|---|
| **Tauri updater key** | The launcher's own updates | `requireSignedVersion` is on from the first release. Signing by hand uses `--app-version`. |
| **Product root key** | Versioned root metadata that authorises release keys | The launcher embeds this key. |
| **Product release key** | Release records (ADR 0002) | Authorised by the root, with a scope and an expiry. |

### Where the keys live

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

- **Tester keys:** we issue each tester a key and store it in Workers KV. Keys can be revoked one at a time; a revocation takes effect once KV propagates it.
- **Streaming:** the Worker checks the key, then **reads each chunk from R2 through a binding and streams it** (`new Response(object.body)`, with no buffering, decompression or hashing in the Worker). Each request makes exactly one R2 read. It never hands out presigned links. The CPU time per request (Free plan: 10 ms) is measured on authenticated 4 MiB requests before testers use it. Running out of quota (error 1027) is tested too.
- **What the Worker cap does and doesn't bound:** the Free plan stops at 100,000 requests a day instead of billing, which caps download reads at about 3.1 million a month, under R2's 10 million free reads. It doesn't cap storage (10 GB-month), writes (1 million Class A a month), or reads and writes made outside the Worker (publishing, verifying, listing). **The Worker alone can't guarantee a $0 bill.** So `hub-publish` keeps a conservative budget for the whole account (storage under 8 GB, Class A under 500,000 a month, read from Cloudflare's usage analytics) and refuses to publish anything that would cross it. KV reads (100,000 a day free) are counted the same way.
- **Credentials:** an R2 binding can't be made read-only (its API includes `put` and `delete`). The Worker's code calls only `get` and `head`, and that is reviewed. Because integrity comes from signatures, a compromised Worker could delete objects (lost availability, fixed by republishing) but couldn't make a launcher install tampered files. Bucket-scoped read-only S3 credentials inside the Worker were rejected because SigV4 signing costs CPU against the 10 ms limit. Publishing credentials are separate and stay on the signing PC.
- **Where the tester key lives:** in the Rust engine (OS credential store), never in the webview. Logs redact keys.
- **What the Worker is for:** it **authorises** downloads, nothing more. Integrity comes from the signed metadata and the chunk hashes, so a compromised Worker or bucket can't install tampered files.

## Rejected

- **One key for everything:** the launcher and product scopes would be tied together, with no recovery.
- **A CI signing key now:** maybe later, as an online "freshness" key. Releases are still authorised offline.
- **Presigned R2 links:** they can't be capped at $0.
- **Full TUF:** too much for one origin; the root and release split above borrows its ideas.
