# ADR 0003: Update signing and download access

- **Status:** accepted, 2026-12-18
- **Decided by:** the owner (key offline on Jedi with a backup; tester key and Worker; hard $0 cap). Key split set by the chief of staff from the second opinion.
- **Second opinion:** Codex GPT-6.2 Sol, high: agree with changes

## Decision

### Three key pairs, all generated and kept offline

| Key | Signs | Notes |
|---|---|---|
| **Tauri updater key** | The launcher's own updates | `requireSignedVersion` is on from the first release. Signing by hand uses `--app-version`. |
| **Product root key** | Versioned root metadata that authorises release keys | The launcher embeds this key. |
| **Product release key** | Release records (ADR 0002) | Authorised by the root, with a scope and an expiry. |

### Where the keys live

- **Storage:** each private key is password-protected and kept on removable media that Jedi uses only while signing, with the network unplugged.
- **Backups:** the owner's password manager holds a backup of each encrypted key.
- **Restore test:** a restore is tested before the first release.
- **Minisign format:** Ed25519 is selected explicitly, because current minisign defaults to another algorithm. Test vectors pin the format.

### Recovery

These are defined before the first release:
- **Lost or leaked release key:** the root signs new metadata with a new key epoch. That resets the sequence scope.
- **Root rotation:** each new root is signed by both the old and the new root, and clients apply rotations in order.
- **Tauri key rotation:** a bridge release signed by the old key carries the new key, and it is tested from the oldest supported launcher. If the Tauri key is lost or leaked, players reinstall from GitHub Releases.

### Download access (Cloudflare Worker, Free plan)

- **Tester keys:** we issue each tester a key and store it in Workers KV. Keys can be revoked one at a time; a revocation takes effect once KV propagates it.
- **Streaming:** the Worker checks the key, then **reads each chunk from R2 through a binding and streams it**. It never hands out presigned links, so reads stop at the free plan's 100,000 requests a day instead of being billed.
- **Credentials:** the Worker has read-only access to the bucket. Publishing credentials are separate and stay on Jedi.
- **Where the tester key lives:** in the Rust engine (OS credential store), never in the webview. Logs redact keys.
- **What the Worker is for:** it **authorises** downloads, nothing more. Integrity comes from the signed metadata and the chunk hashes, so a compromised Worker or bucket can't install tampered files.

## Rejected

- **One key for everything:** the launcher and product scopes would be tied together, with no recovery.
- **A CI signing key now:** maybe later, as an online "freshness" key. Releases are still authorised offline.
- **Presigned R2 links:** they can't be capped at $0.
- **Full TUF:** too much for one origin; the root and release split above borrows its ideas.
