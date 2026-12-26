import { Account, randomToken, itemProblem, LIMITS, RECORD_LIMITS, sha256, type Env, type IncomingItem, type SyncRecord } from "./account";
import { AuthError, verifyGoogleIdToken, type GoogleIdentity } from "./google";
import { hashLoginKey, sameHex } from "./password";

export { Account };

/**
 * jaskTV account API (v1). Sign-in is optional in the app; once signed in, a device syncs its playlists and
 * preferences (encrypted on the device) through its account's Durable Object.
 *
 *   POST   /v1/auth/register → 403 verify_email (older apps still ask; accounts are only made from an emailed link)
 *   POST   /v1/auth/signup-request { email } → { ok } (always; a one-time link is emailed if there's no account yet)
 *   POST   /v1/auth/signup   { email, token, loginKey, device } → { token, deviceId, user }
 *   POST   /v1/auth/login    { email, loginKey, device } → { token, deviceId, user }
 *   POST   /v1/auth/reset-request { email } → { ok } (always; a one-time link is emailed only if the account has a password)
 *   POST   /v1/auth/reset    { token, loginKey } → { ok } (spends the link; every device is signed out and removed)
 *   POST   /v1/auth/google   { idToken, device: { name, kind } } → { token, deviceId, user }
 *   POST   /v1/auth/signout
 *   GET    /v1/me            → { user, devices, vault, rev }
 *   PUT    /v1/vault         { wrapped, replace? }
 *   POST   /v1/auth/password { loginKey, vault } (signed-in device: a new password; the vault re-wrapped for it)
 *   GET    /v1/sync?since=N  → { rev, items }
 *   POST   /v1/sync          { items: [{ kind, id, baseRev, updatedAt, deleted, data }] }
 *   DELETE /v1/devices/:id
 *   DELETE /v1/account
 *   GET    /admin            operator panel (token kept in the browser; see ADMIN_TOKEN)
 *   /v1/admin/*              operator API (ADMIN_TOKEN Bearer): users lookup, sign-out-everywhere, delete, reset-link
 *   GET    /v1/live          WebSocket: { t: "changed", rev } (v1 items); v2: { t: "records" } pushes, { t: "put" } writes, presence
 *   GET    /v2/records?since=N&limit=M → { seq, records, more, now }
 *   POST   /v2/records       { records: [{ id, stamp, data }] } → { seq, accepted, stale, rejected, now }
 *
 * Tokens are "jt1.<userId>.<secret>": the user id routes to the account's object, which checks the secret.
 */
export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    try {
      return await route(request, env);
    } catch (e) {
      if (e instanceof HttpError) return json({ error: e.code, message: e.message }, e.status);
      if (e instanceof AuthError) return json({ error: "bad_token", message: e.message }, 401);
      console.error("Unhandled", e);
      return json({ error: "server_error" }, 500);
    }
  },
} satisfies ExportedHandler<Env>;

