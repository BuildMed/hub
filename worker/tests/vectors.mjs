// Port of the portal's pass-vectors cases. Rust reads stdout through a pipe.
import { development, issuer, track } from "./passes.mjs";
import { randomUUID } from "node:crypto";

const now = 1700000000;
const { keys, claims, token } = issuer(now);
const pass = token();
const cases = [];
function add(name, accept, changes = {}) {
  cases.push({ name, pass, product: claims.product, track, now, accept, ...changes });
}
add("at issue", true);
add("last second", true, { now: claims.exp - 1 });
add("expired", false, { now: claims.exp });
add("future", false, { now: now - 1 });
add("wrong product", false, { product: "hub-test-app" });
add("wrong track", false, { track: "stable/linux-x86_64" });
const developmentPass = token({ track: development });
add("development pass on its own track", true, { pass: developmentPass, track: development });
add("development pass on the stable track", false, { pass: developmentPass });
add("stable pass on the development track", false, { track: development });
for (const track of ["development", "Development/windows-x86_64", "development/linux-x86_64", "development/windows-x86_64/"]) {
  // On every path, so the claim itself has to be refused, not only the path.
  const pass = token({ track });
  for (const path of [track, "stable/windows-x86_64", development]) {
    add(`unknown track ${track} on ${path}`, false, { pass, track: path });
  }
}
const [h, , s] = pass.split(".");
add("tampered account", false, { pass: [h, token({ sub: randomUUID() }).split(".")[1], s].join(".") });
add("padding", false, { pass: pass + "==" });
add("truncated", false, { pass: pass.slice(0, -4) });
add("extra segment", false, { pass: pass + ".x" });
for (const [name, fields] of Object.entries({
  audience: { aud: "other" }, issuer: { iss: "other" }, subject: { sub: 1 }, nonce: { jti: "" },
  extension: { extra: true }, lifetime: { exp: now + 301 }, fraction: { iat: now - 0.5 },
  track: { track: "beta/windows-x86_64" }, "empty interval": { exp: now },
  "wrong UUID variant": { jti: claims.jti.slice(0, 19) + "c" + claims.jti.slice(20) },
  "wrong UUID version": { jti: claims.jti.slice(0, 14) + "5" + claims.jti.slice(15) },
  "uppercase account": { sub: "A" + claims.sub.slice(1) },
})) add(name, false, { pass: token(fields) });
for (const [name, fields] of Object.entries({
  algorithm: { alg: "none" }, type: { typ: "JWT" }, "unknown key": { kid: "retired" },
  extension: { jwk: keys }, "empty id": { kid: "" },
})) add("header " + name, false, { pass: token({}, fields) });
for (const [name, edit] of Object.entries({
  "duplicate product": (p) => p.replace("{", '{"product":"other",'),
  whitespace: (p) => p.replace("{", "{ "),
  escaped: (p) => p.replace("medsim", "\\u006dedsim"),
  reordered: (p) => JSON.stringify(Object.fromEntries(Object.entries(JSON.parse(p)).reverse())),
})) add(name, false, { pass: token({}, {}, edit) });
for (const product of ["A", "_a", "a.b", "a".repeat(65), "a/b"]) {
  add("invalid product " + product, false, { pass: token({ product }), product });
}
add("overlong", false, { pass: token({ product: "a".repeat(1024) }) });
add("noncanonical signature", false, { pass: pass.slice(0, -1) + ({ A: "B", Q: "R", g: "h", w: "x" })[pass.at(-1)] });
add("one second", true, { pass: token({ exp: now + 1 }) });
add("zero iat", false, { now: 1, pass: token({ iat: 0, exp: 2 }) });
const max = Number.MAX_SAFE_INTEGER;
add("last safe expiry", true, { now: max - 1, pass: token({ iat: max - 1, exp: max }) });
add("unsafe expiry", false, { now: max, pass: token({ iat: max, exp: max + 1 }) });
process.stdout.write(JSON.stringify({ keys, cases }));
