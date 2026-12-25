//! Core on your jaskTV account. It signs in the way a TV does: it shows a code and QR code (console and setup
//! page), your phone approves, and the phone seals the account key to core. Then core keeps a record in your account
//! (kind "core"): its addresses, port, version, what it can do, and the access secret clients use with it. Every
//! signed-in jaskTV device reads that record through sync, so nobody types an address.
//!
//! What core keeps (its sign-in, the account key, its access secret) is in a state file beside the binary, readable
//! only by the account running core.

use jasktv_engine::account::{AccountClient, PushItem};
use jasktv_engine::crypto::{self, AccountKey, PairKey};
use jasktv_engine::records::{self, StampClock};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often one position goes to the account while it keeps changing (a title playing). Each account write is
/// pushed to every signed-in device, and the cores among them used to read the account back after each one, so a
/// position every 5 s cost the account server a dozen requests a minute. Nearby devices still get every save at
/// once over the LAN; the account gets the latest at most this often, and at once on pause or stop.
const POSITION_EVERY: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Default, Clone)]
struct Saved {
    /// Clients prove they may use core with this (sent as a path prefix or a Bearer header).
    access_secret: String,
    server: Option<String>,
    token: Option<String>,
    device_id: Option<String>,
    email: Option<String>,
    account_key: Option<String>,
    /// The old (sync v1) record's revision, kept only to remove it.
    record_rev: i64,
    /// This core's stamp tag for sync records (8 characters), made once.
    #[serde(default)]
    tag: String,
    /// Clients this core paired with locally (no account): only token hashes are kept.
    #[serde(default)]
    paired_clients: Vec<PairedClient>,
    /// The mesh key this device received when it paired to a server (embedded-client side).
    #[serde(default)]
    paired_mesh_key: Option<String>,
    /// Bumped whenever a paired client is revoked: the derived mesh key rotates with it.
    #[serde(default)]
    pair_epoch: u64,
}

/// One locally paired client (accountless first-connect; see Link::pair_exchange).
#[derive(Serialize, Deserialize, Default, Clone)]
struct PairedClient {
    id: String,
    name: String,
    kind: String,
    token_hash: String,
    created_at: i64,
}

/// A live pairing code: only its hash, its expiry, and how many wrong tries it has survived.
struct PairingCode {
    hash: String,
    expires_at: i64,
    attempts: u32,
}

/// One-way hash for pairing codes and client tokens (only hashes are ever stored).
fn hash_text(text: &str) -> String {
    crypto::pbkdf2(text, b"jasktv-pair-hash", 1000).iter().map(|b| format!("{b:02x}")).collect()
}

/// The LAN mesh key for a pairing epoch, derived from the server's access secret: every device
/// paired to that server receives this same key at pairing, so paired devices mesh with the
/// server and each other without an account. Revoking a client bumps the epoch, rotating it.
fn mesh_key_for(secret: &str, epoch: u64) -> AccountKey {
    crypto::pbkdf2(secret, format!("jasktv-lan-mesh-v1:{epoch}").as_bytes(), 1000)
}

/// An 8-character pairing code without look-alikes (no 0/O, 1/I/L): short to read aloud or type.
fn pair_code() -> String {
    const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
    crypto::random_secret(16).bytes().take(8).map(|b| ALPHABET[(b % 31) as usize] as char).collect()
}

/// What core holds of the account's synced data (read-only copies of the app's collections).
#[derive(Default)]
pub struct Synced {
    /// "pl": playlists, by uid (the app's `SyncedSource`, credentials included).
    pub playlists: std::collections::BTreeMap<String, serde_json::Value>,
    /// "st": settings, by name ("tmdbKey", "stremioAddons", …).
    pub settings: std::collections::BTreeMap<String, serde_json::Value>,
    /// "wp": where each profile is in each provider film and episode ("<profile>|movie|<playlist>|<id>": {p, d, t}).
    pub positions: std::collections::BTreeMap<String, serde_json::Value>,
    /// Local progress awaiting acknowledgement by the account server.
    pending_positions: std::collections::BTreeMap<String, serde_json::Value>,
    /// Records written while signed out, waiting to seed the account on sign-in: (collection, key) -> value
    /// (None: removed). Playlists and settings entered locally live here until the account has them.
    pub pending: std::collections::BTreeMap<(String, String), Option<serde_json::Value>>,
    seq: i64,
    stamps: std::collections::HashMap<(String, String), String>,
    /// Core's own record as last written or read back (to write only on change).
    core_record: Option<serde_json::Value>,
    /// Commands for this core (collection "cmd", key "<core id>/<command id>") not yet done: (key, value).
    pub commands: Vec<(String, serde_json::Value)>,
    /// The account-wide records core acts on: "lease" (who builds the match table), "snap" (its snapshots in the
    /// account's files) and other cores' "core" records (to copy from the builder directly).
    pub shared: std::collections::HashMap<(String, String), serde_json::Value>,
}

/// What the setup page and console show.
#[derive(Clone)]
pub enum Status {
    /// No account server configured: core works by its address and secret alone.
    Standalone,
    Pairing { code: String, link: String, fingerprint: String },
    Waiting(String),
    SignedIn { email: String },
}

/// One account record, with all routes to the same server. Never serialise its credentials.
pub(crate) struct ServerRecord {
    pub name: String,
    pub helper: bool,
    pub secret: String,
    pub near: Vec<String>,
    pub far: Vec<String>,
}

pub struct Link {
    path: PathBuf,
    saved: Mutex<Saved>,
    status: Mutex<Status>,
    client: Option<AccountClient>,
    port: u16,
    synced: Mutex<Synced>,
    cache_write: Mutex<()>,
    clock: Mutex<Option<StampClock>>,
    /// "full" or "helper" (see Config::role), and the addresses devices should use (empty: this machine's LAN address).
    role: String,
    advertise: Vec<String>,
    public_url: Mutex<String>,
    /// Core inside an app (the desktop client): it joins the account as that device ("desktop") and only reads it,
    /// never writing a server record, so no other device takes it for a jaskTV server.
    in_app: std::sync::atomic::AtomicBool,
    /// When each position last went to the account (see [POSITION_EVERY]).
    positions_sent: Mutex<std::collections::HashMap<String, Instant>>,
    /// The live pairing code, if one is showing (in memory only: a restart forgets it, by design).
    pairing: Mutex<Option<PairingCode>>,
    /// Sends positions held back by [POSITION_EVERY] once they're due (started on the first one held back).
    position_flusher: std::sync::Once,
}

impl Link {
    pub fn set_in_app(&self) { self.in_app.store(true, std::sync::atomic::Ordering::SeqCst); }
    pub fn in_app(&self) -> bool { self.in_app.load(std::sync::atomic::Ordering::SeqCst) }
    pub fn name(&self) -> String {
        if self.in_app() { device_name().replacen("jaskTV server", "jaskTV", 1) } else { device_name() }
    }

    fn device_kind(&self) -> &'static str { if self.in_app() { "desktop" } else { "core" } }

