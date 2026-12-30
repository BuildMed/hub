// Integration tests: the built Worker (build/index.js) in Miniflare, with local KV and R2 and fake data.
//   cd worker && npm run build && npm test
import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { randomBytes, createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { kvName, newKey, root, startWorker } from "./harness.mjs";

const MiB = 1024 * 1024;
const MARKER = "buildmed-hub-worker";
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

let worker;
let active;
const logs = [];
const chunk = randomBytes(4 * MiB);
const chunkKey = "chunks/ab/ab01";

before(async () => {
  worker = await startWorker({ onLog: (line) => logs.push(line) });
  active = await worker.issue("active");
  await worker.bucket.put(chunkKey, chunk);
  await worker.bucket.put("hub-test-app/stable/windows-x64.release", "signed release record");
});
after(() => worker?.mf.dispose());

const bearer = (key) => ({ authorization: `Bearer ${key}` });

async function errorOf(response) {
  assert.equal(response.headers.get("content-type"), "application/json");
  return (await response.json()).error;
}

describe("downloads", () => {
  test("streams a whole 4 MiB object byte for byte", async () => {
    const response = await worker.fetch(`/${chunkKey}`, { headers: bearer(active) });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-length"), String(4 * MiB));
    assert.equal(response.headers.get("content-type"), "application/octet-stream");
    assert.equal(response.headers.get("accept-ranges"), "bytes");
    assert.match(response.headers.get("cache-control"), /no-transform/);
    assert.equal(response.headers.get("x-content-type-options"), "nosniff");
    assert.match(response.headers.get("etag"), /^".+"$/);
    assert.equal(response.headers.get(MARKER), "1");
    assert.equal(sha256(Buffer.from(await response.arrayBuffer())), sha256(chunk));
  });

  test("serves byte ranges for resumable downloads", async () => {
    const cases = [
      ["bytes=0-1023", 0, 1024],
      [`bytes=${MiB}-`, MiB, 3 * MiB],
      ["bytes=-100", 4 * MiB - 100, 100],
      [`bytes=${4 * MiB - 10}-${8 * MiB}`, 4 * MiB - 10, 10],
      [`bytes=-${8 * MiB}`, 0, 4 * MiB],
      ["bytes=0-18446744073709551614", 0, 4 * MiB],
    ];
    for (const [range, first, length] of cases) {
      const response = await worker.fetch(`/${chunkKey}`, { headers: { ...bearer(active), range } });
      assert.equal(response.status, 206, range);
      assert.equal(response.headers.get("content-range"), `bytes ${first}-${first + length - 1}/${4 * MiB}`, range);
      assert.equal(response.headers.get("content-length"), String(length), range);
      const body = Buffer.from(await response.arrayBuffer());
      assert.ok(body.equals(chunk.subarray(first, first + length)), range);
    }
  });

  test("ignores a multi-range or malformed Range and serves the whole object", async () => {
    for (const range of ["bytes=0-1,5-6", "bytes=9-3", "items=0-1"]) {
      const response = await worker.fetch(`/${chunkKey}`, { headers: { ...bearer(active), range } });
      assert.equal(response.status, 200, range);
      assert.equal((await response.arrayBuffer()).byteLength, 4 * MiB, range);
    }
  });

  test("If-Range sends the whole object, so a resume can't mix two versions", async () => {
    const headers = { ...bearer(active), range: "bytes=0-9", "if-range": '"stale-etag"' };
    const response = await worker.fetch(`/${chunkKey}`, { headers });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-range"), null);
    assert.equal((await response.arrayBuffer()).byteLength, 4 * MiB);
  });

  test("an empty object is served whole", async () => {
    await worker.bucket.put("chunks/00/empty", new Uint8Array(0));
    const response = await worker.fetch("/chunks/00/empty", { headers: bearer(active) });
    assert.equal(response.status, 200);
    assert.equal((await response.arrayBuffer()).byteLength, 0);
    // A range on an empty object: Miniflare's R2 answers some shapes with an unspecified error (502) where real
    // R2 refuses with 10039 (416). The deploy checklist checks the real behaviour.
  });

  test("refuses a range that starts past the end with 416", async () => {
    const response = await worker.fetch(`/${chunkKey}`, { headers: { ...bearer(active), range: `bytes=${4 * MiB}-` } });
    assert.equal(response.status, 416);
    assert.equal(await errorOf(response), "range_not_satisfiable");
  });

  test("HEAD returns the size and no body", async () => {
    const response = await worker.fetch(`/${chunkKey}`, { method: "HEAD", headers: bearer(active) });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-length"), String(4 * MiB));
    assert.equal((await response.arrayBuffer()).byteLength, 0);
  });

  test("a missing object is 404", async () => {
    for (const method of ["GET", "HEAD"]) {
      const response = await worker.fetch("/chunks/ab/missing", { method, headers: bearer(active) });
      assert.equal(response.status, 404, method);
      assert.equal(response.headers.get(MARKER), "1");
    }
  });
});

describe("tester keys", () => {
  test("no key or a malformed key is 401 with WWW-Authenticate", async () => {
    for (const headers of [{}, { authorization: "Bearer nope" }, { authorization: `Basic ${active}` }]) {
      const response = await worker.fetch(`/${chunkKey}`, { headers });
      assert.equal(response.status, 401);
      assert.match(response.headers.get("www-authenticate"), /^Bearer /);
      assert.equal(await errorOf(response), "key_missing");
    }
  });

  test("a well-formed key that was never issued is 401", async () => {
    const response = await worker.fetch(`/${chunkKey}`, { headers: bearer(newKey()) });
    assert.equal(response.status, 401);
    assert.equal(await errorOf(response), "key_unknown");
  });

  test("keys are revoked one at a time", async () => {
    const first = await worker.issue("active");
    const second = await worker.issue("active");
    await worker.kv.put(kvName(first), "revoked");
    const revoked = await worker.fetch(`/${chunkKey}`, { headers: bearer(first) });
    assert.equal(revoked.status, 403);
    assert.equal(await errorOf(revoked), "key_revoked");
    const still = await worker.fetch(`/${chunkKey}`, { method: "HEAD", headers: bearer(second) });
    assert.equal(still.status, 200);
  });

  test("an unreadable key entry fails closed with 403", async () => {
    const key = await worker.issue("maybe");
    const response = await worker.fetch(`/${chunkKey}`, { headers: bearer(key) });
    assert.equal(response.status, 403);
    assert.equal(await errorOf(response), "key_entry_unreadable");
  });

  test("KV holds only the SHA-256 of a key, never the key", async () => {
    const { keys } = await worker.kv.list();
    assert.ok(keys.length > 0);
    for (const { name } of keys) assert.match(name, /^tk:[0-9a-f]{64}$/);
    assert.ok(keys.some(({ name }) => name === kvName(active)));
  });
});

describe("requests the Worker refuses", () => {
  test("only GET and HEAD", async () => {
    for (const method of ["PUT", "POST", "DELETE", "PATCH", "OPTIONS"]) {
      const body = ["PUT", "POST", "PATCH"].includes(method) ? "x" : undefined;
      const response = await worker.fetch(`/${chunkKey}`, { method, headers: bearer(active), body });
      assert.equal(response.status, 405, method);
      assert.equal(response.headers.get("allow"), "GET, HEAD");
    }
    const object = await worker.bucket.get(chunkKey);
    assert.equal(sha256(Buffer.from(await object.arrayBuffer())), sha256(chunk));
  });

  test("paths that aren't plain object keys are 400", async () => {
    for (const path of ["/", "/chunks//ab", "/chunks/%41", "/chunks/a%20b", "/chunks/ab/", "/chunks/a:b"]) {
      const response = await worker.fetch(path, { headers: bearer(active) });
      assert.equal(response.status, 400, path);
    }
  });

  test("every response carries the marker header and none is a 429", async () => {
    // A client tells the Worker's own replies from Cloudflare's edge errors, such as 1027 (the Free plan's daily
    // request limit: HTTP 429 with the body "error code: 1027"), by this header. The Worker never sends 429.
    // Each body is read as it arrives. Left waiting for the slowest of the four, one could be gone by then.
    const requests = [
      [`/${chunkKey}`, { headers: bearer(active) }],
      [`/${chunkKey}`],
      ["/nope", { headers: bearer(active) }],
      [`/${chunkKey}`, { method: "DELETE" }],
    ];
    await Promise.all(
      requests.map(async ([path, init]) => {
        const response = await worker.fetch(path, init);
        await response.arrayBuffer();
        assert.equal(response.headers.get(MARKER), "1");
        assert.notEqual(response.status, 429);
      }),
    );
  });
});

describe("read-only binding use", () => {
  test("the built Worker calls only get and head on its bindings", () => {
    // wasm-bindgen emits one import per JavaScript method the Rust code can call. The Worker declares its own
    // R2 and KV binding types (src/runtime.rs), so any write method would appear here as an import.
    const glue = readFileSync(`${root}/build/index.js`, "utf8");
    const forbidden = /\.(put|delete|list|createMultipartUpload|resumeMultipartUpload|getWithMetadata)\(/g;
    assert.deepEqual(glue.match(forbidden) ?? [], []);
    const imports = [...glue.matchAll(/__wbg_(put|delete|list|createmultipartupload|resumemultipartupload)_/gi)];
    assert.deepEqual(imports, []);
    assert.match(glue, /\.head\(/);
  });

  test("the Rust source declares no other binding method", () => {
    const runtime = readFileSync(`${root}/src/runtime.rs`, "utf8").replace(/\/\/.*$/gm, "");
    // Every method or getter the bindings declare. Anything new here needs review against ADR 0003.
    // Any `#[wasm_bindgen(...)]` attribute naming `method`, in any order, followed by its fn.
    const declared = [...runtime.matchAll(/#\[wasm_bindgen\(([^\]]*)\)\]\s*fn (\w+)/g)]
      .filter((m) => /\bmethod\b/.test(m[1]))
      .map((m) => m[2]);
    assert.deepEqual(declared.sort(), ["array_buffer", "body", "http_etag", "http_metadata", "kv_get", "r2_get", "r2_head", "range", "size"]);
    const jsNames = [...runtime.matchAll(/js_name = (\w+)/g)].map((m) => m[1]);
    assert.deepEqual([...new Set(jsNames)].sort(), ["arrayBuffer", "get", "head", "httpEtag", "httpMetadata"]);
    assert.doesNotMatch(runtime, /worker::(Bucket|KvStore)|\.bucket\(|\.kv\(/);
  });
});

describe("logs", () => {
  test("a misconfigured Worker answers 502 and logs no key", async () => {
    const lines = [];
    const bare = await startWorker({ noBindings: true, onLog: (line) => lines.push(line) });
    try {
      const response = await bare.fetch(`/${chunkKey}`, { headers: bearer(newKey()) });
      assert.equal(response.status, 502);
      assert.equal(await errorOf(response), "storage_unavailable");
    } finally {
      await bare.mf.dispose();
    }
    assert.ok(lines.some((line) => line.includes("missing binding")), lines.join("\n"));
    for (const line of lines) assert.ok(!line.includes("bmhub_tk_"), line);
  });

  test("nothing the Worker logged during these tests holds a key", () => {
    for (const line of logs) assert.ok(!line.includes("bmhub_tk_"), line);
  });
});
