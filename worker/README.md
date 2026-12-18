# Download Worker

ADR 0003's Cloudflare Worker, on the Free plan at a `workers.dev` address. It checks a tester key against Workers KV, then streams exactly one object from the R2 bucket `buildmed-hub-builds` per request. It **authorises** downloads and nothing more: integrity comes from the signed release records and chunk hashes (ADR 0002), so a compromised Worker or bucket still can't make the launcher install tampered files.

It runs on Cloudflare, never on players' machines, so it doesn't ship with the launcher. It is a standalone Cargo workspace with its own `Cargo.lock`, kept out of any root workspace.

| Part | What it is |
|---|---|
| `src/access.rs` | Tester key format, and the KV entry name for a key (`tk:` + hex SHA-256) |
| `src/http.rs` | Object key and `Range` parsing |
| `src/handler.rs` | The request flow over a `Backend` trait, tested natively with a fake |
| `src/runtime.rs` | wasm32 only: the fetch entry point and the two bindings, declared with only `get`/`head` (R2) and `get` (KV) |
| `scripts/tester-keys.py` | Create, revoke and list tester keys |
| `tests/` | Miniflare integration tests, the CPU measurement and its two reference Workers |

## What a client sees

Requests are `GET` or `HEAD` on `/<object key>` with `Authorization: Bearer bmhub_tk_<43 base64url characters>`. Object keys are `/`-separated segments of `A-Z a-z 0-9 . _ -`.

| Status | `error` | When |
|---|---|---|
| 200 | | The whole object, streamed. `Content-Length`, `ETag`, `Accept-Ranges: bytes`. |
| 206 | | One byte range (`Range: bytes=a-b`, `a-` or `-n`), with `Content-Range`. A multi-range or malformed `Range` is ignored and the whole object is sent. |
| 400 | `bad_object_key` | The path isn't a valid object key. |
| 401 | `key_missing` | No `Authorization: Bearer` header, or the key isn't in the tester key format. |
| 401 | `key_unknown` | The key was never issued. |
| 403 | `key_revoked` | The key was revoked. |
| 403 | `key_entry_unreadable` | The key's KV entry holds something unexpected (fails closed). |
| 404 | `not_found` | No such object. |
| 405 | `method_not_allowed` | Anything but `GET` and `HEAD`. |
| 416 | `range_not_satisfiable` | The range starts at or past the end of the object. |
| 502 | `storage_unavailable` | KV or R2 failed, or a binding is missing. Retry later. |

Errors are JSON: `{"error": "<code>", "message": "<text for people>"}`, with `Cache-Control: no-store`.

**Every response the Worker writes carries `buildmed-hub-worker: 1`.** A response without it came from Cloudflare's edge, not from this code. The one that matters is **error 1027**: once the account passes the Free plan's 100,000 Worker requests in a UTC day, Cloudflare answers every request with HTTP 429, the body `error code: 1027` and no `Retry-After` until 00:00 UTC. The Worker never sends 429 itself. The engine should treat a 429 without the marker as "daily quota used up": pause downloads until just after 00:00 UTC and say so, rather than retrying. That behaviour belongs to the engine and is tested there (see the PR for the issue).

## Build and test locally

Developer tools, none of them shipped: Rust with the `wasm32-unknown-unknown` target, `worker-build` (`cargo install --locked worker-build@0.9.0`), Node 22 or newer, and the npm dev dependencies (`wrangler`, `miniflare`).

```sh
cd worker
cargo test --locked                       # native unit tests of access, http and handler
npm ci
npm run build                             # worker-build --release -> build/
npm test                                  # Miniflare: local KV and R2, fake keys and data
python3 -I scripts/test_tester_keys.py    # tester-keys.py against a fake wrangler
npm run cpu                               # CPU per authenticated 4 MiB request (Linux)
```

`bash scripts/check.sh` at the repo root runs the same checks. Nothing here talks to Cloudflare: Miniflare keeps KV and R2 in memory or in `worker/.wrangler/` (ignored by git). Tests assemble fake keys at run time, so no file holds a whole one.

To try it by hand:

```sh
npx wrangler r2 object put buildmed-hub-builds/chunks/aa/demo --file some-file --local
python3 -I scripts/tester-keys.py --local create --label "Local test" --out /tmp/key.txt
npx wrangler dev --local --port 8799
curl -H "Authorization: Bearer $(cat /tmp/key.txt)" http://127.0.0.1:8799/chunks/aa/demo -o out
```

## CPU time

The Free plan allows 10 ms of CPU per request. `npm run cpu` measures the whole workerd process's CPU per authenticated 4 MiB download in three Workers: a bare R2 stream with no key check (the floor), a JavaScript version of this Worker's flow, and this Worker. Measured on 2026-12-18 on the Linux PC (8 cores, workerd 1.20261216.1), median of 5 rounds of 300 requests:

| Worker | workerd CPU per request | Minus the bare stream |
|---|---|---|
| Bare stream (`tests/reference/stream-only.mjs`) | 3.90 ms | |
| JavaScript equivalent (`tests/reference/js-equivalent.mjs`) | 4.47 ms | 0.57 ms |
| **This Worker (Rust, wasm)** | **4.57 ms** | **0.67 ms** |