    pub fn load(path: PathBuf, account_server: &str, port: u16, role: &str, advertise: Vec<String>) -> Arc<Link> {
        let mut saved: Saved = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let fresh = saved.access_secret.is_empty();
        if fresh { saved.access_secret = crypto::random_secret(24); }
        let client = (!account_server.is_empty()).then(|| AccountClient::new(account_server));
        // A different server than the one core signed in to: start over there.
        if let (Some(c), Some(s)) = (&client, &saved.server) {
            if c.base() != s { saved = Saved { access_secret: saved.access_secret, ..Default::default() }; }
        }
        let status = match (&client, &saved.email) {
            (None, _) => Status::Standalone,
            (Some(_), Some(email)) if saved.token.is_some() => Status::SignedIn { email: email.clone() },
            _ => Status::Waiting("Starting sign-in…".into()),
        };
        let fresh = fresh || saved.tag.is_empty();
        if saved.tag.is_empty() { saved.tag = crypto::random_secret(6); } // 6 bytes → 8 base64url characters
        let clock = StampClock::new(&saved.tag);
        let link = Arc::new(Link { path, saved: Mutex::new(saved), status: Mutex::new(status), client, port,
            synced: Mutex::new(Synced::default()), cache_write: Mutex::new(()), clock: Mutex::new(Some(clock)), role: role.to_string(), advertise, public_url: Mutex::new(String::new()), in_app: Default::default(),
            positions_sent: Mutex::new(Default::default()), position_flusher: std::sync::Once::new(), pairing: Mutex::new(None) });
        if fresh { link.save(); }
        link.load_synced();
        link
    }

    /// The account's playlists, settings and account-wide records as last read, kept beside the state file (with
    /// the same owner-only access: playlists hold credentials), so a start has them at once instead of after the
    /// account catches up.
    fn synced_path(&self) -> PathBuf { self.path.with_file_name("synced.json") }

