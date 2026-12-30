import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import worker, { roomCode } from "./server/index.js";

const env = { ASSETS: { fetch: async () => new Response("asset") } };
const ask = (path) => worker.fetch(new Request(`https://zedtv.jask-aran.com${path}`), env, { waitUntil() {} });

test("a room link shows its code and how to open it, and nothing else from the address", async () => {
  assert.equal(roomCode("/r/AB-CD2345"), "ABCD2345");
  assert.equal(roomCode("/r/ABCD2345/extra"), "");
  const r = await ask("/r/ab-cd2345?key=SECRET&name=Ada#frag");
  assert.equal(r.status, 200);
  assert.match(r.headers.get("content-type") ?? "", /^text\/html/);
  const html = await r.text();
  assert.match(html, /ABCD2345/);
  assert.match(html, /Join with a code/);
  assert.match(html, /href="https:\/\/zedtv\.jask-aran\.com\/r\/ABCD2345"/);
  assert.match(html, /href="\/app64"/);
  assert.doesNotMatch(html, /SECRET|Ada|key=SECRET/);
  const routes = readFileSync(new URL("./wrangler.jsonc", import.meta.url), "utf8");
  assert.match(routes, /zedtv\.jask-aran\.com\/r\/\*/);
});

test("an incomplete room link is refused and starts nothing", async () => {
  assert.equal(roomCode("/r/AB"), "");
  const r = await ask("/r/AB?key=SECRET");
  assert.equal(r.status, 404);
  assert.doesNotMatch(await r.text(), /SECRET/);
});
