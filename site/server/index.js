// What the website needs a server for: clubs' badges at the size they're drawn, and the film in pieces.
//   /site/live/badge/<picture>   /site/demo/clips/<film>   /site/app/app_bg.wasm   /site/get/<an app to download>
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

/** An app to download. It's larger than a file may be here, so it's kept in pieces (tools/site.sh) and handed over as one. */
async function whole(request, env, url) {
  const piece = (n) => env.ASSETS.fetch(new Request(`${url.origin}${url.pathname}.${n}`));
  const about = await piece("json"); if (about.status !== 200) return new Response("", { status: 404 });
  const { pieces, size } = await about.json(), headers = { "Content-Type": url.pathname.endsWith(".apk") ? "application/vnd.android.package-archive" : "application/zip", "Content-Length": String(size), "Content-Disposition": `attachment; filename="${url.pathname.split("/").pop()}"`, "Cache-Control": "no-cache" };
  if (request.method === "HEAD") return new Response(null, { headers });
  const { readable, writable } = new FixedLengthStream(size);
  (async () => { try { for (let n = 0; n < pieces; n++) { const p = await piece(n); if (p.status !== 200) throw new Error(`piece ${n}: ${p.status}`); await p.body.pipeTo(writable, { preventClose: true }); } await writable.close(); } catch (e) { await writable.abort(e).catch(() => {}); } })();
  return new Response(readable, { headers });
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url), path = url.pathname.replace(/^\/site\/live\/badge\//, "");
    // Short enough to type with a TV's remote.
    if (/^\/tv\/?$/.test(url.pathname)) return Response.redirect(`${url.origin}/site/get/zedTV-tv.apk`, 302);
    if (/^\/site\/get\/(jaskTV-mac\.zip|almanac-tv\.apk)$/.test(url.pathname)) return Response.redirect(`${url.origin}/site/get/${url.pathname.endsWith("zip") ? "zedTV-mac.zip" : "zedTV-tv.apk"}`, 302);
    if (/^\/site\/get\/[\w-]+\.(zip|apk)$/.test(url.pathname)) return whole(request, env, url);
    if (/^\/site\/(legacy\/)?app\/app_bg\.wasm$/.test(url.pathname)) return packed(request, env);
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