    fn load_synced(&self) {
        let Ok(text) = std::fs::read_to_string(self.synced_path()) else { return };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return };
        let mut s = self.synced.lock().unwrap();
        let map = |k: &str| v[k].as_object().map(|o| o.iter().map(|(a, b)| (a.clone(), b.clone())).collect()).unwrap_or_default();
        s.playlists = map("pl");
        s.settings = map("st");
        s.positions = map("wp");
        s.pending_positions = map("pendingWp");
        for r in v["shared"].as_array().into_iter().flatten() {
            if let (Some(c), Some(k)) = (r[0].as_str(), r[1].as_str()) { s.shared.insert((c.to_string(), k.to_string()), r[2].clone()); }
        }
        for r in v["pending"].as_array().into_iter().flatten() {
            if let (Some(c), Some(k)) = (r[0].as_str(), r[1].as_str()) {
                let val = if r[2].is_null() { None } else { Some(r[2].clone()) };
                s.pending.insert((c.to_string(), k.to_string()), val);
            }
        }
    }

    fn save_synced(&self) {
        let _write = self.cache_write.lock().unwrap();
        let v = {
            let s = self.synced.lock().unwrap();
            json!({ "pl": s.playlists, "st": s.settings, "wp": s.positions, "pendingWp": s.pending_positions,
                "pending": s.pending.iter().map(|((c, k), v)| json!([c, k, v])).collect::<Vec<_>>(),
                "shared": s.shared.iter().map(|((c, k), v)| json!([c, k, v])).collect::<Vec<_>>() })
        };
        let text = v.to_string();
        if std::fs::read_to_string(self.synced_path()).is_ok_and(|old| old == text) { return; }
        let tmp = self.synced_path().with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() { restrict(&tmp); let _ = std::fs::rename(&tmp, self.synced_path()); }
    }

    pub fn access_secret(&self) -> String { self.saved.lock().unwrap().access_secret.clone() }

    /// A new access secret: every device picks it up from core's record; old links stop working.
    pub fn new_secret(&self) {
        self.saved.lock().unwrap().access_secret = crypto::random_secret(24);
        self.save();
    }

    /// The account's playlists and settings as core last read them.
    pub fn synced<R>(&self, f: impl FnOnce(&Synced) -> R) -> R { f(&self.synced.lock().unwrap()) }
    pub fn status(&self) -> Status { self.status.lock().unwrap().clone() }
    fn set_status(&self, s: Status) { *self.status.lock().unwrap() = s; }

    fn save(&self) {
        let text = serde_json::to_string_pretty(&*self.saved.lock().unwrap()).expect("state serialises");
        let tmp = self.path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            restrict(&tmp);
            let _ = std::fs::rename(&tmp, &self.path);
        } else {
            eprintln!("jasktv-core: can't write {}", self.path.display());
        }
    }

    /// Signs in with email and password (no phone needed): core gets its own session as a "core" device and the
    /// account key from the vault's password copy. The password itself is never stored.
    pub fn login(&self, email: &str, password: &str) -> Result<String, String> {
        let client = self.client.as_ref().ok_or("account_server isn't set in core's config")?;
        let keys = crypto::password_keys(email, password);
        let signed = client.login(email, &keys.login_key, &self.name(), self.device_kind()).map_err(|e| e.to_string())?;
        let me = client.me(&signed.token).map_err(|e| e.to_string())?;
        let unlocked = me["vault"].as_str().and_then(crypto::vault_password_part)
            .and_then(|part| crypto::unwrap_with_key(part, &keys.wrap_key));
        let Some(account_key) = unlocked else {
            let _ = client.sign_out(&signed.token);
            return Err("signed in, but the password doesn't unlock the account's synced data (the vault has no password copy); \
                sign core in from your phone instead".into());
        };
        {
            let mut s = self.saved.lock().unwrap();
            s.server = Some(client.base().to_string());
            s.token = Some(signed.token);
            s.device_id = Some(signed.device_id);
            s.email = Some(signed.user.email.clone());
            s.account_key = Some(crypto::key_to_text(&account_key));
            s.record_rev = 0;
        }
        self.save();
        self.set_status(Status::SignedIn { email: signed.user.email.clone() });
        self.publish(client).map_err(|e| format!("signed in, but couldn't write core's record: {e}"))?;
        // What was entered and watched while signed out seeds the account now (publish caught up first).
        self.flush_pending();
        Ok(signed.user.email)
    }

    /// Removes core's record and ends its session (it leaves the device list), and forgets the account key.
    pub fn logout(&self) -> Result<(), String> {
        let (token, id, rev) = {
            let s = self.saved.lock().unwrap();
            (s.token.clone().ok_or("core isn't signed in")?, s.device_id.clone(), s.record_rev)
        };
        let client = self.client.as_ref().ok_or("account_server isn't set in core's config")?;
        if let Some(id) = id {
            let key = self.saved.lock().unwrap().account_key.as_deref().and_then(crypto::key_from_text);
            if let (Some(key), Some(clock)) = (key, self.clock.lock().unwrap().as_ref()) {
                let _ = client.records_pull(&token, i64::MAX - 1, 1).map(|p| clock.observe_server(p.now));
                if let Err(e) = client.records_put(&token, &[records::seal(&key, "core", &id, &clock.next(), None)]) {
                    eprintln!("jasktv-core: couldn't remove its record: {e}");
                }
            }
            if rev > 0 {
                let gone = PushItem { kind: "core".into(), id, base_rev: rev, updated_at: now_ms(), deleted: true, data: None };
                let _ = client.push(&token, vec![gone]);
            }
        }
        let result = client.sign_out(&token).map(|_| ()).map_err(|e| e.to_string());
        { let mut s = self.saved.lock().unwrap(); *s = Saved { access_secret: crypto::random_secret(24), tag: s.tag.clone(), ..Default::default() }; }
        self.save();
        // Signing in is optional: playlists, settings and watch state stay as local records (and seed the
        // account again if this core signs in later). The account's own copies are untouched.
        self.demote_to_local();
        result
    }

    pub fn set_public_url(&self, url: &str) { *self.public_url.lock().unwrap() = url.to_string(); }

    /// Core's device id and the account key, once signed in.
    pub fn identity(&self) -> Option<(String, AccountKey)> {
        let s = self.saved.lock().unwrap();
        Some((s.device_id.clone()?, s.account_key.as_deref().and_then(crypto::key_from_text)?))
    }

    /// The current pairing-epoch mesh key as text (what pairing hands to a client).
    pub fn mesh_key_text(&self) -> String {
        let s = self.saved.lock().unwrap();
        crypto::key_to_text(&mesh_key_for(&s.access_secret, s.pair_epoch))
    }

    /// Identity for the LAN mesh: the account identity when signed in; otherwise the mesh key
    /// this device received at pairing; otherwise (a server with paired clients) the key derived
    /// from its own access secret. None: no mesh (see lanpeer).
    pub fn mesh_identity(&self) -> Option<(String, AccountKey)> {
        if let Some(id) = self.identity() { return Some(id); }
        let s = self.saved.lock().unwrap();
        let me = s.device_id.clone()?;
        if let Some(t) = &s.paired_mesh_key {
            return crypto::key_from_text(t).map(|k| (me, k));
        }
        if !s.paired_clients.is_empty() {
            return Some((me, mesh_key_for(&s.access_secret, s.pair_epoch)));
        }
        None
    }

    /// Stores the mesh key received at pairing (embedded-client side).
    pub fn set_paired_mesh(&self, key_text: &str) {
        if crypto::key_from_text(key_text).is_none() { return; }
        self.saved.lock().unwrap().paired_mesh_key = Some(key_text.to_string());
        self.save();
    }

    /// Whether a presented secret is a paired client's token (hashes only are kept).
    pub fn paired_client_ok(&self, presented: &str) -> bool {
        let hash = hash_text(presented);
        self.saved.lock().unwrap().paired_clients.iter().any(|c| c.token_hash == hash)
    }

    /// Starts a pairing: a fresh 8-character code (only its hash is kept), good for 5 minutes.
    /// Shown where the operator can see it (panel/console) — that local sighting is the proof.
    pub fn pair_begin(&self) -> (String, i64) {
        let code = pair_code();
        let expires_at = now_ms() + 5 * 60_000;
        *self.pairing.lock().unwrap() = Some(PairingCode { hash: hash_text(&code), expires_at, attempts: 0 });
        (code, expires_at)
    }

    /// Exchanges a pairing code for a per-client token + the current mesh key. The code is
    /// single-use and dies after 5 wrong tries or expiry.
    pub fn pair_exchange(&self, code: &str, name: &str, kind: &str) -> Option<(String, String)> {
        {
            let mut p = self.pairing.lock().unwrap();
            let pc = p.as_mut()?;
            if pc.expires_at <= now_ms() { *p = None; return None; }
            if pc.hash != hash_text(code) {
                pc.attempts += 1;
                if pc.attempts >= 5 { *p = None; }
                return None;
            }
            *p = None;
        }
        let token = crypto::random_secret(24);
        let client = PairedClient {
            id: crypto::random_secret(12),
            name: name.trim().chars().take(60).collect(),
            kind: kind.trim().chars().take(20).collect(),
            token_hash: hash_text(&token),
            created_at: now_ms(),
        };
        self.saved.lock().unwrap().paired_clients.push(client);
        self.save();
        Some((token, self.mesh_key_text()))
    }

    /// Paired clients as (id, name, kind, created_ms), for the panel's device list.
    pub fn paired_clients(&self) -> Vec<(String, String, String, i64)> {
        self.saved.lock().unwrap().paired_clients.iter()
            .map(|c| (c.id.clone(), c.name.clone(), c.kind.clone(), c.created_at)).collect()
    }

    /// Revokes a paired client and rotates the mesh-key epoch: every paired device must re-pair.
    pub fn revoke_paired(&self, id: &str) -> bool {
        let removed = {
            let mut s = self.saved.lock().unwrap();
            let before = s.paired_clients.len();
            s.paired_clients.retain(|c| c.id != id);
            let removed = s.paired_clients.len() != before;
            if removed { s.pair_epoch += 1; }
            removed
        };
        if removed { self.save(); }
        removed
    }

    /// Reads the account's records now (for commands that run without the server loop).
    pub fn catch_up_now(&self) {
        let Some(client) = &self.client else { return };
        let (token, key) = { let s = self.saved.lock().unwrap(); (s.token.clone(), s.account_key.as_deref().and_then(crypto::key_from_text)) };
        if let (Some(token), Some(key)) = (token, key) {
            let clock = self.clock.lock().unwrap();
            if let Err(e) = self.catch_up(client, &token, &key, clock.as_ref().expect("clock")) { eprintln!("jasktv-core: can't read the account: {e}"); }
        }
    }

    /// Copies TMDB matches of [source] from a device on the home network into [take] (rows: how many were new).
    /// (whether the device had them, rows added).
    pub fn copy_from(&self, device: Option<&str>, addr: std::net::SocketAddr, source: &str, mut take: impl FnMut(&serde_json::Value) -> usize)
        -> Result<(bool, usize), String> {
        let (me, key) = {
            let s = self.saved.lock().unwrap();
            (s.device_id.clone().ok_or("core isn't signed in")?, s.account_key.as_deref().and_then(crypto::key_from_text).ok_or("core has no account key")?)
        };
        let mut added = 0;
        let found = jasktv_engine::lan::fetch(&key, &me, device, addr, source, "tmdb", |chunk| added += take(chunk))?;
        Ok((found, added))
    }

    /// Runs for the life of core: signs in when it isn't, then keeps its record current.
    pub fn run(self: Arc<Self>) {
        let Some(client) = &self.client else { return };
        loop {
            let signed_in = self.saved.lock().unwrap().token.is_some();
            if !signed_in {
                self.pair(client);
                continue;
            }
            match self.publish(client) {
                Ok(()) => self.flush_pending(),
                Err(e) if e.status == 401 => {
                    // Signed out from a phone (removed from the device list): sign in again. Local records stay.
                    eprintln!("jasktv-core: signed out of the account; showing a new sign-in code");
                    let mut s = self.saved.lock().unwrap();
                    *s = Saved { access_secret: crypto::random_secret(24), tag: s.tag.clone(), ..Default::default() };
                    drop(s);
                    self.save();
                    self.demote_to_local();
                    continue;
                }
                Err(e) => eprintln!("jasktv-core: couldn't update its record in your account: {e}"),
            }
            std::thread::sleep(Duration::from_secs(300));
        }
    }

    /// One sign-in code, shown until the phone approves it or it expires.
    fn pair(&self, client: &AccountClient) {
        let key = PairKey::new();
        let public = key.public_text();
        let start = match client.pair_start(&public, &self.name(), self.device_kind()) {
            Ok(s) => s,
            Err(e) => {
                self.set_status(Status::Waiting(format!("Can't start sign-in: {e}. Trying again shortly.")));
                std::thread::sleep(Duration::from_secs(30));
                return;
            }
        };
        let link = client.pair_link(&start.code, &public);
        let fingerprint = crypto::pair_fingerprint(&public);
        eprintln!("\njasktv-core isn't signed in. On your phone: jaskTV → Settings → Account → Sign in a TV,");
        eprintln!("then scan this code (or enter {} {}), and check it shows {fingerprint}.\n", &start.code[..4], &start.code[4..]);
        if let Ok(qr) = qrcode::QrCode::new(link.as_bytes()) {
            eprintln!("{}", qr.render::<qrcode::render::unicode::Dense1x2>().dark_color(qrcode::render::unicode::Dense1x2::Light)
                .light_color(qrcode::render::unicode::Dense1x2::Dark).quiet_zone(true).build());
        }
        self.set_status(Status::Pairing { code: start.code.clone(), link, fingerprint });
        loop {
            std::thread::sleep(Duration::from_secs(3));
            // Signed in another way meanwhile (email and password): this code is done with.
            if self.saved.lock().unwrap().token.is_some() { return; }
            if now_ms() > start.expires_at { return; }
            let take = match client.pair_take(&start.code, &start.secret) { Ok(t) => t, Err(_) => continue };
            match take.state.as_str() {
                "expired" => return,
                "approved" => {
                    let Some(r) = take.result else { return };
                    let account_key = match key.open_from_phone(&r.phone_key, &start.code, &r.sealed_key) {
                        Ok(k) => k,
                        Err(e) => { eprintln!("jasktv-core: the phone's approval couldn't be opened ({e}); try again"); return; }
                    };
                    {
                        let mut s = self.saved.lock().unwrap();
                        s.server = Some(client.base().to_string());
                        s.token = Some(r.token);
                        s.device_id = Some(r.device_id);
                        s.email = Some(r.user.email.clone());
                        s.account_key = Some(crypto::key_to_text(&account_key));
                        s.record_rev = 0;
                    }
                    self.save();
                    eprintln!("jasktv-core: signed in as {}", r.user.email);
                    self.set_status(Status::SignedIn { email: r.user.email });
                    return;
                }
                _ => {}
            }
        }
    }

    /// Playlist copies try every home-network address before any public URL.
    pub fn servers(&self) -> Vec<(String, String)> {
        let mut near = Vec::new();
        let mut far = Vec::new();
        for server in self.server_records() {
            for base in server.near { near.push((base, server.secret.clone())); }
            for base in server.far { far.push((base, server.secret.clone())); }
        }
        near.extend(far);
        near
    }

    pub(crate) fn server_records(&self) -> Vec<ServerRecord> {
        let me = self.saved.lock().unwrap().device_id.clone().unwrap_or_default();
        let synced = self.synced.lock().unwrap();
        let mut records = Vec::new();
        for ((coll, id), rec) in &synced.shared {
            if coll != "core" || *id == me { continue; }
            let secret = rec["secret"].as_str().unwrap_or("").to_string();
            let (mut near, mut far) = (Vec::new(), Vec::new());
            let port = rec["port"].as_i64().unwrap_or(7000);
            for a in rec["addresses"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str) {
                near.push(if a.contains(':') { format!("http://[{a}]:{port}") } else { format!("http://{a}:{port}") });
            }
            for u in rec["urls"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str) { far.push(u.trim_end_matches('/').to_string()); }
            records.push(ServerRecord {
                name: rec["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("jaskTV server").into(),
                helper: rec["role"] == "helper", secret, near, far,
            });
        }
        records
    }

    /// An account-wide record (see [Synced::shared]), as last read.
    pub fn shared(&self, coll: &str, key: &str) -> Option<serde_json::Value> {
        self.synced.lock().unwrap().shared.get(&(coll.to_string(), key.to_string())).cloned()
    }

    /// This core's device id and the account key, with its token: for the account's files.
    pub fn file_access(&self) -> Option<(AccountClient, String, String, AccountKey)> {
        let s = self.saved.lock().unwrap();
        let key = s.account_key.as_deref().and_then(crypto::key_from_text)?;
        Some((AccountClient::new(self.client.as_ref()?.base()), s.token.clone()?, s.device_id.clone()?, key))
    }

    pub fn role(&self) -> &str { &self.role }

    pub(crate) fn local_url(&self) -> String { format!("http://127.0.0.1:{}", self.port) }

    /// Commands for this core taken from the account since the last call (key, value).
    pub fn take_commands(&self) -> Vec<(String, serde_json::Value)> { std::mem::take(&mut self.synced.lock().unwrap().commands) }

    /// The account server's address and this core's token, for the live connection.
    pub fn live_target(&self) -> Option<(String, String)> {
        let token = self.saved.lock().unwrap().token.clone()?;
        Some((self.client.as_ref()?.base().to_string(), token))
    }

    /// A position a client just saved, kept at once (the account copy follows from [put_record]).
    pub fn remember_position(&self, key: &str, value: serde_json::Value) {
        {
            let mut synced = self.synced.lock().unwrap();
            synced.positions.insert(key.to_string(), value.clone());
            synced.pending_positions.insert(key.to_string(), value);
        }
        self.save_synced();
    }

    /// A position a client just saved ([remember_position] has kept it locally): to the account now when [urgent]
    /// (paused, stopped, moved on) or when this title's last account copy is [POSITION_EVERY] old; otherwise only to
    /// nearby devices now, and to the account when it's due (the latest value then; superseded ones never go).
    pub fn sync_position(self: &Arc<Self>, key: &str, value: serde_json::Value, urgent: bool, share: impl FnOnce(&records::WireRecord)) -> Result<(), String> {
        let due = urgent || !self.has_account() || self.positions_sent.lock().unwrap().get(key).is_none_or(|at| at.elapsed() >= POSITION_EVERY);
        if due {
            self.positions_sent.lock().unwrap().insert(key.to_string(), Instant::now());
            return self.put_and_share("wp", key, value, share);
        }
        self.share_position_nearby(key, &value, share);
        let me = self.clone();
        self.position_flusher.call_once(move || {
            std::thread::spawn(move || loop { std::thread::sleep(Duration::from_secs(10)); me.send_due_positions(); });
        });
        Ok(())
    }

    /// The desktop app's core shares a position with nearby devices before the account has it (as [write_and_share]
    /// does when it writes): sealed with a fresh stamp, so the account copy that follows (stamped later) agrees.
    fn share_position_nearby(&self, key: &str, value: &serde_json::Value, share: impl FnOnce(&records::WireRecord)) {
        if !self.in_app() { return; }
        let Some((_, k)) = self.identity() else { return };
        let clock_guard = self.clock.lock().unwrap();
        let Some(clock) = clock_guard.as_ref() else { return };
        let mut synced = self.synced.lock().unwrap();
        if synced.positions.get(key) != Some(value) { return; } // superseded by a newer save
        let at = ("wp".to_string(), key.to_string());
        let mut stamp = clock.next();
        while synced.stamps.get(&at).is_some_and(|h| h >= &stamp) { stamp = clock.next(); }
        synced.stamps.insert(at, stamp.clone());
        drop(synced);
        share(&records::seal(&k, "wp", key, &stamp, Some(value.clone())));
    }

    /// Positions held back by [POSITION_EVERY] whose time has come: the latest of each goes to the account.
    fn send_due_positions(&self) {
        if !self.has_account() { return; }
        let pending = self.synced(|s| s.pending_positions.clone());
        for (key, value) in pending {
            let due = self.positions_sent.lock().unwrap().get(&key).is_none_or(|at| at.elapsed() >= POSITION_EVERY);
            if !due { continue; }
            self.positions_sent.lock().unwrap().insert(key.clone(), Instant::now());
            if let Err(e) = self.put_record("wp", &key, value) { eprintln!("jasktv-core: position still waiting to sync: {e}"); break; }
        }
    }

    fn retry_positions(&self) {
        let pending = self.synced(|s| s.pending_positions.clone());
        for (key, value) in pending {
            if let Err(e) = self.put_record("wp", &key, value) {
                eprintln!("jasktv-core: position still waiting to sync: {e}");
                break;
            }
        }
    }

    fn has_account(&self) -> bool {
        let s = self.saved.lock().unwrap();
        s.token.is_some() && s.account_key.as_deref().is_some_and(|k| crypto::key_from_text(k).is_some())
    }

    /// Applies a record written while signed out, so it takes effect locally at once (the value itself is
    /// queued in [Synced::pending] by the caller).
    fn apply_local(synced: &mut Synced, coll: &str, key: &str, value: &Option<serde_json::Value>) {
        match coll {
            "pl" => match value { Some(v) => { synced.playlists.insert(key.into(), v.clone()); } None => { synced.playlists.remove(key); } },
            "st" => match value { Some(v) => { synced.settings.insert(key.into(), v.clone()); } None => { synced.settings.remove(key); } },
            "wp" => match value {
                Some(v) => { synced.positions.insert(key.into(), v.clone()); synced.pending_positions.insert(key.into(), v.clone()); }
                None => { synced.positions.remove(key); synced.pending_positions.remove(key); }
            },
            "fv" | "cw" | "cm" | "tv" => match value {
                Some(v) => { synced.shared.insert((coll.into(), key.into()), v.clone()); }
                None => { synced.shared.remove(&(coll.into(), key.into())); }
            },
            _ => {}
        }
    }

    /// Forgets the account sign-in but keeps everything as local records: playlists, settings and watch
    /// state stay usable signed out, and seed the account again if this core signs in later.
    fn demote_to_local(&self) {
        let mut synced = self.synced.lock().unwrap();
        for (k, v) in synced.playlists.clone() { synced.pending.insert(("pl".into(), k), Some(v)); }
        for (k, v) in synced.settings.clone() { synced.pending.insert(("st".into(), k), Some(v)); }
        for (k, v) in synced.positions.clone() { synced.pending.insert(("wp".into(), k), Some(v)); }
        for (k, v) in synced.pending_positions.clone() { synced.pending.entry(("wp".into(), k)).or_insert(Some(v)); }
        for ((c, k), v) in synced.shared.clone() {
            if matches!(c.as_str(), "fv" | "cw" | "cm" | "tv") { synced.pending.insert((c, k), Some(v)); }
        }
        synced.stamps.clear();
        synced.seq = 0;
        synced.commands.clear();
        synced.core_record = None;
        drop(synced);
        self.save_synced();
    }

    /// Uploads what was written while signed out, once signed in. The account's records were caught up first
    /// (publish does that): a seeded value only lands where the account has nothing there, or — positions and
    /// Continue Watching cutoffs, which carry their own time — where the local one is newer. Losers are
    /// dropped; the account copy has already been applied over them.
    pub fn flush_pending(&self) {
        if !self.has_account() { return; }
        self.adopt_local_playlists();
        let pending: Vec<((String, String), Option<serde_json::Value>)> =
            self.synced(|s| s.pending.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        for ((coll, key), value) in pending {
            let held = self.synced(|s| match coll.as_str() {
                "pl" => s.playlists.get(&key).cloned(),
                "st" => s.settings.get(&key).cloned(),
                "wp" => s.positions.get(&key).cloned(),
                _ => s.shared.get(&(coll.clone(), key.clone())).cloned(),
            });
            let loses = match (&value, &held) {
                (Some(v), Some(h)) => match coll.as_str() {
                    "wp" | "cw" => v["t"].as_i64().unwrap_or(0) <= h["t"].as_i64().unwrap_or(0),
                    _ => v != h,
                },
                (Some(_), None) => false,
                (None, Some(_)) => false,
                (None, None) => true,
            };
            let result = if loses { Ok(()) } else { self.write_and_share(&coll, &key, value.clone(), |_| {}, true) };
            match result {
                Ok(()) => {
                    self.synced.lock().unwrap().pending.remove(&(coll, key));
                    self.save_synced();
                }
                Err(e) => { eprintln!("jasktv-core: local {coll} record still waiting to sync: {e}"); break; }
            }
        }
        self.retry_positions();
    }

    /// A playlist entered while signed out that the account already has (it was added from a phone) adopts
    /// the account's uid: pending records and local copies naming the local uid are rekeyed to it, so
    /// positions and favourites keep pointing at the one playlist. Same identity rule as the app's adoption.
    fn adopt_local_playlists(&self) {
        let mut changed = false;
        {
            let mut synced = self.synced.lock().unwrap();
            let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
            let identity = |v: &serde_json::Value| (text(v, "kind"), text(v, "url").trim_end_matches('/').to_string(), text(v, "username"), text(v, "macAddress"));
            let locals: Vec<String> = synced.pending.iter()
                .filter(|((c, _), v)| c == "pl" && v.is_some()).map(|((_, k), _)| k.clone()).collect();
            if locals.is_empty() { return; }
            let accounts: Vec<(String, serde_json::Value)> = synced.playlists.iter()
                .filter(|(uid, _)| !locals.contains(*uid)).map(|(k, v)| (k.clone(), v.clone())).collect();
            for luid in &locals {
                let Some(lval) = synced.playlists.get(luid).cloned() else { continue };
                let Some((auid, _)) = accounts.iter().find(|(_, av)| identity(av) == identity(&lval)) else { continue };
                // Pending records naming the local uid move to the account's.
                let pend: Vec<((String, String), Option<serde_json::Value>)> =
                    synced.pending.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                for ((coll, key), val) in pend {
                    let Some(nk) = rekey_uid(&coll, &key, luid, auid) else { continue };
                    synced.pending.remove(&(coll.clone(), key.clone()));
                    let at = (coll.clone(), nk);
                    let clash = synced.pending.get(&at);
                    let take = match (coll.as_str(), clash, &val) {
                        ("wp", Some(Some(old)), Some(v)) => v["t"].as_i64().unwrap_or(0) > old["t"].as_i64().unwrap_or(0),
                        (_, None, _) => true,
                        _ => false,
                    };
                    if take { synced.pending.insert(at, val); }
                }
                // Local copies in the maps move too (positions keep a newer value for the title).
                let moves: Vec<(String, serde_json::Value)> = synced.positions.iter()
                    .filter(|(k, _)| rekey_uid("wp", k, luid, auid).is_some()).map(|(k, v)| (k.clone(), v.clone())).collect();
                for (k, v) in moves {
                    let nk = rekey_uid("wp", &k, luid, auid).unwrap();
                    synced.positions.remove(&k);
                    match synced.positions.get(&nk) {
                        Some(old) if old["t"].as_i64().unwrap_or(0) >= v["t"].as_i64().unwrap_or(0) => {}
                        _ => { synced.positions.insert(nk, v); }
                    }
                }
                let shared_moves: Vec<((String, String), serde_json::Value)> = synced.shared.iter()
                    .filter(|((c, k), _)| rekey_uid(c, k, luid, auid).is_some())
                    .map(|(k, v)| (k.clone(), v.clone())).collect();
                for ((coll, k), v) in shared_moves {
                    let nk = rekey_uid(&coll, &k, luid, auid).unwrap();
                    synced.shared.remove(&(coll.clone(), k));
                    synced.shared.entry((coll, nk)).or_insert(v);
                }
                let pending_moves: Vec<(String, serde_json::Value)> = synced.pending_positions.iter()
                    .filter(|(k, _)| rekey_uid("wp", k, luid, auid).is_some()).map(|(k, v)| (k.clone(), v.clone())).collect();
                for (k, v) in pending_moves {
                    let nk = rekey_uid("wp", &k, luid, auid).unwrap();
                    synced.pending_positions.remove(&k);
                    synced.pending_positions.entry(nk).or_insert(v);
                }
                synced.playlists.remove(luid);
                changed = true;
            }
        }
        if changed { self.save_synced(); }
    }

    /// Writes one record [coll]/[key] (a command's result). Err: not signed in or refused.
    pub fn put_record(&self, coll: &str, key: &str, value: serde_json::Value) -> Result<(), String> {
        self.put_and_share(coll, key, value, |_| {})
    }

    pub fn put_and_share(&self, coll: &str, key: &str, value: serde_json::Value, share: impl FnOnce(&records::WireRecord)) -> Result<(), String> {
        self.write_and_share(coll, key, Some(value), share, false)
    }

    pub fn remove_and_share(&self, coll: &str, key: &str, share: impl FnOnce(&records::WireRecord)) -> Result<(), String> {
        self.write_and_share(coll, key, None, share, false)
    }

    fn write_and_share(&self, coll: &str, key: &str, value: Option<serde_json::Value>, share: impl FnOnce(&records::WireRecord), seed: bool) -> Result<(), String> {
        let mut share = Some(share);
        if !self.has_account() {
            // Signed out: the record is local — applied at once and queued to seed the account on sign-in
            // (see flush_pending). No sealing or LAN sharing without the account key. Core-internal account
            // records (leases, snapshots, commands) mean nothing locally and are dropped.
            if matches!(coll, "pl" | "st" | "wp" | "fv" | "cw" | "cm" | "tv") {
                let mut synced = self.synced.lock().unwrap();
                Self::apply_local(&mut synced, coll, key, &value);
                synced.pending.insert((coll.into(), key.into()), value);
                drop(synced);
                self.save_synced();
            }
            return Ok(());
        }
        let client = self.client.as_ref().ok_or("no account server")?;
        let (token, k) = {
            let s = self.saved.lock().unwrap();
            let k: AccountKey = s.account_key.as_deref().and_then(crypto::key_from_text).ok_or("not signed in")?;
            (s.token.clone().ok_or("not signed in")?, k)
        };
        let clock_guard = self.clock.lock().unwrap();
        let clock = clock_guard.as_ref().ok_or("not signed in")?;
        let held = {
            let synced = self.synced.lock().unwrap();
            // Another local save may have superseded this worker before it acquired the account lock.
            if coll == "wp" && synced.positions.get(key) != value.as_ref() { return Ok(()); }
            synced.stamps.get(&(coll.to_string(), key.to_string())).cloned()
        };
        // Seeded writes (a joining device's local records) carry a stamp that loses to any real edit: the
        // server answers with the winning record instead, which the stale handling below applies.
        let mut stamp = if seed { clock.seed() } else { clock.next() };
        // A nearby device's clock can be ahead. Never spin waiting for its wall time.
        while !seed && held.as_deref().is_some_and(|h| h >= stamp.as_str()) {
            if self.in_app() && coll == "wp" { return Err("newer position already held".into()); }
            stamp = clock.next();
        }
        let sealed = records::seal(&k, coll, key, &stamp, value.clone());
        if self.in_app() && coll == "wp" {
            let mut synced = self.synced.lock().unwrap();
            let at = (coll.to_string(), key.to_string());
            if synced.stamps.get(&at).is_some_and(|h| h >= &stamp) { return Ok(()); }
            synced.stamps.insert(at, stamp.clone());
            drop(synced);
            if let Some(share) = share.take() { share(&sealed); }
        }
        let result = client.records_put(&token, &[sealed.clone()]).map_err(|e| e.message)?;
        clock.observe_server(result.now);
        if let Some(r) = result.rejected.first() { return Err(r.reason.clone()); }
        let mut synced = self.synced.lock().unwrap();
        Self::advance_own(&mut synced, &result);
        if result.accepted.iter().any(|a| a.id == sealed.id) {
            if coll == "wp" && synced.pending_positions.get(key) == value.as_ref() {
                synced.pending_positions.remove(key);
            }
            // Taken: this is now the account's copy (catch-up skips what core wrote itself, by its stamp).
            // Nearby updates may already have advanced a position while the request was in flight.
            if matches!(coll, "fv" | "cw" | "sk") {
                if let Some(r) = records::open(&k, &sealed) { Self::apply_client_record(&mut synced, r); }
            } else {
                if !self.in_app() || coll != "wp" { synced.stamps.insert((coll.to_string(), key.to_string()), stamp); }
                if matches!(coll, "lease" | "snap" | "core" | "cm" | "tv") {
                    match value { Some(value) => { synced.shared.insert((coll.to_string(), key.to_string()), value); } None => { synced.shared.remove(&(coll.to_string(), key.to_string())); } }
                }
            }
        }
        // A newer copy at the server (another core wrote it at the same moment): that one is the account's.
        drop(synced);
        if matches!(coll, "fv" | "cw") && result.accepted.iter().any(|a| a.id == sealed.id) {
            if let Some(share) = share.take() { share(&sealed); }
        }
        for w in &result.stale {
            if let Some(r) = records::open(&k, w) {
                let mut synced = self.synced.lock().unwrap();
                // Playlists and settings take the winning copy too: only inserting its stamp would make
                // every later catch-up skip it (held == incoming) and strand the loser's value locally.
                if matches!(r.coll.as_str(), "wp" | "fv" | "cw" | "pl" | "st" | "sk") { Self::apply_client_record(&mut synced, r); continue; }
                synced.stamps.insert((r.coll.clone(), r.key.clone()), r.stamp.clone());
                if matches!(r.coll.as_str(), "lease" | "snap" | "core" | "cm" | "tv") {
                    match r.value { Some(v) => { synced.shared.insert((r.coll, r.key), v); } None => { synced.shared.remove(&(r.coll.clone(), r.key.clone())); } }
                }
            }
        }
        if matches!(coll, "wp" | "fv" | "cw" | "pl" | "st" | "sk" | "cm" | "tv") { self.save_synced(); }
        Ok(())
    }

    /// The server's clock, as core last saw it (ms), for judging how old a command is.
    pub fn server_now(&self) -> i64 {
        self.clock.lock().unwrap().as_ref().map(|c| c.next()[..13].parse().unwrap_or_else(|_| now_ms())).unwrap_or_else(now_ms)
    }

    /// Writes one record of [coll] under core's own id (its status, a command's result). Err: not signed in or refused.
    pub fn put_own(&self, coll: &str, value: serde_json::Value) -> Result<(), String> {
        let client = self.client.as_ref().ok_or("no account server")?;
        let (token, id, key) = {
            let s = self.saved.lock().unwrap();
            let key: AccountKey = s.account_key.as_deref().and_then(crypto::key_from_text).ok_or("not signed in")?;
            (s.token.clone().ok_or("not signed in")?, s.device_id.clone().ok_or("not signed in")?, key)
        };
        let clock_guard = self.clock.lock().unwrap();
        let clock = clock_guard.as_ref().ok_or("not signed in")?;
        let stamp = clock.next();
        let result = client.records_put(&token, &[records::seal(&key, coll, &id, &stamp, Some(value))]).map_err(|e| e.message)?;
        clock.observe_server(result.now);
        Self::advance_own(&mut self.synced.lock().unwrap(), &result);
        match result.rejected.first() { Some(r) => Err(r.reason.clone()), None => Ok(()) }
    }

    fn publish(&self, client: &AccountClient) -> Result<(), jasktv_engine::account::AccountError> {
        let (token, id, key, secret, legacy_rev) = {
            let s = self.saved.lock().unwrap();
            let key: AccountKey = s.account_key.as_deref().and_then(crypto::key_from_text).ok_or_else(|| missing("account key"))?;
            (s.token.clone().ok_or_else(|| missing("token"))?, s.device_id.clone().ok_or_else(|| missing("device id"))?, key,
             s.access_secret.clone(), s.record_rev)
        };
        let clock_guard = self.clock.lock().unwrap();
        let clock = clock_guard.as_ref().expect("clock");
        self.catch_up(client, &token, &key, clock)?;
        self.save_synced();
        if self.in_app() { return Ok(()); }
        let mut urls: Vec<String> = Some(self.public_url.lock().unwrap().clone()).filter(|u| !u.is_empty()).into_iter().collect();
        // Our Tailscale address, if we're on a tailnet: devices of the account probe it after the
        // LAN addresses, so the server stays reachable over the internet through the tailnet
        // without any port forwarding (and without the account service carrying media).
        if let Some(ip) = tailnet_ip() {
            urls.push(format!("http://{ip}:{}", self.port));
        }
        let record = json!({
            "name": device_name(),
            "version": env!("CARGO_PKG_VERSION"),
            "addresses": if self.advertise.is_empty() { lan_addresses() } else { self.advertise.clone() },
            "role": self.role,
            // Reaches core from anywhere (tried after the home-network addresses).
            "urls": urls,
            "port": self.port,
            "secret": secret,
            "capabilities": capabilities(&self.role),
        });
        let held = self.synced.lock().unwrap().stamps.get(&("core".to_string(), id.clone())).cloned();
        // Every write reaches every connected device: write only when something in it changed (or it's missing).
        let same = self.synced.lock().unwrap().core_record.as_ref() == Some(&record);
        if same && held.is_some() {
            let email = self.saved.lock().unwrap().email.clone().unwrap_or_default();
            self.set_status(Status::SignedIn { email });
            return Ok(());
        }
        let mut stamp = clock.next();
        if held.as_deref().is_some_and(|h| h >= stamp.as_str()) { stamp = clock.next(); }
        let result = client.records_put(&token, &[records::seal(&key, "core", &id, &stamp, Some(record.clone()))])?;
        clock.observe_server(result.now);
        Self::advance_own(&mut self.synced.lock().unwrap(), &result);
        if result.accepted.iter().any(|a| a.id == records::id_of(&key, "core", &id)) {
            let mut synced = self.synced.lock().unwrap();
            synced.core_record = Some(record);
            synced.stamps.insert(("core".into(), id.clone()), stamp);
        }
        if let Some(r) = result.rejected.first() { eprintln!("jasktv-core: the account server refused core's record: {}", r.reason); }
        // The first version wrote a sync v1 item, which no device reads: remove it once.
        if legacy_rev > 0 {
            let gone = PushItem { kind: "core".into(), id: id.clone(), base_rev: legacy_rev, updated_at: now_ms(), deleted: true, data: None };
            if client.push(&token, vec![gone]).is_ok() { self.saved.lock().unwrap().record_rev = 0; self.save(); }
        }
        let email = self.saved.lock().unwrap().email.clone().unwrap_or_default();
        self.set_status(Status::SignedIn { email });
        Ok(())
    }

    /// LAN records have their own seals. They never advance the account pull cursor or run admin commands.
    pub fn receive_records(&self, key: &AccountKey, batch: &[serde_json::Value]) {
        for v in batch {
            let Ok(wire) = serde_json::from_value::<records::WireRecord>(v.clone()) else { continue };
            let Some(record) = records::open(key, &wire) else { continue };
            let mut synced = self.synced.lock().unwrap();
            if !self.identity().is_some_and(|(_, k)| k == *key) { return; }
            Self::apply_client_record(&mut synced, record);
        }
    }

    fn apply_client_record(synced: &mut Synced, r: records::Record) {
        if r.coll == "sk" {
            // Per-field provenance outranks stamps: a fingerprint range ("fp", or legacy unmarked)
            // is never replaced by a classifier proposal ("model"), while missing fields can be
            // filled independently; equal provenance resolves newest-stamp-wins.
            let at = (r.coll.clone(), r.key.clone());
            let stamp_held = synced.stamps.get(&at).is_some_and(|h| h >= &r.stamp);
            match r.value {
                None => {
                    if stamp_held { return; }
                    synced.stamps.insert(at.clone(), r.stamp);
                    synced.shared.remove(&at);
                }
                Some(v) => {
                    let held = synced.shared.get(&at);
                    let held_stamp = synced.stamps.get(&at).map(String::as_str);
                    let merged = merge_skips_values(held, held_stamp, &v, &r.stamp);
                    if !stamp_held { synced.stamps.insert(at.clone(), r.stamp); }
                    synced.shared.insert(at, merged);
                }
            }
            return;
        }
        if matches!(r.coll.as_str(), "fv" | "cw") {
            let at = (r.coll, r.key);
            if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) { return; }
            synced.stamps.insert(at.clone(), r.stamp);
            match r.value { Some(v) => { synced.shared.insert(at, v); } None => { synced.shared.remove(&at); } }
            return;
        }
        if r.coll == "wp" {
            let at = (r.coll, r.key.clone());
            if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) { return; }
            let incoming_time = r.value.as_ref().and_then(|v| v["t"].as_i64())
                .or_else(|| r.stamp.get(..13).and_then(|s| s.parse::<i64>().ok())).unwrap_or(0);
            let pending_is_newer = synced.pending_positions.get(&r.key)
                .and_then(|v| v["t"].as_i64()).is_some_and(|t| t > incoming_time);
            synced.stamps.insert(at, r.stamp);
            if pending_is_newer { return; }
            synced.pending_positions.remove(&r.key);
            match r.value { Some(v) => { synced.positions.insert(r.key, v); } None => { synced.positions.remove(&r.key); } }
            return;
        }
        let map = match r.coll.as_str() { "pl" => &mut synced.playlists, "st" => &mut synced.settings, _ => return };
        let at = (r.coll, r.key.clone());
        if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) { return; }
        synced.stamps.insert(at, r.stamp);
        match r.value { Some(v) => { map.insert(r.key, v); } None => { map.remove(&r.key); } }
    }

    fn catch_up(&self, client: &AccountClient, token: &str, key: &AccountKey, clock: &StampClock) -> Result<(), jasktv_engine::account::AccountError> {
        let since = self.synced.lock().unwrap().seq;
        let (got, seq) = client.records_all(token, key, clock, since)?;
        let mut synced = self.synced.lock().unwrap();
        self.apply_account(&mut synced, got);
        synced.seq = synced.seq.max(seq);
        Ok(())
    }

    /// The server sequence numbers of core's own accepted writes continue its catch-up point when nothing came in
    /// between: then the point moves past them, and the next push from another device doesn't look like a gap
    /// (which costs a catch-up read). The server never pushes a device's own writes back to it.
    fn advance_own(synced: &mut Synced, result: &records::PutResult) {
        let mut seqs: Vec<i64> = result.accepted.iter().map(|a| a.seq).collect();
        seqs.sort_unstable();
        for q in seqs { if q == synced.seq + 1 { synced.seq = q } else if q > synced.seq { break } }
    }

    /// Records the server pushed over the live connection (`{"t":"records","seq","records":[…]}`), taken in as a
    /// catch-up would take them, without reading the account again. False: they don't continue core's catch-up
    /// point (it missed something, or is behind), so nothing was taken and the caller catches up instead.
    pub fn take_pushed(&self, text: &str) -> bool {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(text) else { return false };
        let Some(list) = msg["records"].as_array() else { return false };
        let Some((_, key)) = self.identity() else { return false };
        let mut wires: Vec<records::WireRecord> = list.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect();
        if wires.len() != list.len() || wires.iter().any(|w| w.seq <= 0) { return false; }
        wires.sort_by_key(|w| w.seq);
        let mut synced = self.synced.lock().unwrap();
        let mut cur = synced.seq;
        for w in &wires { if w.seq == cur + 1 { cur = w.seq } else if w.seq > cur { return false } }
        let from = synced.seq;
        let got: Vec<records::Record> = wires.iter().filter(|w| w.seq > from).filter_map(|w| records::open(&key, w)).collect();
        self.apply_account(&mut synced, got);
        synced.seq = cur;
        true
    }

    /// Takes in records read from the account (a catch-up, or a push over the live connection).
    fn apply_account(&self, synced: &mut Synced, got: Vec<records::Record>) {
        for r in got {
            if matches!(r.coll.as_str(), "pl" | "st" | "wp" | "fv" | "cw" | "sk") { Self::apply_client_record(synced, r); continue; }
            let at = (r.coll.clone(), r.key.clone());
            if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) { continue; }
            synced.stamps.insert(at, r.stamp.clone());
            if r.coll == "core" && Some(&r.key) == self.saved.lock().unwrap().device_id.as_ref() { synced.core_record = r.value.clone(); continue; }
            if matches!(r.coll.as_str(), "lease" | "snap" | "core" | "cm" | "tv") {
                match r.value { Some(v) => { synced.shared.insert((r.coll, r.key), v); } None => { synced.shared.remove(&(r.coll, r.key)); } }
                continue;
            }
            if r.coll == "cmd" {
                let mine = self.saved.lock().unwrap().device_id.as_ref().is_some_and(|me| r.key.starts_with(&format!("{me}/")));
                if let (true, Some(v)) = (mine, r.value) { if v.get("done").is_none_or(|d| d.is_null()) { synced.commands.push((r.key, v)); } }
                continue;
            }
        }
    }
}