async function route(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const path = url.pathname;
  const method = request.method;

  if (path === "/v1/health") return json({ ok: true, environment: env.ENVIRONMENT });
  const limit = method === "POST" ? limitFor(path) : null;
  if (limit) await limited(request, env[limit], path);
  if (method === "POST" && path === "/v1/auth/google") return signIn(request, env);
  if (method === "POST" && path === "/v1/auth/register") return register(url);
  if (method === "POST" && path === "/v1/auth/login") return login(request, env);
  if (method === "POST" && path === "/v1/auth/reset-request") return resetRequest(request, env);
  if (method === "POST" && path === "/v1/auth/reset") return resetPassword(request, env);
  if (method === "POST" && path === "/v1/auth/signup-request") return signupRequest(request, env);
  if (method === "POST" && path === "/v1/auth/signup") return signup(request, env);
  if (method === "GET" && path === "/.well-known/assetlinks.json") return assetLinks(env);
  if (method === "GET" && path === "/pair") return pairPage();
  // Emailed links carry the token in the path (mail scanners strip fragments); bounce it into the
  // panel's fragment form, which is what the panel's JS reads.
  const signupLink = /^\/panel\/signup\/([A-Za-z0-9_-]+)$/.exec(path);
  if (method === "GET" && signupLink) return Response.redirect(new URL(`/panel/#signup=${signupLink[1]}`, request.url).href, 302);
  const resetLink = /^\/panel\/reset\/([A-Za-z0-9_.-]+)$/.exec(path);
  if (method === "GET" && resetLink) return Response.redirect(new URL(`/panel/#reset=${resetLink[1]}`, request.url).href, 302);
  if (method === "POST" && path === "/v1/pair/start") return pairStart(request, env);
  const take = /^\/v1\/pair\/([0-9A-Z]{8})\/take$/.exec(path);
  if (method === "POST" && take) return pairTake(request, env, take[1]);
  const claimInvite = /^\/v1\/invite\/([0-9A-Z]{8})\/claim$/.exec(path);
  if (method === "POST" && claimInvite) {
    const body = await readJson<{ code?: unknown; secret?: unknown }>(request, 1024);
    if (typeof body.code !== "string" || !/^[0-9A-Z]{8}$/.test(body.code) || typeof body.secret !== "string")
      throw new HttpError(400, "bad_request", "A pairing code and secret are required");
    const pairing = env.ACCOUNT.getByName("pair:" + body.code);
    if (!await pairing.pairPending(await sha256(body.secret)))
      throw new HttpError(404, "no_pairing", "Your sign-in request expired. Try again.");
    if (!await env.ACCOUNT.getByName("invite:" + claimInvite[1]).inviteClaim(body.code))
      throw new HttpError(409, "no_invite", "That invitation expired or is already in use.");
    return json({ ok: true });
  }
  if (method === "GET" && path === "/admin") return adminPage();
  if (path.startsWith("/v1/admin/")) return adminApi(request, env, path);

  const { userId, deviceId, account } = await authenticate(request, env);
  if (method === "GET" && path === "/v1/live") {
    const forwarded = new Request(request, { headers: new Headers(request.headers) });
    forwarded.headers.set("X-Jask-Device", deviceId);
    const ip = request.headers.get("CF-Connecting-IP");
    forwarded.headers.set("X-Jask-Net", ip ? (await sha256(`${userId}|${ip}`)).slice(0, 16) : "");
    return account.fetch(forwarded);
  }
  if (method === "GET" && path === "/v1/me") return json(Object.assign({ deviceId }, await account.me()));
  if (method === "POST" && path === "/v1/auth/signout") { await account.signOut(deviceId); return json({ ok: true }); }
  if (method === "POST" && path === "/v1/auth/password") {
    // A signed-in device sets a new password (the old one can be forgotten: the device token is the proof). It sends
    // the new password's login key and the account key re-wrapped for it; the recovery code's copy is unchanged.
    const body = await readJson<{ loginKey?: unknown; vault?: unknown }>(request, 64 * 1024);
    if (typeof body.loginKey !== "string" || !LOGIN_KEY.test(body.loginKey)) throw new HttpError(400, "bad_request", "loginKey is required");
    if (typeof body.vault !== "string" || !body.vault.includes("|")) throw new HttpError(400, "bad_request", "vault is required");
    await account.putVault(body.vault, true);
    const { hash, salt } = await hashLoginKey(body.loginKey);
    await env.DB.prepare("UPDATE users SET password_hash = ?, password_salt = ?, failed_logins = 0, locked_until = 0 WHERE id = ?")
      .bind(hash, salt, userId).run();
    return json({ ok: true });
  }
  if (method === "PUT" && path === "/v1/vault") {
    const body = await readJson<{ wrapped?: unknown; replace?: unknown }>(request, 8 * 1024);
    if (typeof body.wrapped !== "string") throw new HttpError(400, "bad_request", "wrapped is required");
    return json(await account.putVault(body.wrapped, body.replace === true));
  }
  if (method === "GET" && path === "/v1/sync") {
    const since = Number(url.searchParams.get("since") ?? 0);
    if (!Number.isFinite(since) || since < 0) throw new HttpError(400, "bad_request", "since must be a revision");
    return json(await account.pull(since));
  }
  if (method === "POST" && path === "/v1/sync") {
    const body = await readJson<{ items?: unknown }>(request, 4 * 1024 * 1024);
    if (!Array.isArray(body.items)) throw new HttpError(400, "bad_request", "items is required");
    if (body.items.length > LIMITS.itemsPerPush) throw new HttpError(400, "rejected", "Too many items in one push");
    const items = body.items.map(parseItem);
    for (const it of items) { const problem = itemProblem(it); if (problem) throw new HttpError(400, "rejected", problem); }
    try {
      return json(await account.push(deviceId, items));
    } catch (e) {
      throw new HttpError(400, "rejected", e instanceof Error ? e.message : "Rejected");
    }
  }
  if (method === "GET" && path === "/v2/records") {
    const since = Number(url.searchParams.get("since") ?? 0);
    const limit = Number(url.searchParams.get("limit") ?? RECORD_LIMITS.perPull);
    if (!Number.isFinite(since) || since < 0 || !Number.isFinite(limit) || limit < 1) throw new HttpError(400, "bad_request", "since and limit must be numbers");
    return json(await account.pullRecords(since, limit));
  }
  if (method === "POST" && path === "/v2/records") {
    const body = await readJson<{ records?: unknown }>(request, 32 * 1024 * 1024);
    if (!Array.isArray(body.records)) throw new HttpError(400, "bad_request", "records is required");
    if (body.records.length > RECORD_LIMITS.perPut) throw new HttpError(400, "rejected", "Too many records in one put");
    const records = body.records.map((r: any) => ({ id: String(r?.id ?? ""), stamp: String(r?.stamp ?? ""), data: typeof r?.data === "string" ? r.data : "" } as SyncRecord));
    return json(await account.putRecords(deviceId, records));
  }
  if (method === "POST" && path === "/v1/invite/start") {
    const code = pairCode();
    const { expiresAt } = await env.ACCOUNT.getByName("invite:" + code).inviteStart(userId + ":" + deviceId);
    return json({ code, expiresAt });
  }
  const invite = /^\/v1\/invite\/([0-9A-Z]{8})$/.exec(path);
  if (invite) {
    const object = env.ACCOUNT.getByName("invite:" + invite[1]);
    const owner = userId + ":" + deviceId;
    if (method === "DELETE") return json({ ok: await object.inviteCancel(owner) });
    if (method === "GET") {
      const info = await object.inviteInfo(owner);
      if (!info) throw new HttpError(404, "no_invite", "That invitation expired.");
      return json(info);
    }
  }
  const pair = /^\/v1\/pair\/([0-9A-Z]{8})$/.exec(path);
  if (method === "GET" && pair) {
    const info = await env.ACCOUNT.getByName("pair:" + pair[1]).pairInfo();
    if (!info) throw new HttpError(404, "no_pairing", "That code has expired or doesn't exist. Show a new one on the TV.");
    return json(info);
  }
  const approve = /^\/v1\/pair\/([0-9A-Z]{8})\/approve$/.exec(path);
  if (method === "POST" && approve) {
    const body = await readJson<{ phoneKey?: unknown; sealedKey?: unknown }>(request, 16 * 1024);
    if (typeof body.phoneKey !== "string" || typeof body.sealedKey !== "string") throw new HttpError(400, "bad_request", "phoneKey and sealedKey are required");
    const pairing = env.ACCOUNT.getByName("pair:" + approve[1]);
    const info = await pairing.pairInfo();
    if (!info) throw new HttpError(404, "no_pairing", "That code has expired. Show a new one on the TV.");
    const me = await account.me() as { user: { id: string; email: string; name?: string } };
    let session;
    try { session = await account.createSession(me.user, info.device); }
    catch (e) { throw new HttpError(409, "device_limit", e instanceof Error ? e.message : "Too many devices"); }
    const ok = await pairing.pairApprove({ ...session, user: me.user, phoneKey: body.phoneKey, sealedKey: body.sealedKey });
    if (!ok) { await account.removeDevice(session.deviceId); throw new HttpError(409, "no_pairing", "That code was just used or expired."); }
    return json({ ok: true, deviceId: session.deviceId });
  }
  const device = /^\/v1\/devices\/([0-9a-f-]{36})$/.exec(path);
  if (method === "DELETE" && device) {
    return (await account.removeDevice(device[1])) ? json({ ok: true }) : json({ error: "not_found" }, 404);
  }
  // Account files: sealed snapshots (the TMDB match table) written by a core, read by any device of the account.
  // Names are plain and per account; the contents are encrypted with the account key before upload.
  const blob = /^\/v1\/blobs\/([a-z0-9][a-z0-9._-]{0,127})$/.exec(path);
  if (blob || (method === "GET" && path === "/v1/blobs")) {
    if (!env.BLOBS) throw new HttpError(503, "no_storage", "File storage isn't set up on this server");
    if (!blob) {
      const listed = await env.BLOBS.list({ prefix: `${userId}/`, limit: 1000 });
      return json({ blobs: listed.objects.map((o) => ({ name: o.key.slice(userId.length + 1), bytes: o.size, uploaded: o.uploaded.getTime() })) });
    }
    const key = `${userId}/${blob[1]}`;
    if (method === "GET") {
      const obj = await env.BLOBS.get(key);
      if (!obj) throw new HttpError(404, "not_found", "No such file");
      return new Response(obj.body, { headers: { "content-type": "application/octet-stream", "content-length": String(obj.size) } });
    }
    if (method === "PUT") {
      const size = Number(request.headers.get("content-length") ?? NaN);
      if (!Number.isFinite(size) || size <= 0 || size > BLOB_MAX) throw new HttpError(413, "too_large", `Files must be under ${BLOB_MAX / 1e6} MB`);
      const listed = await env.BLOBS.list({ prefix: `${userId}/`, limit: 1000 });
      if (!listed.objects.some((o) => o.key === key) && listed.objects.length >= BLOB_COUNT) throw new HttpError(400, "rejected", "Too many files in this account");
      await env.BLOBS.put(key, request.body, { customMetadata: { device: deviceId } });
      return json({ ok: true, now: Date.now() });
    }
    if (method === "DELETE") { await env.BLOBS.delete(key); return json({ ok: true }); }
  }
  if (method === "DELETE" && path === "/v1/account") {
    await deleteAccountEverywhere(env, userId);
    return json({ ok: true });
  }
  throw new HttpError(404, "not_found", "No such endpoint");
}

