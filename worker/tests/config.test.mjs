// The licence-pass keys that a deployment installs, as wrangler.toml and DEPLOY.md give them.
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { createPublicKey } from "node:crypto";
import { readFileSync } from "node:fs";
import { unstable_readConfig } from "wrangler";
import { root, startWorker } from "./harness.mjs";
import { issuer } from "./passes.mjs";

const config = unstable_readConfig({ config: `${root}/wrangler.toml` });
const keys = config.vars.LICENCE_PASS_KEYS;
const logs = [];
let worker;

before(async () => {
  worker = await startWorker({ keys, onLog: (line) => logs.push(line) });
});
after(() => worker?.mf.dispose());

test("each configured key is an Ed25519 public key under a valid ID", () => {
  assert.ok(Object.keys(keys).length > 0);
  for (const [kid, x] of Object.entries(keys)) {
    assert.match(kid, /^[A-Za-z0-9_-]{1,32}$/);
    assert.match(x, /^[A-Za-z0-9_-]{43}$/);
    createPublicKey({ format: "jwk", key: { kty: "OKP", crv: "Ed25519", x } });
  }
  assert.equal(new Set(Object.values(keys)).size, Object.keys(keys).length);
});

test("the API runbook installs the same bindings as wrangler.toml", () => {
  const [, json] = readFileSync(`${root}/DEPLOY.md`, "utf8").match(/```json\r?\n(\s*\{\s*"main_module"[\s\S]*?)```/);
  const metadata = JSON.parse(json);
  const bindings = Object.fromEntries(metadata.bindings.map((b) => [b.name, b]));
  assert.deepEqual(Object.keys(bindings).sort(), ["BUILDS", "LICENCE_PASS_KEYS", "TESTER_KEYS"]);
  assert.equal(bindings.LICENCE_PASS_KEYS.type, "json");
  assert.deepEqual(bindings.LICENCE_PASS_KEYS.json, { ...keys });
  assert.equal(bindings.BUILDS.bucket_name, config.r2_buckets[0].bucket_name);
  assert.equal(metadata.compatibility_date, config.compatibility_date);
});

test("the Worker takes a pass under each configured ID from the holder of its key", async () => {
  for (const kid of Object.keys(keys)) {
    // A throwaway pair in the key's place: only the portal can sign for the real one.
    const portal = issuer();
    const control = await startWorker({ keys: { [kid]: Object.values(portal.keys)[0] } });
    try {
      await control.bucket.put("roots/1.json", "evidence");
      const authorization = "Bearer " + portal.token({}, { kid });
      const response = await control.fetch("/roots/1.json", { headers: { authorization } });
      assert.equal(response.status, 200);
      assert.equal(await response.text(), "evidence");
    } finally {
      await control.mf.dispose();
    }
  }
});

test("the Worker can read each key, and refuses what it didn't sign", async () => {
  await worker.bucket.put("roots/1.json", "evidence");
  const key = await worker.issue();
  for (const kid of Object.keys(keys)) {
    const forged = issuer().token({}, { kid });
    const response = await worker.fetch("/roots/1.json", { headers: { authorization: "Bearer " + forged } });
    assert.equal(response.status, 401);
    assert.equal((await response.json()).error, "pass_invalid");
  }
  assert.ok(logs.every((line) => !line.includes("LICENCE_PASS_KEYS")), "a key it can't read is logged");
  const tester = await worker.fetch("/roots/1.json", { headers: { authorization: "Bearer " + key } });
  assert.equal(await tester.text(), "evidence");
});
