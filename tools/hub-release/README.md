# hub-release

The steps around a release that a person runs by hand. Now: publishing a Development build (#88). Signing a Release on the owner's PC comes next. It is a developer tool and never ships.

**Each publish needs the owner's yes to that one build.** Nothing runs on a schedule, and nothing is skipped or picked automatically (owner, 2026-12-30).

## Publishing a Development build

1. **Package the build** with the product's own packaging step. It makes a folder and two files beside it:

   | File | What it holds |
   |---|---|
   | `<folder>/` | Only what a player needs |
   | `<folder>.files.txt` | A line for each file, sorted by path: SHA-256, size and path, two spaces apart |
   | `<folder>.build.json` | `schema` (1), `product`, `track`, `keys` (the launch keys in the program, each with `id` and `public`), `version`, `commit`, `program` (`path`, `sha256`, `size`) and `toolchain`. For a product that starts only with a pass also `refusing_runs`: `program_sha256`, `runs` and `refused` |

2. **Check it.** Without `--yes` nothing is signed or uploaded:

   ```sh
   cargo run -p hub-release --release --locked -- development \
     --package <folder> --launch-keys <file> \
     --out <publish folder> --public keys --usage <usage file> --credentials <file> --vault '<vault>'
   ```

   It says which build would replace which, from which commit, at which position, and until when it can be installed. The usage file and the credentials are [`hub-publish`'s](../hub-publish/README.md#uploading-to-r2-16).
3. **Ask the owner.** After their yes, run the same command with `--yes <build ID>`, which the check printed.

Players' hubs find the build at their next check, within an hour, and download only what changed.

`--launch-keys` is the file the packaging step was given: `product`, `track` and `keys`. A product that starts only with a pass can't be published without it.

### Pulling back a bad build

```sh
hub-release development --again <the build ID before it> --product <id> … --yes <the same ID>
```

Positions only go up, so the earlier build gets a new, higher one and reaches players as an update. It is taken from the publish folder; the package isn't needed. The same command signs the current build again after its key was replaced, or before its 30 days run out.

### When an upload stops

The build is signed by then. Run the command with `--finish <product>` instead of `--package`. Do it soon: if only the last file is missing, nobody can install or update until then (#103). Installed builds keep starting.

## What it refuses

| Refused | Why |
|---|---|
| A package with a changed, missing or extra file | It isn't what was packaged |
| A program built for another track, with other launch keys, or with a test key | It wouldn't start, or would accept what it must not |
| A program that wasn't shown to refuse a start without a good pass | The packaging step tries that on the finished program, because it needs Windows |
| A file with the path of somebody's home folder in it (`hub-publish`, for every product) | It would say who built it |
| Anything once the Development key's 90 days are over, with a warning from 21 days before | Hubs would refuse the build ([ADR 0006](../../docs/adr/0006-key-custody.md)) |
| Another `--out` folder than last time | Positions only go up, and only that folder knows them |
| A build ID that was published already | Use `--again` |
| A new publish while one is half uploaded | Use `--finish` |

The Development key goes from 1Password to this program through a pipe and is wiped after use as far as the libraries allow, as in [`hub-keys`](../hub-keys/README.md). It is read only after every other check has passed. No option names another key or channel.

## Cleaning up

`hub-publish prune` removes the parts of old builds from the bucket: a plan first, then `--apply`. It keeps the two newest builds, and every build that could still be installed plus 14 days. Keep the publish folder itself: it is what makes pulling back possible.

## Tests

`tests/development.rs` runs the whole way with throwaway keys and an in-process fake of the bucket: package, sign, upload, then what a hub accepts and downloads. It covers an update, pulling one back, a stopped upload and a leaked key.
