# ADR 0006: Where the signing keys live, and who may sign what

- **Status:** accepted (owner and captain, 2026-12-30) for the tester stage. "Before going public" lists what must change after it.
- **Replaces:** ADR 0003, "Where the keys live", and the three keys made on 2026-12-19.
- **Second opinion:** hard-to-reverse decisions need a reviewer from another model family. Codex Hub was out of usage, so a fresh Claude Opus 5.6 reviewed this instead (owner, 2026-12-30). A Codex review is still owed.

## Context

The first keys were made on the build PC, where agents work, and all three shared one password. Whoever controls the root key controls what every installed hub accepts. Development builds are published often, by an agent on the build PC after the owner's yes to each one, so one key has to be usable without the owner present.

## Decision

### Four keys, each for one job

| Key | Signs | Kept in | Used by |
|---|---|---|---|
| **root** | Root metadata: which release keys hubs accept | The owner's Private 1Password vault | The owner, when keys change |
| **stable** | Release builds | The owner's Private vault | The owner, for each Release |
| **updater** | The hub's own updates | The owner's Private vault | The owner, for each hub release |
| **development** | Development builds | A vault the build PC's service account can read | The Development publish step, run after the owner's yes |

- **Each key has its own random 256-bit password**, which nobody types. "You can't grant a service account access to your built-in Personal, Private, or Employee vault" ([1Password](https://www.1password.dev/service-accounts/get-started)), so nothing on the build PC can read the first three.
- **A role decides the channel.** The root key signs a list saying which key is stable and which is development. `hub-keys` reads the channel from that list and has no option to name another, and refuses a public folder in which a key is authorised for anything else. The same list names the updater key and the root version it belongs to, and replacing any key signs a new version. So nobody can slip another updater key into the public folder, or put a replaced one back, without the root key or the whole older folder. The newest folder on `main` guards against the latter. TUF asks that "the compromise of roles using highly vulnerable keys should have minimal impact" ([sections 1.5 and 2.1.2](https://theupdateframework.github.io/specification/latest/)).
- **Development's permission lapses after 90 days** unless the root key renews it. Lapsing blocks new installs and updates only; installed builds keep starting.
- **Epochs start at 2.** Hubs that ran under the first root remember positions in epoch 1, and a lower epoch would be refused.

### How keys are made and used

- **`hub-keys` runs on the owner's Windows PC** with the owner present. It makes each key in memory, saves it to 1Password, reads it back, and has the copy sign something. Public files are written only after every key has passed.
- **Keys pass through pipes**, never through a file or a command argument, which "can be visible to other processes on your machine" ([1Password](https://www.1password.dev/cli/item-create)). The tool wipes the buffers it keeps keys in. Copies made while reading `op`'s answers, inside the libraries and in `op` itself aren't wiped. It starts `op` and `age-keygen` by their full path from `PATH`, never from its own folder.
- **The tool is built by GitHub, not on the owner's PC.** `key-tool.yml` builds it from `main` and attests the commit. The owner's script checks the attestation against the commit that was read, then runs it. The owner's one command checks the script's SHA-256 first. That catches a wrong or damaged file, not a program that already runs as the owner.

| | Built on the owner's PC | Built and attested by GitHub (chosen) |
|---|---|---|
| Runs dependencies' build scripts on the PC that handles the root key | Yes | No |
| Needs Rust and a clone there | Yes | No, only `gh` |
| You trust | That PC, the read commit, the crates in `Cargo.lock` | GitHub's runners and signing, the read commit, the crates in `Cargo.lock` |
| Shows that the program matches the commit | Only by building it there | Yes, `gh attestation verify --source-digest` |

Attestations are "available in public repositories for all current GitHub plans" ([actions/attest](https://github.com/actions/attest)), and each one is also written to a public log ([GitHub](https://docs.github.com/en/actions/concepts/security/artifact-attestations)). An attestation says where a program was built, not that its code is good, so the commit is still read first.

The same sitting makes two keys for other services, because the same person stores them in the same vault: the **launch pass key** (Ed25519) and the **backup key** (age). The backup key is made by `age-keygen` itself, through pipes, so no code of ours handles age's format. It is a post-quantum key, age's default since 1.4 ([release notes](https://github.com/FiloSottile/age/releases/tag/v1.4.0)): a backup copied today would otherwise open once a quantum computer can break X25519. The `age` crate would have added its whole dependency tree to the program that handles the root key, and the owner needs the `age` program anyway to open a backup.

## Risks accepted for the tester stage

- **The Development key isn't safe from an agent with administrator rights on the build PC.** Agents there have them, so they can read whatever the publish step can. A second user account or service account on the same PC would not change that. What limits the damage is the key's scope, the 90 days and revocation: whoever takes it can publish a Development build that hubs install, and nothing else.
- **Agents can also sign in to the owner's signing PC.** While 1Password is unlocked there, a program running as the owner might reach the keys. What this design gains is that the master keys are no longer stored where agents can read them at any time.
- **There is one copy of each master key,** in 1Password, until a second copy is made.

## What each single loss costs

| Lost | Until a second copy exists | With one |
|---|---|---|
| **A 1Password item, deleted by mistake** | Restore it in 1Password while it still lists the deleted item. After that: as below | `hub-keys restore` |
| **The 1Password account, or the root item for good** | Installed hubs can never be moved to a new root. Every PC needs a new hub installed by hand, and its trust state reset | `hub-keys restore`, into any account |
| **The stable key** | The root key replaces it | The same, or `restore` |
| **The updater key** | Installed hubs can't update themselves. Players install a new hub by hand | `hub-keys restore` |
| **The Development key, or the build PC** | The root key replaces it | The same |
| **The stick with the second copy** | – | Make another. If it may have been taken, its passphrase is what protects the keys, so also replace them |
| **The second copy's passphrase** | – | Make another copy |
| **The backup key** | Backups made for it can't be opened any more. `hub-keys service-keys` makes a new key; make a new backup at once | The same: it isn't in the second copy |
| **The launch pass key** | `hub-keys service-keys` makes another. Give its public line to the service that uses it | The same |
| **1Password and the second copy together** | As for the account, above | As for the account, above |

## Before going public

1. **Swap every key** made at this stage (`hub-keys replace`, all four roles), and ship the bridge release. Installed hubs follow without a reinstall, but a hub is safe from the old root key only once it has learnt the new root, so the hub update carrying it goes out at the same time.
2. **Move the Development key to a protected GitHub Actions environment.** That is worth something only once agents use GitHub accounts without administrator rights, workflow changes need the owner's review, and administrators can't skip the environment's rules. Until then an agent could approve itself.
3. **Make a second copy** of the root, stable and updater keys, on a USB stick or hardware keys, and test restoring it.
4. **Sign on a PC that agents can't reach.**

## Can every key be swapped without a reinstall?

| Key | How installed hubs move | Tested |
|---|---|---|
| root | The old key signs the next root, which names the new key | Yes, with the engine |
| stable, development | The next root lists new epochs | Yes, with the engine |
| updater | A bridge release, signed by the old key, carries the new one | The signatures yes. The updater itself is tested with #24 |

A PC that ran the first root (2026-12-19) can't follow: the new root isn't signed by the old one. Its hub is uninstalled and installed again, which removes the machine anchor. The saved positions stay and don't block the new epochs (tested with the engine; the installer part needs a Windows PC).

## Later: hardware keys

Nothing here rules them out. Everything the keys sign is short: a minisign signature covers a 64-byte hash and then a short comment, so each document needs two signatures from the device. YubiKeys with firmware 5.7 or newer support Ed25519 in PIV and can require a touch ([Yubico](https://docs.yubico.com/hardware/yubikey/yk-tech-manual/yk5-apps-piv.html)). A key made on a device can't be copied off it, so a spare means importing one key into two devices, or listing a second device's key in the root.

## Rejected

- **One password for all keys:** opening one opened all.
- **A second operating-system user or service account on the build PC:** no protection from an administrator.
- **Naming the channel on the command line:** a typing mistake could sign the Development key into Release, and hubs accept such an authorisation until it expires, even after a narrower one is signed.
- **Offline signing with the network unplugged:** 1Password needs the network. The protection comes from which vault holds a key.
