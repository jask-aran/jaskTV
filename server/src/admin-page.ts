/**
 * The operator page at /admin: no data in the page itself. The admin token is swapped for an HttpOnly cookie
 * (/v1/admin/session) and never kept in the browser. Only this script runs here: the policy refuses any other.
 */
export function adminPage(): Response {
  const nonce = btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(18))));
  const html = `<!doctype html><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
<title>jaskTV Admin</title><style nonce="${nonce}">${STYLE}</style>
<h1>jaskTV Admin</h1>
<div class=card>
  <div class=row id=signIn><input id=tok type=password autocomplete=off placeholder="Admin token" class=grow><button id=useTok>Sign in</button></div>
  <div class=row id=signedIn hidden><button class=ghost id=signOut>Sign out</button></div>
  <div id=msg class=err></div>
</div>
<div id=main hidden>
  <h2>Users</h2><div class=card><div class=row><input id=q placeholder="Search email" class=grow><button id=search>Search</button></div><div id=users></div></div>
  <div id=detail></div>
</div>
<script nonce="${nonce}">${SCRIPT}</script>`;
  return new Response(html, { headers: {
    "content-type": "text/html; charset=utf-8", "cache-control": "no-store",
    "content-security-policy": `default-src 'none'; script-src 'nonce-${nonce}'; style-src 'nonce-${nonce}'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`,
    "x-content-type-options": "nosniff", "referrer-policy": "no-referrer", "x-frame-options": "DENY",
  } });
}

const STYLE = `
:root{--bg:#0b0c0e;--panel:rgba(255,255,255,.055);--panel-2:rgba(255,255,255,.09);--line:rgba(255,255,255,.09);--ink:#f2f3f5;--ink-2:#a9adb5;--ink-3:#6f747d;--bad:#ee8b84;--radius:18px;color-scheme:dark}
*{box-sizing:border-box}[hidden]{display:none!important}
body{background:var(--bg);color:var(--ink);font:15px/1.45 system-ui,sans-serif;padding:24px;max-width:980px;margin:0 auto}
h1{font-size:20px}h2{font-size:13px;color:var(--ink-2);text-transform:uppercase;letter-spacing:.08em;margin:26px 4px 12px}
.card{background:var(--panel);border:1px solid var(--line);border-radius:var(--radius);padding:18px;margin-bottom:14px}
table{width:100%;border-collapse:collapse;font-size:13px}td,th{text-align:left;padding:6px 4px;border-top:1px solid var(--line)}th{color:var(--ink-3);font-weight:600}
input{background:rgba(0,0,0,.35);border:1px solid var(--line);color:var(--ink);border-radius:12px;padding:9px 12px;font:inherit}
button{background:var(--ink);color:#0b0c0e;border:0;border-radius:999px;padding:8px 14px;font:600 13px system-ui,sans-serif;cursor:pointer}
button.ghost{background:var(--panel-2);color:var(--ink);border:1px solid var(--line)}button.danger{background:transparent;color:var(--bad);border:1px solid rgba(238,139,132,.35)}
.row{display:flex;gap:8px;align-items:center;flex-wrap:wrap}.grow{flex:1}.sub{color:var(--ink-2);font-size:13px;margin:8px 0}.actions{margin-top:12px}
.err{color:var(--bad);font-size:13px;min-height:18px;margin-top:8px}
tr[data-id]{cursor:pointer}tr[data-id]:hover td{background:rgba(255,255,255,.04)}
`;

