// Starts the built Worker (build/index.js, from `worker-build --release`) in Miniflare with local KV and R2.
// Nothing here talks to Cloudflare: Miniflare simulates both stores in memory. Developer tool only.
import { createHash, randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";

export const root = fileURLToPath(new URL("..", import.meta.url));
const COMPATIBILITY_DATE = "2026-12-01"; // keep equal to wrangler.toml

/// A random tester key in the real format, assembled at run time so no file holds a whole one.
export function newKey() {
  return ["bmhub", "_tk_"].join("") + randomBytes(32).toString("base64url");
}

/// The KV entry name for a key: "tk:" + hex SHA-256 (worker/src/access.rs).
export function kvName(key) {
  return "tk:" + createHash("sha256").update(key).digest("hex");
}

/// Starts the Worker. `options.script` swaps in a reference module from tests/reference/ (tests/cpu.mjs only);
/// `options.onLog` receives every line the runtime logs; `options.noBindings` leaves KV and R2 unbound.
export async function startWorker(options = {}) {
  if (!options.script && !existsSync(`${root}/build/index.js`)) {
    throw new Error("Build the Worker first: (cd worker && npm run build)");
  }
  const mf = new Miniflare(convertV4MiniflareOptions({
    cf: false, // placeholder request.cf, so Miniflare never downloads Cloudflare's cf.json
    ...(options.onLog && { handleStructuredLogs: (entry) => options.onLog(JSON.stringify(entry)) }),
    workers: [
      {
        name: "buildmed-hub-worker",
        ...(options.script
          ? { modules: [{ type: "ESModule", path: options.script }] }
          : {
              modulesRoot: `${root}/build`,
              modules: [
                { type: "ESModule", path: `${root}/build/index.js` },
                { type: "CompiledWasm", path: `${root}/build/index_bg.wasm` },
              ],
            }),
        ...(options.keys && { bindings: { LICENCE_PASS_KEYS: options.keys } }),
        compatibilityDate: COMPATIBILITY_DATE,
        ...(!options.noBindings && {
          r2Buckets: { BUILDS: "buildmed-hub-builds" },
          kvNamespaces: { TESTER_KEYS: "tester-keys" },
        }),
      },
    ],
  }));
  await mf.ready;
  const bucket = options.noBindings ? null : await mf.getR2Bucket("BUILDS");
  const kv = options.noBindings ? null : await mf.getKVNamespace("TESTER_KEYS");
  return {
    mf,
    bucket,
    kv,
    async issue(status = "active") {
      const key = newKey();
      await kv.put(kvName(key), status, { metadata: { label: "test" } });
      return key;
    },
    fetch(path, init = {}) {
      return mf.dispatchFetch(`http://worker.test${path}`, init);
    },
  };
}