// ---- Limits per address ----
// Cloudflare counts these per location and roughly, so they only slow floods down; the strict limit on password
// guesses is the count kept with the account (see login). A home's devices share one address, and a TV showing a
// code asks for the answer every 2 to 5 seconds, so that one is far higher (see ratelimits in wrangler.jsonc).

type Limit = "AUTH_LIMIT" | "PAIR_LIMIT" | "POLL_LIMIT";

function limitFor(path: string): Limit | null {
  if (["/v1/auth/login", "/v1/auth/google", "/v1/auth/signup-request", "/v1/auth/signup", "/v1/auth/reset-request", "/v1/auth/reset"].includes(path)) return "AUTH_LIMIT";
  if (path === "/v1/pair/start" || /^\/v1\/invite\/[^/]+\/claim$/.test(path)) return "PAIR_LIMIT";
  if (/^\/v1\/pair\/[^/]+\/take$/.test(path)) return "POLL_LIMIT";
  return null;
}

async function limited(request: Request, limiter: RateLimit | undefined, path: string) {
  const ip = request.headers.get("CF-Connecting-IP");
  if (!limiter || !ip) return;
  // Counted per endpoint, whatever code is in the path: a new code each time mustn't start a new count.
  const { success } = await limiter.limit({ key: `${path.replace(/\/[0-9A-Z]{8}\//, "/")}|${network(ip)}` });
  if (!success) throw new HttpError(429, "slow_down", "Too many tries from this network. Wait a minute and try again.");
}

/** An IPv4 address, or the /64 an IPv6 one is in (one home or server holds a whole /64). */
export function network(ip: string): string {
  if (!ip.includes(":")) return ip;
  const [head, tail] = ip.toLowerCase().split("::");
  const front = head ? head.split(":") : [];
  const back = tail ? tail.split(":") : [];
  const groups = tail === undefined ? front : [...front, ...Array(Math.max(0, 8 - front.length - back.length)).fill("0"), ...back];
  return groups.slice(0, 4).map((g) => g.replace(/^0+(?=.)/, "")).join(":") + "::/64";
}

const BLOB_MAX = 100 * 1024 * 1024;
const BLOB_COUNT = 200;

async function signIn(request: Request, env: Env): Promise<Response> {
  const body = await readJson<{ idToken?: unknown; device?: { name?: unknown; kind?: unknown } }>(request, 16 * 1024);
  if (typeof body.idToken !== "string") throw new HttpError(400, "bad_request", "idToken is required");
  const identity = await identify(body.idToken, env);
  const email = identity.email.trim().toLowerCase();
  const db = env.DB;
  let user = await db.prepare("SELECT id, email, name FROM users WHERE google_sub = ?").bind(identity.sub)
    .first<{ id: string; email: string; name: string | null }>();
  if (!user) {
    // Never a second account for an address, and never joined to the one there by itself: that one's owner signs in
    // with their password. One statement, so two sign-ins at once can't both make one.
    const id = crypto.randomUUID();
    const made = await db.prepare("INSERT INTO users (id, google_sub, email, name, created_at) SELECT ?1, ?2, ?3, ?4, ?5 "
      + "WHERE NOT EXISTS (SELECT 1 FROM users WHERE email = ?3 OR google_sub = ?2)")
      .bind(id, identity.sub, email, identity.name ?? null, Date.now()).run();
    user = made.meta.changes ? { id, email, name: identity.name ?? null }
      : await db.prepare("SELECT id, email, name FROM users WHERE google_sub = ?").bind(identity.sub).first<{ id: string; email: string; name: string | null }>();
    if (!user) throw new HttpError(409, "exists", "There's already an account for this email. Sign in with its password instead.");
  }
  const name = typeof body.device?.name === "string" && body.device.name.trim() ? body.device.name.trim() : "Device";
  const kind = typeof body.device?.kind === "string" ? body.device.kind : "phone";
  const profile = { id: user.id, email: user.email, name: user.name ?? undefined };
  let session;
  try {
    session = await env.ACCOUNT.getByName(user.id).createSession(profile, { name, kind });
  } catch (e) {
    throw new HttpError(409, "device_limit", e instanceof Error ? e.message : "Too many devices");
  }
  return json({ ...session, user: profile });
}

