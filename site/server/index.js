// What the website needs a server for: clubs' badges at the size they're drawn, and the film in pieces.
//   /site/live/badge/<picture>   /site/demo/clips/<film>   /site/app/app_bg.wasm
/** The room code in a /r/CODE link, made like the app makes it; empty when it isn't one. Query and fragment are ignored. */
export function roomCode(pathname) {
  const m = /^\/r\/([A-Za-z0-9-]{1,24})\/?$/.exec(pathname);
  if (!m) return "";
  const code = m[1].replace(/-/g, "").toUpperCase();
  return /^[A-Z0-9]{6,16}$/.test(code) ? code : "";
}

/** The page a room link shows where no app takes it: the code, how to join with it, and the app's link. */
export function roomPage(code) {
  const safe = code.replace(/[^A-Z0-9]/g, "");
  const link = `https://zedtv.jask-aran.com/r/${safe}`;
  const html = `<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><meta name="theme-color" content="#0c0d0f"><title>Join a zedTV room · ${safe}</title>
<style>html{background:#0c0d0f;color:#f2f3f5;font:16px/1.5 system-ui,sans-serif}body{max-width:560px;margin:0 auto;padding:32px 22px}a{color:#f2f3f5}.card{background:#17181b;border:1px solid #2a2c30;border-radius:18px;padding:24px}.code{font-size:38px;font-weight:800;letter-spacing:.08em;margin:14px 0 20px;font-variant-numeric:tabular-nums}.muted{color:#a9adb5}.button{display:block;text-align:center;text-decoration:none;background:#f2f3f5;color:#0c0d0f;font-weight:700;border-radius:999px;padding:12px 18px;margin:10px 0}.other{display:block;text-align:center;margin:10px 0}</style>
<main class="card"><p class="muted">zedTV · Watch together</p><h1>Join this room</h1><p class="code">${safe}</p><p>Open <b>zedTV</b>, choose <b>Watch together</b>, press <b>Join with a code</b>, and enter <b>${safe}</b>.</p><p class="muted">On Android, this link opens zedTV by itself.</p><a class="button" href="${link}">Open in zedTV</a><a class="other" href="/app64">Get zedTV for Android</a><a class="other" href="https://github.com/jask-aran/jaskTV/releases/latest">Get zedTV for Windows, Mac or Linux</a></main></html>`;
  return new Response(html, { status: 200, headers: {
    "content-type": "text/html; charset=utf-8", "cache-control": "no-store", "referrer-policy": "no-referrer", "x-content-type-options": "nosniff",
    "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
  } });
}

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
    // A Watch together room link: Android's manifest takes it into the app; elsewhere this page gives the code.
    const code = roomCode(url.pathname);
    if (code) return roomPage(code);
    if (url.pathname.startsWith("/r/")) return new Response("This room link isn't complete.", { status: 404, headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" } });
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
