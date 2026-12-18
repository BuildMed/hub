// Reference for tests/cpu.mjs only, never deployed: the least a Worker can do to serve an R2 object, with no
// key check. Its CPU is the floor that streaming through Miniflare's simulators costs on this machine.
export default {
  async fetch(request, env) {
    const object = await env.BUILDS.get(new URL(request.url).pathname.slice(1));
    if (!object) return new Response(null, { status: 404 });
    // Same content type as the Rust Worker: without it Miniflare would gzip the response.
    return new Response(object.body, { headers: { "content-type": "application/octet-stream" } });
  },
};