// ---- Email + password ----
// The device sends a login key derived from the password, never the password itself; the same derivation also
// gives the device the key that unlocks its encrypted data, which the server never receives.

interface PasswordBody { email?: unknown; loginKey?: unknown; device?: { name?: unknown; kind?: unknown } }
const EMAIL = /^[^\s@]{1,64}@[^\s@]{1,190}\.[^\s@]{2,}$/;
const LOGIN_KEY = /^[A-Za-z0-9+/=_-]{40,100}$/;
const MAX_FAILURES = 10;
const LOCK_MS = 15 * 60_000;

async function readPasswordBody(request: Request) {
  const body = await readJson<PasswordBody>(request, 8 * 1024);
  const email = typeof body.email === "string" ? body.email.trim().toLowerCase() : "";
  if (!EMAIL.test(email)) throw new HttpError(400, "bad_email", "That doesn't look like an email address");
  if (typeof body.loginKey !== "string" || !LOGIN_KEY.test(body.loginKey)) throw new HttpError(400, "bad_request", "loginKey is required");
  return { email, loginKey: body.loginKey, device: body.device };
}

/** Older apps' "Create account": an account is only made by someone who can read the address's mail (see signup). */
function register(url: URL): Response {
  return json({ error: "verify_email", message: `To create an account, open ${url.host}/panel/ in a browser and choose Create account. We'll email you a link. Then sign in here.` }, 403);
}

async function login(request: Request, env: Env): Promise<Response> {
  const { email, loginKey, device } = await readPasswordBody(request);
  const db = env.DB;
  const user = await db.prepare("SELECT id, email, name, password_hash, password_salt FROM users WHERE email = ?")
    .bind(email).first<{ id: string; email: string; name: string | null; password_hash: string | null; password_salt: string | null }>();
  // The same answer for an unknown email and a wrong password.
  const wrong = new HttpError(401, "wrong_password", "Wrong email or password");
  if (!user || !user.password_hash || !user.password_salt) {
    await hashLoginKey(loginKey); // Same time as a real check.
    throw wrong;
  }
  // The try is counted before the password is checked, in one statement: tries sent at once each take their own
  // count, and the last one allowed sets the lock. After a lock has run out the count starts again.
  const now = Date.now();
  const tries = "CASE WHEN locked_until > 0 THEN 1 ELSE failed_logins + 1 END";
  const counted = await db.prepare(`UPDATE users SET failed_logins = ${tries}, locked_until = CASE WHEN ${tries} >= ?1 THEN ?2 ELSE 0 END `
    + "WHERE id = ?3 AND locked_until <= ?4 RETURNING failed_logins").bind(MAX_FAILURES, now + LOCK_MS, user.id, now).first();
  if (!counted) throw new HttpError(429, "locked", "Too many wrong attempts. Try again in 15 minutes.");
  const { hash } = await hashLoginKey(loginKey, user.password_salt);
  if (!sameHex(hash, user.password_hash)) throw wrong;
  await db.prepare("UPDATE users SET failed_logins = 0, locked_until = 0 WHERE id = ?").bind(user.id).run();
  return session(env, { id: user.id, email: user.email, name: user.name ?? undefined }, device);
}

/**
 * Password reset for a forgotten password. The link carries `rst1.<user id>.<secret>`; only the secret's hash is
 * held (in the account's object, for an hour, once). Spending it signs every device out; the new password's login
 * key is derived by the device from the new password exactly as at sign-up. The vault is untouched: it stays
 * sealed to the recovery code, which is how a reset device re-opens the account's data.
 */
/**
 * Email-verified sign-up, step 1: if the address may create an account (invited, or SIGNUP_OPEN=1) and has no
 * account yet, mail a one-time link. The answer is always ok, so the endpoint reveals neither whether the
 * account exists nor whether the address is invited.
 */
async function signupRequest(request: Request, env: Env): Promise<Response> {
  const body = await readJson<{ email?: unknown }>(request, 8 * 1024);
  const email = typeof body.email === "string" ? body.email.trim().toLowerCase() : "";
  if (!EMAIL.test(email)) throw new HttpError(400, "bad_email", "That doesn't look like an email address");
  const db = env.DB;
  const existing = await db.prepare("SELECT id FROM users WHERE email = ?").bind(email).first();
  if (existing) {
    await hashLoginKey(randomToken(16)); // Same time as a real issue.
    return json({ ok: true });
  }
  const recent = await db.prepare("SELECT created_at FROM signup_tokens WHERE email = ?").bind(email).first<{ created_at: number }>();
  if (recent && Date.now() - recent.created_at < 60_000) return json({ ok: true });
  const secret = randomToken(32);
  await db.prepare("INSERT INTO signup_tokens (email, token_hash, expires_at, created_at) VALUES (?, ?, ?, ?) "
    + "ON CONFLICT(email) DO UPDATE SET token_hash = excluded.token_hash, expires_at = excluded.expires_at, created_at = excluded.created_at")
    .bind(email, await sha256(secret), Date.now() + 60 * 60_000, Date.now()).run();
  try {
    await deliverSignup(env, new URL(request.url).origin, email, secret);
  } catch (e) {
    console.error("signup mail failed", e);
  }
  return json({ ok: true });
}

/**
 * Sign-up, step 2: spend the emailed link (by email + secret) and create the account with the password's login
 * key. The account is made and the link spent together, so a link used twice at once makes one account.
 */
