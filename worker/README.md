# Download Worker

ADR 0003's Cloudflare Worker runs on the Free plan at `dl.buildmed.org` (`DEPLOY.md`). It verifies a signed licence pass locally or checks a tester key against Workers KV, then streams one object from the private R2 bucket `buildmed-hub-builds`. The launcher independently checks signed release records and chunk hashes (ADR 0002).

It runs on Cloudflare, never on players' machines, so it doesn't ship with the launcher. It is a standalone Cargo workspace with its own `Cargo.lock`, kept out of any root workspace.

| Part | What it is |
|---|---|
| `src/access.rs` | Tester key format, and the KV entry name for a key (`tk:` + hex SHA-256) |
| `src/pass.rs`, `src/index.rs` | Licence pass verification, allowed paths and membership format shared with the publisher |
| `src/http.rs` | Object key and `Range` parsing |
| `src/handler.rs` | The request flow over a `Backend` trait, tested natively with a fake |
| `src/runtime.rs` | wasm32 only: the fetch entry point and three bindings, R2 (`get` and `head`), KV (`get`) and the JSON public key map |
| `scripts/tester-keys.py` | Create, revoke and list tester keys |
| `tests/` | Miniflare integration tests, the CPU measurement and its two reference Workers |

## What a client sees

Requests are `GET` or `HEAD` on `/<object key>` with `Authorization: Bearer <pass>` or `Authorization: Bearer bmhub_tk_<43 base64url characters>`. Object keys are `/`-separated segments of `A-Z a-z 0-9 . _ -`. Never put credentials in URLs or logs.

