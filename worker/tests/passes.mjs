// Independent Node signer for the portal's v1 vectors and Miniflare. Throwaway key stays in memory.
import { generateKeyPairSync, randomUUID, sign } from "node:crypto";

export const track = "stable/windows-x86_64";
export const development = "development/windows-x86_64";
export function issuer(iat = Math.floor(Date.now() / 1000) - 5) {
  const pair = generateKeyPairSync("ed25519");
  const header = { alg: "EdDSA", typ: "buildmed-licence-pass+jwt", kid: "test-pass" };
  const claims = {
    iss: "buildmed-portal", aud: "buildmed-download", sub: randomUUID(), product: "medsim",
    track, iat, exp: iat + 300, jti: randomUUID(),
  };
  const keys = { [header.kid]: pair.publicKey.export({ format: "jwk" }).x };
  function token(fields = {}, headers = {}, edit = (s) => s) {
    const h = Buffer.from(JSON.stringify({ ...header, ...headers })).toString("base64url");
    const p = Buffer.from(edit(JSON.stringify({ ...claims, ...fields }))).toString("base64url");
    const input = h + "." + p;
    return input + "." + sign(null, Buffer.from(input), pair.privateKey).toString("base64url");
  }
  return { keys, claims, token };
}

export function shard(key, entries) {
  const parts = [Buffer.from(key + "\n")];
  for (const [hex, exp] of entries) {
    const expiry = Buffer.alloc(8);
    expiry.writeBigUInt64BE(BigInt(exp));
    parts.push(Buffer.from(hex, "hex"), expiry);
  }
  return Buffer.concat(parts);
}