async function signup(request: Request, env: Env): Promise<Response> {
  const body = await readJson<{ email?: unknown; token?: unknown; loginKey?: unknown; device?: { name?: unknown; kind?: unknown } }>(request, 8 * 1024);
  const email = typeof body.email === "string" ? body.email.trim().toLowerCase() : "";
  if (!EMAIL.test(email)) throw new HttpError(400, "bad_email", "That doesn't look like an email address");
  if (typeof body.token !== "string" || typeof body.loginKey !== "string" || !LOGIN_KEY.test(body.loginKey)) {
    throw new HttpError(400, "bad_request", "token and loginKey are required");
  }
  const db = env.DB;
  const row = await db.prepare("SELECT token_hash, expires_at FROM signup_tokens WHERE email = ?").bind(email)
    .first<{ token_hash: string; expires_at: number }>();
  if (!row || row.expires_at <= Date.now() || row.token_hash !== await sha256(body.token)) {
    await hashLoginKey(body.loginKey);
    throw new HttpError(400, "signup_invalid", "That verification link is invalid or expired");
  }
  const { hash, salt } = await hashLoginKey(body.loginKey);
  const id = crypto.randomUUID();
  const [made] = await db.batch([
    db.prepare("INSERT INTO users (id, email, created_at, password_hash, password_salt) SELECT ?1, ?2, ?3, ?4, ?5 "
      + "WHERE NOT EXISTS (SELECT 1 FROM users WHERE email = ?2) AND EXISTS (SELECT 1 FROM signup_tokens WHERE email = ?2 AND token_hash = ?6)")
      .bind(id, email, Date.now(), hash, salt, row.token_hash),
    db.prepare("DELETE FROM signup_tokens WHERE email = ? AND token_hash = ?").bind(email, row.token_hash),
  ]);
  if (!made.meta.changes) throw new HttpError(409, "exists", "There's already an account for this email: sign in instead");
  return session(env, { id, email }, body.device);
}

async function resetRequest(request: Request, env: Env): Promise<Response> {
  const body = await readJson<{ email?: unknown }>(request, 8 * 1024);
  const email = typeof body.email === "string" ? body.email.trim().toLowerCase() : "";
  if (!EMAIL.test(email)) throw new HttpError(400, "bad_email", "That doesn't look like an email address");
  const user = await env.DB.prepare("SELECT id, password_hash FROM users WHERE email = ?").bind(email)
    .first<{ id: string; password_hash: string | null }>();
  if (!user?.password_hash) {
    await hashLoginKey(randomToken(16)); // Same time as a real issue: the answer never reveals whether the account exists.
    return json({ ok: true });
  }
  const secret = randomToken(32);
  const issued = await env.ACCOUNT.getByName(user.id).requestReset(await sha256(secret));
  if (issued) {
    const token = `rst1.${user.id}.${secret}`;
    try {
      await deliverReset(env, new URL(request.url).origin, email, token);
    } catch (e) {
      console.error("reset mail failed", e);
    }
  }
  return json({ ok: true });
}

async function resetPassword(request: Request, env: Env): Promise<Response> {
  const body = await readJson<{ token?: unknown; loginKey?: unknown }>(request, 8 * 1024);
  const match = typeof body.token === "string" ? /^rst1\.([0-9a-f-]{36})\.([A-Za-z0-9_-]{20,100})$/.exec(body.token) : null;
  if (!match || typeof body.loginKey !== "string" || !LOGIN_KEY.test(body.loginKey)) {
    throw new HttpError(400, "bad_request", "token and loginKey are required");
  }
  const consumed = await env.ACCOUNT.getByName(match[1]).consumeReset(await sha256(match[2]));
  if (!consumed) {
    await hashLoginKey(body.loginKey);
    throw new HttpError(400, "reset_invalid", "That reset link is invalid or expired");
  }
  const { hash, salt } = await hashLoginKey(body.loginKey);
  const updated = await env.DB.prepare("UPDATE users SET password_hash = ?, password_salt = ?, failed_logins = 0, locked_until = 0 WHERE id = ? AND password_hash IS NOT NULL")
    .bind(hash, salt, match[1]).run();
  if (!updated.meta?.changes) throw new HttpError(400, "reset_invalid", "That reset link is invalid or expired");
  return json({ ok: true });
}

/** Emails the reset link (Resend when configured). Without mail set up, non-production logs the link for local testing. */
/** The From address for mail: MAIL_FROM with any display name stripped (Nightmail wants the bare address). */
function mailFrom(env: Env): string {
  const raw = (env.MAIL_FROM || "").trim();
  return raw.match(/<([^>]+)>/)?.[1] ?? (raw || "hello@jaskaran-singhs-op.nightmail.email");
}

/** Sends one email (Nightmail when configured, else Resend; non-production logs the whole text for local testing). */
async function sendMail(env: Env, to: string, subject: string, text: string) {
  if (env.NIGHTMAIL_API_KEY) {
    const send = (from: string) => fetch("https://nightmail.dev/v1/emails/send", {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${env.NIGHTMAIL_API_KEY}`, "Idempotency-Key": crypto.randomUUID() },
      body: JSON.stringify({ from, to, subject, text }),
    });
    let r = await send(mailFrom(env));
    if (r.status === 409) {
      // Our own domain verified since the built-in sender was configured: retry from its address.
      const body = await r.clone().json().catch(() => null) as any;
      const suggested = body?.error?.details?.[0]?.suggestedFrom;
      if (typeof suggested === "string" && suggested) r = await send(suggested);
    }
    if (!r.ok) console.error("mail failed", subject, r.status, await r.text().catch(() => ""));
    return;
  }
  if (env.RESEND_API_KEY) {
    const r = await fetch("https://api.resend.com/emails", {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${env.RESEND_API_KEY}` },
      body: JSON.stringify({ from: env.MAIL_FROM || "jaskTV <noreply@jasktv.app>", to: [to], subject, text }),
    });
    if (!r.ok) console.error("mail failed", subject, r.status, await r.text().catch(() => ""));
    return;
  }
  if (env.ENVIRONMENT !== "production") {
    console.log(`[mail] ${to} (${subject}): ${text}`);
    return;
  }
  console.error(`No mail delivery configured (${subject} to ${to}; set RESEND_API_KEY)`);
}

async function deliverReset(env: Env, origin: string, email: string, token: string) {
  const link = `${origin}/panel/reset/${token}`;
  await sendMail(env, email, "Reset your jaskTV password",
    `Reset your jaskTV password:\n\n${link}\n\nThis link expires in an hour and can be used once. If you didn't ask for it, ignore this email — nothing changes without it.\n\njaskTV`);
}

async function deliverSignup(env: Env, origin: string, email: string, secret: string) {
  const link = `${origin}/panel/signup/${secret}`;
  await sendMail(env, email, "Verify your email for jaskTV",
    `Welcome to jaskTV.\n\nVerify your email and finish creating your account:\n\n${link}\n\nThis link expires in an hour and can be used once. If you didn't ask for it, ignore this email — no account is created until you set a password with it.\n\njaskTV`);
}