| Status | `error` | When |
|---|---|---|
| 200 | | The whole object, streamed. `Content-Length`, `ETag`, `Accept-Ranges: bytes`. |
| 206 | | One byte range (`Range: bytes=a-b`, `a-` or `-n`), with `Content-Range`. A multi-range or malformed `Range` is ignored and the whole object is sent, and so is any `Range` sent with `If-Range` (checking the validator would cost a second R2 call; a 200 can't mix two versions of an object). |
| 400 | `bad_object_key` | The path isn't a valid object key. |
| 401 | `key_missing` | Missing or unrecognised bearer format. |
| 401 | `pass_invalid` | Malformed, untrusted, future or expired licence pass. |
| 403 | `pass_scope` | The path is outside the pass scope or lacks valid membership. |
| 401 | `key_unknown` | The key was never issued. |
| 403 | `key_revoked` | The key was revoked. |
| 403 | `key_entry_unreadable` | The key's KV entry holds something unexpected (fails closed). |
| 404 | `not_found` | No such object. |
| 405 | `method_not_allowed` | Anything but `GET` and `HEAD`. |
| 416 | `range_not_satisfiable` | The range starts at or past the end of the object (R2 error 10039). No `Content-Range: bytes */<size>`: the size would cost a second R2 call. |
| 502 | `storage_unavailable` | KV or R2 failed (including KV's daily read limit), or a binding is missing. Retry later, with backoff. |

Errors are JSON: `{"error": "<code>", "message": "<text for people>"}`, with `Cache-Control: no-store`.

**Every response the Worker writes carries `buildmed-hub-worker: 1`.** A response without it came from Cloudflare's edge, not from this code. The one that matters is **error 1027**: once the account passes the Free plan's 100,000 Worker requests in a UTC day, Cloudflare answers every request with HTTP 429, the body `error code: 1027` and no `Retry-After` until 00:00 UTC. The Worker never sends 429 itself. The engine should treat a 429 without the marker as "daily quota used up": pause downloads until just after 00:00 UTC and say so, rather than retrying. That behaviour belongs to the engine and is tested there (see the PR for the issue).

## Licence passes

The v1 compact JWS is at most 1024 ASCII bytes. The Worker verifies Ed25519 over the original encoded header and payload, enforces the portal's exact JSON layout and checks `iat <= now < exp` with a lifetime of 1–300 seconds. Each request checks the clock, including HEAD and ranges. Revocation stops renewal. A pass can start requests until expiry and a response already streaming can finish. The Worker never contacts the issuer. The `LICENCE_PASS_KEYS` JSON binding maps each allowed `kid` to its raw 32-byte public key in unpadded base64url. An absent or empty map disables passes. See [DEPLOY.md](DEPLOY.md) for rollout and rotation.

A valid pass grants access to `roots/<positive version>.json` and `.sig`, plus `release.json`, `release.sig`, `key-auth.json` and `key-auth.sig` under exactly `releases/<product>/<track>/`, where the track is the one the pass was signed for: `stable/windows-x86_64` or `development/windows-x86_64`. No other track is accepted, and a pass for one never opens the other. History, arbitrary bucket paths and the index itself are excluded. Tester keys retain their existing bucket access until #90.

For `chunks/<digest>` and `descriptors/<digest>`, the Worker also requires membership in the signed product and track. Only the trusted publisher writes `membership/v1/<product>/<channel>/<os>-<arch>/<kind>/<first two hex digits>` in private R2. Each shard starts with its complete key and LF, then rows sorted by the 32 raw digest bytes, each followed by an eight-byte big-endian Unix expiry. A missing shard, wrong header, incomplete row, absent digest or expired membership denies access. R2 write access is therefore privileged for download authorisation.

Shards are limited to 256 KiB. Each isolate caches at most 256 shards and 4 MiB of data for 30 seconds. A binary search checks the full digest and membership expiry on every hit. Misses read R2 again so newly published objects work immediately. A manually removed membership can remain cached for up to 30 seconds. Pass expiry is independent of this cache.

This adds at most one Class B read on a cold content request to ADR 0003's single object read. At 100,000 requests a day the upper bound is 6.2 million Worker reads over 31 days. Include other account reads in the publisher's 9 million budget. Tester-key requests retain one KV lookup and at most one R2 read.

## Build and test locally

Developer tools, none of them shipped: Rust with the `wasm32-unknown-unknown` target, `worker-build` (`cargo install --locked worker-build@0.9.0`), Node 22 or newer, and the npm dev dependencies (`wrangler`, `miniflare`).

```sh
cd worker
cargo test --locked                       # native tests including Node-generated pass vectors
npm ci
npm run build                             # worker-build --release -> build/
npm test                                  # Miniflare: local KV and R2, fake keys and data
python3 -I scripts/test_tester_keys.py    # tester-keys.py against a fake wrangler
npm run cpu                               # CPU per authenticated 4 MiB request (Linux)
```

`bash scripts/check.sh` at the repo root runs the same checks except for CPU measurement. Miniflare keeps KV and R2 local. Node generates throwaway signing keys in memory. To run the portal's own generated JSON as well, set `HUB_PASS_VECTORS` to its temporary absolute path for `cargo test --locked --test vectors` and remove the temporary file afterwards.

To try it by hand:

```sh
npx wrangler r2 object put buildmed-hub-builds/chunks/aa/demo --file some-file --local
python3 -I scripts/tester-keys.py --local create --label "Local test" --out /tmp/key.txt
npx wrangler dev --local --port 8799
printf 'Authorization: Bearer %s\n' "$(cat /tmp/key.txt)" | curl -H @- http://127.0.0.1:8799/chunks/aa/demo -o out
```

Miniflare's R2 differs from R2's documented behaviour in one known case: a bounded range that starts exactly at the end (`bytes=5-5` or `bytes=5-9` on a 5-byte object, `bytes=0-0` on an empty one) gets an unspecified error, so the Worker answers 502. Every other out-of-range form gets 10039 and 416 there too. Deploy step 9 checks what real R2 does.

## CPU time

The Free plan allows 10 ms of CPU per request. `npm run cpu` measures the whole workerd process per 4 MiB download for a bare stream, a JavaScript tester-key implementation, the Rust tester-key path and the Rust licence-pass path with warm membership. The first three cases were measured on 2026-12-18 on the Linux PC (8 cores, workerd 1.20261216.1), median of 5 rounds of 300 requests.

| Worker | workerd CPU per request | Minus the bare stream |
|---|---|---|
| Bare stream (`tests/reference/stream-only.mjs`) | 3.90 ms | |
| JavaScript equivalent (`tests/reference/js-equivalent.mjs`) | 4.47 ms | 0.57 ms |
| Rust, wasm with tester key | 4.57 ms | 0.67 ms |
| Rust, wasm with licence pass and warm membership | Unmeasured on Linux | — |

The full figure includes Miniflare's R2 and KV simulators and pushing 4 MiB through a local socket, which Cloudflare doesn't bill as the Worker's CPU, so it is an upper bound. The tester-key path (parse, hash the key, one KV read, build the response) is about 0.7 ms. Two choices keep it there:
- The R2 body goes straight into the `Response` as the runtime's own stream, so the bytes never enter wasm or JavaScript.
- The entry point takes the raw `web_sys::Request`, because `worker::Request` converts the whole `request.cf` object on every request, which cost about 1 ms in profiling.

`Content-Type: application/octet-stream` with `Cache-Control: no-transform` also matters. Without a content type, Miniflare gzipped the 4 MiB response and the reference Workers took about 76 ms.

### Measuring CPU after deploying

Once the Worker is deployed (with the owner's go-ahead), with the shell variables from the checklist's step 9 set:

1. In one terminal: `npx wrangler tail buildmed-hub-worker --format json > "$T/tail.jsonl"`. The tail holds testers' IP addresses, so it stays in the temp folder.
2. In another, run 100 authenticated downloads of the 4 MiB smoke object and count the good ones:
   `ok=0; for i in $(seq 100); do r=$(auth | curl -sS -o /dev/null -w '%{http_code} %{size_download}' -H @- "$W/smoke/4mib.bin"); [ "$r" = "200 4194304" ] && ok=$((ok+1)); done; echo "$ok of 100"`
   It must print `100 of 100`; otherwise the numbers describe refusals, not downloads.
3. Each tail event has `cpuTime` and `wallTime` in milliseconds. Keep only the 200s:
   `jq -s 'map(select(.event.response.status == 200) | .cpuTime | numbers) | sort | {n: length, median: .[length/2|floor], p99: .[(length*0.99)|floor], max: .[-1]}' "$T/tail.jsonl"`
   `n` should be 100; fewer means the tail left out `cpuTime`, so use the next step instead.
4. The dashboard shows the same per Worker under **Workers & Pages → buildmed-hub-worker → Metrics → CPU time**, and Workers Logs (on in `wrangler.toml`) records it for each invocation as `$workers.cpuTimeMs` (whole milliseconds). Workers Logs redacts headers whose names contain `auth`, and keeps each request's IP address (`cf-connecting-ip`) for its retention period (7 days on Free).

Record the numbers in the PR or issue #15. If the p99 comes near 10 ms, see `docs/decisions.md` for the TypeScript fallback.

## Tester keys

A key is `bmhub_tk_` plus 43 base64url characters (32 random bytes). KV never holds a key: its entry is named `tk:` + the hex SHA-256 of the key, its value is `active` or `revoked`, and its metadata holds the label and dates. Keys are 256 random bits, so a plain hash is enough. The repo's guard refuses commits containing a key.

```sh
python3 -I scripts/tester-keys.py --remote create --label "Tester name" --out ~/tester-name.key.txt
python3 -I scripts/tester-keys.py --remote list
python3 -I scripts/tester-keys.py --api create --label "Tester name" --out ~/tester-name.key.txt   # prints the KV entry for the API (DEPLOY.md)
python3 -I scripts/tester-keys.py --remote revoke --id <first 12+ characters of the ID>
```

`create` shows the key once: on the terminal (it refuses when stdout isn't a terminal, so a key can't land in a log), or in a new file with `--out`. On Linux and macOS that file is readable only by you; on Windows it takes its folder's permissions, so keep it under your user profile. In Git Bash's default terminal (mintty), Windows Python doesn't see a terminal, so always use `--out` there. Send it to the tester privately, then delete your copy. The script never logs a key and never passes one to wrangler, only its hash. `--local` or `--remote` is required, so nothing reaches Cloudflare by accident. A revocation takes effect once KV propagates it, usually within a minute. `list` reads status from metadata, which the script keeps in step with the value; don't edit entries by hand.

## Deploying

Deploying, creating the KV namespace and binding the bucket all need **the owner's go-ahead** (given for #19 on 2026-12-19). [`DEPLOY.md`](DEPLOY.md) does the same deploy through the Cloudflare API, with tester keys from `tester-keys.py --api`. Or run these from `worker/` in bash (Git Bash on Windows):

1. **Go-ahead:** the owner approves deploying to their Cloudflare account (Free plan; no paid feature is used).
2. **Tools:** `npm ci`, `rustup target add wasm32-unknown-unknown`, `cargo install --locked worker-build@0.9.0`.
3. **Sign in:** `npx wrangler login` (opens the browser; the owner signs in). Or set `CLOUDFLARE_API_TOKEN` in the shell (never in a file) with Workers Scripts Edit, Workers KV Storage Edit and Workers R2 Storage Edit on the account; R2 edit is for the smoke object in steps 9 and 11. Check with `npx wrangler whoami`.
4. **Plan and budget check:**
   - The dashboard's **Workers & Pages → Plans** shows **Free**. On Free, Workers and KV stop at their daily limits (error 1027, or a KV error) and never bill.
   - **R2 does bill** past its free tier (10 GB-month storage, 1 million Class A and 10 million Class B operations a month). On **R2 → Overview**, check this month's usage is inside ADR 0003's account budget (storage under 8 GB, Class A under 500,000) before uploading anything. The smoke test adds 4 MiB and one Class A write.
5. **Bucket:** `npx wrangler r2 bucket list` shows `buildmed-hub-builds`. The public `r2.dev` address stays off.
6. **KV namespace:** `npx wrangler kv namespace create TESTER_KEYS`. Put the `id` it prints into `wrangler.toml` in place of the zeros and land that through a PR (a namespace ID isn't a secret).
7. **Deploy:** `npx wrangler deploy --dry-run`, then `npx wrangler deploy`. Note the `https://buildmed-hub-worker.<subdomain>.workers.dev` address it prints; that goes into the launcher's config.
8. **First key:** `python3 -I scripts/tester-keys.py --remote create --label "Owner" --out ~/owner.key.txt`.
9. **Smoke test.** Set up the shell first. `auth` uses bash's built-in `printf`, so the key never appears in a process list:
   ```sh
   W=https://buildmed-hub-worker.<subdomain>.workers.dev; K=~/owner.key.txt; T=$(mktemp -d)
   auth() { printf 'Authorization: Bearer %s\n' "$(cat "$K")"; }
   ```
   - `curl -sSi "$W/smoke/4mib.bin"` → 401, with `buildmed-hub-worker: 1`.
   - `auth | curl -sSi -H @- "$W/smoke/none"` → 404.
   - `head -c 4194304 /dev/urandom > "$T/4mib.bin" && npx wrangler r2 object put buildmed-hub-builds/smoke/4mib.bin --file "$T/4mib.bin" --remote` (one Class A write). Then `auth | curl -sS -H @- "$W/smoke/4mib.bin" | sha256sum` matches `sha256sum "$T/4mib.bin"`.
   - `auth | curl -sS -H @- -H 'Range: bytes=0-99' -o /dev/null -w '%{http_code} %{size_download}\n' "$W/smoke/4mib.bin"` → `206 100`. With `bytes=4194304-` and with `bytes=4194304-4194305` → 416 both times. The second form is the one Miniflare answers with 502; record what real R2 does.
   - Revoking: `python3 -I scripts/tester-keys.py --remote create --label "Throwaway" --out "$T/throwaway.key.txt"`, then `K="$T/throwaway.key.txt"` and `auth | curl -sS -o /dev/null -w '%{http_code}\n' -H @- "$W/smoke/none"` → 404 (the key works). Revoke it with `--id`, repeat the request until it gives 403 (within about a minute), then `K=~/owner.key.txt` and check the owner's key still gets 404.
10. **CPU:** run "Measuring CPU after deploying" above and record the median, p99 and max.
11. **Clean up:** `npx wrangler r2 object delete buildmed-hub-builds/smoke/4mib.bin --remote`, `rm -r "$T"`, and delete local copies of keys you've sent.

Rolling back: `npx wrangler rollback` restores the previous version; `npx wrangler delete` removes the Worker, which stops all downloads.