The full figure includes Miniflare's R2 and KV simulators and pushing 4 MiB through a local socket, which Cloudflare doesn't bill as the Worker's CPU, so it is an upper bound. The Worker's own work (parse, hash the key, one KV read, build the response) is about 0.7 ms. Two choices keep it there:
- The R2 body goes straight into the `Response` as the runtime's own stream, so the bytes never enter wasm or JavaScript.
- The entry point takes the raw `web_sys::Request`, because `worker::Request` converts the whole `request.cf` object on every request, which cost about 1 ms in profiling.

`Content-Type: application/octet-stream` with `Cache-Control: no-transform` also matters. Without a content type, Miniflare gzipped the 4 MiB response and the reference Workers took about 76 ms.

### Measuring CPU after deploying

Once the Worker is deployed (with the owner's go-ahead):

1. Run `npx wrangler tail buildmed-hub-worker --format json > tail.jsonl` in one terminal.
2. In another, run 100 authenticated downloads of a 4 MiB object (step 9 of the checklist uploads one):
   `for i in $(seq 100); do curl -s -o /dev/null -H "Authorization: Bearer $(cat key.txt)" https://<worker>.workers.dev/smoke/4mib.bin; done`
3. Each tail event has `cpuTime` and `wallTime` in milliseconds:
   `jq -s 'map(.cpuTime) | sort | {n: length, median: .[length/2|floor], p99: .[(length*0.99)|floor], max: .[-1]}' tail.jsonl`
4. The dashboard shows the same per Worker under **Workers & Pages → buildmed-hub-worker → Metrics → CPU time**, and Workers Logs (on in `wrangler.toml`) records it for each invocation.

Record the numbers in the PR or issue #15. If the p99 comes near 10 ms, see `docs/decisions.md` for the TypeScript fallback.

## Tester keys

A key is `bmhub_tk_` plus 43 base64url characters (32 random bytes). KV never holds a key: its entry is named `tk:` + the hex SHA-256 of the key, its value is `active` or `revoked`, and its metadata holds the label and dates. Keys are 256 random bits, so a plain hash is enough. The repo's guard refuses commits containing a key.

```sh
python3 -I scripts/tester-keys.py --remote create --label "Tester name" --out ~/tester-name.key.txt
python3 -I scripts/tester-keys.py --remote list
python3 -I scripts/tester-keys.py --remote revoke --id <first 12+ characters of the ID>
```

`create` shows the key once, on the terminal or in a new file readable only by you (`--out`). Send it to the tester privately, then delete your copy. The script never logs a key and never passes one to wrangler, only its hash. `--local` or `--remote` is required, so nothing reaches Cloudflare by accident. A revocation takes effect once KV propagates it, usually within a minute.

## Deploying

Deploying, creating the KV namespace and binding the bucket all need **the owner's go-ahead**. Run these on a PC that has the repo, from `worker/`:

1. **Go-ahead:** the owner approves deploying to their Cloudflare account (Free plan; no paid feature is used).
2. **Tools:** `npm ci`, `rustup target add wasm32-unknown-unknown`, `cargo install --locked worker-build@0.9.0`.
3. **Sign in:** `npx wrangler login` (opens the browser; the owner signs in). Or set `CLOUDFLARE_API_TOKEN` in the shell, with Workers Scripts Edit, Workers KV Storage Edit and R2 read on the account, and never in a file. Check with `npx wrangler whoami`.
4. **Plan check:** `npx wrangler whoami` shows the account; on the dashboard, **Workers & Pages → Plans** shows **Free**. On Free, going over the limits stops requests (error 1027) and never bills.
5. **Bucket:** `npx wrangler r2 bucket list` shows `buildmed-hub-builds`. The public `r2.dev` address stays off.
6. **KV namespace:** `npx wrangler kv namespace create TESTER_KEYS`. Put the `id` it prints into `wrangler.toml` in place of the zeros and land that through a PR (a namespace ID isn't a secret).
7. **Deploy:** `npx wrangler deploy --dry-run`, then `npx wrangler deploy`. Note the `https://buildmed-hub-worker.<subdomain>.workers.dev` address it prints; that goes into the launcher's config.
8. **First key:** `python3 -I scripts/tester-keys.py --remote create --label "Owner" --out ~/owner.key.txt`.
9. **Smoke test:**
   - `curl -i https://<worker>.workers.dev/smoke/4mib.bin` → 401, `buildmed-hub-worker: 1`.
   - `curl -i -H "Authorization: Bearer $(cat ~/owner.key.txt)" https://<worker>.workers.dev/smoke/none` → 404.
   - `head -c 4194304 /dev/urandom > 4mib.bin && npx wrangler r2 object put buildmed-hub-builds/smoke/4mib.bin --file 4mib.bin --remote` (one Class A write), then download it with the key and compare `sha256sum`. A `Range: bytes=0-99` request returns 206 with 100 bytes.
   - Revoke a second, throwaway key and check it gets 403 within a minute while the owner's key still works.
10. **CPU:** run "Measuring CPU after deploying" above and record the median, p99 and max.
11. **Clean up:** `npx wrangler r2 object delete buildmed-hub-builds/smoke/4mib.bin --remote`, and delete local copies of keys you've sent.

Rolling back: `npx wrangler rollback` restores the previous version; `npx wrangler delete` removes the Worker, which stops all downloads.