/** Codes: 8 characters without look-alikes (no 0/O, 1/I/L). */
const CODE_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
function pairCode(): string {
  const b = crypto.getRandomValues(new Uint8Array(8));
  return Array.from(b, (x) => CODE_ALPHABET[x % CODE_ALPHABET.length]).join("");
}

async function pairStart(request: Request, env: Env): Promise<Response> {
  const body = await readJson<{ tvKey?: unknown; device?: { name?: unknown; kind?: unknown } }>(request, 8 * 1024);
  if (typeof body.tvKey !== "string" || body.tvKey.length < 40 || body.tvKey.length > 400) throw new HttpError(400, "bad_request", "tvKey is required");
  const name = typeof body.device?.name === "string" && body.device.name.trim() ? body.device.name.trim().slice(0, 60) : "TV";
  const kind = typeof body.device?.kind === "string" ? body.device.kind.slice(0, 16) : "tv";
  const code = pairCode();
  const secret = randomToken(24);
  const { expiresAt } = await env.ACCOUNT.getByName("pair:" + code).pairStart({ tvKey: body.tvKey, device: { name, kind }, secretHash: await sha256(secret) });
  return json({ code, secret, expiresAt });
}

async function pairTake(request: Request, env: Env, code: string): Promise<Response> {
  const body = await readJson<{ secret?: unknown }>(request, 1024);
  if (typeof body.secret !== "string") throw new HttpError(400, "bad_request", "secret is required");
  return json(await env.ACCOUNT.getByName("pair:" + code).pairTake(await sha256(body.secret)));
}

/** Lets Android open /pair links straight in the app (the legacy app and the Rune client, app.jasktv.rune). */
function assetLinks(env: Env): Response {
  const fingerprints = (env.ANDROID_CERTS ?? "").split(",").map((s) => s.trim()).filter(Boolean);
  return json(["app.jasktv", "app.jasktv.debug", "app.jasktv.rune"].map((pkg) => ({
    relation: ["delegate_permission/common.handle_all_urls"],
    target: { namespace: "android_app", package_name: pkg, sha256_cert_fingerprints: fingerprints },
  })));
}

/** A phone without the app (or a link opened in a browser): how to finish with the code. */
function pairPage(): Response {
  const html = `<!doctype html><meta name=viewport content="width=device-width"><title>jaskTV</title>
<body style="font:18px system-ui;background:#111;color:#eee;padding:24px">
<h2>Sign in your TV</h2><p>Open jaskTV on your phone, go to Settings → Account → <b>Sign in a TV</b>, and enter:</p>
<p id=c style="font:700 32px monospace;letter-spacing:4px"></p>
<script>document.getElementById("c").textContent=(new URLSearchParams(location.hash.slice(1)).get("c")||"the code on the TV")</script>`;
  return new Response(html, { headers: { "content-type": "text/html; charset=utf-8" } });
}

/** Deletes everything an account holds: its files, its whole Durable Object, its directory rows. */
async function deleteAccountEverywhere(env: Env, userId: string) {
  if (env.BLOBS) for (;;) {
    const listed = await env.BLOBS.list({ prefix: `${userId}/`, limit: 1000 });
    if (listed.objects.length === 0) break;
    await env.BLOBS.delete(listed.objects.map((o) => o.key));
  }
  // The directory row first: a sign-in during the wipe would otherwise put a device back into the emptied object.
  await env.DB.prepare("DELETE FROM users WHERE id = ?").bind(userId).run();
  await env.ACCOUNT.getByName(userId).wipe();
}

// ---- Admin panel + API (operator only: ADMIN_TOKEN secret, never a user session) ----

async function adminApi(request: Request, env: Env, path: string): Promise<Response> {
  if (!env.ADMIN_TOKEN) throw new HttpError(503, "not_configured", "Admin isn't set up on this server (set the ADMIN_TOKEN secret)");
  const presented = (request.headers.get("Authorization") ?? "").replace(/^Bearer\s+/i, "");
  if (presented.length !== env.ADMIN_TOKEN.length || (await sha256(presented)) !== (await sha256(env.ADMIN_TOKEN))) {
    throw new HttpError(401, "unauthorized", "Admin token required");
  }
  const method = request.method;
  const url = new URL(request.url);
  const userMatch = /^\/v1\/admin\/users\/([0-9a-f-]{36})$/.exec(path);
  const revokeMatch = /^\/v1\/admin\/users\/([0-9a-f-]{36})\/signout$/.exec(path);
  if (method === "GET" && path === "/v1/admin/users") {
    const q = (url.searchParams.get("q") ?? "").trim().toLowerCase();
    const limit = Math.min(100, Math.max(1, Number(url.searchParams.get("limit") ?? 50) || 50));
    const cols = "id, email, name, created_at, google_sub, password_hash, failed_logins, locked_until";
    const rows = q
      ? await env.DB.prepare(`SELECT ${cols} FROM users WHERE email LIKE ? ORDER BY created_at DESC LIMIT ?`).bind(`%${q}%`, limit).all()
      : await env.DB.prepare(`SELECT ${cols} FROM users ORDER BY created_at DESC LIMIT ?`).bind(limit).all();
    return json({ users: (rows.results as any[]).map(adminUser) });
  }
  if (method === "GET" && userMatch) {
    const row = await env.DB.prepare("SELECT id, email, name, created_at, google_sub, password_hash, failed_logins, locked_until FROM users WHERE id = ?").bind(userMatch[1]).first<any>();
    if (!row) throw new HttpError(404, "not_found", "No such user");
    const info = await env.ACCOUNT.getByName(userMatch[1]).adminInfo() as { devices: unknown; vaultPresent: boolean; rev: number; seq: number; records: number; items: number; sessions: number };
    return json({ user: adminUser(row), devices: info.devices, vaultPresent: info.vaultPresent, rev: info.rev, seq: info.seq, records: info.records, items: info.items, sessions: info.sessions });
  }
  if (method === "POST" && revokeMatch) {
    await env.ACCOUNT.getByName(revokeMatch[1]).revokeSessions();
    return json({ ok: true });
  }
  const resetMatch = /^\/v1\/admin\/users\/([0-9a-f-]{36})\/reset-link$/.exec(path);
  if (method === "POST" && resetMatch) {
    const row = await env.DB.prepare("SELECT email, password_hash FROM users WHERE id = ?").bind(resetMatch[1]).first<{ email: string; password_hash: string | null }>();
    if (!row) throw new HttpError(404, "not_found", "No such user");
    if (!row.password_hash) throw new HttpError(400, "google_only", "That account signs in with Google; it has no password to reset");
    const secret = randomToken(32);
    const issued = await env.ACCOUNT.getByName(resetMatch[1]).requestReset(await sha256(secret));
    if (issued) {
      try {
        await deliverReset(env, new URL(request.url).origin, row.email, `rst1.${resetMatch[1]}.${secret}`);
      } catch (e) {
        console.error("reset mail failed", e);
      }
    }
    return json({ ok: true, sent: issued });
  }
  if (method === "DELETE" && userMatch) {
    const row = await env.DB.prepare("SELECT id FROM users WHERE id = ?").bind(userMatch[1]).first();
    if (!row) throw new HttpError(404, "not_found", "No such user");
    await deleteAccountEverywhere(env, userMatch[1]);
    return json({ ok: true });
  }
  throw new HttpError(404, "not_found", "No such admin endpoint");
}

