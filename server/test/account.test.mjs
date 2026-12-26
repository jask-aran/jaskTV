// Account object tests under plain Node: `npm test` (Node 22.6+, no dependencies).
// node:sqlite stands in for the Durable Object's SQLite; every statement the object runs is counted, and full-table
// COUNT(*) on records/items is flagged, since Durable Objects bill each row a statement reads.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Account, LIMITS } from "../src/account.ts";
import { fakeCtx } from "./fakes.mjs";

const stamp = (ms, n = 0, tag = "devAAAAA") => `${String(ms).padStart(13, "0")}-${n.toString(16).padStart(4, "0")}-${tag}`;
const rec = (i, ms) => ({ id: `record-id-${String(i).padStart(8, "0")}`, stamp: stamp(ms), data: "sealed" });
const fullCount = (log) => log.filter((q) => /COUNT\(\*\)[\s\S]*FROM (records|items)\b/i.test(q) && !/WHERE/i.test(q)).length;
const writes = (log) => log.filter((q) => /^(INSERT|UPDATE|DELETE)/i.test(q)).length;

function socket(deviceId) {
  const sent = [];
  return { sent, deserializeAttachment: () => ({ deviceId, net: "" }), send: (t) => sent.push(JSON.parse(t)), close() {} };
}

test("putRecords counts records once, then never scans the table again", async () => {
  const { ctx, log } = fakeCtx();
  const a = new Account(ctx, {});
  const t = Date.now() - 1000;
  await a.putRecords("d1", Array.from({ length: 50 }, (_, i) => rec(i, t)));
  assert.equal(fullCount(log), 1, "first new record counts the table once");
  log.length = 0;
  for (let k = 1; k <= 20; k++) await a.putRecords("d1", [rec(0, t + k)]); // a position saved again and again
  assert.equal(fullCount(log), 0, "updates to held records never count");
  await a.putRecords("d1", [rec(999, t)]);
  assert.equal(fullCount(log), 0, "a new record uses the kept count");
  assert.equal(a.sql.exec("SELECT value FROM meta WHERE key = 'count:records'").one().value, "51");
});

test("a put that changes nothing writes nothing and tells nobody", async () => {
  const { ctx, log, sockets } = fakeCtx();
  const a = new Account(ctx, {});
  const other = socket("d2");
  sockets.push(other);
  const t = Date.now() - 1000;
  const first = await a.putRecords("d1", [rec(1, t)]);
  assert.equal(other.sent.length, 1);
  log.length = 0;
  const again = await a.putRecords("d1", [rec(1, t)]); // a retry: same stamp
  assert.equal(writes(log), 0);
  assert.equal(other.sent.length, 1, "no broadcast");
  assert.deepEqual(again.accepted, first.accepted);
  log.length = 0;
  const old = await a.putRecords("d1", [rec(1, t - 5)]); // stale
  assert.equal(writes(log), 0);
  assert.equal(old.stale.length, 1);
  assert.equal(other.sent.length, 1);
});

test("the record limit still holds, counting new records within one put", async () => {
  const { ctx } = fakeCtx();
  const a = new Account(ctx, {});
  a.sql.exec("INSERT INTO meta (key, value) VALUES ('count:records', ?)", String(499_999));
  const t = Date.now() - 1000;
  const r = await a.putRecords("d1", [rec(1, t), rec(2, t), rec(1, t + 1)]);
  assert.deepEqual(r.accepted.map((x) => x.id), [rec(1, t).id, rec(1, t).id]);
  assert.deepEqual(r.rejected.map((x) => x.id), [rec(2, t).id]);
  assert.equal(a.sql.exec("SELECT value FROM meta WHERE key = 'count:records'").one().value, "500000");
});

test("v1 push counts items once per push and rolls back whole on the item limit", async () => {
  const { ctx, log } = fakeCtx();
  const a = new Account(ctx, {});
  const item = (id, data = "x") => ({ kind: "pos", id, baseRev: 0, updatedAt: Date.now(), deleted: false, data });
  await a.push("d1", Array.from({ length: 30 }, (_, i) => item("i" + i)));
  assert.equal(fullCount(log), 1);
  log.length = 0;
  await a.push("d1", [item("i100"), item("i101")]);
  assert.equal(fullCount(log), 0);
  a.sql.exec("UPDATE meta SET value = '4999' WHERE key = 'count:items'");
  await assert.rejects(a.push("d1", [item("j1"), item("j2")]), /item limit/);
  assert.equal(a.sql.exec("SELECT COUNT(*) AS n FROM items WHERE id LIKE 'j%'").one().n, 0, "nothing from the failed push stays");
  assert.equal(a.sql.exec("SELECT value FROM meta WHERE key = 'count:items'").one().value, "4999");
});

test("presence over the socket reads no rows; a put checks the device by key", async () => {
  const { ctx, log, sockets } = fakeCtx();
  const a = new Account(ctx, {});
  const { deviceId } = await a.createSession({ id: "u", email: "e" }, { name: "TV", kind: "tv" });
  const me = socket(deviceId), other = socket("d2");
  sockets.push(me, other);
  log.length = 0;
  await a.webSocketMessage(me, JSON.stringify({ t: "presence", sealed: "x" }));
  assert.equal(log.length, 0);
  assert.equal(other.sent[0].t, "presence");
  await a.webSocketMessage(me, JSON.stringify({ t: "put", id: 1, records: [rec(1, Date.now() - 1000)] }));
  assert.equal(me.sent.at(-1).t, "ack");
  assert.ok(log.some((q) => /FROM devices WHERE id = \? LIMIT 1/.test(q)));
});

