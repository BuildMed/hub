# Deploying the download Worker through the Cloudflare API (#19)

The chief of staff's runbook for the first deploy, with Cloudflare access through Executor rather than `wrangler login`. It holds no secret: account IDs, namespace IDs and the Worker's address aren't credentials, but keep the account ID out of the repo anyway (it's only needed in API paths). The owner gave the go-ahead for #19 on 2026-12-19 (`docs/decisions.md`, "Cloudflare"). Everything here is on the **Free** plan; nothing is bought.

`worker/README.md` ("Deploying") is the same deploy with wrangler and a browser sign-in. Either way works; the smoke and CPU tests there apply to both.

## What the Worker needs

| Thing | Value | Made how |
|---|---|---|
| Worker (script) name | `buildmed-hub-worker` | Step 4 creates it |
| Address | `https://dl.buildmed.org` | Step 5 attaches the custom domain; `workers.dev` and preview URLs stay off (owner, 2026-12-20) |
| R2 binding | `BUILDS` → bucket `buildmed-hub-builds` | The bucket exists; step 1 checks it |
| KV binding | `TESTER_KEYS` → a new namespace titled `buildmed-hub-tester-keys` | Step 2 |
| KV entries | `tk:<hex SHA-256 of a key>` → `active` or `revoked`, metadata `{"label", "created"[, "revoked"]}` | Step 7, from `scripts/tester-keys.py --api` |
| JSON binding | `LICENCE_PASS_KEYS` maps key IDs to public keys. Default `{}` keeps passes disabled. | Step 4 |
| Secrets | None. KV holds only hashes of tester keys. | |
| Compatibility date | `2026-12-01` (as `wrangler.toml`) | |
| Observability | Workers Logs on, sampling 1 (as `wrangler.toml`) | |

Free-plan limits that matter: 100,000 Worker requests a day (then error 1027, never a bill), 10 ms CPU per request, KV 100,000 reads and 1,000 writes a day. R2 bills past its free tier, so `hub-publish` checks the budget before each upload (`tools/hub-publish/README.md`).

## Enabling licence passes at go-live

1. Before enabling passes, run the updated `hub-publish upload` on each current track using the normal budget and evidence checks. This also builds membership for an already-current release. Confirm the upload succeeds. Keep write access to `membership/v1/` restricted to the trusted publisher. A missing index blocks pass downloads of descriptors and chunks.
2. The owner creates a dedicated online Ed25519 pair at go-live. Only the issuer receives the private key. For each allowed case-sensitive ID (`[A-Za-z0-9_-]{1,32}`), set the value in `LICENCE_PASS_KEYS` to the unpadded base64url encoding of the raw 32-byte public key. Use the JSON object in step 4 or the equivalent inline table in `wrangler.toml` under `[vars]`. Preserve the map on subsequent deployments. Keep it empty until real public keys exist.
3. Install the public key before enabling the issuer. Check the exact release path, a descriptor, a ranged chunk and HEAD with a pass. Check another product and an unlisted digest return 403 and an expired pass returns 401. Keep passes out of command arguments, logs and URLs. Measure both cold and warm membership requests against the 10 ms CPU limit.
4. For rotation add the new ID first, switch the issuer, then keep the previous ID until every old issuer has stopped and its last pass has expired (at most 300 seconds). Remove a compromised ID immediately. An empty map disables all passes while tester keys keep working.

## Steps

`<account>` is the account ID, from `GET /accounts`. Every path is under `https://api.cloudflare.com/client/v4`. The token Executor uses needs Workers Scripts Edit, Workers KV Storage Edit and Workers R2 Storage Edit on that account (the same as `worker/README.md`, step 3).

1. **Check the bucket and the plan.**
   - `GET /accounts/<account>/r2/buckets/buildmed-hub-builds` → `success: true`.
   - `GET /accounts/<account>/r2/buckets/buildmed-hub-builds/domains/managed` → `enabled: false` (the public `r2.dev` address stays off).
   - The Workers plan is Free (dashboard **Workers & Pages → Plans**, or `GET /accounts/<account>/workers/account-settings`).

2. **Create the KV namespace.**
   `POST /accounts/<account>/storage/kv/namespaces` with `{"title": "buildmed-hub-tester-keys"}`. Note `result.id` (32 hex characters). Put it in `worker/wrangler.toml`'s `[[kv_namespaces]] id` in place of the zeros, in a docs-and-config PR, so `wrangler` and the repo agree with what is deployed.

3. **Build the upload.** On the Linux PC, from `worker/` (Rust with `wasm32-unknown-unknown`, `worker-build` 0.9.0, Node 22, `npm ci` done):

   ```sh
   U=$(mktemp -d)
   npx wrangler deploy --dry-run --outdir "$U/out"   # builds and bundles; talks to nobody
   ls "$U/out"   # index.js, <hash>-index_bg.wasm, index.js.map, README.md
   ```

   The two modules to upload are `index.js` and the one `*-index_bg.wasm`; `index.js` imports the wasm by that exact file name. The `.map` and `README.md` aren't uploaded. Run `cargo test --locked && npm test` first if the tree changed since CI.

