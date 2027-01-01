# hub-release

The steps around a release that a person runs by hand. Now: publishing a Development build (#88). Signing a Release on the owner's PC comes next. It is a developer tool and never ships.

**Each publish needs the owner's yes to that one build.** Nothing runs on a schedule, and nothing is skipped or picked automatically (owner, 2026-12-30).

## Publishing a Development build

1. **Package the build** with the product's own packaging step. It makes a folder and two files beside it:

   | File | What it holds |
   |---|---|
   | `<folder>/` | Only what a player needs |
   | `<folder>.files.txt` | A line for each file, sorted by path: SHA-256, size and path, two spaces apart |
   | `<folder>.build.json` | `schema` (1), `product`, `track`, `keys` (the launch keys in the program, each with `id` and `public`, the key's 32 bytes as unpadded base64url), `version`, `commit`, `program` (`path`, `sha256`, `size`) and `toolchain`. For a product that starts only with a pass also `refusing_runs`: `program_sha256`, `runs` and `refused`, the starts without a good pass. There is one with no answer, one for each key with a pass it didn't sign, and one with a test key's pass, so `runs` is the number of keys plus two |

2. **Check it.** Without `--yes` nothing is signed or uploaded:

   ```sh
   cargo run -p hub-release --release --locked -- development \
     --package <folder> --launch-keys <file> \
     --out <publish folder> --public keys --usage <usage file> --credentials <file> --vault '<vault>'
   ```

   It says which build would replace which, from which commit, at which position, and until when it can be installed. The usage file and the credentials are [`hub-publish`'s](../hub-publish/README.md#uploading-to-r2-16).
3. **Ask the owner.** After their yes, run the same command with `--yes <code>`, which the check printed. The code is the build ID and a digest of everything that was checked: what to do, the package or the signed record, the bucket and its address, the oldest hub that may take it, and what players have now. So it is good for that one publish only, and a package made again from the same commit needs a new yes.

Players' hubs find the build at their next check, within an hour, and download only what changed (#20).

`--launch-keys` is the file the packaging step was given: `product`, `track` and `keys`. A product that starts only with a pass can't be published without it.

### Pulling back a bad build

```sh
hub-release development --again <the build ID before it> --product <id> … [--yes <code>]
```

Positions only go up, so the earlier build gets a new, higher one and reaches players as an update. It is taken from the publish folder, where all of it must still be; the package isn't needed. The same command signs the current build again after its key was replaced, or before its 30 days run out.

### When an upload stops

The build is signed by then. Run the command with `--finish <product>` instead of `--package`, `--launch-keys` and `--min-hub-version`, and then with the code it prints. Do it soon: if only the last file is missing, nobody can install or update until then (#103). Installed builds keep starting, unless the key that signed them leaked.

It can't be finished once its key was replaced or an hour or less is left until it expires, 30 days after it was signed or when the key's permission ended, if that was sooner. `--finish` says so, and then `--package` or `--again` takes its place at a new position. In the last hour of the key's permission, or of the root, nothing can be published until the owner has renewed it ([`docs/keys.md`](../../docs/keys.md)).

If only the bucket's last answer was lost, the build is published although the command reports an error. `--finish` then says that nothing waits, and names the current build.

## What it refuses

| Refused | Why |
|---|---|
| A package with a changed, missing or extra file, also if it changes after the check | It isn't what was packaged |
| Hub Test App facts for another version than its `version.txt` | Its program is the same in every version, so a mix-up would go unnoticed |
| A program built for another track, with other launch keys, with fewer than two, or with a test key (any ID with "test" in it) | It wouldn't start, or would accept what it must not |
| A program that wasn't shown to refuse a start without a good pass | The packaging step tries that on the finished program, because it needs Windows |
| A file with the path of somebody's home folder in it (`hub-publish`, for every product) | It would say who built it |
| Anything once an hour or less of the Development key's 90 days is left, with a warning from 21 days before | Hubs would refuse the build ([ADR 0006](../../docs/adr/0006-key-custody.md)) |
| Another `--out` folder than the one the bucket's builds were published from | Only that folder has the records of what was published, and can pull a build back |
| A position that was taken before | Each one is taken in the bucket (`locks/positions/…`) before anything is signed for it, and never given back. So no two records get the same position, whatever folder or PC they were signed from. A publish that stops after that leaves a gap, which does no harm |
| A yes to anything else than this publish | What was checked is what gets published |
| A publish from another folder at the same time, once the bucket holds the other one's release | Otherwise neither folder could go on |
| A build that expires within the hour, also during its upload | Hubs would refuse it. The one before stays the current one |
| A build ID that was published already | Use `--again` |
| A new publish while one is half uploaded and can still be finished | Use `--finish` |
| An earlier build that isn't all in the publish folder, or whose record differs from the bucket's although its key has leaked | It would be signed and could never be uploaded, or it isn't what was published |

The Development key goes from 1Password to this program through a pipe and is wiped after use as far as the libraries allow, as in [`hub-keys`](../hub-keys/README.md). It is read only after all of these checks have passed. Those that time can change are then made again before anything is signed. No option names another key or channel.

## Cleaning up

`hub-publish prune` removes the parts of old builds from the bucket: a plan first, then `--apply`. It keeps the two newest builds, and every build that could still be installed plus 14 days. Keep the publish folder itself: it is what makes pulling back possible.

## Tests

`tests/development.rs` runs the whole way with throwaway keys and an in-process fake of the bucket: package, sign, upload, then what a hub accepts and downloads. It covers an update, pulling one back, a leaked key, an upload that stops before each object it writes, with the key replaced before or since, or the build expired or about to, and a package that changes while it is being published.