fn field_rank(v: &serde_json::Value, field: &str, src_field: &str) -> u8 {
    if v.get(field).is_none_or(serde_json::Value::is_null) { return 0; }
    match v.get(src_field).or_else(|| v.get("src")).and_then(serde_json::Value::as_str) {
        Some("model") => 1,
        _ => 2,
    }
}

fn field_src(v: &serde_json::Value, field: &str, src_field: &str) -> Option<&'static str> {
    if v.get(field).is_none_or(serde_json::Value::is_null) { return None; }
    Some(match v.get(src_field).or_else(|| v.get("src")).and_then(serde_json::Value::as_str) {
        Some("model") => "model",
        _ => "fp",
    })
}

/// Merges two "sk" skip records per field (`intro` and `credits` independently): fingerprint
/// detections ("fp", or legacy unmarked) always outrank classifier proposals ("model"), and equal
/// provenance resolves newest-stamp-wins.
pub(crate) fn merge_skips_values(held: Option<&serde_json::Value>, held_stamp: Option<&str>, incoming: &serde_json::Value, in_stamp: &str) -> serde_json::Value {
    let pick = |field: &str, prints: &str, src_field: &str| {
        let hr = held.map_or(0, |v| field_rank(v, field, src_field));
        let ir = field_rank(incoming, field, src_field);
        let take_in = ir > hr || (ir == hr && ir > 0 && held_stamp.is_none_or(|h| in_stamp > h));
        let src_val = if take_in { Some(incoming) } else { held };
        let range = src_val.and_then(|v| v.get(field)).cloned().unwrap_or(serde_json::Value::Null);
        let refs = src_val.and_then(|v| v.get(prints)).cloned().unwrap_or_else(|| json!([]));
        let tag = src_val.and_then(|v| field_src(v, field, src_field));
        (range, refs, tag)
    };
    let (intro, intro_prints, intro_src) = pick("intro", "introPrints", "introSrc");
    let (credits, credits_prints, credits_src) = pick("credits", "creditsPrints", "creditsSrc");
    let src = match (intro_src, credits_src) {
        (Some("fp"), _) | (_, Some("fp")) => json!("fp"),
        (Some("model"), _) | (_, Some("model")) => json!("model"),
        _ => serde_json::Value::Null,
    };
    json!({
        "intro": intro, "credits": credits,
        "introPrints": intro_prints, "creditsPrints": credits_prints,
        "introSrc": intro_src, "creditsSrc": credits_src,
        "src": src,
    })
}