4. **Upload the script** with its bindings. Write `$U/metadata.json`, with the namespace ID from step 2:

   ```json
   {
     "main_module": "index.js",
     "compatibility_date": "2026-12-01",
     "bindings": [
       { "type": "r2_bucket", "name": "BUILDS", "bucket_name": "buildmed-hub-builds" },
       { "type": "kv_namespace", "name": "TESTER_KEYS", "namespace_id": "<namespace id>" },
       { "type": "json", "name": "LICENCE_PASS_KEYS", "json": {} }
     ],
     "observability": { "enabled": true, "head_sampling_rate": 1 }
   }
   ```

   Then `PUT /accounts/<account>/workers/scripts/buildmed-hub-worker` as `multipart/form-data` with three parts:

   | Part name | File | Content type |
   |---|---|---|
   | `metadata` | `$U/metadata.json` | `application/json` |
   | `index.js` | `$U/out/index.js` (filename `index.js`) | `application/javascript+module` |
   | `<hash>-index_bg.wasm` | `$U/out/<hash>-index_bg.wasm` (the same filename) | `application/wasm` |

   With curl and a token in the shell (never in a file), that is:
   `curl -sS -X PUT "$API/accounts/$ACC/workers/scripts/buildmed-hub-worker" -H "Authorization: Bearer $CF_TOKEN" -F "metadata=@$U/metadata.json;type=application/json" -F "index.js=@$U/out/index.js;type=application/javascript+module" -F "$WASM=@$U/out/$WASM;filename=$WASM;type=application/wasm"`, where `WASM=$(cd "$U/out" && ls *-index_bg.wasm)`.
   `success: true` and `result.id` mean it's in. Executor can send it: on 2026-12-20 the two modules were staged in the bucket under `staging/worker/` with `hub-publish`'s S3 credentials, read back inside Executor's sandbox (`GET …/r2/buckets/<bucket>/objects/<key>`), sent as `FormData`, then deleted from the bucket. Otherwise use the wrangler route: put the namespace ID in `wrangler.toml` and run `CLOUDFLARE_ACCOUNT_ID=<account> CLOUDFLARE_API_TOKEN=<token> npx wrangler deploy` from `worker/`, with both set in the shell only.

5. **Attach the custom domain** `dl.buildmed.org` (owner, 2026-12-20; it shows no personal name, and it can move without rebuilding the hub).
   - `POST /accounts/<account>/workers/scripts/buildmed-hub-worker/subdomain` with `{"enabled": false, "previews_enabled": false}` (no `workers.dev` address).
   - Check `GET /zones/<zone>/dns_records?name=dl.buildmed.org` is empty, then `PUT /accounts/<account>/workers/domains` with `{"environment": "production", "hostname": "dl.buildmed.org", "service": "buildmed-hub-worker", "zone_id": "<zone>"}`. Cloudflare creates the DNS record and certificate.
   - **Bot Fight Mode must be off on buildmed.org** (`PUT /zones/<zone>/bot_management` with `{"fight_mode": false, "enable_js": false}`). Its JavaScript challenge ("Just a moment…", `cf-mitigated: challenge`) stops the hub, which isn't a browser, and on the Free plan it can't be skipped for one hostname. The owner turned it off on 2026-12-20; nothing else is on that zone. Tester keys and the daily request cap still protect the Worker.
   - `W=https://dl.buildmed.org`. A new domain can take a minute or two to answer.

6. **First check.** `curl -sSi "$W/anything"` → `401`, body `{"error":"key_missing",…}`, header `buildmed-hub-worker: 1`. A `404` page without the header means the address isn't live yet.

7. **Tester keys through the API.** For each tester (the first one is the chief of staff's own, for Andor):

   ```sh
   python3 -I scripts/tester-keys.py --api create --label "Andor tracer bullet" --out ~/andor.key.txt
   ```

   It writes the key to the new file (mode 600) and prints one line of JSON: `{"name":"tk:<64 hex>","value":"active","metadata":{…}}`. No key is in it. Write it with
   `PUT /accounts/<account>/storage/kv/namespaces/<namespace id>/bulk` and the body `[{"key": "<name>", "value": "active", "metadata": <metadata>}]`.
   Then `printf 'Authorization: Bearer %s\n' "$(cat ~/andor.key.txt)" | curl -sS -o /dev/null -w '%{http_code}\n' -H @- "$W/smoke/none"` → `404` (the key works; the object doesn't exist). KV can take up to a minute to see a new entry; until then it's `401 key_unknown`.
   - **List:** `GET /accounts/<account>/storage/kv/namespaces/<namespace id>/keys?prefix=tk:` (names and metadata, never keys).
   - **Revoke:** the same bulk `PUT` with `"value": "revoked"` and the entry's metadata plus `"revoked": "<UTC time>"`. Never delete an entry: a deleted key reads as `key_unknown`, a revoked one as `key_revoked`, and the hub tells the tester which.
   - Send the key file's contents to the tester privately, then delete your copy.

8. **Smoke and CPU tests:** `worker/README.md`, "Deploying" steps 9–11 and "Measuring CPU after deploying", with `W` and `K=~/andor.key.txt`. The R2 writes there (`wrangler r2 object put … --remote`) can be done through the S3 API instead (`hub-publish`'s credentials), or skipped: the tracer bullet's own downloads exercise the same path. Record the 416 behaviour of `bytes=<size>-<size+1>` and the CPU figures in #15.

9. **Give the address to the launcher build:** `BUILDMED_HUB_WORKER_URL=$W` when building the installer (`docs/tracer-bullet.md`).

## Rolling back

- A bad new version: `GET /accounts/<account>/workers/scripts/buildmed-hub-worker/deployments` lists them; deploy the previous version (`npx wrangler rollback` does the same).
- Stopping all downloads at once: `POST …/workers/scripts/buildmed-hub-worker/subdomain` with `{"enabled": false}`. Deleting the script (`DELETE …/workers/scripts/buildmed-hub-worker`) also works, but the KV namespace and the bucket stay either way.
