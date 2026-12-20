// Estimates the Worker's CPU time per authenticated 4 MiB download, locally, against the Free plan's 10 ms.
//
//   cd worker && npm run build && npm run cpu [-- --requests 300 --rounds 5 --size-mib 4]
//
// Linux only (reads /proc). workerd runs the Worker, Miniflare's local R2 and KV simulators and the HTTP
// server on one thread, so this measures the CPU the whole workerd process spends per request, for four
// Workers in turn, each in a fresh Miniflare:
//
//   stream-only    tests/reference/stream-only.mjs: R2 get and `new Response(object.body)`, no key check.
//                  The floor: what serving the bytes through the local simulators costs on this machine.
//   js-equivalent  tests/reference/js-equivalent.mjs: the same key check (SHA-256, one KV read) in JavaScript.
//   rust-worker    build/index.js: tester key.
//   rust-pass      build/index.js: signed licence pass and cached membership.
//
// "rust-worker" is an upper bound on what Cloudflare bills, because it includes the simulators and moving
// 4 MiB through a local socket. "rust-worker minus stream-only" estimates the Worker's own cost: its key
// check, KV read and response building. A V8 CPU profile isn't used: it attributes native stream copying to
// whichever JavaScript frame was last on the stack, so it overstates the Worker's own work.
//
// Real numbers come from the deployed Worker: worker/README.md, "Measuring CPU after deploying".
import { readFileSync, readdirSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { parseArgs } from "node:util";
import { root, startWorker } from "./harness.mjs";
import { issuer, shard, track } from "./passes.mjs";

const { values } = parseArgs({
  options: {
    requests: { type: "string", default: "300" },
    rounds: { type: "string", default: "5" },
    "size-mib": { type: "string", default: "4" },
  },
});
const requests = Number(values.requests);
const rounds = Number(values.rounds);
const size = Number(values["size-mib"]) * 1024 * 1024;
const ticksPerSecond = Number(execFileSync("getconf", ["CLK_TCK"], { encoding: "utf8" }).trim());

const variants = [
  ["stream-only", `${root}/tests/reference/stream-only.mjs`],
  ["js-equivalent", `${root}/tests/reference/js-equivalent.mjs`],
  ["rust-worker", undefined],
  ["rust-pass", undefined],
];

/// CPU milliseconds (user + system) of every thread of a process.
function processCpuMs(pid) {
  let ticks = 0;
  for (const task of readdirSync(`/proc/${pid}/task`)) {
    const stat = readFileSync(`/proc/${pid}/task/${task}/stat`, "utf8");
    const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
    ticks += Number(fields[11]) + Number(fields[12]);
  }
  return (ticks * 1000) / ticksPerSecond;
}

function workerdPid() {
  const out = execFileSync("pgrep", ["-n", "-P", String(process.pid), "workerd"], { encoding: "utf8" });
  return Number(out.trim());
}

const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];

async function measure(name, script) {
  const licence = name === "rust-pass" ? issuer() : null;
  const worker = await startWorker({ script, keys: licence?.keys });
  try {
    const key = licence ? licence.token() : await worker.issue();
    const digest = "ab".repeat(32);
    const object = "chunks/" + digest;
    if (licence) {
      const index = `membership/v1/medsim/${track}/chunks/ab`;
      await worker.bucket.put(index, shard(index, [[digest, licence.claims.exp]]));
    }
    await worker.bucket.put(object, randomBytes(size));
    const download = async () => {
      const response = await worker.fetch(`/${object}`, { headers: { authorization: `Bearer ${key}` } });
      const bytes = (await response.arrayBuffer()).byteLength;
      if (response.status !== 200 || bytes !== size) throw new Error(`bad download: ${response.status}, ${bytes} B`);
    };
    for (let i = 0; i < 30; i++) await download(); // warm up, including wasm instantiation
    const pid = workerdPid();
    const perRequest = [];
    for (let round = 0; round < rounds; round++) {
      const before = processCpuMs(pid);
      for (let i = 0; i < requests; i++) await download();
      perRequest.push((processCpuMs(pid) - before) / requests);
    }
    return perRequest;
  } finally {
    await worker.mf.dispose();
  }
}

const results = {};
for (const [name, script] of variants) results[name] = await measure(name, script);

const floor = median(results["stream-only"]);
console.log(`workerd CPU per authenticated ${size / 1048576} MiB GET, ms (median of ${rounds} rounds of ${requests})`);
for (const [name] of variants) {
  const m = median(results[name]);
  const extra = name === "stream-only" ? "" : `   minus stream-only: ${(m - floor).toFixed(3)}`;
  console.log(`  ${name.padEnd(14)} ${m.toFixed(3)}  (rounds: ${results[name].map((x) => x.toFixed(2)).join(", ")})${extra}`);
}
console.log("Free plan limit: 10 ms per request. Includes Miniflare's R2/KV simulators and local HTTP (upper bound).");
