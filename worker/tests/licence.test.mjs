import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { startWorker } from "./harness.mjs";
import { development, issuer, shard, track } from "./passes.mjs";

const { keys, token, claims } = issuer();
const pass = token();
const prefix = "releases/medsim/" + track;
const logs = [];
let worker;

before(async () => {
  worker = await startWorker({ keys: { ...keys, broken: "invalid-pin" }, onLog: (line) => logs.push(line) });
});
after(async () => {
  await worker?.mf.dispose();
  assert.ok(logs.every((line) => !line.includes(pass) && !line.includes(claims.sub)));
});

function fetch(key, bearer = pass, method = "GET", range) {
  return worker.fetch("/" + key, {
    method, headers: { authorization: "Bearer " + bearer, ...(range && { range }) },
  });
}

test("only recognised trust roots and the exact product and track evidence", async () => {
  for (const key of ["roots/1.json", "roots/27.sig", ...["release.json", "release.sig", "key-auth.json", "key-auth.sig"]
    .map((name) => prefix + "/" + name)]) {
    await worker.bucket.put(key, "evidence");
    const result = await fetch(key);
    assert.equal(result.status, 200, key);
    assert.equal(await result.text(), "evidence");
  }
  for (const key of [
    "roots/0.sig", "roots/01.json", "roots/other.json", "roots/1.json/more", "roots/1.json.bak",
    prefix + "/release.json.bak", prefix + "/history/1-1.json", prefix + "/test/release.json",
    prefix.replace("medsim", "medsim-pro") + "/release.json", prefix.replace("stable", "stable2") + "/release.sig",
    prefix.replace("x86_64", "x86_64-dev") + "/key-auth.json", "locks/hub-publish.lock", "staging/worker/index.js",
  ]) {
    assert.equal((await fetch(key, pass, "HEAD")).status, 403, key);
  }
  assert.equal((await fetch(prefix + "/release.json", token({ product: "med" }), "GET", "bytes=0-2")).status, 403);
});

test("expired, unknown, wrongly signed and oversized passes are refused even on roots", async () => {
  for (const bad of [
    token({ iat: claims.iat - 300, exp: claims.iat }), token({}, { kid: "retired" }),
    issuer().token(), pass + "x".repeat(1024),
  ]) {
    const response = await fetch("roots/1.json", bad);
    assert.equal(response.status, 401);
    assert.equal((await response.json()).error, "pass_invalid");
  }
  const bare = await startWorker();
  try {
    const result = await bare.fetch("/roots/1.json", { headers: { authorization: "Bearer " + pass } });
    assert.equal(result.status, 401);
  } finally {
    await bare.mf.dispose();
  }
});

test("a malformed configured pin logs only its ID once per isolate", async () => {
  const bad = token({}, { kid: "broken" });
  for (let i = 0; i < 2; i++) {
    const response = await fetch("roots/1.json", bad);
    assert.equal(response.status, 401);
    await response.text();
  }
  assert.equal(logs.filter((line) => line.includes("LICENCE_PASS_KEYS public key for kid broken")).length, 1);
  assert.ok(logs.every((line) => !line.includes("invalid-pin") && !line.includes(bad)));
});

test("GET, HEAD and ranges require typed membership, including on cache hits", async () => {
  const digest = "ab".repeat(32);
  const other = "ab" + "ff".repeat(31);
  const wrong = token({ product: "other" });
  for (const kind of ["chunks", "descriptors"]) {
    const index = `membership/v1/medsim/${track}/${kind}/ab`;
    const key = kind + "/" + digest;
    await worker.bucket.put(key, "abcdef");
    assert.equal((await fetch(key)).status, 403);
    const valid = shard(index, [[digest, claims.exp]]);
    for (const malformed of [
      shard(index.replace("medsim", "other"), [[digest, claims.exp]]),
      shard(index, [[digest, claims.iat]]), shard(index, [[other, claims.exp]]),
      Buffer.concat([valid, Buffer.alloc(1)]), Buffer.alloc(256 * 1024 + 1),
    ]) {
      await worker.bucket.put(index, malformed);
      assert.equal((await fetch(key)).status, 403);
    }
    await worker.bucket.put(index, valid);
    assert.equal((await fetch(index)).status, 403);
    assert.equal((await fetch(key, pass, "HEAD")).status, 200);
    const ranged = await fetch(key, pass, "GET", "bytes=2-3");
    assert.equal(ranged.status, 206);
    assert.equal(await ranged.text(), "cd");
    for (const method of ["GET", "HEAD"]) {
      assert.equal((await fetch(key, wrong, method, "bytes=0-1")).status, 403);
    }
    assert.equal((await fetch(kind + "/" + other)).status, 403);
    assert.equal((await fetch(kind + "/" + digest.toUpperCase())).status, 403);
    assert.equal((await fetch(kind + "/medsim/" + digest)).status, 403);
    // A cache miss must pick up a new release immediately.
    await worker.bucket.put(kind + "/" + other, "new");
    await worker.bucket.put(index, shard(index, [[digest, claims.exp], [other, claims.exp]]));
    assert.equal(await (await fetch(kind + "/" + other)).text(), "new");
    assert.equal(await (await fetch(key, await worker.issue())).text(), "abcdef");
  }
});

test("a pass opens only the track it was signed for", async () => {
  const passes = { [track]: pass, [development]: token({ track: development }) };
  const digests = { [track]: "cd".repeat(32), [development]: "cd" + "ee".repeat(31) };
  const shared = "cd" + "11".repeat(31);
  await worker.bucket.put("chunks/" + shared, "shared");
  for (const own of [track, development]) {
    await worker.bucket.put(`releases/medsim/${own}/release.json`, own);
    for (const kind of ["chunks", "descriptors"]) {
      const index = `membership/v1/medsim/${own}/${kind}/cd`;
      // Rows are sorted by digest, as the publisher writes them.
      const rows = [[digests[own], claims.exp], [shared, claims.exp]].sort(([a], [b]) => (a < b ? -1 : 1));
      await worker.bucket.put(index, shard(index, rows));
      await worker.bucket.put(kind + "/" + digests[own], own);
    }
  }
  for (const [own, other] of [[track, development], [development, track]]) {
    const read = (key, method) => fetch(key, passes[own], method);
    assert.equal(await (await read(`releases/medsim/${own}/release.json`)).text(), own);
    assert.equal(await (await read("chunks/" + shared)).text(), "shared");
    for (const kind of ["chunks", "descriptors"]) {
      assert.equal(await (await read(kind + "/" + digests[own])).text(), own);
      for (const method of ["GET", "HEAD"]) {
        assert.equal((await read(kind + "/" + digests[other], method)).status, 403);
      }
    }
    for (const file of ["release.json", "release.sig", "key-auth.json", "key-auth.sig"]) {
      assert.equal((await read(`releases/medsim/${other}/${file}`, "HEAD")).status, 403);
    }
  }
});