/// A record key with playlist uid `from` replaced by `to`, or None if the key doesn't name that playlist.
/// Keys: wp "<profile>|<movie|ep>|<uid>|<id>" (uid third), fv "<kind>|<uid>|<id>", cm "<uid>|<stream>".
fn rekey_uid(coll: &str, key: &str, from: &str, to: &str) -> Option<String> {
    match coll {
        "wp" => {
            let p: Vec<&str> = key.split('|').collect();
            (p.len() >= 4 && p[2] == from).then(|| format!("{}|{}|{}|{}", p[0], p[1], to, p[3..].join("|")))
        }
        "fv" => {
            let p: Vec<&str> = key.split('|').collect();
            (p.len() == 3 && p[1] == from).then(|| format!("{}|{}|{}", p[0], to, p[2]))
        }
        "cm" => {
            let (uid, rest) = key.split_once('|')?;
            (uid == from).then(|| format!("{to}|{rest}"))
        }
        _ => None,
    }
}

fn missing(what: &str) -> jasktv_engine::account::AccountError {
    jasktv_engine::account::AccountError { status: 0, code: "state".into(), message: format!("core's saved sign-in has no {what}") }
}

fn now_ms() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0) }

/// "jasktv-core on <machine>".
pub fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME").ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|h| h.trim().to_string()))
        .or_else(|| std::env::var("HOSTNAME").ok())
        .filter(|h| !h.is_empty()).unwrap_or_else(|| "this machine".into());
    format!("jaskTV server on {host}")
}

