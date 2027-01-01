# hub-publish

The publisher (#10): turns a build folder into the objects the hub downloads, in a local output folder, and uploads them to the private R2 bucket `buildmed-hub-builds` within the account's free-tier budget (#16). It is a developer tool and never ships; it needs no admin rights.

## What it writes

```text
<out>/chunks/<decoded BLAKE3>                                 one object per distinct chunk, never overwritten
<out>/descriptors/<BLAKE3 of the bytes>                       the build descriptor, never overwritten
<out>/releases/<product>/<channel>/<os>-<arch>/release.json   the current release record
<out>/releases/<product>/<channel>/<os>-<arch>/release.sig    its minisign signature
<out>/releases/<product>/<channel>/<os>-<arch>/history/       every record published, as <epoch>-<sequence>.json and .sig
```

- **Chunks:** each file is cut with FastCDC v2020 (256 KiB / 1 MiB / 4 MiB, normalisation level 1, the default gear table; ADR 0002). A file no longer than 256 KiB is one chunk, and an empty file has none. Each chunk is one zstd level 3 frame (window at most 4 MiB, content size declared, no dictionary), or raw when zstd saves less than 1/32 of it. The engine accepts a zstd chunk only if its encoded length is at most its decoded length (#50); the publisher's 1/32 rule keeps every new zstd chunk strictly smaller, and a small chunk that doesn't compress is stored raw. A chunk already stored is reused only if the engine's own staging check accepts it.
- **The descriptor and the record** are checked with the engine's own parsers before they are written, and the signature with the engine's verifier.
- **Publishing again** into the same folder reuses the chunks already there, so a new version stores only what changed. A record replaces the stored one only at a higher (epoch, sequence) than any in `history/`, checked before anything is stored. One publisher holds a track at a time (`.publish.lock`; delete it by hand only if a publish was interrupted).
- **The history is checked, not trusted.** Every history file and stored object must be a regular file, never a link, which is refused rather than followed. Each history record must parse, name its track and the position its file name gives, and carry one release signature by the key it names, verified when that is the key in use. Every name in `history/` must be exactly as the publisher writes it, so `1-9.JSON` can't hide a record, and a temporary file an interrupted publish left there stops the next one until it is checked and deleted. A track with a current pair must have a plain, non-empty `history/`. A half-replaced current pair is repaired only from a pair the publishing key verifies; one signed by another key is left for you to restore by hand.
- **Keys and build IDs:** across every track in the output folder, each epoch has one release key ID, and no key ID serves two epochs (ADR 0005). A build ID already published for the product and platform, on any channel, may be published again only with the same descriptor (ADR 0002).
- **Refused locations:** a key file inside the build or the output (or a copy or hard link of it in the build), an output folder overlapping the build or inside a Git working tree, and linked object folders. The output folder needs hard links, so not FAT or exFAT.
- **Reproducible:** the same build, options and key give the same bytes, signature included. Pass `--issued-at` to repeat a publish exactly.

## Running it

```sh
cargo build -p hub-test-app --release --locked
bash scripts/stage-test-app.sh v1 target/release/hub-test-app.exe <build folder>
cargo run -p hub-publish --release --locked -- \
  --build <build folder> --out <output folder> --key <release key file> \
  --product hub-test-app --channel stable --os windows --arch x86_64 \
  --build-id 2026.12.19-0001 --version 1.0.0 --epoch 1 --sequence 1 \
  --entry hub-test-app.exe --min-hub-version 0.1.0
```

`--min-hub-version` is the oldest hub that can run this build. Older hubs refuse to install or start it and tell the player to update, so name the first hub with everything the build needs.

`--help` lists every option. The release key is a password-protected minisign Ed25519 secret key file, kept outside any Git working tree (ADR 0003); the tool refuses one inside a clone. It asks for the password on the terminal and never prints, logs or stores it. The real key is made by the key ceremony (`hub-keys`, `docs/keys.md`). Tests use throwaway keys made at run time.

## Uploading to R2 (#16)

Three ways in:

| Command | What it does |
|---|---|
| `hub-publish <publish options> --upload --usage <file> [--evidence <folder>]` | Publishes as above. Before storing each chunk the output folder doesn't hold yet, it reads R2's copy and **adopts it**, so the descriptor names R2's codec and encoded length. Then it uploads the track. |
| `hub-publish upload --out <folder> --product <id> --channel <id> --os <os> --arch <arch> --usage <file> [--evidence <folder>]` | Uploads a track already published into `<folder>`. Run it to finish an upload that stopped, or to upload what was signed earlier. |
| `hub-publish prune --plan-out <file> [--keep <n>] [--grace-days <n>] [--min-age-days <n>]`, then `hub-publish prune --apply <file>` | Retention: a dry-run plan you read first, then the deletions it lists. |

Upload and publish are separate steps so that signing never needs network credentials. `--upload` does both at once.

### Credentials

The tool takes no credentials on the command line and never prints them. It reads them from the environment:

| Variable | Value |
|---|---|
| `HUB_R2_ENDPOINT` | `https://<account id>.r2.cloudflarestorage.com` (no path) |
| `HUB_R2_ACCESS_KEY_ID` | an R2 API token's access key ID, scoped to Object Read & Write on that one bucket |
| `HUB_R2_SECRET_ACCESS_KEY` | its secret access key |
| `HUB_R2_BUCKET` | the bucket, such as `buildmed-hub-builds`. Without it nothing runs, so a build can't reach another bucket by mistake |

Or put the same `NAME=value` lines in a file and name it with `--credentials <file>` or `HUB_R2_CREDENTIALS`. The file must be outside every Git working tree and, on Unix, `chmod 600`. Errors name the object key and the HTTP status, never a header. Requests are signed with SigV4 over the body's real SHA-256, so R2 refuses a body that changed in transit.

### The order (ADR 0002, "Retention")

1. **Check the local track.** The current `release.json` and `.sig` must match their `history/` pair. The roots must verify (root 1 with its own key), and so must the key authorisation (with its root's key). The authorisation must name this record's key, epoch, product and channel, and the record's signature must verify with that key. The descriptor must hash to what the record names, and every chunk it lists must be in `chunks/`.
2. **Take the bucket lock** `locks/hub-publish.lock` (created with `If-None-Match: *`). `prune --apply` takes it too. If a run was killed, delete the object by hand. `hub-release` also keeps an object under `locks/positions/` for each position it has signed for; those stay for ever.
3. **HEAD every object.** It refuses when R2's current record is at a higher (epoch, sequence), or at the same one with other bytes, or when R2 holds a newer key authorisation.
4. **The budget** (below). Up to here nothing but the lock has been written.
5. **Read back every object R2 already holds.** A chunk must decode, with the descriptor's codec and encoded length, through the engine's own `decode_chunk`. Anything else must match byte for byte. A mismatch stops the upload, and nothing is ever overwritten.
6. **Create the missing objects with `If-None-Match: *`,** and read each one back: chunks, the descriptor, `roots/<n>.json` and `.sig`, then `history/<epoch>-<sequence>.sig` and `.json`. A 412 means another writer, or our own earlier attempt whose answer was lost, got there first; the object is read and checked as in step 5.
7. **Last, download membership, key authorisation, `release.sig`, then `release.json`,** and only if the release and its key's permission are valid for at least another hour. Each is replaced only while its ETag is still the one step 3 saw (`If-Match`), and read back afterwards.

Both upload paths build the [Worker membership index](../../worker/README.md#licence-passes) from the verified record and descriptor. The plan includes shard reads, writes and storage. Each digest remains a member until the latest expiry of the releases that reference it so an update can finish across a new publish. Rewriting a shard drops expired entries. A shard over 256 KiB stops the upload before publication. Re-running `upload` also backfills a track published before the index existed.

A failure before step 7 leaves R2's current record untouched; run `hub-publish upload` again to finish. Dropped connections, timeouts, 408, 409, 429 and 5xx responses are retried up to 6 times with backoff (from 0.5 s, doubling).

If R2 already holds a chunk in another encoding than the local folder's copy, for example after a zstd upgrade, R2's copy stays: delete the local `chunks/<digest>` and publish again with `--upload`, which adopts R2's copy.

**Evidence.** `--evidence` is the public folder `hub-keys` writes, the repo's `keys/`: `roots/`, and `key-auth/<channel>.json`/`.sig` for the track's channel. A folder with one `key-auth.json`/`.sig` works too, as the first ceremony wrote it. Without `--evidence`, those files are read from the output folder, where `hub_publish::dev` puts them. They are uploaded to `roots/<n>.json`/`.sig` and to `releases/<product>/<channel>/<os>-<arch>/key-auth.json`/`.sig`, the keys the engine fetches.

### The account budget (ADR 0003)

Before anything is written, the account's usage plus what the upload adds must stay under every limit. If it wouldn't, nothing is uploaded.

| What | Free tier | `hub-publish` stays under |
|---|---|---|
| R2 storage (whole account) | 10 GB-month | 8,000,000,000 bytes, counting the new objects |
| R2 Class A (PUT, LIST, …) | 1,000,000 a month | 500,000, counting two attempts per write |
| R2 Class B (GET, HEAD) | 10,000,000 a month | 9,000,000, counting this run's reads |
| Workers KV reads | 100,000 a day | 80,000 today (a new release brings a wave of tester downloads, one KV read each) |

The numbers come from `--usage <file>`, and a reading more than 6 hours old (or dated in the future) is refused. The tool holds no Cloudflare API token. The chief of staff runs this query through Cloudflare's GraphQL Analytics API (through Executor), with `monthStart` set to the first of this month at 00:00 UTC, `dayStart` to today at 00:00 UTC, `today` to today's date and `now` to the current time:

```graphql
query HubBudget($account: string!, $monthStart: Time!, $dayStart: Time!, $today: Date!, $now: Time!) {
  viewer {
    accounts(filter: { accountTag: $account }) {
      storage: r2StorageAdaptiveGroups(limit: 1000, filter: { datetime_geq: $dayStart, datetime_leq: $now }) {
        max { payloadSize metadataSize objectCount }
        dimensions { bucketName }
      }
      operations: r2OperationsAdaptiveGroups(limit: 1000, filter: { datetime_geq: $monthStart, datetime_leq: $now }) {
        sum { requests }
        dimensions { actionType }
      }
      kv: kvOperationsAdaptiveGroups(limit: 1000, filter: { date_geq: $today, date_leq: $today }) {
        sum { requests }
        dimensions { actionType }
      }
    }
  }
}
```

Save the whole JSON answer as the usage file; the file's modification time counts as the time of the reading. Storage is each bucket's highest size today, summed. Operations are classed as on R2's pricing page: Class B actions as listed there, deletes free, and anything else, including an action the tool doesn't know, as Class A. An answer with `errors`, or with a part missing, is refused. You can also write the usage file by hand:

```json
{ "measured_at": 1797600000, "storage_bytes": 0, "class_a_this_month": 0, "class_b_this_month": 0, "kv_reads_today": 0 }
```

### Retention and pruning

`prune --plan-out <file>` only reads. It lists the bucket (one Class A operation per 1,000 objects) and reads every track's records. For each track it keeps:
- the current record;
- the newest `--keep` records (default 2);
- every record whose expiry plus `--grace-days` (default 14) is still ahead. A hub accepts a record only before it expires, and a paused download fetches the current record again when it resumes, so this window covers every download in progress.

The descriptors those records name, and every chunk they list, stay. Only unreferenced objects under `chunks/` and `descriptors/` that are older than `--min-age-days` (default 2) are planned for deletion; the age rule protects a publish whose record isn't up yet. Records, roots, key authorisations and unknown keys are never deleted. If any record or kept descriptor can't be read, nothing is planned. The plan says whether the bucket would end under 8 GB; if it wouldn't, plan again with a lower `--keep`.

`prune --apply <file>` refuses a plan more than a day old. It takes the bucket lock, plans again with the same policy, and deletes only what both plans list with the same size. Anything a release needs again is skipped and listed. Deletes are free on R2.

### Tests

`tests/upload.rs` runs everything offline against `tests/common/fake_s3.rs`, an in-process S3 server on a loopback port. It checks every request's SigV4 signature and payload hash, and implements conditional PUTs, ETags and paginated listings. The tests inject 5xx and 429 answers, dropped connections and PUTs whose answer is lost. `src/sigv4.rs` is pinned to AWS's published S3 signing examples. Test credentials are assembled at run time.
