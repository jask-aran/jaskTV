// What the website needs a server for: clubs' badges at the size they're drawn, and the film in pieces.
//   /site/live/badge/<picture>   /site/demo/clips/<film>   /site/app/app_bg.wasm
/** A badge, no larger than it's drawn, for a dark page where there's one. */
async function badge(path) {
  for (const p of new Set([path, path.replace("/500-dark/", "/500/")])) {
    const r = await fetch(`https://a.espncdn.com/combiner/i?img=/${p}&w=120&h=120`, { signal: AbortSignal.timeout(9000) });
    if (r.ok && /^image\//.test(r.headers.get("content-type") ?? "")) return new Response(r.body, { headers: { "Content-Type": r.headers.get("content-type"), "Cache-Control": "public, max-age=604800" } });
  }
  return new Response("", { status: 404, headers: { "Cache-Control": "public, max-age=3600" } });
}

/** A badge as it's answered: readable from anywhere, as the files are (_headers), for the phone beside the account pages. */
const open = (r) => { const headers = new Headers(r.headers); headers.set("Access-Control-Allow-Origin", "*"); return new Response(r.body, { status: r.status, headers }); };

/** The part of a file that was asked for, which Cloudflare's own file serving doesn't do. Safari plays no film without. */
async function piece(request, whole) {
  const asked = /^bytes=(\d+)-(\d*)$/.exec(request.headers.get("Range") ?? "");
  if (whole.status !== 200) return whole;
  const headers = new Headers(whole.headers); headers.set("Accept-Ranges", "bytes");
  if (!asked) return new Response(whole.body, { headers });
  const all = await whole.arrayBuffer(), from = Number(asked[1]), to = Math.min(asked[2] ? Number(asked[2]) : Infinity, all.byteLength - 1);
  if (from > to) return new Response("", { status: 416, headers: { "Content-Range": `bytes */${all.byteLength}` } });
  headers.set("Content-Range", `bytes ${from}-${to}/${all.byteLength}`); headers.delete("Content-Length");
  return new Response(all.slice(from, to + 1), { status: 206, headers });
}

/** The app, packed tighter than Cloudflare does by itself, which takes a while and is done before it's put up (tools/site.sh). */
async function packed(request, env) {
  if (!/\bbr\b/.test(request.headers.get("Accept-Encoding") ?? "")) return env.ASSETS.fetch(request);
  const file = await env.ASSETS.fetch(new Request(`${request.url.split("?")[0]}.br`, { method: request.method, headers: { "If-None-Match": request.headers.get("If-None-Match") ?? "" } }));
  if (file.status !== 200 && file.status !== 304) return env.ASSETS.fetch(request);
  const headers = new Headers(file.headers); headers.set("Content-Type", "application/wasm"); headers.set("Content-Encoding", "br"); headers.set("Vary", "Accept-Encoding");
  return new Response(file.body, { status: file.status, headers, encodeBody: "manual" });
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url), path = url.pathname.replace(/^\/site\/live\/badge\//, "");
    // The TV app, short enough to type with a remote.
    if (url.pathname === "/app") return Response.redirect("https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-android-32bit.apk", 302);
    if (url.pathname === "/app64") return Response.redirect("https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-android-64bit.apk", 302);
    if (/^\/site\/app\/app_bg\.wasm$/.test(url.pathname)) return packed(request, env);
    if (path === url.pathname) return piece(request, await env.ASSETS.fetch(request));
    if (request.method !== "GET") return new Response("", { status: 405 });
    if (!/^i\/(espn\/)?(teamlogos|leaguelogos)\/[\w./-]+\.png$/.test(path) || path.includes("..")) return new Response("", { status: 404 });
    const key = new Request(url.origin + url.pathname), had = await caches.default.match(key);
    if (had) return open(had);
    const made = await badge(path).catch(() => new Response("", { status: 502 }));
    if (made.status !== 502) ctx.waitUntil(caches.default.put(key, made.clone()));
    return open(made);
  },
};