function adminUser(r: any) {
  return {
    id: r.id, email: r.email, name: r.name ?? null, createdAt: r.created_at,
    google: r.google_sub != null, password: r.password_hash != null,
    failedLogins: r.failed_logins ?? 0, lockedUntil: r.locked_until ?? 0,
  };
}

/** The operator panel shell: no data in the page itself; everything loads with the admin token. */
function adminPage(): Response {
  const html = "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>"
    + "<title>jaskTV Admin</title><style>"
    + ":root{--bg:#0b0c0e;--panel:rgba(255,255,255,.055);--panel-2:rgba(255,255,255,.09);--line:rgba(255,255,255,.09);--ink:#f2f3f5;--ink-2:#a9adb5;--ink-3:#6f747d;--bad:#ee8b84;--radius:18px;color-scheme:dark}"
    + "*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:15px/1.45 system-ui,sans-serif;padding:24px;max-width:980px;margin:0 auto}"
    + "h1{font-size:20px}h2{font-size:13px;color:var(--ink-2);text-transform:uppercase;letter-spacing:.08em;margin:26px 4px 12px}"
    + ".card{background:var(--panel);border:1px solid var(--line);border-radius:var(--radius);padding:18px;margin-bottom:14px}"
    + "table{width:100%;border-collapse:collapse;font-size:13px}td,th{text-align:left;padding:6px 4px;border-top:1px solid var(--line)}th{color:var(--ink-3);font-weight:600}"
    + "input{background:rgba(0,0,0,.35);border:1px solid var(--line);color:var(--ink);border-radius:12px;padding:9px 12px;font:inherit}"
    + "button{background:var(--ink);color:#0b0c0e;border:0;border-radius:999px;padding:8px 14px;font:600 13px system-ui,sans-serif;cursor:pointer}"
    + "button.ghost{background:var(--panel-2);color:var(--ink);border:1px solid var(--line)}button.danger{background:transparent;color:var(--bad);border:1px solid rgba(238,139,132,.35)}"
    + ".row{display:flex;gap:8px;align-items:center;flex-wrap:wrap}.sub{color:var(--ink-2);font-size:13px;margin-top:6px}.err{color:var(--bad);font-size:13px;min-height:18px;margin-top:8px}"
    + "a{color:var(--ink)}tr[data-id]{cursor:pointer}tr[data-id]:hover td{background:rgba(255,255,255,.04)}"
    + "</style><h1>jaskTV Admin</h1>"
    + "<div class=card><div class=row><input id=tok type=password placeholder='Admin token' style='flex:1'><button id=saveTok>Use token</button></div><div id=msg class=err></div></div>"
    + "<div id=main hidden>"
    + "<h2>Users</h2><div class=card><div class=row><input id=q placeholder='Search email' style='flex:1'><button id=search>Search</button></div><div id=users></div></div>"
    + "<div id=detail></div>"
    + "</div>"
    + "<script>"
    + "const $=(id)=>document.getElementById(id);"
    + "const esc=(s)=>String(s??'').replace(/[&<>\"']/g,(ch)=>({'&':'&amp;','<':'&lt;','>':'&gt;','\"':'&quot;',\"'\":'&#39;'}[ch]));"
    + "const tok=()=>localStorage.getItem('jasktv-admin-token')||'';"
    + "const fmt=(ms)=>ms?new Date(ms).toLocaleString():'—';"
    + "async function api(path,opts){const r=await fetch(path,Object.assign({headers:{authorization:'Bearer '+tok()}},opts||{}));const d=await r.json().catch(()=>({}));if(!r.ok){const e=new Error(d.message||d.error||('HTTP '+r.status));e.status=r.status;throw e;}return d;}"
    + "function fail(e){$('msg').textContent=e.status===503?'Admin is not configured on this server (set the ADMIN_TOKEN secret).':(e.message||'Request failed.');}"
    + "async function loadUsers(){try{const q=$('q').value.trim();const d=await api('/v1/admin/users'+(q?'?q='+encodeURIComponent(q):''));$('msg').textContent='';$('users').innerHTML=d.users.length?'<div class=sub style=\"margin:8px 0\">Click a user for controls.</div><table><tr><th>Email</th><th>Name</th><th>Created</th><th>Sign-in</th><th>Failed</th></tr>'+d.users.map(u=>'<tr data-id=\"'+u.id+'\"><td>'+esc(u.email)+'</td><td>'+esc(u.name||'')+'</td><td>'+esc(fmt(u.createdAt))+'</td><td>'+esc([u.google?'Google':null,u.password?'Password':null].filter(Boolean).join(' + ')||'—')+'</td><td>'+esc(u.failedLogins)+(u.lockedUntil>Date.now()?' (locked)':'')+'</td></tr>').join('')+'</table>':'<div class=sub>No users found.</div>';document.querySelectorAll('#users tr[data-id]').forEach(tr=>tr.onclick=()=>openUser(tr.dataset.id));}catch(e){fail(e);}}"
    + "async function openUser(id){try{const d=await api('/v1/admin/users/'+id);const u=d.user;let h='<h2>User</h2><div class=card><div>'+esc(u.email)+(u.name?' ('+esc(u.name)+')':'')+'</div><div class=sub>Created '+esc(fmt(u.createdAt))+' · Vault '+(d.vaultPresent?'present':'absent')+' · Rev '+esc(d.rev)+' · '+esc(d.records)+' records · '+esc(d.items)+' items · '+esc(d.sessions)+' sessions</div>';h+='<table><tr><th>Device</th><th>Kind</th><th>Last seen</th></tr>'+d.devices.map(x=>'<tr><td>'+esc(x.name)+'</td><td>'+esc(x.kind)+'</td><td>'+esc(fmt(x.lastSeen))+'</td></tr>').join('')+'</table>';h+='<div class=row style=\"margin-top:12px\"><button class=ghost id=resetLink>Email password reset link</button><button class=ghost id=revokeAll>Sign out everywhere</button><button class=\"ghost danger\" id=delUser>Delete account</button></div></div>';$('detail').innerHTML=h;$('resetLink').onclick=async()=>{try{const r=await api('/v1/admin/users/'+id+'/reset-link',{method:'POST'});$('msg').textContent=r.sent?'Reset link emailed.':'A reset link was sent within the last minute.';}catch(e){fail(e);}};$('revokeAll').onclick=async()=>{try{await api('/v1/admin/users/'+id+'/signout',{method:'POST'});$('msg').textContent='Signed out everywhere.';}catch(e){fail(e);}};$('delUser').onclick=async()=>{if(!confirm('Delete this account and everything it holds?'))return;try{await api('/v1/admin/users/'+id,{method:'DELETE'});$('detail').innerHTML='';loadUsers();}catch(e){fail(e);}};}catch(e){fail(e);}}"
    + "$('saveTok').onclick=()=>{localStorage.setItem('jasktv-admin-token',$('tok').value.trim());$('main').hidden=false;loadUsers();};"
    + "$('search').onclick=loadUsers;"
    + "$('q').addEventListener('keydown',(e)=>{if(e.key==='Enter')loadUsers();});"
    + "if(tok()){$('tok').value=tok();$('main').hidden=false;loadUsers();}"
    + "</script>";
  return new Response(html, { headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" } });
}

async function session(env: Env, profile: { id: string; email: string; name?: string }, device?: { name?: unknown; kind?: unknown }) {
  const name = typeof device?.name === "string" && device.name.trim() ? device.name.trim() : "Device";
  const kind = typeof device?.kind === "string" ? device.kind : "phone";
  try {
    return json(Object.assign({ user: profile }, await env.ACCOUNT.getByName(profile.id).createSession(profile, { name, kind })));
  } catch (e) {
    throw new HttpError(409, "device_limit", e instanceof Error ? e.message : "Too many devices");
  }
}

async function identify(idToken: string, env: Env): Promise<GoogleIdentity> {
  // Local development and tests only: "dev:<sub>:<email>". DEV_AUTH is never set on a deployed Worker.
  if (env.DEV_AUTH === "1" && env.ENVIRONMENT === "local" && idToken.startsWith("dev:")) {
    const [, sub, email] = idToken.split(":");
    if (!sub || !email) throw new AuthError("Bad dev token");
    return { sub, email, name: "Dev " + sub };
  }
  const audiences = env.GOOGLE_CLIENT_IDS.split(",").map((s) => s.trim()).filter(Boolean);
  if (audiences.length === 0) throw new HttpError(503, "not_configured", "Google sign-in isn't set up on this server yet");
  return verifyGoogleIdToken(idToken, audiences);
}

async function authenticate(request: Request, env: Env) {
  // A browser can't set headers on a WebSocket: the control panel offers its token as a subprotocol instead
  // ("jasktv", "jt1.…"), and the live connection answers with "jasktv".
  const offered = request.headers.get("Upgrade") === "websocket"
    ? (request.headers.get("Sec-WebSocket-Protocol") ?? "").split(",").map((p) => p.trim()).find((p) => p.startsWith("jt1.")) : undefined;
  const header = request.headers.get("Authorization") ?? (offered ? `Bearer ${offered}` : "");
  const match = /^Bearer jt1\.([0-9a-f-]{36})\.([A-Za-z0-9_-]{20,100})$/.exec(header);
  if (!match) throw new HttpError(401, "signed_out", "Sign in required");
  const [, userId, secret] = match;
  const account = env.ACCOUNT.getByName(userId);
  const deviceId = await account.authenticate(secret);
  if (!deviceId) throw new HttpError(401, "signed_out", "This device was signed out");
  return { userId, deviceId, account };
}

function parseItem(raw: unknown): IncomingItem {
  const it = raw as Record<string, unknown>;
  if (typeof it?.kind !== "string" || typeof it.id !== "string") throw new HttpError(400, "bad_request", "Item needs kind and id");
  return {
    kind: it.kind, id: it.id, baseRev: Number(it.baseRev ?? 0), updatedAt: Number(it.updatedAt ?? 0),
    deleted: it.deleted === true, data: typeof it.data === "string" ? it.data : null,
  };
}

/** The body as JSON, read no further than [maxBytes]. */
async function readJson<T>(request: Request, maxBytes: number): Promise<T> {
  const tooLarge = () => new HttpError(413, "too_large", "Request too large");
  if (Number(request.headers.get("content-length") ?? 0) > maxBytes) throw tooLarge();
  const decoder = new TextDecoder();
  let text = "", bytes = 0;
  if (request.body) {
    const reader = request.body.getReader();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      bytes += value.byteLength;
      if (bytes > maxBytes) { await reader.cancel().catch(() => {}); throw tooLarge(); }
      text += decoder.decode(value, { stream: true });
    }
  }
  text += decoder.decode();
  try { return JSON.parse(text) as T; } catch { throw new HttpError(400, "bad_request", "Invalid JSON"); }
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store" } });
}

class HttpError extends Error {
  readonly status: number;
  readonly code: string;
  constructor(status: number, code: string, message: string) { super(message); this.status = status; this.code = code; }
}
