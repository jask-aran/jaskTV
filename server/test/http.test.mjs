// The Worker's endpoints under plain Node, against the stand-ins in fakes.mjs.
import { test } from "node:test";
import assert from "node:assert/strict";
import worker, { network } from "../src/index.ts";
import { sha256 } from "../src/account.ts";
import { fakeEnv } from "./fakes.mjs";

const HOST = "https://tv.example";
const KEY = "k".repeat(43), WRONG = "w".repeat(43);
async function send(env, method, path, body, headers = {}) {
  const r = await worker.fetch(new Request(HOST + path, { method, headers, body: body === undefined ? undefined : typeof body === "string" ? body : JSON.stringify(body) }), env);
  return { status: r.status, headers: r.headers, body: await r.json().catch(() => null) };
}
const post = (env, path, body, headers) => send(env, "POST", path, body, headers);

/** An account made the only way one can be: with the emailed link's secret. */
async function signUp(env, email) {
  await env.DB.prepare("INSERT INTO signup_tokens (email, token_hash, expires_at, created_at) VALUES (?, ?, ?, 0)").bind(email, await sha256("link"), Date.now() + 60_000).run();
  return post(env, "/v1/auth/signup", { email, token: "link", loginKey: KEY });
}
const users = (env) => env.db.prepare("SELECT COUNT(*) AS n FROM users").get().n;