test("password reset: issued once, cooldown keeps the sent token, single use signs every device out", async () => {
  const { ctx } = fakeCtx();
  const a = new Account(ctx, {});
  const { token, deviceId } = await a.createSession({ id: "u1", email: "a@b.co" }, { name: "Phone", kind: "phone" });
  const secret = token.split(".")[2];
  assert.equal(await a.authenticate(secret), deviceId);
  assert.equal(await a.requestReset("hash1"), true);
  assert.equal(await a.requestReset("hash2"), false, "a re-request inside the cooldown keeps the token already sent");
  assert.equal(await a.consumeReset("wrong"), false);
  assert.equal(await a.consumeReset("hash1"), true);
  assert.equal(await a.authenticate(secret), null, "reset revokes the session");
  assert.equal(await a.consumeReset("hash1"), false, "single use");
  assert.equal(await a.requestReset("hash3"), true, "a fresh request after use issues again");
  a.sql.exec("UPDATE reset_tokens SET expires_at = ? WHERE token_hash = 'hash3'", Date.now() - 1);
  assert.equal(await a.consumeReset("hash3"), false, "expired tokens don't spend");
});

test("revokeSessions signs every device out and takes it off the account", async () => {
  const { ctx } = fakeCtx();
  const a = new Account(ctx, {});
  const { token, deviceId } = await a.createSession({ id: "u2", email: "c@d.co" }, { name: "TV", kind: "tv" });
  const secret = token.split(".")[2];
  assert.equal(await a.authenticate(secret), deviceId);
  await a.revokeSessions();
  assert.equal(await a.authenticate(secret), null);
  assert.equal((await a.me()).devices.length, 0);
});

const full = async (a) => {
  const user = { id: "u3", email: "e@f.co" };
  const made = [];
  for (let i = 0; i < LIMITS.devices; i++) made.push(await a.createSession(user, { name: `D${i}`, kind: "tv" }));
  return { user, made };
};

test("a password reset on an account full of devices leaves room to sign in", async () => {
  const a = new Account(fakeCtx().ctx, {});
  const { user } = await full(a);
  await a.requestReset("h");
  assert.equal(await a.consumeReset("h"), true);
  await a.createSession(user, { name: "New", kind: "phone" });
  assert.deepEqual((await a.me()).devices.map((d) => d.name), ["New"]);
});

test("at the device limit, only devices without a session make room, oldest first", async () => {
  const a = new Account(fakeCtx().ctx, {});
  const { user, made } = await full(a);
  await assert.rejects(a.createSession(user, { name: "New", kind: "phone" }), /Too many devices/);
  // As accounts reset before the fix are: the sessions gone, the devices left.
  for (const [i, seen] of [[4, 200], [9, 100]]) {
    a.sql.exec("DELETE FROM sessions WHERE device_id = ?", made[i].deviceId);
    a.sql.exec("UPDATE devices SET last_seen = ? WHERE id = ?", seen, made[i].deviceId);
  }
  await a.createSession(user, { name: "New", kind: "phone" });
  const names = (await a.me()).devices.map((d) => d.name);
  assert.equal(names.length, LIMITS.devices);
  assert.ok(!names.includes("D9") && names.includes("D4") && names.includes("New"));
});

test("a deleted account's devices are signed out, not met with an error", async () => {
  const a = new Account(fakeCtx().ctx, {});
  const { token } = await a.createSession({ id: "u4", email: "g@h.co" }, { name: "TV", kind: "tv" });
  await a.wipe();
  assert.equal(await a.authenticate(token.split(".")[2]), null);
  assert.equal((await a.me()).devices.length, 0);
});

test("a collected or expired pairing can still be asked about", async () => {
  const a = new Account(fakeCtx().ctx, {});
  await a.pairStart({ tvKey: "k", device: { name: "TV", kind: "tv" }, secretHash: "s" });
  await a.pairApprove({ ok: 1 });
  assert.equal((await a.pairTake("s")).state, "approved");
  assert.equal((await a.pairTake("s")).state, "expired");
  assert.equal(await a.pairInfo(), null);
  await a.alarm();
  await a.alarm();
  assert.equal(await a.pairInfo(), null);
});

test("asking an object nobody made stores nothing", async () => {
  const { ctx, db } = fakeCtx();
  const a = new Account(ctx, {});
  assert.equal(await a.authenticate("made-up"), null);
  assert.equal(await a.consumeReset("made-up"), false);
  assert.equal(await a.pairInfo(), null);
  assert.deepEqual(await a.pairTake("made-up"), { state: "expired" });
  assert.equal(await a.pairPending("made-up"), false);
  assert.equal(await a.inviteClaim("ABCDEFGH"), false);
  assert.equal(await a.inviteCancel("made-up"), false);
  assert.equal(db.prepare("SELECT COUNT(*) AS n FROM sqlite_master").get().n, 0);
  // Real ones still work, on an object woken again too.
  await a.pairStart({ tvKey: "k", device: { name: "TV", kind: "tv" }, secretHash: "h" });
  assert.equal(await new Account(ctx, {}).pairPending("h"), true);
});
