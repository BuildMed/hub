// Reference for tests/cpu.mjs only, never deployed: the same key check and stream as the Rust Worker, written in
// JavaScript, to compare against the TypeScript fallback the orchestrator named (docs/decisions.md).
const KEY = /^Bearer\s+(bmhub_tk_[A-Za-z0-9_-]{43})$/i;
export default {
  async fetch(request, env) {
    const match = KEY.exec((request.headers.get("authorization") ?? "").trim());
    if (!match) return new Response("{}", { status: 401 });
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(match[1]));
    const hex = [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
    if ((await env.TESTER_KEYS.get(`tk:${hex}`)) !== "active") return new Response("{}", { status: 403 });
    const object = await env.BUILDS.get(new URL(request.url).pathname.slice(1));
    if (!object) return new Response("{}", { status: 404 });
    const headers = new Headers({
      "content-type": "application/octet-stream",
      "cache-control": "private, no-transform",
      "content-length": String(object.size),
      etag: object.httpEtag,
    });
    return new Response(object.body, { headers });
  },
};