// Plain JavaScript in a template string: no backslashes or template strings of its own.
const SCRIPT = `
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[ch]));
const fmt = (ms) => ms ? new Date(ms).toLocaleString() : '—';
try { localStorage.removeItem('jasktv-admin-token'); } catch { /* where the token used to be kept */ }

async function api(method, path, body) {
  const r = await fetch(path, { method, headers: body ? { 'content-type': 'application/json' } : {}, body: body ? JSON.stringify(body) : undefined });
  const d = await r.json().catch(() => ({}));
  if (!r.ok) { const e = new Error(d.message || d.error || ('HTTP ' + r.status)); e.status = r.status; throw e; }
  return d;
}
function show(on) { $('main').hidden = !on; $('signedIn').hidden = !on; $('signIn').hidden = on; }
function fail(e) {
  if (e.status === 401) { show(false); $('users').innerHTML = ''; $('detail').innerHTML = ''; }
  $('msg').textContent = e.status === 503 ? 'Admin is not configured on this server (set the ADMIN_TOKEN secret).' : (e.message || 'Request failed.');
}
const run = (work) => async () => { try { await work(); } catch (e) { fail(e); } };

async function loadUsers() {
  const q = $('q').value.trim();
  const d = await api('GET', '/v1/admin/users' + (q ? '?q=' + encodeURIComponent(q) : ''));
  show(true); $('msg').textContent = '';
  const row = (u) => '<tr data-id="' + esc(u.id) + '"><td>' + esc(u.email) + '</td><td>' + esc(u.name || '') + '</td><td>' + esc(fmt(u.createdAt)) + '</td><td>'
    + esc([u.google ? 'Google' : null, u.password ? 'Password' : null].filter(Boolean).join(' + ') || '—') + '</td><td>' + esc(u.failedLogins) + (u.lockedUntil > Date.now() ? ' (locked)' : '') + '</td></tr>';
  $('users').innerHTML = d.users.length
    ? '<div class=sub>Click a user for controls.</div><table><tr><th>Email</th><th>Name</th><th>Created</th><th>Sign-in</th><th>Failed</th></tr>' + d.users.map(row).join('') + '</table>'
    : '<div class=sub>No users found.</div>';
  document.querySelectorAll('#users tr[data-id]').forEach((tr) => { tr.onclick = run(() => openUser(tr.dataset.id)); });
}

async function openUser(id) {
  const path = '/v1/admin/users/' + id;
  const d = await api('GET', path);
  const u = d.user;
  $('detail').innerHTML = '<h2>User</h2><div class=card><div>' + esc(u.email) + (u.name ? ' (' + esc(u.name) + ')' : '') + '</div><div class=sub>Created ' + esc(fmt(u.createdAt))
    + ' · Vault ' + (d.vaultPresent ? 'present' : 'absent') + ' · Rev ' + esc(d.rev) + ' · ' + esc(d.records) + ' records · ' + esc(d.items) + ' items · ' + esc(d.sessions) + ' sessions</div>'
    + '<table><tr><th>Device</th><th>Kind</th><th>Last seen</th></tr>'
    + d.devices.map((x) => '<tr><td>' + esc(x.name) + '</td><td>' + esc(x.kind) + '</td><td>' + esc(fmt(x.lastSeen)) + '</td></tr>').join('') + '</table>'
    + '<div class="row actions"><button class=ghost id=resetLink>Email password reset link</button><button class=ghost id=revokeAll>Sign out everywhere</button><button class="ghost danger" id=delUser>Delete account</button></div></div>';
  $('resetLink').onclick = run(async () => {
    const r = await api('POST', path + '/reset-link');
    $('msg').textContent = r.sent ? 'Reset link emailed.' : 'A reset link was sent within the last minute.';
  });
  $('revokeAll').onclick = run(async () => { await api('POST', path + '/signout'); await openUser(id); $('msg').textContent = 'Signed out everywhere.'; });
  $('delUser').onclick = run(async () => {
    if (!confirm('Delete this account and everything it holds?')) return;
    await api('DELETE', path); $('detail').innerHTML = ''; await loadUsers();
  });
}

$('useTok').onclick = run(async () => {
  const token = $('tok').value.trim(); $('tok').value = '';
  await api('POST', '/v1/admin/session', { token }); await loadUsers();
});
$('tok').addEventListener('keydown', (e) => { if (e.key === 'Enter') $('useTok').click(); });
$('signOut').onclick = run(async () => { await api('DELETE', '/v1/admin/session'); $('users').innerHTML = ''; $('detail').innerHTML = ''; $('msg').textContent = ''; show(false); });
$('search').onclick = run(loadUsers);
$('q').addEventListener('keydown', (e) => { if (e.key === 'Enter') $('search').click(); });
loadUsers().catch((e) => { if (e.status !== 401) fail(e); });
`;