/// The machine's address on its main network: the one used to reach the outside. A UDP "connect" sends nothing.
/// What a core of [role] offers devices. A helper doesn't stream (no torrents, no Stremio add-on).
pub fn capabilities(role: &str) -> Vec<&'static str> {
    let mut c = vec!["xtream-cache", "guide", "guide-extra", "tmdb", "images", "deltas", "meta"];
    if role != "helper" { c.extend(["live-cache", "releases", "play", "stremio", "library"]); }
    c
}

/// This machine's Tailscale IPv4 address, if the `tailscale` CLI is present and logged in.
/// Detected once per process (the address is stable while logged in); None when there's no tailnet.
fn tailnet_ip() -> Option<String> {
    static IP: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    IP.get_or_init(|| {
        let out = std::process::Command::new("tailscale").args(["ip", "-4"]).output().ok()?;
        if !out.status.success() { return None; }
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines().next().map(|l| l.trim().to_string()).filter(|s| s.parse::<std::net::Ipv4Addr>().is_ok())
    }).clone()
}

pub fn lan_addresses() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.0.2.1:9").is_ok() {
            if let Ok(addr) = sock.local_addr() { out.push(addr.ip().to_string()); }
        }
    }
    out
}

/// Only the account running core may read its state file (Unix). On Windows the file sits in a folder the user owns.
fn restrict(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}