test("register makes no account and says how to make one", async () => {
  const env = fakeEnv();
  const r = await post(env, "/v1/auth/register", { email: "a@b.co", loginKey: KEY });
  assert.deepEqual([r.status, r.body.error, users(env)], [403, "verify_email", 0]);
  assert.match(r.body.message, /tv\.example\/panel\//);
});

test("one sign-up link used many times at once makes one account", async () => {
  const env = fakeEnv();
  await env.DB.prepare("INSERT INTO signup_tokens (email, token_hash, expires_at, created_at) VALUES (?, ?, ?, 0)").bind("a@b.co", await sha256("link"), Date.now() + 60_000).run();
  const all = await Promise.all(Array.from({ length: 5 }, () => post(env, "/v1/auth/signup", { email: "a@b.co", token: "link", loginKey: KEY })));
  assert.equal(all.filter((r) => r.status === 200).length, 1);
  assert.equal(users(env), 1);
});

test("Google sign-in never makes a second account for an address", async () => {
  const env = fakeEnv();
  await signUp(env, "a@b.co");
  const r = await post(env, "/v1/auth/google", { idToken: "dev:g1:A@b.co" });
  assert.deepEqual([r.status, r.body.error, users(env)], [409, "exists", 1]);
  const both = await Promise.all([1, 2].map(() => post(env, "/v1/auth/google", { idToken: "dev:g2:new@b.co" })));
  assert.deepEqual(both.map((x) => x.status), [200, 200]);
  assert.equal(both[0].body.user.id, both[1].body.user.id);
  assert.equal(users(env), 2);
});

test("wrong passwords sent at once are all counted; the lock ends and counts afresh", async () => {
  const env = fakeEnv();
  await signUp(env, "a@b.co");
  const login = (loginKey) => post(env, "/v1/auth/login", { email: "a@b.co", loginKey });
  for (let i = 0; i < 9; i++) assert.equal((await login(WRONG)).status, 401);
  assert.equal((await login(KEY)).status, 200, "the right password still works on the tenth try, and clears the count");
  const statuses = (await Promise.all(Array.from({ length: 60 }, () => login(WRONG)))).map((r) => r.status);
  assert.equal(statuses.filter((s) => s === 401).length, 10);
  assert.equal(statuses.filter((s) => s === 429).length, 50);
  assert.equal((await login(KEY)).status, 429);
  env.db.exec("UPDATE users SET locked_until = 1");
  assert.equal((await login(WRONG)).status, 401);
  assert.equal(env.db.prepare("SELECT failed_logins AS n FROM users").get().n, 1);
  assert.equal((await login(KEY)).status, 200);
});

test("after the account is deleted its other devices are told they're signed out", async () => {
  const env = fakeEnv();
  await signUp(env, "a@b.co");
  const token = async () => ({ authorization: `Bearer ${(await post(env, "/v1/auth/login", { email: "a@b.co", loginKey: KEY })).body.token}` });
  const [one, two] = [await token(), await token()];
  assert.equal((await send(env, "DELETE", "/v1/account", undefined, one)).status, 200);
  const r = await send(env, "GET", "/v1/me", undefined, two);
  assert.deepEqual([r.status, r.body.error], [401, "signed_out"]);
});

test("limits per address: one count per endpoint whatever the code, IPv6 by its /64", async () => {
  const keys = [];
  const deny = { limit: async ({ key }) => { keys.push(key); return { success: false }; } };
  const env = fakeEnv({ AUTH_LIMIT: deny, PAIR_LIMIT: deny, POLL_LIMIT: deny });
  const from = { "CF-Connecting-IP": "2001:db8:1:2:3::9" };
  for (const path of ["/v1/auth/login", "/v1/pair/start", "/v1/pair/ABCDEFGH/take", "/v1/pair/HGFEDCBA/take", "/v1/invite/ABCDEFGH/claim"]) {
    assert.equal((await post(env, path, {}, from)).status, 429, path);
  }
  assert.equal(new Set(keys).size, 4);
  assert.ok(keys.every((k) => k.endsWith("|2001:db8:1:2::/64")));
  assert.equal(network("2001:db8::1"), "2001:db8:0:0::/64");
  assert.equal(network("203.0.113.9"), "203.0.113.9");
});

test("a body is read no further than its limit", async () => {
  let sent = 0;
  const body = new ReadableStream({ pull(c) { sent += 1; c.enqueue(new Uint8Array(4096)); } });
  const r = await worker.fetch(new Request(HOST + "/v1/auth/login", { method: "POST", body, duplex: "half" }), fakeEnv());
  assert.equal(r.status, 413);
  assert.ok(sent < 10, `${sent} pieces read`);
  assert.equal((await post(fakeEnv(), "/v1/auth/login", "é".repeat(5000))).status, 413, "counted in bytes");
});

test("the admin page's cookie: made from the token, own origin only, ends with its time or the token", async () => {
  const env = fakeEnv({ ADMIN_TOKEN: "admin-token-for-tests" });
  const origin = { origin: HOST };
  assert.equal((await send(env, "GET", "/v1/admin/users")).status, 401);
  assert.equal((await post(env, "/v1/admin/session", { token: "nope" }, origin)).status, 401);
  assert.equal((await post(env, "/v1/admin/session", { token: env.ADMIN_TOKEN }, { origin: "https://evil.example" })).status, 403);
  const set = (await post(env, "/v1/admin/session", { token: env.ADMIN_TOKEN }, origin)).headers.get("set-cookie");
  assert.match(set, /^__Host-jasktv-admin=.*; Path=\/; Max-Age=43200; HttpOnly; Secure; SameSite=Strict$/);
  assert.ok(!set.includes(env.ADMIN_TOKEN));
  const cookie = set.split(";")[0];
  assert.equal((await send(env, "GET", "/v1/admin/users", undefined, { cookie })).status, 200);
  const user = "/v1/admin/users/00000000-0000-0000-0000-000000000000";
  assert.equal((await send(env, "DELETE", user, undefined, { cookie })).status, 403, "a write with no origin");
  assert.equal((await send(env, "DELETE", user, undefined, { cookie, ...origin })).status, 404);
  assert.equal((await send(env, "DELETE", user, undefined, { authorization: `Bearer ${env.ADMIN_TOKEN}` })).status, 404, "scripts keep the token");
  const [name, value] = cookie.split("=");
  const later = `${name}=${Number(value.split(".")[0]) + 1000}.${value.split(".")[1]}`;
  assert.equal((await send(env, "GET", "/v1/admin/users", undefined, { cookie: later })).status, 401, "a changed end time");
  assert.equal((await send({ ...env, ADMIN_TOKEN: "another" }, "GET", "/v1/admin/users", undefined, { cookie })).status, 401);
});
