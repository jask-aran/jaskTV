// Stand-ins for Cloudflare's storage under plain Node: node:sqlite as a Durable Object's database and as D1.
import { DatabaseSync } from "node:sqlite";
import { readFileSync, readdirSync } from "node:fs";
import { Account } from "../src/account.ts";

export function fakeCtx() {
  const db = new DatabaseSync(":memory:");
  const log = [];
  const sockets = [];
  const sql = {
    exec(query, ...args) {
      log.push(query.trim());
      const st = query.trim();
      if (!/^\s*(SELECT|INSERT[\s\S]*RETURNING)/i.test(st)) {
        if (args.length === 0) { db.exec(st); return { toArray: () => [], one: () => undefined }; }
        db.prepare(st).run(...args);
        return { toArray: () => [], one: () => undefined };
      }
      const rows = db.prepare(st).all(...args);
      return { toArray: () => rows, one: () => rows[0] };
    },
  };
  const ctx = {
    storage: {
      sql,
      transactionSync(fn) { db.exec("SAVEPOINT t"); try { const r = fn(); db.exec("RELEASE t"); return r; } catch (e) { db.exec("ROLLBACK TO t"); db.exec("RELEASE t"); throw e; } },
      async setAlarm() {},
      async deleteAll() {
        for (const { name } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").all()) db.exec(`DROP TABLE ${name}`);
      },
    },
    blockConcurrencyWhile(fn) { return fn(); },
    setWebSocketAutoResponse() {},
    getWebSockets() { return sockets; },
    acceptWebSocket() {},
  };
  return { ctx, log, sockets, db };
}

/** The Worker's environment, with the real migrations applied and one object per name. */
export function fakeEnv(vars = {}) {
  const db = new DatabaseSync(":memory:");
  const dir = new URL("../migrations/", import.meta.url);
  for (const f of readdirSync(dir).sort()) db.exec(readFileSync(new URL(f, dir), "utf8"));
  // Every call waits a turn, as D1's do, so requests sent together really interleave.
  const turn = () => new Promise((r) => setImmediate(r));
  const statement = (query, args = []) => ({
    bind: (...a) => statement(query, a),
    first: async () => { await turn(); return db.prepare(query).get(...args) ?? null; },
    all: async () => { await turn(); return { results: db.prepare(query).all(...args) }; },
    run: async () => { await turn(); return { meta: { changes: Number(db.prepare(query).run(...args).changes) } }; },
    now: () => ({ meta: { changes: Number(db.prepare(query).run(...args).changes) } }),
  });
  const objects = new Map();
  return {
    ENVIRONMENT: "local", GOOGLE_CLIENT_IDS: "", DEV_AUTH: "1", ...vars, db,
    DB: { prepare: (q) => statement(q), batch: async (all) => { await turn(); return all.map((s) => s.now()); } },
    ACCOUNT: { getByName(name) { if (!objects.has(name)) objects.set(name, new Account(fakeCtx().ctx, {})); return objects.get(name); } },
  };
}
