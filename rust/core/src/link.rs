//! Core on your zedTV account. It signs in the way a TV does: it shows a code and QR code (console and setup
//! page), your phone approves, and the phone seals the account key to core. Then core keeps a record in your account
//! (kind "core"): its addresses, port, version, what it can do, and the access secret clients use with it. Every
//! signed-in zedTV device reads that record through sync, so nobody types an address.
//!
//! What core keeps (its sign-in, the account key, its access secret) is in a state file beside the binary, readable
//! only by the account running core.

use jasktv_engine::account::{AccountClient, PushItem, SignIn};
use jasktv_engine::crypto::{self, AccountKey, PairKey};
use jasktv_engine::records::{self, StampClock};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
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
    /// Sign-outs the account server hasn't been told of: it couldn't be reached.
    #[serde(default)]
    left: Vec<Left>,
    /// When (ms) the account said this device isn't on it any more. Until the next sign-in.
    #[serde(default)]
    ended_at: Option<i64>,
}

/// A sign-out still to be told: the old token, and records sealed before the account's key went.
#[derive(Serialize, Deserialize, Clone)]
struct Left {
    server: String,
    token: String,
    records: Vec<records::WireRecord>,
}

/// What a device has of its own without an account, and what goes to the account later when it can't be reached.
const KEPT: [&str; 12] = ["pl", "st", "wp", "fv", "cw", "cm", "tv", "pr", "rm", "srcpref", "xp", "rec"];

/// Settings that hold a whole list: what was put in one here joins what the account has in it.
const LISTS: [&str; 5] = ["stremioAddons", "followedSports", "followedTeams", "liveRegions", "hiddenCategories"];

/// Links alive in this process: a page opened without one (ext titles) reads imported "xp" rows from them.
static LIVE_LINKS: Mutex<Vec<std::sync::Weak<Link>>> = Mutex::new(Vec::new());

/// Every Link built here that is still alive. One in the app; a few side by side in tests.
pub(crate) fn alive_links() -> Vec<Arc<Link>> {
    let mut links = LIVE_LINKS.lock().unwrap_or_else(|e| e.into_inner());
    links.retain(|w| w.strong_count() > 0);
    links.iter().filter_map(std::sync::Weak::upgrade).collect()
}

/// A record written here that the account hasn't got yet.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Unsent {
    /// None: removed. Kept beside the rest in the file.
    #[serde(skip)]
    value: Option<serde_json::Value>,
    /// When it was written, by this device's clock.
    at: i64,
    /// The stamp of the copy it was written over: it comes after that one, whatever the clocks say.
    after: String,
    /// Written without an account: one that has a value of its own there keeps it.
    seed: bool,
    /// It belongs to the account that was signed in, and goes with it at sign-out.
    account: bool,
    /// A list as it was here before the account's joined it.
    own: Option<serde_json::Value>,
    /// The account server won't have it. Tried again at the next start or sign-in, no sooner.
    #[serde(skip)]
    refused: bool,
}

#[cfg(test)]
impl Unsent {
    /// As written just now without an account.
    fn here(value: serde_json::Value) -> Unsent { Unsent { value: Some(value), at: now_ms(), seed: true, ..Default::default() } }
}

/// Why a write didn't get to the account.
#[derive(Debug)]
enum Fail {
    /// It can't be reached, or takes nothing now (its plan has ended): the same write may do later.
    Later(String),
    /// This device isn't signed in any more.
    Out(String),
    /// It won't have this record.
    Refused(String),
}

impl From<jasktv_engine::account::AccountError> for Fail {
    fn from(e: jasktv_engine::account::AccountError) -> Fail {
        match e.status {
            400 | 413 | 422 => Fail::Refused(e.message),
            401 => Fail::Out(e.message),
            _ => Fail::Later(e.message),
        }
    }
}
impl From<&str> for Fail {
    fn from(why: &str) -> Fail { Fail::Out(why.into()) }
}
impl From<Fail> for String {
    fn from(f: Fail) -> String { match f { Fail::Later(e) | Fail::Out(e) | Fail::Refused(e) => e } }
}

/// Reads a file this device can't do without. Only a missing one counts as nothing there: one that is busy is tried
/// again, and one that is damaged is put aside (".bad"), so what's written next doesn't take the place of all it held.
pub(crate) fn read_kept<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    for wait in [0, 50, 200, 500, 1000] {
        std::thread::sleep(Duration::from_millis(wait));
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(v) => return Some(v),
                Err(e) => {
                    eprintln!("jasktv-core: {} is damaged ({e}); kept beside it as .bad", path.display());
                    break;
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => eprintln!("jasktv-core: can't read {}: {e}", path.display()),
        }
    }
    let mut bad = path.as_os_str().to_owned();
    bad.push(".bad");
    let _ = std::fs::rename(path, bad);
    None
}

/// Replaces [path] with [text], which is on the disk before it takes the old one's place: a power cut leaves one or the
/// other, never an empty file.
pub(crate) fn write_kept(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    restrict(&tmp);
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// A saved sign-in counts only when every piece publish/sync needs is present and usable: a token
/// alone (or an email with no valid account key) is stale partial state, not signed in.
fn account_complete(s: &Saved) -> bool {
    s.token.is_some()
        && s.device_id.is_some()
        && s.email.is_some()
        && s.account_key
            .as_deref()
            .and_then(crypto::key_from_text)
            .is_some()
}

/// Some account fields saved but not a complete sign-in (see [account_complete]): clearing these
/// locally and pairing again repairs state a crash or old build left half-written.
fn account_partial(s: &Saved) -> bool {
    !account_complete(s)
        && (s.token.is_some()
            || s.device_id.is_some()
            || s.email.is_some()
            || s.account_key.is_some()
            || s.record_rev != 0)
}

/// The run loop's sign-in gate for a saved state: (complete, partial) — see [account_complete] and
/// [account_partial]. Complete publishes/syncs; partial is cleared and re-paired at once; neither
/// (nothing saved) pairs straight away.
fn account_gate(s: &Saved) -> (bool, bool) {
    (account_complete(s), account_partial(s))
}

/// Whether a sign-in transition lands on the same account [previous] held (previously
/// complete, same device and email): then the incremental catch-up point stays.
/// Anything else — a different account, or no complete sign-in before — re-reads
/// the account from zero, because the saved sequence/stamps belong to the previous
/// sign-in and would skip this account's records forever.
fn same_account_sign_in(previous: &Saved, device_id: Option<&str>, email: Option<&str>) -> bool {
    account_complete(previous)
        && previous.device_id.as_deref() == device_id
        && previous.email.as_deref() == email
}

/// Whether a startup deferral that began at sign-in epoch [epoch] is over at
/// `epoch_now`: its span elapsed, or a sign-in transition landed since (see
/// [Link::sign_in_epoch]). Pure, so the deferral rule is unit-testable.
pub(crate) fn deferral_over(epoch: u64, epoch_now: u64, elapsed: Duration, span: Duration) -> bool {
    epoch_now != epoch || elapsed >= span
}

/// The heavyweight embedded-Android background passes whose startup deferrals
/// used to all expire together ten minutes in — playlist refresh, matching,
/// guide building and event-slot renames bursting at once on the CPU the UI
/// is using. Their embedded spans are staggered instead (provider first: its
/// lists feed the catalogue and the matcher). Staggering applies to these
/// startup spans only: a sign-in ending a deferral early still starts the
/// pass at once (see [deferral_over]), so sign-in freshness keeps its prior
/// semantics exactly — the remaining overlap is that at a sign-in transition
/// the passes still bunch together, as before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeferredJob {
    ProviderLists,
    Matcher,
    Slots,
    Guides,
}

/// The embedded-Android startup deferral for [job]. Non-embedded cores keep
/// their own (much shorter) spans at the call sites; nothing here applies
/// off embedded Android.
pub(crate) fn embedded_deferral(job: DeferredJob) -> Duration {
    Duration::from_secs(match job {
        DeferredJob::ProviderLists => 600,
        DeferredJob::Matcher => 720,
        DeferredJob::Slots => 780,
        DeferredJob::Guides => 900,
    })
}

/// The status a fresh [Link::load] starts from for a saved state: standalone with no account
/// configured, signed in only on a complete saved sign-in, otherwise waiting for the run loop
/// to mint a sign-in code.
fn load_status(has_client: bool, s: &Saved) -> Status {
    match (has_client, &s.email) {
        (false, _) => Status::Standalone,
        (true, Some(email)) if account_complete(s) => Status::SignedIn {
            email: email.clone(),
        },
        _ => Status::Waiting("Starting sign-in…".into()),
    }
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
    /// The code itself, in memory only, so the server's own panel can show what a device is asking to redeem.
    code: String,
    expires_at: i64,
    attempts: u32,
}

/// One-way hash for pairing codes and client tokens (only hashes are ever stored).
fn hash_text(text: &str) -> String {
    crypto::pbkdf2(text, b"jasktv-pair-hash", 1000)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The LAN mesh key for a pairing epoch, derived from the server's access secret: every device
/// paired to that server receives this same key at pairing, so paired devices mesh with the
/// server and each other without an account. Revoking a client bumps the epoch, rotating it.
fn mesh_key_for(secret: &str, epoch: u64) -> AccountKey {
    crypto::pbkdf2(
        secret,
        format!("jasktv-lan-mesh-v1:{epoch}").as_bytes(),
        1000,
    )
}

/// A code as typed or scanned, in the form the account server routes on (8 upper-case characters):
/// separators and letter case from typing never reach the server (its pair routes match `[0-9A-Z]{8}`).
fn normalize_pair_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// An 8-character pairing code without look-alikes (no 0/O, 1/I/L): short to read aloud or type.
fn pair_code() -> String {
    const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
    crypto::random_secret(16)
        .bytes()
        .take(8)
        .map(|b| ALPHABET[(b % 31) as usize] as char)
        .collect()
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
    /// Records the account hasn't got, by collection and key: written while signed out, or while it couldn't be reached.
    pub pending: std::collections::BTreeMap<(String, String), Unsent>,
    seq: i64,
    /// Whether the account has been read since signing in: before that nobody knows what it lacks.
    read: bool,
    /// When (ms) this device last had all the account has.
    read_at: i64,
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
    Pairing {
        code: String,
        link: String,
        fingerprint: String,
    },
    Waiting(String),
    SignedIn {
        email: String,
    },
}

impl Status {
    /// A safe, human-readable line for `/health`'s `account_message` when there is no sign-in
    /// code to show yet: the waiting reason, or why sign-in can't happen (standalone). By
    /// construction it never carries a token, key or secret (the waiting strings are literals,
    /// plus the account server's own refusal text when a code can't start). None while pairing
    /// (the code itself is the message) and while signed in.
    pub fn message(&self) -> Option<String> {
        match self {
            Status::Waiting(m) => Some(m.clone()),
            Status::Standalone => Some("No account server is configured on this core, so it can't sign in. Local content still works.".into()),
            Status::Pairing { .. } | Status::SignedIn { .. } => None,
        }
    }
}

/// One account record, with all routes to the same server. Never serialise its credentials.
#[derive(Clone)]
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
    clock: Mutex<Option<Arc<StampClock>>>,
    /// The same clock, for who can't wait: [Self::clock] is held for as long as a write is on its way.
    time: Arc<StampClock>,
    /// One at a time sends what waits in [Synced::pending].
    sending: Mutex<()>,
    /// When the account server was last told of the sign-outs it missed.
    left_tried: Mutex<Option<Instant>>,
    /// "full" or "helper" (see Config::role), and the addresses devices should use (empty: this machine's LAN address).
    role: String,
    advertise: Vec<String>,
    public_url: Mutex<String>,
    /// Core inside an app: it joins the account as that device and only reads it,
    /// never writing a server record, so no other device takes it for a zedTV server.
    in_app: std::sync::atomic::AtomicBool,
    /// In an app: the token its own requests carry, made at each start and never saved.
    launch_token: std::sync::OnceLock<String>,
    /// The port an app listens on for the account's other devices, as their server (share.rs). 0: it doesn't.
    share_port: std::sync::atomic::AtomicU16,
    /// When each position last went to the account (see [POSITION_EVERY]).
    positions_sent: Mutex<std::collections::HashMap<String, Instant>>,
    /// The profile this device is on (api/profiles.rs).
    profile: Mutex<String>,
    /// The live pairing code, if one is showing (in memory only: a restart forgets it, by design).
    pairing: Mutex<Option<PairingCode>>,
    /// Who is signing in to the account and could be let in from here: { code, name, choices }, for the app to show.
    asks: Mutex<Vec<serde_json::Value>>,
    /// zedTVs on the home network showing a sign-in code of their own (see [crate::nearby]), asked about the same way.
    nearby: Mutex<Vec<serde_json::Value>>,
    /// Codes that aren't asked about: this device's own, and those someone here turned away.
    not_asked: Mutex<Vec<String>>,
    account_pair: Mutex<Option<(String, String, i64)>>,
    /// When someone last looked at a page that shows the sign-in code (see [Link::want_code]).
    code_wanted: Mutex<Option<Instant>>,
    /// Sends positions held back by [POSITION_EVERY] once they're due (started on the first one held back).
    position_flusher: std::sync::Once,
    /// Wakes [Link::run]'s wait promptly on logout/login (see [Link::wait_run]) instead of after 300 s.
    run_wake: Mutex<()>,
    run_wake_cv: Condvar,
    run_epoch: std::sync::atomic::AtomicU64,
    /// Wakes the provider's deferral and list-rest waits on sign-in, a playlist write or a refresh asked for,
    /// without waking [Link::run] to ask the account again.
    data_wake: Mutex<()>,
    data_wake_cv: Condvar,
    data_epoch: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    rest_checks: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    data_wakes: std::sync::atomic::AtomicUsize,
    /// Bumped on every transition into a signed-in account (login, pair approval):
    /// background passes that deferred at startup (provider, matcher, shared and
    /// guides on embedded Android) end their deferral at once instead of waiting
    /// it out, so a fresh sign-in catches up immediately. A core launched already
    /// signed in never bumps it, keeping the startup deferrals for a plain relaunch.
    sign_in_epoch: std::sync::atomic::AtomicU64,
}

impl Link {
    pub fn set_in_app(&self, launch_token: String) {
        let _ = self.launch_token.set(launch_token);
        self.in_app.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn in_app(&self) -> bool {
        self.in_app.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub(crate) fn share_port(&self) -> u16 {
        self.share_port.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub(crate) fn set_share_port(&self, port: u16) {
        if self.share_port.swap(port, std::sync::atomic::Ordering::SeqCst) != port {
            // Its record in the account says where it is.
            self.wake_run();
        }
    }
    /// Whether the account's other devices have this core for their server.
    pub fn serves(&self) -> bool {
        !self.in_app() || self.share_port() != 0
    }
    pub fn name(&self) -> String {
        if self.in_app() {
            crate::device::client().1.clone()
        } else {
            device_name()
        }
    }

    pub(crate) fn device_kind(&self) -> &'static str {
        if self.in_app() {
            crate::device::client().0
        } else {
            "core"
        }
    }

    pub fn load(
        path: PathBuf,
        account_server: &str,
        port: u16,
        role: &str,
        advertise: Vec<String>,
    ) -> Arc<Link> {
        let mut saved: Saved = read_kept(&path).unwrap_or_default();
        let fresh = saved.access_secret.is_empty();
        if fresh {
            saved.access_secret = crypto::random_secret(24);
        }
        let client = (!account_server.is_empty()).then(|| AccountClient::new(account_server));
        // A different server than the one core signed in to: start over there.
        if let (Some(c), Some(s)) = (&client, &saved.server) {
            if c.base() != s {
                saved = Saved {
                    access_secret: saved.access_secret,
                    left: saved.left,
                    ..Default::default()
                };
            }
        }
        let status = load_status(client.is_some(), &saved);
        let fresh = fresh || saved.tag.is_empty();
        if saved.tag.is_empty() {
            saved.tag = crypto::random_secret(6);
        } // 6 bytes → 8 base64url characters
        let clock = Arc::new(StampClock::new(&saved.tag));
        let profile = saved_profile(&path);
        let link = Arc::new(Link {
            path,
            saved: Mutex::new(saved),
            status: Mutex::new(status.clone()),
            client,
            port,
            synced: Mutex::new(Synced::default()),
            cache_write: Mutex::new(()),
            clock: Mutex::new(Some(clock.clone())),
            time: clock,
            sending: Mutex::new(()),
            left_tried: Mutex::new(None),
            role: role.to_string(),
            advertise,
            public_url: Mutex::new(String::new()),
            in_app: Default::default(),
            launch_token: Default::default(),
            share_port: Default::default(),
            positions_sent: Mutex::new(Default::default()),
            profile: Mutex::new(profile),
            position_flusher: std::sync::Once::new(),
            pairing: Mutex::new(None),
            asks: Mutex::new(Vec::new()),
            nearby: Mutex::new(Vec::new()),
            not_asked: Mutex::new(Vec::new()),
            account_pair: Mutex::new(None),
            code_wanted: Mutex::new(None),
            run_wake: Mutex::new(()),
            run_wake_cv: Condvar::new(),
            run_epoch: std::sync::atomic::AtomicU64::new(0),
            data_wake: Mutex::new(()),
            data_wake_cv: Condvar::new(),
            data_epoch: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            rest_checks: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            data_wakes: std::sync::atomic::AtomicUsize::new(0),
            sign_in_epoch: std::sync::atomic::AtomicU64::new(0),
        });
        if fresh {
            link.save();
        }
        link.load_synced(matches!(status, Status::SignedIn { .. }));
        LIVE_LINKS.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&link));
        link
    }

    /// The account's playlists, settings and account-wide records as last read, kept beside the state file (with
    /// the same owner-only access: playlists hold credentials), so a start has them at once instead of after the
    /// account catches up.
    fn synced_path(&self) -> PathBuf {
        self.path.with_file_name("synced.json")
    }

    /// Core's own data folder: the folder holding its state file (the app's data folder, or a test's own).
    pub(crate) fn data_dir(&self) -> PathBuf {
        self.path.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
    }

    fn load_synced(&self, signed_in: bool) {
        let Some(mut v) = read_kept::<serde_json::Value>(&self.synced_path()) else {
            return;
        };
        let mut s = self.synced.lock().unwrap();
        // The catch-up sequence, so a restart pulls only what changed while core was off
        // instead of re-reading and re-decrypting every account record from zero. Trusted
        // only for the sign-in this state file still holds: a wiped or signed-out load
        // keeps 0 (a full pull), so another account's sequence can never skip its records.
        // A file from before profiles were read has let them go by: everything is read once more.
        if signed_in && v["profiles"] == true && v["reminders"] == true {
            s.seq = v["seq"].as_i64().unwrap_or(0);
            s.read = s.seq > 0;
        }
        s.read_at = v["readAt"].as_i64().unwrap_or(0);
        // Taken out, not copied: years of watching are thousands of records, and core answers nothing until they are in.
        let mut map = |k: &str| match v[k].take() {
            serde_json::Value::Object(o) => o.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
            _ => Default::default(),
        };
        let (playlists, settings, pending_positions, positions) = (map("pl"), map("st"), map("pendingWp"), map("wp"));
        // Pending is parsed first: while signed out it is what marks an account-shaped record as a
        // local change (written signed out), so the stale account copies in an old synced.json are
        // not restored as if they were this device's. Account-synced records that are not queued
        // in pending never load while signed out, for any collection.
        for r in v["pending"].as_array().into_iter().flatten() {
            if let (Some(c), Some(k)) = (r[0].as_str(), r[1].as_str()) {
                // One from before this was noted was written some time before now.
                let mut w = serde_json::from_value::<Unsent>(r[3].clone())
                    .unwrap_or_else(|_| Unsent { at: now_ms(), seed: c != "rm", account: signed_in && c == "rm", ..Default::default() });
                w.value = Some(r[2].clone()).filter(|v| !v.is_null());
                if signed_in || !w.account {
                    s.pending.insert((c.to_string(), k.to_string()), w);
                }
            }
        }
        let live_pending: std::collections::HashSet<(String, String)> = s
            .pending
            .iter()
            .filter(|(_, w)| w.value.is_some())
            .map(|(k, _)| k.clone())
            .collect();
        let pending_live =
            |coll: &str, key: &str| live_pending.contains(&(coll.to_string(), key.to_string()));
        s.playlists = playlists
            .into_iter()
            .filter(|(k, _)| signed_in || pending_live("pl", k))
            .collect();
        s.settings = settings
            .into_iter()
            .filter(|(k, _)| signed_in || pending_live("st", k))
            .collect();
        s.pending_positions = pending_positions;
        let local_positions: std::collections::HashSet<String> = s
            .pending
            .iter()
            .filter(|((c, _), w)| c.as_str() == "wp" && w.value.is_some())
            .map(|((_, k), _)| k.clone())
            .chain(s.pending_positions.keys().cloned())
            .collect();
        s.positions = positions
            .into_iter()
            .filter(|(k, _)| signed_in || local_positions.contains(k))
            .collect();
        for r in v["shared"].as_array().into_iter().flatten() {
            let (Some(c), Some(k)) = (r[0].as_str(), r[1].as_str()) else {
                continue;
            };
            if !signed_in {
                // Only local watch state whose signed-out write is queued in pending survives.
                // Account-shared server records (and every other account-only collection) must not
                // leak into a signed-out core from a stale synced.json.
                if !KEPT.contains(&c) {
                    continue;
                }
                if !pending_live(c, k) {
                    continue;
                }
            }
            s.shared
                .insert((c.to_string(), k.to_string()), r[2].clone());
        }
    }

    fn save_synced(&self) -> bool {
        let _write = self.cache_write.lock().unwrap();
        let v = {
            let s = self.synced.lock().unwrap();
            json!({ "seq": s.seq, "readAt": s.read_at, "profiles": true, "reminders": true, "pl": s.playlists, "st": s.settings, "wp": s.positions, "pendingWp": s.pending_positions,
                "pending": s.pending.iter().map(|((c, k), w)| json!([c, k, w.value, w])).collect::<Vec<_>>(),
                "shared": s.shared.iter().map(|((c, k), v)| json!([c, k, v])).collect::<Vec<_>>() })
        };
        let text = v.to_string();
        if std::fs::read_to_string(self.synced_path()).is_ok_and(|old| old == text) {
            return true;
        }
        match write_kept(&self.synced_path(), &text) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("jasktv-core: can't write {}: {e}", self.synced_path().display());
                false
            }
        }
    }

    pub fn access_secret(&self) -> String {
        self.saved.lock().unwrap().access_secret.clone()
    }

    /// A new access secret: every device picks it up from core's record; old links stop working.
    pub fn new_secret(&self) {
        self.saved.lock().unwrap().access_secret = crypto::random_secret(24);
        self.save();
        self.wake_run();
    }

    /// Whether a request carrying `presented` may use core: the access secret, a paired client's token, or (inside an
    /// app) this launch's token.
    pub fn token_ok(&self, presented: &str) -> bool {
        !presented.is_empty()
            && (self.launch_token.get().is_some_and(|t| t == presented)
                || presented == self.access_secret()
                || self.paired_client_ok(presented))
    }

    /// What a browser signed in to this server's pages holds (see access.rs): made from the access secret, so a new
    /// secret signs every browser out, and it can't be used anywhere the secret is asked for.
    pub fn browser_cookie(&self) -> String {
        hash_text(&format!("browser|{}", self.access_secret()))
    }

    /// The account's playlists and settings as core last read them.
    pub fn synced<R>(&self, f: impl FnOnce(&Synced) -> R) -> R {
        f(&self.synced.lock().unwrap())
    }
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
    fn set_status(&self, s: Status) {
        *self.status.lock().unwrap() = s;
    }

    /// Wakes [Link::run] out of [Link::wait_run] now (login/logout changed the sign-in state).
    /// The epoch is bumped before taking the lock and the notify happens under it, so a wake
    /// racing the waiter's epoch check is either seen by that check or delivered to the wait.
    fn wake_run(&self) {
        self.run_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        {
            let _guard = self.run_wake.lock().unwrap();
            self.run_wake_cv.notify_all();
        }
        self.wake_data();
    }

    /// Whether a record of [coll]/[key] is something the data waits read: a playlist or the TMDB key.
    fn wakes_data(coll: &str, key: &str) -> bool {
        coll == "pl" || (coll == "st" && key == "tmdbKey")
    }

    /// Wakes the provider's waits now (a playlist was written, a sign-in moved, or a refresh was asked for).
    pub(crate) fn wake_data(&self) {
        #[cfg(test)]
        self.data_wakes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.data_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _guard = self.data_wake.lock().unwrap();
        self.data_wake_cv.notify_all();
    }

    pub(crate) fn data_epoch(&self) -> u64 {
        self.data_epoch.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Waits up to `timeout` for a [Link::wake_data] after `epoch`; the epoch is rechecked under the lock so a
    /// wake landing between the caller's check and this wait returns at once, and a spurious wake rests again.
    pub(crate) fn wait_data_change(&self, epoch: u64, timeout: Duration) {
        let end = Instant::now() + timeout;
        let mut guard = self.data_wake.lock().unwrap();
        loop {
            if self.data_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch {
                return;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            guard = self.data_wake_cv.wait_timeout(guard, left).unwrap().0;
        }
    }

    /// Whether a [Link::wake_run] landed since `epoch` was read (a sign-in state change:
    /// login or logout). The pairing poll checks this to abandon its code at once instead of
    /// polling it to expiry after a logout.
    fn woke_since(&self, epoch: u64) -> bool {
        self.run_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch
    }

    /// Waits up to `timeout` for a [Link::wake_run] after `epoch` (captured before the work
    /// that precedes the wait, so a wake landing during that work is not lost by reading the
    /// epoch only here). The epoch is rechecked under the lock, closing the window between
    /// that check and the wait itself: a wake in between changes it, so this returns at once.
    fn wait_run_since(&self, epoch: u64, timeout: Duration) {
        let end = Instant::now() + timeout;
        let mut guard = self.run_wake.lock().unwrap();
        loop {
            if self.woke_since(epoch) {
                return;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            guard = self.run_wake_cv.wait_timeout(guard, left).unwrap().0;
        }
    }

    /// Waits up to `timeout` for a [Link::wake_run] from now.
    fn wait_run(&self, timeout: Duration) {
        self.wait_run_since(
            self.run_epoch.load(std::sync::atomic::Ordering::SeqCst),
            timeout,
        );
    }

    /// Waits up to `timeout` while the sign-in epoch stays `epoch`; true when it moved. Rests until a wake
    /// instead of checking every half second, and wakes at once on a sign-in.
    pub(crate) fn wait_sign_in_change(&self, epoch: u64, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        let mut seen = self.run_epoch.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(test)]
        self.rest_checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        loop {
            if self.sign_in_epoch() != epoch {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let guard = self.run_wake.lock().unwrap();
            if self.run_epoch.load(std::sync::atomic::Ordering::SeqCst) != seen {
                drop(guard);
                seen = self.run_epoch.load(std::sync::atomic::Ordering::SeqCst);
                continue;
            }
            let _ = self.run_wake_cv.wait_timeout(guard, left).unwrap();
            seen = self.run_epoch.load(std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[cfg(test)]
    pub(crate) fn rest_checks(&self) -> usize {
        self.rest_checks.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn reset_rest_checks(&self) {
        self.rest_checks.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn sign_in_moved_for_test(&self) {
        self.sign_in_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.wake_run();
    }

    #[cfg(test)]
    pub(crate) fn spurious_data_wake_for_test(&self) {
        let _guard = self.data_wake.lock().unwrap();
        self.data_wake_cv.notify_all();
    }

    #[cfg(test)]
    fn spurious_run_wake_for_test(&self) {
        let _guard = self.run_wake.lock().unwrap();
        self.run_wake_cv.notify_all();
    }

    /// The current sign-in epoch (see the `sign_in_epoch` field): background
    /// deferrals snapshot it at start and end early when it moves.
    pub fn sign_in_epoch(&self) -> u64 {
        self.sign_in_epoch.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A transition into a signed-in account just landed (email login or phone
    /// pair approval): bump the sign-in epoch so deferred background passes
    /// start now, reset the catch-up point unless this is the same account
    /// signing in again (see [same_account_sign_in]), and wake the run loop.
    /// [previous] is the saved state from before the new sign-in was stored;
    /// the caller stores the new sign-in (and saves) first, then calls this.
    fn begin_sign_in_catchup(&self, previous: &Saved) {
        self.sign_in_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (device_id, email) = {
            let s = self.saved.lock().unwrap();
            (s.device_id.clone(), s.email.clone())
        };
        if !same_account_sign_in(previous, device_id.as_deref(), email.as_deref()) {
            // A fresh account (or no complete sign-in before): the saved sequence,
            // stamps and account copies belong to whatever came before and would
            // skip this account's records. Drop them — pending local writes stay,
            // re-applied as local records by the demotion — so the next catch-up
            // reads the account from zero.
            self.demote_to_local(email.is_some() && previous.email == email);
        }
        eprintln!("jasktv-core: signed in — catching up with the account now");
        self.wake_run();
    }

    fn save(&self) {
        // One at a time, each with what's true when its turn comes: they'd share the file they're written through.
        static WRITING: Mutex<()> = Mutex::new(());
        let _writing = WRITING.lock().unwrap();
        let text =
            serde_json::to_string_pretty(&*self.saved.lock().unwrap()).expect("state serialises");
        if let Err(e) = write_kept(&self.path, &text) {
            eprintln!("jasktv-core: can't write {}: {e}", self.path.display());
        }
    }

    /// Forgets the saved sign-in here (fresh access secret, stamp tag kept) and the account's copies, keeping what is this
    /// device's own: sign-out and the run loop's repairs share this. (The account keeps all of it.)
    ///
    /// Who paired with this device by its own code stays: each has a token of its own that the account never saw, and the
    /// secret the account's devices knew is a new one. Not when the account threw this device out (`thrown_out`): it may
    /// be lost.
    fn clear_saved_account(&self, thrown_out: bool) {
        {
            let mut s = self.saved.lock().unwrap();
            let old = std::mem::take(&mut *s);
            *s = Saved { access_secret: crypto::random_secret(24), tag: old.tag, left: old.left, ..Default::default() };
            if thrown_out {
                s.ended_at = Some(now_ms());
            } else {
                (s.paired_clients, s.paired_mesh_key, s.pair_epoch) = (old.paired_clients, old.paired_mesh_key, old.pair_epoch);
                s.ended_at = old.ended_at;
            }
        }
        self.save();
        self.demote_to_local(false);
    }

    /// When (ms) this device was signed out from elsewhere: taken off the account on another device, or the account is
    /// gone. None when it was signed out here, and after the next sign-in.
    pub fn signed_out_elsewhere(&self) -> Option<i64> {
        self.saved.lock().unwrap().ended_at
    }

    /// Signs in with email and password (no phone needed): core gets its own session as a "core" device and the
    /// account key from the vault's password copy. The password itself is never stored.
    pub fn login(&self, email: &str, password: &str) -> Result<String, String> {
        let client = self
            .client
            .as_ref()
            .ok_or("account_server isn't set in core's config")?;
        let keys = crypto::password_keys(email, password);
        let signed = client
            .login(email, &keys.login_key, &self.name(), self.device_kind())
            .map_err(|e| e.to_string())?;
        let me = client.me(&signed.token).map_err(|e| {
            // Not kept, so it mustn't stay on the account as a device either.
            let _ = client.sign_out(&signed.token);
            e.to_string()
        })?;
        let unlocked = me["vault"]
            .as_str()
            .and_then(crypto::vault_password_part)
            .and_then(|part| crypto::unwrap_with_key(part, &keys.wrap_key));
        let Some(account_key) = unlocked else {
            let _ = client.sign_out(&signed.token);
            return Err("signed in, but the password doesn't unlock the account's synced data (the vault has no password copy); \
                sign core in from your phone instead".into());
        };
        self.finish_sign_in(client, signed, &account_key)
    }

    /// Keeps a sign-in that has the account's key, and catches up with the account.
    fn finish_sign_in(&self, client: &AccountClient, signed: SignIn, account_key: &AccountKey) -> Result<String, String> {
        let previous = self.saved.lock().unwrap().clone();
        {
            let mut s = self.saved.lock().unwrap();
            s.server = Some(client.base().to_string());
            s.token = Some(signed.token);
            s.device_id = Some(signed.device_id);
            s.email = Some(signed.user.email.clone());
            s.account_key = Some(crypto::key_to_text(account_key));
            s.record_rev = 0;
            s.ended_at = None;
            // Signing in over an earlier sign-in, which may have been taken off the account with others (a password
            // reset): those knew the secret, and this device's new id hides that they left.
            if previous.device_id.is_some() {
                s.access_secret = crypto::random_secret(24);
            }
        }
        self.save();
        self.begin_sign_in_catchup(&previous);
        self.set_status(Status::SignedIn {
            email: signed.user.email.clone(),
        });
        self.publish(client)
            .map_err(|e| format!("signed in, but couldn't write core's record: {e}"))?;
        // What was entered and watched while signed out seeds the account now (publish caught up first).
        self.flush_pending();
        self.wake_run();
        Ok(signed.user.email)
    }

    fn account_client(&self) -> Result<&AccountClient, String> {
        self.client.as_ref().ok_or_else(|| "account_server isn't set in core's config".into())
    }

    /// Whether signing in is on the account server's own page ("codes"), or by a password typed here.
    pub fn sign_in_methods(&self) -> Result<serde_json::Value, String> {
        let codes = self.account_client()?.emails_codes().map_err(|e| e.message)?;
        Ok(serde_json::json!({ "codes": codes }))
    }

    /// Signs out, keeping only what was made here without the account. See [Self::logout_keeping].
    pub fn logout(&self) -> Result<(), String> {
        self.logout_keeping(false)
    }

    /// Removes core's record and ends its session (it leaves the device list), and forgets the account key.
    /// Signing out always works here. When the account server can't be reached it is told later ([Self::tell_left]).
    /// `keep`: what the account had for this device stays on it as its own, and goes to the next account signed in to, as
    /// far as that one lacks it.
    pub fn logout_keeping(&self, keep: bool) -> Result<(), String> {
        let mut away = false;
        // What the account hasn't got goes there first: it isn't kept here afterwards. To keep things they're read once more.
        if self.has_account() && (keep || self.synced(|s| !s.pending_positions.is_empty() || !s.pending.is_empty())) {
            match self.read_account() {
                Ok(()) => self.flush_pending(),
                Err(e) => away = e.status == 0,
            }
        }
        let (token, id, rev, account_key) = {
            let s = self.saved.lock().unwrap();
            (
                s.token.clone(),
                s.device_id.clone(),
                s.record_rev,
                s.account_key.as_deref().and_then(crypto::key_from_text),
            )
        };
        if let (Some(client), Some(token)) = (self.client.as_ref(), token) {
            let mut left = Left { server: client.base().to_string(), token, records: Vec::new() };
            let clock_guard = self.clock.lock().unwrap();
            if let (Some(id), Some(key), Some(clock)) = (id.as_ref(), account_key.as_ref(), clock_guard.as_ref()) {
                if !away {
                    match client.records_pull(&left.token, i64::MAX - 1, 1) {
                        Ok(p) => clock.observe_server(p.now),
                        Err(e) => away = e.status == 0,
                    }
                }
                let synced = self.synced.lock().unwrap();
                let held = synced.stamps.get(&("core".to_string(), id.clone())).map_or("", String::as_str);
                left.records.push(records::seal(key, "core", id, &clock.next_after(held), None));
                // Changed on this account and never sent: sealed, they can still get there.
                for ((coll, k), w) in synced.pending.iter().filter(|(_, w)| w.account && !w.refused) {
                    left.records.push(records::seal(key, coll, k, &self.stamp_of(w), w.value.clone()));
                }
                for (k, v) in synced.pending_positions.iter().filter(|(k, _)| !synced.pending.contains_key(&("wp".to_string(), k.to_string()))) {
                    left.records.push(records::seal(key, "wp", k, &clock.at(v["t"].as_i64().unwrap_or(0), ""), Some(v.clone())));
                }
            }
            drop(clock_guard);
            if let (Some(id), true) = (id.as_ref(), rev > 0 && !away) {
                let gone = PushItem {
                    kind: "core".into(),
                    id: id.clone(),
                    base_rev: rev,
                    updated_at: now_ms(),
                    deleted: true,
                    data: None,
                };
                let _ = client.push(&left.token, vec![gone]);
            }
            if away || !tell(&left) {
                eprintln!("jasktv-core: the account server can't be reached; signed out here, and it is told later");
                self.saved.lock().unwrap().left.push(left);
                *self.left_tried.lock().unwrap() = Some(Instant::now());
            }
        }
        {
            // Nothing is sent between the two: what is there already would be taken off the list again.
            let _one = self.sending.lock().unwrap_or_else(|e| e.into_inner());
            if keep { self.make_local(); }
            self.clear_saved_account(false);
        }
        self.set_status(if self.client.is_some() {
            Status::Waiting("Starting sign-in…".into())
        } else {
            Status::Standalone
        });
        self.wake_run();
        Ok(())
    }

    /// Everything the account had for this device becomes its own: here without an account, and for the next one.
    fn make_local(&self) {
        let mut guard = self.synced.lock().unwrap();
        let s = &mut *guard;
        // As old as the last look at the account: what was removed there since stays removed.
        let at = if s.read_at > 0 { s.read_at } else { now_ms() };
        s.pending.retain(|_, w| !w.account || w.value.is_some());
        for w in s.pending.values_mut() { (w.account, w.own) = (false, None); }
        let one = |coll: &str, k: &String, v: &serde_json::Value| ((coll.to_string(), k.clone()), v.clone());
        let all: Vec<_> = s.playlists.iter().map(|(k, v)| one("pl", k, v))
            .chain(s.settings.iter().map(|(k, v)| one("st", k, v)))
            .chain(s.positions.iter().map(|(k, v)| one("wp", k, v)))
            .chain(s.shared.iter().filter(|((c, _), _)| KEPT.contains(&c.as_str())).map(|((c, k), v)| one(c, k, v)))
            .collect();
        for (k, v) in all {
            s.pending.entry(k).or_insert_with(|| Unsent { at, ..Default::default() }).value = Some(v);
        }
        drop(guard);
        self.save_synced();
    }

    /// Tells the account server of the sign-outs it missed, now and then until it has heard.
    fn tell_left(&self) {
        let all = self.saved.lock().unwrap().left.clone();
        if all.is_empty() { return; }
        {
            let mut tried = self.left_tried.lock().unwrap();
            if tried.is_some_and(|t| t.elapsed() < Duration::from_secs(300)) { return; }
            *tried = Some(Instant::now());
        }
        for l in all.iter().filter(|l| tell(l)) {
            self.saved.lock().unwrap().left.retain(|x| x.token != l.token);
            self.save();
        }
    }

    pub fn invite_start(&self) -> Result<serde_json::Value, String> {
        let (token, client) = self.approve_auth()?;
        let mut invite = client.invite_start(&token).map_err(|e| e.message)?;
        let code = invite["code"]
            .as_str()
            .ok_or("No invitation code returned")?;
        invite["link"] = serde_json::json!(format!("{}/pair#invite={code}", client.base()));
        Ok(invite)
    }

    pub fn invite_info(&self, code: &str) -> Result<serde_json::Value, String> {
        let (token, client) = self.approve_auth()?;
        let mut info = client.invite_info(&token, code).map_err(|e| e.message)?;
        if let Some(pair) = info["code"].as_str() {
            info["device"] = self.pair_approve_info(pair, "")?;
        }
        Ok(info)
    }

    pub fn invite_cancel(&self, code: &str) -> Result<serde_json::Value, String> {
        let (token, client) = self.approve_auth()?;
        client.invite_cancel(&token, code).map_err(|e| e.message)
    }

    pub fn invite_claim(&self, code: &str) -> Result<serde_json::Value, String> {
        if self.has_account() {
            return Err("This device is already signed in.".into());
        }
        let client = self
            .client
            .as_ref()
            .ok_or("Account service is not configured")?;
        self.want_code();
        let mut own = None;
        for _ in 0..50 {
            own = self.account_pair.lock().unwrap().clone();
            if own.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let (pair, secret, expires) = own.ok_or("Wait for this device's sign-in code.")?;
        if expires <= now_ms() {
            return Err("Your sign-in code expired. Try again shortly.".into());
        }
        client
            .invite_claim(code, &pair, &secret)
            .map_err(|e| e.message)
    }

    /// What an entered sign-in code would approve (device name + the fingerprint the TV shows to check).
    /// [scanned]: the device's own key, when its QR code was read. It has to be the one the account server names, or the
    /// account's key would go to whoever that belongs to; the six digits alone can be made to match.
    pub fn pair_approve_info(&self, code: &str, scanned: &str) -> Result<serde_json::Value, String> {
        let (token, client) = self.approve_auth()?;
        let code = normalize_pair_code(code);
        let info = client.pair_info(&token, &code).map_err(|e| e.message)?;
        let tv_key = info["tvKey"].as_str().unwrap_or("");
        if !scanned.is_empty() && scanned != tv_key {
            return Err("That code isn't the one this device is showing. Scan it again.".into());
        }
        Ok(serde_json::json!({
            "code": code,
            "name": info["device"]["name"].as_str().unwrap_or("a device"),
            "kind": info["device"]["kind"].as_str().unwrap_or("device"),
            "fingerprint": crypto::pair_fingerprint(tv_key),
            "expiresAt": info["expiresAt"],
        }))
    }

    /// Approves a sign-in code shown on a TV/server: seals this account's key to its key, as a signed-in phone does.
    pub fn pair_approve(&self, code: &str, fingerprint: &str, scanned: &str) -> Result<String, String> {
        let (token, account_key, client) = self.approve_auth_key()?;
        let code = normalize_pair_code(code);
        let info = client.pair_info(&token, &code).map_err(|e| e.message)?;
        let tv_key = info["tvKey"]
            .as_str()
            .ok_or("that code has expired or doesn't exist; show a new one on the TV")?;
        if crypto::pair_fingerprint(tv_key) != fingerprint || (!scanned.is_empty() && scanned != tv_key) {
            return Err("The device fingerprint changed. Check the code again.".into());
        }
        let name = info["device"]["name"]
            .as_str()
            .unwrap_or("a device")
            .to_string();
        let (phone_key, sealed) =
            crypto::seal_for_device(&account_key, tv_key, &code).map_err(|e| e.to_string())?;
        client
            .pair_approve(&token, &code, &phone_key, &sealed)
            .map_err(|e| e.message)?;
        Ok(name)
    }

    /// Asks who is signing in to the account now, and tells the app when that changed.
    pub fn refresh_asks(&self) {
        let Ok((token, client)) = self.approve_auth() else { return };
        let Ok(got) = client.asks(&token) else { return }; // A server from before this has nobody asking.
        {
            let mut held = self.asks.lock().unwrap();
            let next: Vec<_> = got["asks"].as_array().into_iter().flatten().filter_map(|a| {
                let code = a["code"].as_str()?;
                // One that's showing keeps its numbers as they are.
                Some(held.iter().find(|h| h["code"] == code).cloned().unwrap_or_else(|| serde_json::json!({ "code": code,
                    "until": a["expiresAt"], "name": a["device"]["name"].as_str().unwrap_or("A device"), "choices": crypto::number_choices(&crypto::pair_fingerprint(a["tvKey"].as_str().unwrap_or(""))) })))
            }).collect();
            if *held == next { return; }
            *held = next;
        }
        crate::lanpeer::receive(serde_json::json!({ "asks": self.asks() }));
    }
    /// Everyone this device can let in now: who gave the account's address, then who is signing in on the home network.
    pub fn asks(&self) -> Vec<serde_json::Value> {
        if !self.has_account() { return Vec::new(); }
        let mut all = self.asks.lock().unwrap().clone();
        let not = self.not_asked.lock().unwrap();
        for n in self.nearby.lock().unwrap().iter() {
            let code = n["code"].as_str().unwrap_or("");
            if n["until"].as_i64().unwrap_or(0) > now_ms() && !not.iter().any(|c| c == code) && !all.iter().any(|a| a["code"] == code) { all.push(n.clone()); }
        }
        all
    }

    /// The home network changed who is signing in on it.
    pub(crate) fn nearby(&self, change: impl FnOnce(&mut Vec<serde_json::Value>)) {
        let before = self.asks();
        change(&mut self.nearby.lock().unwrap());
        let now = self.asks();
        if now != before { crate::lanpeer::receive(serde_json::json!({ "asks": now })); }
    }

    fn never_ask(&self, code: &str) {
        let mut not = self.not_asked.lock().unwrap();
        if not.len() >= 64 { not.remove(0); }
        not.push(code.to_string());
    }

    /// Someone here answered: with the number they see on the device, which lets it in, or with anything else, which turns it away.
    pub fn answer_ask(&self, code: &str, number: &str) -> Result<serde_json::Value, String> {
        let Some(asked) = self.asks().into_iter().find(|a| a["code"] == code) else { return Err("That sign-in has run out. Start again on the other device.".into()) };
        // On the home network: its key came from the device itself, and has to be the one the account server names too.
        if let Some(key) = asked["key"].as_str() {
            let done = if crypto::pair_fingerprint(key) == number { self.pair_approve(code, number, key).map(|name| serde_json::json!({ "in": true, "name": name })) }
                else { Ok(serde_json::json!({ "in": false })) };
            if done.is_ok() { self.never_ask(code); }
            return done;
        }
        let (token, client) = self.approve_auth()?;
        let info = client.pair_info(&token, code).map_err(|e| e.message);
        let right = info.as_ref().is_ok_and(|i| i["tvKey"].as_str().is_some_and(|k| crypto::pair_fingerprint(k) == number));
        let done = if right { self.pair_approve(code, number, "").map(|name| serde_json::json!({ "in": true, "name": name })) }
            else { client.refuse_ask(&token, code).map(|_| serde_json::json!({ "in": false })).map_err(|e| e.message) };
        if done.is_ok() { self.asks.lock().unwrap().retain(|a| a["code"] != code); }
        done
    }

    /// What this device calls itself however often it signs in: what the system knows it by, or else this install's own tag.
    fn install(&self) -> String {
        crate::device::install().unwrap_or_else(|| self.saved.lock().unwrap().tag.clone())
    }

    /// Where any other screen in this home opens this computer's page: at the account server's own address, which leads here.
    pub fn screen_link(&self) -> Result<serde_json::Value, String> {
        let page = crate::screen_page().ok_or("no page for other screens")?;
        let (token, client) = self.approve_auth()?;
        let open = client.screen_here(&token, page.trim_start_matches("http://")).map_err(|e| e.message)?;
        Ok(serde_json::json!({ "open": open }))
    }

    /// The account's address, its plan, and the devices signed in to it, this one marked.
    pub fn account_devices(&self) -> Result<serde_json::Value, String> {
        let (token, client) = self.approve_auth()?;
        let me = client.me(&token).map_err(|e| e.message)?;
        let own = self.identity().map(|(id, _)| id);
        let devices: Vec<serde_json::Value> = me["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| serde_json::json!({ "id": d["id"], "name": d["name"], "kind": d["kind"], "lastSeen": d["lastSeen"],
                "this": own.is_some() && d["id"].as_str() == own.as_deref() }))
            .collect();
        // plan: what the account pays for ({ name, active, until, how }); a server from before plans doesn't say.
        Ok(serde_json::json!({ "email": me["user"]["email"], "devices": devices, "plan": me["plan"] }))
    }

    /// Signs another device out of the account. This one leaves with [Self::logout], which also clears what it holds.
    pub fn remove_account_device(&self, id: &str) -> Result<serde_json::Value, String> {
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
            return Err("That isn't one of your devices.".into());
        }
        if self.identity().is_some_and(|(own, _)| own == id) {
            return Err("Sign out to take this device off your account.".into());
        }
        let (token, client) = self.approve_auth()?;
        match client.remove_device(&token, id) {
            Ok(_) => {}
            // Already gone is what was asked for.
            Err(e) if e.status == 404 => {}
            Err(e) => return Err(e.message),
        }
        // A server's addresses go with it, or every device would go on trying them.
        if self.shared("core", id).is_some() {
            self.remove_and_share("core", id, |_| {})?;
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    fn approve_auth(&self) -> Result<(String, AccountClient), String> {
        let token = self
            .saved
            .lock()
            .unwrap()
            .token
            .clone()
            .ok_or("sign in first, then approve the other device")?;
        let client = AccountClient::new(
            self.client
                .as_ref()
                .ok_or("account_server isn't set in core's config")?
                .base(),
        );
        Ok((token, client))
    }

    fn approve_auth_key(&self) -> Result<(String, crypto::AccountKey, AccountClient), String> {
        let (token, client) = self.approve_auth()?;
        let key = self
            .saved
            .lock()
            .unwrap()
            .account_key
            .as_deref()
            .and_then(crypto::key_from_text)
            .ok_or("core has no account key; sign in again")?;
        Ok((token, key, client))
    }

    pub fn set_public_url(&self, url: &str) {
        *self.public_url.lock().unwrap() = url.to_string();
    }

    /// Core's device id and the account key, once signed in.
    pub fn identity(&self) -> Option<(String, AccountKey)> {
        let s = self.saved.lock().unwrap();
        Some((
            s.device_id.clone()?,
            s.account_key.as_deref().and_then(crypto::key_from_text)?,
        ))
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
        if let Some(id) = self.identity() {
            return Some(id);
        }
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
        if crypto::key_from_text(key_text).is_none() {
            return;
        }
        self.saved.lock().unwrap().paired_mesh_key = Some(key_text.to_string());
        self.save();
    }

    /// Whether a presented secret is a paired client's token (hashes only are kept).
    pub fn paired_client_ok(&self, presented: &str) -> bool {
        let hash = hash_text(presented);
        self.saved
            .lock()
            .unwrap()
            .paired_clients
            .iter()
            .any(|c| c.token_hash == hash)
    }

    /// Starts a pairing: a fresh 8-character code (only its hash is kept), good for 5 minutes.
    /// Shown where the operator can see it (panel/console) — that local sighting is the proof.
    pub fn pair_begin(&self) -> (String, i64) {
        let code = pair_code();
        let expires_at = now_ms() + 5 * 60_000;
        *self.pairing.lock().unwrap() = Some(PairingCode {
            hash: hash_text(&code),
            code: code.clone(),
            expires_at,
            attempts: 0,
        });
        (code, expires_at)
    }

    /// The live pairing code (and its expiry), for the server's panel to show its operator.
    pub fn pairing_current(&self) -> Option<(String, i64)> {
        let p = self.pairing.lock().unwrap();
        let p = p.as_ref()?;
        if p.expires_at <= now_ms() {
            return None;
        }
        Some((p.code.clone(), p.expires_at))
    }

    /// Exchanges a pairing code for a per-client token + the current mesh key. The code is
    /// single-use and dies after 5 wrong tries or expiry.
    pub fn pair_exchange(&self, code: &str, name: &str, kind: &str) -> Option<(String, String)> {
        {
            let mut p = self.pairing.lock().unwrap();
            let pc = p.as_mut()?;
            if pc.expires_at <= now_ms() {
                *p = None;
                return None;
            }
            if pc.hash != hash_text(code) {
                pc.attempts += 1;
                if pc.attempts >= 5 {
                    *p = None;
                }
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
        self.saved
            .lock()
            .unwrap()
            .paired_clients
            .iter()
            .map(|c| (c.id.clone(), c.name.clone(), c.kind.clone(), c.created_at))
            .collect()
    }

    /// Revokes a paired client and rotates the mesh-key epoch: every paired device must re-pair.
    pub fn revoke_paired(&self, id: &str) -> bool {
        let removed = {
            let mut s = self.saved.lock().unwrap();
            let before = s.paired_clients.len();
            s.paired_clients.retain(|c| c.id != id);
            let removed = s.paired_clients.len() != before;
            if removed {
                s.pair_epoch += 1;
            }
            removed
        };
        if removed {
            self.save();
        }
        removed
    }

    /// Reads the account's records now (for commands that run without the server loop).
    /// Whether it was read.
    pub fn catch_up_now(&self) -> bool {
        match self.read_account() {
            Ok(()) => return true,
            Err(e) if e.code == "state" => {}
            Err(e) => eprintln!("jasktv-core: can't read the account: {e}"),
        }
        false
    }

    fn read_account(&self) -> Result<(), jasktv_engine::account::AccountError> {
        let client = self.client.as_ref().ok_or_else(|| missing("account server"))?;
        let (token, key) = {
            let s = self.saved.lock().unwrap();
            (
                s.token.clone(),
                s.account_key.as_deref().and_then(crypto::key_from_text),
            )
        };
        let (Some(token), Some(key)) = (token, key) else { return Err(missing("token or key")) };
        let clock = self.clock.lock().unwrap();
        self.catch_up(client, &token, &key, clock.as_ref().expect("clock"))
    }

    /// Copies TMDB matches of [source] from a device on the home network into [take] (rows: how many were new).
    /// (whether the device had them, rows added).
    pub fn copy_from(
        &self,
        device: Option<&str>,
        addr: std::net::SocketAddr,
        source: &str,
        mut take: impl FnMut(&serde_json::Value) -> usize,
    ) -> Result<(bool, usize), String> {
        let mut added = 0;
        let found = self.copy_part(device, addr, source, "tmdb", |chunk| added += take(chunk))?;
        Ok((found, added))
    }

    /// Copies one part of [source] from a device on the home network, chunk by chunk. false: it doesn't have it.
    pub(crate) fn copy_part(
        &self,
        device: Option<&str>,
        addr: std::net::SocketAddr,
        source: &str,
        part: &str,
        take: impl FnMut(&serde_json::Value),
    ) -> Result<bool, String> {
        let (me, key) = {
            let s = self.saved.lock().unwrap();
            (
                s.device_id.clone().ok_or("core isn't signed in")?,
                s.account_key
                    .as_deref()
                    .and_then(crypto::key_from_text)
                    .ok_or("core has no account key")?,
            )
        };
        jasktv_engine::lan::fetch(&key, &me, device, addr, source, part, take)
    }

    /// Runs for the life of core: signs in when it isn't, then keeps its record current.
    pub fn run(self: Arc<Self>) {
        let Some(client) = &self.client else { return };
        loop {
            self.tell_left();
            let (signed_in, partial, token) = {
                let s = self.saved.lock().unwrap();
                let (signed_in, partial) = account_gate(&s);
                (signed_in, partial, s.token.clone())
            };
            if !signed_in {
                if partial {
                    // Stale half-saved sign-in (a crash or old build mid-write): it can never
                    // publish, so clear it locally like a logout and show a fresh sign-in code.
                    eprintln!("jasktv-core: saved sign-in is incomplete; clearing it and showing a new sign-in code");
                    self.clear_saved_account(false);
                    self.set_status(Status::Waiting("Starting sign-in…".into()));
                }
                let epoch = self.run_epoch.load(std::sync::atomic::Ordering::SeqCst);
                if self.in_app() && !self.code_wanted() {
                    self.wait_run_since(epoch, Duration::from_secs(60));
                    continue;
                }
                self.pair(client);
                *self.account_pair.lock().unwrap() = None;
                continue;
            }
            // Captured before publish: a logout/login waking the loop during publish must not
            // be slept through below (the wake would predate wait_run_since's epoch read).
            let epoch = self.run_epoch.load(std::sync::atomic::Ordering::SeqCst);
            let mut again = Duration::from_secs(300);
            match self.publish(client) {
                Ok(()) => self.flush_pending(),
                // Signed out, or in to another account, while that was asked: it says nothing of how things are now.
                Err(_) if self.saved.lock().unwrap().token != token => continue,
                Err(e) if e.status == 401 || e.code == "state" => {
                    // Signed out from a phone (removed from the device list), or the saved
                    // sign-in is missing pieces publish needs ("state"): sign in again at
                    // once instead of waiting out the interval. Pending local writes stay; synced
                    // account copies are dropped (clear_saved_account).
                    eprintln!("jasktv-core: saved sign-in no longer works ({e}); showing a new sign-in code");
                    self.clear_saved_account(e.status == 401);
                    self.set_status(Status::Waiting("Starting sign-in…".into()));
                    continue;
                }
                Err(e) => {
                    eprintln!("jasktv-core: couldn't update its record in your account: {e}");
                    // No network, and something waits for it.
                    if e.status == 0 && self.synced(|s| s.pending.values().any(|w| !w.refused)) { again = Duration::from_secs(60); }
                }
            }
            self.wait_run_since(epoch, again);
        }
    }

    /// A page with this device's sign-in code is open. Without one an app makes none and asks the account server
    /// nothing: signing in is optional, and it was asked every three seconds for as long as the app ran.
    pub fn want_code(&self) {
        let before = self.code_wanted();
        *self.code_wanted.lock().unwrap() = Some(Instant::now());
        if !before && self.in_app() && !self.has_account() {
            self.wake_run();
        }
    }

    /// For as long as a code lasts after the page was last seen: someone making an account in the browser, or going to
    /// the other device, has left it.
    fn code_wanted(&self) -> bool {
        self.code_wanted.lock().unwrap().is_some_and(|at| at.elapsed() < Duration::from_secs(600))
    }

    /// One sign-in code, shown until the phone approves it or it expires.
    fn pair(&self, client: &AccountClient) {
        // A login/logout during this attempt abandons the code: run() then mints a fresh one
        // at once instead of this poll running to expiry (10 minutes on the account server)
        // with a code nobody is showing any more.
        let epoch = self.run_epoch.load(std::sync::atomic::Ordering::SeqCst);
        let key = PairKey::new();
        let public = key.public_text();
        let start = match client.pair_start(&public, &self.name(), self.device_kind(), &self.install()) {
            Ok(s) => s,
            Err(e) => {
                if self.woke_since(epoch) {
                    return;
                }
                self.set_status(Status::Waiting(format!(
                    "Can't start sign-in: {e}. Trying again shortly."
                )));
                self.wait_run(Duration::from_secs(8));
                return;
            }
        };
        // Signed in (or out) while the code was starting: don't show a code that is already done with.
        if self.woke_since(epoch) || {
            let s = self.saved.lock().unwrap();
            account_complete(&s)
        } {
            return;
        }
        let link = client.pair_link(&start.code, &public);
        let fingerprint = crypto::pair_fingerprint(&public);
        eprintln!("\njasktv-core isn't signed in. On a device that is: zedTV → Settings → Account & devices,");
        eprintln!("scan this code (or enter {} {}), check the same code appears on both screens, and approve.\n", &start.code[..4], &start.code[4..]);
        if let Ok(qr) = qrcode::QrCode::new(link.as_bytes()) {
            eprintln!(
                "{}",
                qr.render::<qrcode::render::unicode::Dense1x2>()
                    .dark_color(qrcode::render::unicode::Dense1x2::Light)
                    .light_color(qrcode::render::unicode::Dense1x2::Dark)
                    .quiet_zone(true)
                    .build()
            );
        }
        *self.account_pair.lock().unwrap() =
            Some((start.code.clone(), start.secret.clone(), start.expires_at));
        self.set_status(Status::Pairing {
            code: start.code.clone(),
            link,
            fingerprint,
        });
        self.never_ask(&start.code);
        let mut said = None;
        let started = Instant::now();
        loop {
            // While its page is open, zedTVs on the home network are told, and ask whoever is at them.
            if said.is_none() && self.code_wanted() {
                said = crate::nearby::Said::new(&start.code, &public, &self.name());
            }
            // Wakes at once on login/logout (see wake_run), so the checks below run before the
            // next poll instead of after it: an approval landing after a logout is not taken.
            // A server nobody is signing in just now asks less often.
            let soon = self.code_wanted() || started.elapsed() < Duration::from_secs(300);
            self.wait_run(Duration::from_secs(if soon { 3 } else { 15 }));
            if self.in_app() && !self.code_wanted() {
                self.set_status(Status::Waiting("Starting sign-in…".into()));
                return;
            }
            // Signed in another way meanwhile (email and password): this code is done with.
            if {
                let s = self.saved.lock().unwrap();
                account_complete(&s)
            } {
                return;
            }
            // Signed out meanwhile: abandon this code; run() mints the next one straight away.
            if self.woke_since(epoch) {
                return;
            }
            if now_ms() > start.expires_at {
                // Stop showing the dead code at once: run() mints the next one straight away, and a
                // code still on screen here would only send the phone to an expired pairing.
                self.set_status(Status::Waiting(
                    "That sign-in code expired — showing a new one…".into(),
                ));
                return;
            }
            let take = match client.pair_take(&start.code, &start.secret) {
                Ok(t) => t,
                Err(_) => continue,
            };
            match take.state.as_str() {
                "expired" => {
                    self.set_status(Status::Waiting(
                        "That sign-in code expired — showing a new one…".into(),
                    ));
                    return;
                }
                "approved" => {
                    let Some(r) = take.result else {
                        self.set_status(Status::Waiting(
                            "That sign-in was approved oddly — showing a new code…".into(),
                        ));
                        return;
                    };
                    let account_key = match key.open_from_phone(
                        &r.phone_key,
                        &start.code,
                        &r.sealed_key,
                    ) {
                        Ok(k) => k,
                        Err(e) => {
                            eprintln!("jasktv-core: the phone's approval couldn't be opened ({e}); try again");
                            self.set_status(Status::Waiting(
                                "That approval couldn't be read — showing a new code…".into(),
                            ));
                            return;
                        }
                    };
                    // A device with an old key (the account was started again since) would have this one write what no
                    // other device can open.
                    // A moment without the network mustn't cost the approval, so that's asked again for a while.
                    let mut me = client.me(&r.token);
                    for wait in [1, 2, 3, 4] {
                        // Refused is an answer: that sign-in was taken off the account already.
                        if !me.as_ref().is_err_and(|e| e.status != 401) || self.woke_since(epoch) {
                            break;
                        }
                        self.wait_run(Duration::from_secs(wait));
                        me = client.me(&r.token);
                    }
                    // Signed in another way while that was asked: that one stands.
                    let signed_in = account_complete(&self.saved.lock().unwrap());
                    if signed_in {
                        let _ = client.sign_out(&r.token);
                        return;
                    }
                    let right = me.map(|me| crypto::is_vault_key(me["vault"].as_str().unwrap_or(""), &account_key));
                    if !matches!(right, Ok(true)) {
                        let _ = client.sign_out(&r.token);
                        // The first says what to do on the other device, so it stays up long enough to be read from a sofa.
                        let (say, wait) = match right {
                            Ok(_) => ("The device that approved this has an old key. Sign out and in again there first.".into(), 30),
                            Err(e) => (format!("Can't finish signing in: {e}. Showing a new code…"), 8),
                        };
                        self.set_status(Status::Waiting(say));
                        self.wait_run(Duration::from_secs(wait));
                        return;
                    }
                    let previous = self.saved.lock().unwrap().clone();
                    {
                        let mut s = self.saved.lock().unwrap();
                        s.server = Some(client.base().to_string());
                        s.token = Some(r.token);
                        s.device_id = Some(r.device_id);
                        s.email = Some(r.user.email.clone());
                        s.account_key = Some(crypto::key_to_text(&account_key));
                        s.record_rev = 0;
                        s.ended_at = None;
                    }
                    self.save();
                    self.begin_sign_in_catchup(&previous);
                    // Read the account's records before showing SignedIn: a client
                    // loading playlists/library/settings at the transition must see
                    // this account's copies, not the empty pre-sign-in ones (its
                    // retry window covers a failed or slow read regardless). The
                    // run loop publishes (and retries) right after either way.
                    self.catch_up_now();
                    eprintln!("jasktv-core: signed in as {}", r.user.email);
                    self.set_status(Status::SignedIn {
                        email: r.user.email,
                    });
                    return;
                }
                _ => {}
            }
        }
    }

    /// Playlist copies try every home-network address before any public URL.
    /// The home server's first, at home and then away from it, and a helper's only after: a helper may be across the world.
    pub fn servers(&self) -> Vec<(String, String)> {
        let mut records = self.server_records();
        records.sort_by(|a, b| (a.helper, &a.name, &a.secret).cmp(&(b.helper, &b.name, &b.secret)));
        let mut out = Vec::new();
        for helper in [false, true] {
            for near in [true, false] {
                for r in records.iter().filter(|r| r.helper == helper) {
                    out.extend((if near { &r.near } else { &r.far }).iter().map(|base| (base.clone(), r.secret.clone())));
                }
            }
        }
        out
    }

    /// What people call the server at `base`.
    pub fn server_name(&self, base: &str) -> Option<String> {
        let at = |r: &ServerRecord| r.near.iter().chain(&r.far).any(|b| b == base);
        self.server_records().into_iter().find(at).map(|r| crate::jobs::known_as(&r.name).to_string())
    }

    pub(crate) fn server_records(&self) -> Vec<ServerRecord> {
        // Core records carry a core's access secret and LAN/public addresses, and only exist in
        // the account's shared data. A signed-out core must not trust a stale one from an old
        // synced.json (or keep copying a LAN core's provider lists with its retired secret).
        if !self.has_account() {
            return Vec::new();
        }
        let me = self
            .saved
            .lock()
            .unwrap()
            .device_id
            .clone()
            .unwrap_or_default();
        let taken = match self.share_port() { 0 => None, port => Some((lan_addresses(), port)) };
        let synced = self.synced.lock().unwrap();
        let gone = taken.map(|(here, port)| replaced(&synced.shared, &here, port)).unwrap_or_default();
        let mut records = Vec::new();
        for ((coll, id), rec) in &synced.shared {
            if coll != "core" || *id == me || gone.contains(id) {
                continue;
            }
            let secret = rec["secret"].as_str().unwrap_or("").to_string();
            let (mut near, mut far) = (Vec::new(), Vec::new());
            let port = rec["port"].as_i64().unwrap_or(7000);
            for a in rec["addresses"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
            {
                near.push(if a.contains(':') {
                    format!("http://[{a}]:{port}")
                } else {
                    format!("http://{a}:{port}")
                });
            }
            // The way there from somewhere else (away.rs).
            far.extend(crate::away::base(id));
            for u in rec["urls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
            {
                far.push(u.trim_end_matches('/').to_string());
            }
            records.push(ServerRecord {
                name: rec["name"]
                    .as_str()
                    .filter(|n| !n.is_empty())
                    .unwrap_or("zedTV server")
                    .into(),
                helper: rec["role"] == "helper",
                secret,
                near,
                far,
            });
        }
        records
    }

    /// An account-wide record (see [Synced::shared]), as last read.
    pub fn shared(&self, coll: &str, key: &str) -> Option<serde_json::Value> {
        self.synced
            .lock()
            .unwrap()
            .shared
            .get(&(coll.to_string(), key.to_string()))
            .cloned()
    }

    /// This core's device id and the account key, with its token: for the account's files.
    pub fn file_access(&self) -> Option<(AccountClient, String, String, AccountKey)> {
        let s = self.saved.lock().unwrap();
        let key = s.account_key.as_deref().and_then(crypto::key_from_text)?;
        Some((
            AccountClient::new(self.client.as_ref()?.base()),
            s.token.clone()?,
            s.device_id.clone()?,
            key,
        ))
    }

    pub fn role(&self) -> &str {
        &self.role
    }

    pub(crate) fn installation_tag(&self) -> String {
        self.saved.lock().unwrap().tag.clone()
    }

    /// This core's own address for the programs it runs (ffmpeg), with the token they need in it.
    pub(crate) fn local_url(&self) -> String {
        format!("{}/s/{}", self.local_address(), self.own_token())
    }

    /// The same without the token, for an address that is saved: see [Self::token_for].
    pub(crate) fn local_address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn own_token(&self) -> String {
        self.launch_token
            .get()
            .cloned()
            .unwrap_or_else(|| self.access_secret())
    }

    /// The token to send with a request to `url`, when that is this core.
    pub(crate) fn token_for(&self, url: &str) -> Option<String> {
        url.strip_prefix(&self.local_address())?
            .starts_with('/')
            .then(|| self.own_token())
    }

    /// Commands for this core taken from the account since the last call (key, value).
    pub fn take_commands(&self) -> Vec<(String, serde_json::Value)> {
        std::mem::take(&mut self.synced.lock().unwrap().commands)
    }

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
            // Watched again since its place was removed.
            let at = ("wp".to_string(), key.to_string());
            if synced.pending.get(&at).is_some_and(|w| w.value.is_none()) { synced.pending.remove(&at); }
        }
        self.save_synced();
    }

    /// A position a client just saved ([remember_position] has kept it locally): to the account now when [urgent]
    /// (paused, stopped, moved on) or when this title's last account copy is [POSITION_EVERY] old; otherwise only to
    /// nearby devices now, and to the account when it's due (the latest value then; superseded ones never go).
    pub fn sync_position(
        self: &Arc<Self>,
        key: &str,
        value: serde_json::Value,
        urgent: bool,
        share: impl FnOnce(&records::WireRecord),
    ) -> Result<(), String> {
        let due = urgent
            || !self.has_account()
            || self
                .positions_sent
                .lock()
                .unwrap()
                .get(key)
                .is_none_or(|at| at.elapsed() >= POSITION_EVERY);
        if due {
            self.positions_sent
                .lock()
                .unwrap()
                .insert(key.to_string(), Instant::now());
            return self.put_and_share("wp", key, value, share);
        }
        self.share_position_nearby(key, &value, share);
        let me = self.clone();
        self.position_flusher.call_once(move || {
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(10));
                me.send_due_positions();
            });
        });
        Ok(())
    }

    /// Many places at once (a season marked as watched): here with one write to disk, and to the account in lots, off this
    /// thread. What the account doesn't take now stays in [Synced::pending_positions], which is sent again like any other.
    pub fn put_positions(self: &Arc<Self>, all: Vec<(String, serde_json::Value)>, share: impl Fn(&records::WireRecord) + Send + 'static) {
        let signed_in = self.has_account();
        {
            let mut synced = self.synced.lock().unwrap();
            for (key, value) in &all {
                if signed_in { Self::apply_local(&mut synced, "wp", key, &Some(value.clone())); } else { self.hold(&mut synced, "wp", key, Some(value.clone())); }
            }
        }
        self.save_synced();
        if !signed_in { return; }
        let me = self.clone();
        std::thread::spawn(move || {
            for some in all.chunks(50) {
                if let Err(e) = me.send_positions(some, &share) {
                    eprintln!("jasktv-core: positions still waiting to sync: {}", String::from(e));
                    break;
                }
            }
        });
    }

    /// As [Self::write_and_share] does one.
    fn send_positions(&self, some: &[(String, serde_json::Value)], share: &dyn Fn(&records::WireRecord)) -> Result<(), Fail> {
        let client = self.client.as_ref().ok_or("no account server")?;
        let token = self.saved.lock().unwrap().token.clone().ok_or("not signed in")?;
        let (_, k) = self.identity().ok_or("not signed in")?;
        let clock_guard = self.clock.lock().unwrap();
        let clock = clock_guard.as_ref().ok_or("not signed in")?;
        let near = self.in_app();
        let mut sent = Vec::new();
        {
            let mut synced = self.synced.lock().unwrap();
            for (key, value) in some {
                if synced.positions.get(key) != Some(value) { continue; } // superseded by a newer save
                let at = ("wp".to_string(), key.clone());
                let stamp = clock.next_after(synced.stamps.get(&at).map_or("", String::as_str));
                let sealed = records::seal(&k, "wp", key, &stamp, Some(value.clone()));
                if near { synced.stamps.insert(at, stamp.clone()); }
                sent.push((key, value, stamp, sealed));
            }
        }
        if sent.is_empty() { return Ok(()); }
        if near { for (.., sealed) in &sent { share(sealed); } }
        let list: Vec<_> = sent.iter().map(|(.., sealed)| sealed.clone()).collect();
        let result = client.records_put(&token, &list)?;
        clock.observe_server(result.now);
        {
            let mut synced = self.synced.lock().unwrap();
            if !self.still(&token) { return Ok(()); }
            Self::advance_own(&mut synced, &result);
            for (key, value, stamp, sealed) in &sent {
                if !result.accepted.iter().any(|a| a.id == sealed.id) { continue; }
                if synced.pending_positions.get(*key) == Some(*value) { synced.pending_positions.remove(*key); }
                if !near { synced.stamps.insert(("wp".into(), key.to_string()), stamp.clone()); }
            }
            for r in result.stale.iter().filter_map(|w| records::open(&k, w)) { Self::apply_client_record(Some(self), &mut synced, r); }
            // Not asked again: it stays here, and the title's next place is a new record.
            for r in &result.rejected {
                eprintln!("jasktv-core: the account server refused a position: {}", r.reason);
                if let Some((key, ..)) = sent.iter().find(|(.., sealed)| sealed.id == r.id) { synced.pending_positions.remove(*key); }
            }
        }
        self.save_synced();
        Ok(())
    }

    /// The desktop app's core shares a position with nearby devices before the account has it (as [write_and_share]
    /// does when it writes): sealed with a fresh stamp, so the account copy that follows (stamped later) agrees.
    fn share_position_nearby(
        &self,
        key: &str,
        value: &serde_json::Value,
        share: impl FnOnce(&records::WireRecord),
    ) {
        if !self.in_app() {
            return;
        }
        let Some((_, k)) = self.identity() else {
            return;
        };
        let clock_guard = self.clock.lock().unwrap();
        let Some(clock) = clock_guard.as_ref() else {
            return;
        };
        let mut synced = self.synced.lock().unwrap();
        if synced.positions.get(key) != Some(value) {
            return;
        } // superseded by a newer save
        let at = ("wp".to_string(), key.to_string());
        let stamp = clock.next_after(synced.stamps.get(&at).map_or("", String::as_str));
        synced.stamps.insert(at, stamp.clone());
        drop(synced);
        share(&records::seal(&k, "wp", key, &stamp, Some(value.clone())));
    }

    /// Positions held back by [POSITION_EVERY] whose time has come: the latest of each goes to the account.
    fn send_due_positions(&self) {
        if !self.has_account() {
            return;
        }
        let due = |key: &String| {
            let sent = self.positions_sent.lock().unwrap();
            sent.get(key).is_none_or(|at| at.elapsed() >= POSITION_EVERY)
        };
        let mut pending = self.synced(|s| s.pending_positions.clone());
        pending.retain(|key, _| due(key));
        // One from a while ago (this device slept, or had no network) may have been watched past on another since, and is
        // sent with the time it is now: whatever is newer in the account is read first, and takes its place here.
        if pending.values().any(|v| now_ms() - v["t"].as_i64().unwrap_or(0) > 60_000) {
            if !self.catch_up_now() {
                return;
            }
            pending = self.synced(|s| s.pending_positions.clone());
            pending.retain(|key, _| due(key));
        }
        {
            let mut sent = self.positions_sent.lock().unwrap();
            for key in pending.keys() { sent.insert(key.clone(), Instant::now()); }
        }
        self.send_all_positions(pending);
    }

    fn retry_positions(&self) {
        self.send_all_positions(self.synced(|s| s.pending_positions.clone()));
    }

    fn send_all_positions(&self, pending: std::collections::BTreeMap<String, serde_json::Value>) {
        for some in pending.into_iter().collect::<Vec<_>>().chunks(50) {
            if let Err(e) = self.send_positions(some, &|_| {}) {
                eprintln!("jasktv-core: positions still waiting to sync: {}", String::from(e));
                break;
            }
        }
    }

    /// Whether the account has been read at all.
    pub fn read_once(&self) -> bool {
        self.synced.lock().unwrap().seq > 0
    }

    /// The same for an account with nothing in it, which has no first record to go by.
    pub fn read_since_sign_in(&self) -> bool { self.synced(|s| s.read) }

    pub fn has_account(&self) -> bool {
        let s = self.saved.lock().unwrap();
        account_complete(&s)
    }

    /// Applies a record written while signed out, so it takes effect locally at once (the value itself is
    /// queued in [Synced::pending] by the caller).
    fn apply_local(synced: &mut Synced, coll: &str, key: &str, value: &Option<serde_json::Value>) {
        match coll {
            "pl" => match value {
                Some(v) => {
                    synced.playlists.insert(key.into(), v.clone());
                }
                None => {
                    synced.playlists.remove(key);
                }
            },
            "st" => match value {
                Some(v) => {
                    synced.settings.insert(key.into(), v.clone());
                }
                None => {
                    synced.settings.remove(key);
                }
            },
            "wp" => match value {
                Some(v) => {
                    synced.positions.insert(key.into(), v.clone());
                    synced.pending_positions.insert(key.into(), v.clone());
                }
                None => {
                    synced.positions.remove(key);
                    synced.pending_positions.remove(key);
                }
            },
            "fv" | "cw" | "cm" | "tv" | "pr" | "rm" | "srcpref" | "xp" | "rec" => match value {
                Some(v) => {
                    synced.shared.insert((coll.into(), key.into()), v.clone());
                }
                None => {
                    synced.shared.remove(&(coll.into(), key.into()));
                }
            },
            _ => {}
        }
    }

    /// Drops every copy of the account's: a signed-out core shows nothing of it. What was written here without an account
    /// stays, for the next one signed in to; what was changed on this account and never got there goes with it, unless it
    /// is the same account being signed in to again (`same`).
    fn demote_to_local(&self, same: bool) {
        let mut synced = self.synced.lock().unwrap();
        let mut pending = std::mem::take(&mut synced.pending);
        let old_pending_positions = std::mem::take(&mut synced.pending_positions);
        synced.playlists.clear();
        synced.settings.clear();
        synced.positions.clear();
        let had_rec = synced.shared.keys().any(|(c, _)| c == "rec");
        synced.shared.clear();
        synced.stamps.clear();
        synced.seq = 0;
        (synced.read, synced.read_at) = (false, 0);
        synced.commands.clear();
        synced.core_record = None;
        pending.retain(|_, w| same || !w.account);
        for ((coll, key), w) in &mut pending {
            w.refused = false;
            if !same {
                if let Some(own) = w.own.take() { w.value = Some(own); }
                w.seed = coll != "rm";
                w.after.clear();
            }
            // Watched further since: that is where it is.
            if coll == "wp" && w.value.is_some() {
                if let Some(v) = old_pending_positions.get(key) { w.value = Some(v.clone()); }
            }
            Self::apply_local(&mut synced, coll, key, &w.value);
        }
        if same {
            for (key, value) in old_pending_positions { Self::apply_local(&mut synced, "wp", &key, &Some(value)); }
        }
        synced.pending = pending;
        drop(synced);
        self.save_synced();
        self.wake_data();
        if had_rec { crate::recordings::run::wake(self); }
        crate::notices::look();
    }

    /// Whether this device is still signed in with `token`: what was asked with it may be answered after a sign-out.
    fn still(&self, token: &str) -> bool {
        self.saved.lock().unwrap().token.as_deref() == Some(token)
    }

    /// Writes a record here, and notes that the account hasn't got it.
    fn hold(&self, synced: &mut Synced, coll: &str, key: &str, value: Option<serde_json::Value>) {
        let signed_in = self.has_account();
        Self::apply_local(synced, coll, key, &value);
        let at = (coll.to_string(), key.to_string());
        let before = synced.pending.remove(&at);
        let mut w = Unsent { value, at: now_ms(), seed: !signed_in && coll != "rm", ..Default::default() };
        if signed_in {
            w.after = synced.stamps.get(&at).cloned().unwrap_or_default();
            // Made here before signing in, it stays this device's own.
            w.account = before.as_ref().is_none_or(|b| b.account);
            w.own = before.and_then(|b| b.own);
        }
        synced.pending.insert(at, w);
        if Self::wakes_data(coll, key) { self.wake_data(); }
    }

    fn stamp_of(&self, w: &Unsent) -> String { self.time.at(w.at, &w.after) }

    fn held(synced: &Synced, at: &(String, String)) -> Option<serde_json::Value> {
        match at.0.as_str() {
            "pl" => synced.playlists.get(&at.1),
            "st" => synced.settings.get(&at.1),
            "wp" => synced.positions.get(&at.1),
            _ => synced.shared.get(at),
        }.cloned()
    }

    /// The account's records have just been taken in: what was written here later than one of them, and isn't there yet,
    /// still counts here. (Positions have [Synced::pending_positions].)
    fn keep_newer(&self, synced: &mut Synced) {
        let mut pending = std::mem::take(&mut synced.pending);
        let mut wakes = false;
        for (at, w) in &mut pending {
            // A signed-out xp write that reaches the account keeps the account's saved and watched marks too,
            // as remember_with does for two writes here.
            if w.seed && at.0 == "xp" {
                if let (Some(h), Some(v)) = (Self::held(synced, at), w.value.as_mut()) {
                    if v.is_object() && h.is_object() {
                        let saved = v["saved"] == true || h["saved"] == true;
                        let watched = v["watched"] == true || h["watched"] == true;
                        let tv = v["t"].as_i64().unwrap_or(0);
                        let th = h["t"].as_i64().unwrap_or(0);
                        // The account's newer progress and metadata stay; marks made here join them.
                        if tv <= th { *v = h.clone(); }
                        v["saved"] = json!(saved);
                        v["watched"] = json!(watched);
                    }
                }
            }
            if at.0 == "wp" && w.value.is_some() { continue; }
            if synced.stamps.get(at).is_none_or(|s| *s >= self.stamp_of(w)) { continue; }
            if w.seed {
                // The account's own value stays. One removed there before this was written is no reason to lose it.
                if w.value.is_none() || Self::held(synced, at).is_some() { continue; }
                w.seed = false;
            }
            Self::apply_local(synced, &at.0, &at.1, &w.value);
            wakes |= Self::wakes_data(&at.0, &at.1);
        }
        synced.pending = pending;
        if wakes { self.wake_data(); }
    }

    /// Uploads what the account hasn't got, once it has been read. Of what was written while signed out, a value only
    /// lands where the account has none, or — positions and Keep watching cutoffs, which carry their own time — where the
    /// local one is newer. The rest is dropped; the account's copy has already been applied over it.
    pub fn flush_pending(&self) {
        if !self.has_account() || !self.synced(|s| s.read) {
            return;
        }
        if self.join_local(&mut self.synced.lock().unwrap()) { self.save_synced(); }
        self.adopt_local_profiles();
        self.send_waiting(true);
        self.retry_positions();
    }

    /// Writes or removes a record here at once, internet or not, and then in the account, now or when it can be reached.
    pub fn keep(self: &Arc<Self>, coll: &str, key: &str, value: Option<serde_json::Value>) {
        let _ = self.keep_ok(coll, key, value);
    }

    /// As [Self::keep], reporting whether the change reached the disk so a caller can keep its recovery marker until it does.
    pub(crate) fn keep_ok(self: &Arc<Self>, coll: &str, key: &str, value: Option<serde_json::Value>) -> bool {
        self.hold(&mut self.synced.lock().unwrap(), coll, key, value);
        let saved = self.save_synced();
        if coll == "rec" { crate::recordings::run::wake(self); }
        crate::notices::look();
        if !self.has_account() { return saved; }
        let me = self.clone();
        std::thread::spawn(move || me.send_waiting(false));
        saved
    }

    /// Sends the account what it hasn't got, fifty at a time. One it refuses doesn't hold up the others; without the network
    /// or the sign-in the rest waits. `seeds`: also what was written before signing in, which takes the account having been
    /// read.
    fn send_waiting(&self, seeds: bool) {
        let _one = self.sending.lock().unwrap_or_else(|e| e.into_inner());
        if !self.has_account() { return; }
        let waiting: Vec<(String, String)> = self.synced(|s| {
            // A profile made here that the account may have already: `adopt_local_profiles` says which it is first.
            if !seeds && s.pending.iter().any(|((c, _), w)| c == "pr" && w.seed && w.value.is_some()) { return Vec::new(); }
            s.pending.iter().filter(|(_, w)| !w.refused && (seeds || !w.seed)).map(|(at, _)| at.clone()).collect()
        });
        for some in waiting.chunks(50) {
            let done = match self.send_some(some) {
                // It doesn't say which of them.
                Err(Fail::Refused(_)) => some.iter().try_for_each(|at| match self.send_some(std::slice::from_ref(at)) {
                    Err(Fail::Refused(e)) => { self.refused(&mut self.synced.lock().unwrap(), at, &e); Ok(()) }
                    done => done,
                }),
                done => done,
            };
            if let Err(e) = done {
                eprintln!("jasktv-core: {} records still waiting to sync: {}", self.synced(|s| s.pending.len()), String::from(e));
                break;
            }
        }
    }

    fn refused(&self, synced: &mut Synced, at: &(String, String), why: &str) {
        eprintln!("jasktv-core: the account server refused a {} record, which stays on this device: {why}", at.0);
        if let Some(w) = synced.pending.get_mut(at) { w.refused = true; }
    }

    /// The stamp to send a record with, or None when the account needn't have it.
    fn stamp_to_send(&self, synced: &Synced, at: &(String, String), w: &Unsent) -> Option<String> {
        let stamp = self.stamp_of(w);
        let there = synced.stamps.get(at);
        if !w.seed { return there.is_none_or(|s| *s < stamp).then_some(stamp); }
        let v = w.value.as_ref()?;
        let t = |v: &serde_json::Value| v["t"].as_i64().unwrap_or(0);
        match Self::held(synced, at) {
            // Removed there since.
            None => there.is_none_or(|s| *s < stamp).then_some(stamp),
            // This very one: the account has it if it was read from there.
            Some(h) if h == *v => there.is_none().then_some(stamp),
            Some(h) => {
                let newer = matches!(at.0.as_str(), "wp" | "cw" | "xp") && t(v) > t(&h);
                // An imported mark made signed out goes to the account even when its progress is older.
                let marks = at.0 == "xp" && ((v["saved"] == true && h["saved"] != true) || (v["watched"] == true && h["watched"] != true));
                (newer || marks).then(|| self.time.next_after(there.map_or("", String::as_str)))
            }
        }
    }

    fn send_some(&self, some: &[(String, String)]) -> Result<(), Fail> {
        let client = self.client.as_ref().ok_or("no account server")?;
        let token = self.saved.lock().unwrap().token.clone().ok_or("not signed in")?;
        let (_, key) = self.identity().ok_or("not signed in")?;
        let clock = self.clock.lock().unwrap();
        let mut sent = Vec::new();
        {
            let mut synced = self.synced.lock().unwrap();
            for at in some {
                let Some(w) = synced.pending.get(at).cloned() else { continue };
                match self.stamp_to_send(&synced, at, &w) {
                    Some(stamp) => sent.push((at, records::seal(&key, &at.0, &at.1, &stamp, w.value.clone()), stamp, w)),
                    None => {
                        synced.pending.remove(at);
                        if at.0 == "wp" && synced.pending_positions.get(&at.1) == w.value.as_ref() { synced.pending_positions.remove(&at.1); }
                    }
                }
            }
        }
        if !sent.is_empty() {
            let list: Vec<_> = sent.iter().map(|(_, sealed, ..)| sealed.clone()).collect();
            let result = client.records_put(&token, &list)?;
            self.time.observe_server(result.now);
            let mut guard = self.synced.lock().unwrap();
            let synced = &mut *guard;
            if !self.still(&token) { return Ok(()); }
            Self::advance_own(synced, &result);
            for (at, sealed, stamp, w) in &sent {
                if let Some(r) = result.rejected.iter().find(|r| r.id == sealed.id) {
                    self.refused(synced, at, &r.reason);
                    continue;
                }
                let taken = result.accepted.iter().any(|a| a.id == sealed.id);
                if !taken && !result.stale.iter().any(|s| s.id == sealed.id) { continue; }
                if taken { synced.stamps.insert((*at).clone(), stamp.clone()); }
                // Changed again while this was on its way: the account's answer isn't the last word.
                if synced.pending.get(*at) != Some(w) { continue; }
                synced.pending.remove(*at);
                if !taken { continue; }
                if at.0 != "wp" {
                    Self::apply_local(synced, &at.0, &at.1, &w.value);
                } else if synced.pending_positions.get(&at.1) == w.value.as_ref() {
                    synced.pending_positions.remove(&at.1);
                }
            }
            let newer = result.stale.iter().filter_map(|s| records::open(&key, s)).collect();
            self.apply_account(synced, newer);
        }
        drop(clock);
        self.save_synced();
        Ok(())
    }

    /// The profile this device is on: "main" unless another was chosen and is still there.
    pub fn profile(&self) -> String {
        let p = self.profile.lock().unwrap().clone();
        if p == "main" || self.synced.lock().unwrap().shared.contains_key(&("pr".to_string(), p.clone())) { p } else { "main".into() }
    }

    /// Who watches on this device, as the account's other devices are told: {id, name, colour}.
    pub(crate) fn who(&self) -> serde_json::Value {
        let id = self.profile();
        let v = self.shared("pr", &id).unwrap_or_default();
        let name = v["name"].as_str().unwrap_or("").trim();
        // What the older Android app calls the first one by itself is no name.
        serde_json::json!({ "name": if id == "main" && name == "Me" { "" } else { name }, "colour": v["c"].as_i64().unwrap_or(0), "id": id })
    }

    pub fn set_profile(&self, id: &str) {
        *self.profile.lock().unwrap() = id.to_string();
        let at = profile_path(&self.path);
        let done = if id == "main" { std::fs::remove_file(&at).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) } else { std::fs::write(&at, id) };
        if let Err(e) = done { eprintln!("profiles: not kept for the next start: {e}"); }
        crate::notices::look();
    }

    /// Drops everything a deleted profile had, here at once and then in the account.
    pub fn forget_profile(self: &Arc<Self>, id: &str) {
        let of = |coll: &str, key: &str| match coll {
            "fv" | "xp" => key.strip_prefix("p:").and_then(|k| k.strip_prefix(id)),
            "wp" | "cw" | "tv" | "rm" => key.strip_prefix(id),
            _ => None,
        }.is_some_and(|rest| rest.starts_with('|'));
        let gone: Vec<(String, String)> = {
            let mut s = self.synced.lock().unwrap();
            let mut gone: Vec<(String, String)> = s.positions.keys().filter(|k| of("wp", k)).map(|k| ("wp".to_string(), k.clone())).collect();
            gone.extend(s.shared.keys().filter(|(c, k)| c != "wp" && of(c, k)).cloned());
            // A queued removal is in neither map any more, but the account still holds that key.
            gone.extend(s.pending.iter().filter(|((c, k), w)| w.value.is_none() && of(c, k)).map(|((c, k), _)| (c.clone(), k.clone())));
            gone.sort();
            gone.dedup();
            s.positions.retain(|k, _| !of("wp", k));
            s.pending_positions.retain(|k, _| !of("wp", k));
            s.pending.retain(|(c, k), _| !of(c, k));
            s.shared.retain(|(c, k), _| !(c != "wp" && of(c, k)));
            gone
        };
        self.save_synced();
        if !self.has_account() {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || for (coll, key) in gone {
            if let Err(e) = me.remove_and_share(&coll, &key, |_| {}) { eprintln!("profiles: a record of the deleted one stays in the account: {e}"); }
        });
    }

    /// A profile made here before signing in that the account has one of the same name for is that one.
    fn adopt_local_profiles(&self) {
        let moved = {
            let mut s = self.synced.lock().unwrap();
            adopt_profiles(&mut s)
        };
        if moved.is_empty() { return; }
        let on = self.profile.lock().unwrap().clone();
        if let Some((_, to)) = moved.iter().find(|(from, _)| *from == on) { self.set_profile(to); }
        self.save_synced();
    }

    /// Brings together what was entered here and what the account, just read, has of the same: one playlist for one login
    /// with a provider, one connection for one user of a Jellyfin server, one list for two. Whether anything changed.
    ///
    /// The account's playlist or connection stays, and all that names the one from here names it from now on, so places
    /// and favourites are kept.
    fn join_local(&self, synced: &mut Synced) -> bool {
        if !synced.pending.values().any(|w| w.seed && w.value.is_some()) { return false; }
        let seeds = |s: &Synced, coll: &str| -> Vec<(String, Unsent)> {
            s.pending.iter().filter(|((c, _), w)| c == coll && w.seed && w.value.is_some()).map(|((_, k), w)| (k.clone(), w.clone())).collect()
        };
        let mut changed = false;
        let mut wakes = false;
        // The secret in it, and what says that two are the same.
        for (coll, secret) in [("pl", "password"), ("st", "token")] {
            let locals = seeds(synced, coll);
            for (here, w) in &locals {
                let at = |k: &str| (coll.to_string(), k.to_string());
                // The account has this very one.
                if synced.stamps.contains_key(&at(here)) { continue; }
                let Some(mine) = Self::held(synced, &at(here)) else { continue };
                let Some(who) = same_as(coll, here, &mine) else { continue };
                let all = if coll == "pl" { &synced.playlists } else { &synced.settings };
                let found = all.iter().find(|(k, v)| !locals.iter().any(|(l, _)| l == *k) && same_as(coll, k, v).as_ref() == Some(&who));
                let Some((there, mut theirs)) = found.map(|(k, v)| (k.clone(), v.clone())) else { continue };
                // Entered here later than there: that is the one that works.
                let old = synced.stamps.get(&at(&there)).cloned();
                let later = old.filter(|s| *s < self.stamp_of(w)).filter(|_| mine[secret].as_str().is_some_and(|m| !m.is_empty() && theirs[secret] != m));
                if let Some(after) = later {
                    theirs[secret] = mine[secret].clone();
                    Self::apply_local(synced, coll, &there, &Some(theirs.clone()));
                    synced.pending.insert(at(&there), Unsent { value: Some(theirs), at: w.at, after, ..Default::default() });
                }
                Self::apply_local(synced, coll, here, &None);
                synced.pending.remove(&at(here));
                if coll == "pl" {
                    rename(synced, |c, k| rekey_uid(c, k, here, &there), |c, v| repoint(c, v, here, &there));
                } else if let Some((_setting, item)) = server_item(here, &there) {
                    let part = |k: &str| k.split('|').map(|p| item(p).unwrap_or_else(|| p.into())).collect::<Vec<_>>().join("|");
                    rename(synced, |_, k| Some(part(k)).filter(|n| n != k),
                        |c, v| if let (true, Some(to)) = (c == "srcpref", v.as_str().and_then(|x| item(x))) { *v = json!(to); });
                }
                wakes |= coll == "pl" || here.as_str() == "tmdbKey" || there == "tmdbKey";
                changed = true;
            }
        }
        for (key, w) in seeds(synced, "st").into_iter().filter(|(k, _)| LISTS.contains(&k.as_str())) {
            let at = ("st".to_string(), key.clone());
            let Some(theirs) = synced.settings.get(&key).filter(|t| Some(*t) != w.value.as_ref()) else { continue };
            let (Some(mut all), Some(mine)) = (list_in(theirs), w.value.as_ref().and_then(list_in)) else { continue };
            let had = all.len();
            for v in mine { if !all.iter().any(|a| entry(a) == entry(&v)) { all.push(v); } }
            if all.len() == had {
                synced.pending.remove(&at);
            } else {
                // The first Android app keeps a list as text.
                let joined = if theirs.is_string() { json!(json!(all).to_string()) } else { json!(all) };
                let after = synced.stamps.get(&at).cloned().unwrap_or_default();
                synced.settings.insert(key, joined.clone());
                synced.pending.insert(at, Unsent { value: Some(joined), at: now_ms(), after, own: w.value, ..Default::default() });
            }
            changed = true;
        }
        if wakes { self.wake_data(); }
        changed
    }

    /// Writes one record [coll]/[key] (a command's result). Err: not signed in or refused.
    pub fn put_record(
        &self,
        coll: &str,
        key: &str,
        value: serde_json::Value,
    ) -> Result<(), String> {
        self.put_and_share(coll, key, value, |_| {})
    }

    pub fn put_and_share(
        &self,
        coll: &str,
        key: &str,
        value: serde_json::Value,
        share: impl FnOnce(&records::WireRecord),
    ) -> Result<(), String> {
        Ok(self.write_and_share(coll, key, Some(value), share)?)
    }

    pub fn remove_and_share(
        &self,
        coll: &str,
        key: &str,
        share: impl FnOnce(&records::WireRecord),
    ) -> Result<(), String> {
        Ok(self.write_and_share(coll, key, None, share)?)
    }

    /// Writes many records of one collection: locally when signed out, or sealed in batches of 50 to the account.
    /// Accepted records are applied and shared; a refused record is reported while the rest stay. If the account can't
    /// be reached, a kept collection keeps its rows here and they can be sent again later.
    pub fn put_many<V: Into<Option<serde_json::Value>>>(
        &self,
        coll: &str,
        rows: Vec<(String, V)>,
        share: impl Fn(&records::WireRecord),
    ) -> Result<(), String> {
        if rows.is_empty() { return Ok(()); }
        let rows: Vec<(String, Option<serde_json::Value>)> = rows.into_iter().map(|(k, v)| (k, v.into())).collect();
        let rows: Vec<(String, Option<serde_json::Value>)> = rows.into_iter().collect::<std::collections::BTreeMap<_, _>>().into_iter().collect();
        if !self.has_account() {
            if KEPT.contains(&coll) {
                {
                    let mut synced = self.synced.lock().unwrap();
                    for (key, value) in rows { self.hold(&mut synced, coll, &key, value); }
                }
                self.save_synced();
                crate::notices::look();
            }
            return Ok(());
        }
        let client = self.client.as_ref().ok_or("no account server")?;
        let (token, account_key) = {
            let s = self.saved.lock().unwrap();
            let account_key: AccountKey = s.account_key.as_deref().and_then(crypto::key_from_text).ok_or("not signed in")?;
            (s.token.clone().ok_or("not signed in")?, account_key)
        };
        let mut refused: Option<String> = None;
        let mut at = 0;
        while at < rows.len() {
            let end = (at + 50).min(rows.len());
            // The account's write lock covers one request only: other writes and positions needn't wait for a big import.
            let clock_guard = self.clock.lock().unwrap();
            let clock = clock_guard.as_ref().ok_or("not signed in")?;
            let mut sending: Vec<(String, Option<serde_json::Value>, String, records::WireRecord)> = Vec::with_capacity(end - at);
            {
                let synced = self.synced.lock().unwrap();
                for (row_key, value) in &rows[at..end] {
                    let held = synced.stamps.get(&(coll.to_string(), row_key.clone())).cloned();
                    let mut stamp = clock.next();
                    if held.as_deref().is_some_and(|h| h >= stamp.as_str()) {
                        stamp = clock.next_after(held.as_deref().unwrap_or(""));
                    }
                    let sealed = records::seal(&account_key, coll, row_key, &stamp, value.clone());
                    sending.push((row_key.clone(), value.clone(), stamp, sealed));
                }
            }
            let list: Vec<_> = sending.iter().map(|(_, _, _, sealed)| sealed.clone()).collect();
            match client.records_put(&token, &list) {
                Ok(result) => {
                    clock.observe_server(result.now);
                    {
                        let mut synced = self.synced.lock().unwrap();
                        if !self.still(&token) { return Ok(()); }
                        Self::advance_own(&mut synced, &result);
                        for (row_key, value, stamp, sealed) in &sending {
                            let at = (coll.to_string(), row_key.clone());
                            if let Some(r) = result.rejected.iter().find(|r| r.id == sealed.id) {
                                if let Some(w) = synced.pending.get_mut(&at) {
                                    if w.value.as_ref() == value.as_ref() { w.refused = true; }
                                }
                                if refused.is_none() { refused = Some(r.reason.clone()); }
                                continue;
                            }
                            let accepted = result.accepted.iter().any(|a| a.id == sealed.id);
                            let stale = result.stale.iter().any(|s| s.id == sealed.id);
                            if !accepted && !stale { continue; }
                            let pending_other = synced.pending.get(&at).is_some_and(|w| w.value.as_ref() != value.as_ref());
                            if accepted && !pending_other {
                                if synced.pending.get(&at).is_some_and(|w| w.value.as_ref() == value.as_ref()) { synced.pending.remove(&at); }
                                if matches!(coll, "fv" | "cw" | "srcpref" | "sk" | "pl" | "st" | "xp") {
                                    if let Some(r) = records::open(&account_key, sealed) { Self::apply_client_record(Some(self), &mut synced, r); }
                                } else {
                                    if synced.stamps.get(&at).is_none_or(|h| h < stamp) { synced.stamps.insert(at.clone(), stamp.clone()); }
                                    if matches!(coll, "lease" | "snap" | "core" | "cm" | "tv" | "pr" | "rm" | "xp" | "rec") {
                                        match value {
                                            Some(v) => { synced.shared.insert(at.clone(), v.clone()); }
                                            None => { synced.shared.remove(&at); }
                                        }
                                    }
                                }
                            }
                        }
                        for w in &result.stale {
                            if let Some(r) = records::open(&account_key, w) {
                                let at = (r.coll.clone(), r.key.clone());
                                if synced.pending.get(&at).is_some_and(|p| p.value.as_ref() != r.value.as_ref()) { continue; }
                                if matches!(r.coll.as_str(), "wp" | "fv" | "cw" | "srcpref" | "pl" | "st" | "sk" | "xp") {
                                    Self::apply_client_record(Some(self), &mut synced, r);
                                } else {
                                    synced.stamps.insert(at.clone(), r.stamp.clone());
                                    if matches!(r.coll.as_str(), "lease" | "snap" | "core" | "cm" | "tv" | "pr" | "rm" | "rec") {
                                        match r.value { Some(v) => { synced.shared.insert(at, v); }, None => { synced.shared.remove(&at); } }
                                    }
                                }
                            }
                        }
                    }
                    drop(clock_guard);
                    for (_, _, _, sealed) in &sending {
                        if KEPT.contains(&coll) && result.accepted.iter().any(|a| a.id == sealed.id) { share(sealed); }
                    }
                    self.save_synced();
                }
                Err(e) => {
                    let fail = Fail::from(e);
                    drop(clock_guard);
                    if KEPT.contains(&coll) && matches!(&fail, Fail::Later(_)) {
                        {
                            let mut synced = self.synced.lock().unwrap();
                            for (row_key, value) in &rows[at..] {
                                self.hold(&mut synced, coll, row_key, value.clone());
                            }
                        }
                        self.save_synced();
                        crate::notices::look();
                        return Ok(());
                    }
                    self.save_synced();
                    return Err(fail.into());
                }
            }
            at = end;
        }
        match refused { Some(why) => Err(why), None => Ok(()) }
    }

    /// Without an account it is this device's own, for one it signs in to later. When the account can't be reached it counts
    /// here at once and is sent later; an error is one that trying again won't mend. (A position waits in
    /// [Synced::pending_positions] whatever this says.)
    fn write_and_share(
        &self,
        coll: &str,
        key: &str,
        value: Option<serde_json::Value>,
        share: impl FnOnce(&records::WireRecord),
    ) -> Result<(), Fail> {
        // Core's own account records (leases, snapshots, commands) mean nothing here and aren't kept.
        let keep = |value| {
            self.hold(&mut self.synced.lock().unwrap(), coll, key, value);
            self.save_synced();
            crate::notices::look();
        };
        if !self.has_account() {
            if KEPT.contains(&coll) { keep(value); }
            return Ok(());
        }
        match self.write_to_account(coll, key, value.clone(), share) {
            Err(Fail::Later(e)) if KEPT.contains(&coll) && !(coll == "wp" && value.is_some()) => {
                eprintln!("jasktv-core: a {coll} record is kept here until the account can be reached: {e}");
                keep(value);
                Ok(())
            }
            done => {
                // It can be reached: whatever else waits needn't any longer.
                if done.is_ok() && self.synced(|s| s.pending.values().any(|w| !w.refused)) { self.wake_run(); }
                done
            }
        }
    }

    fn write_to_account(
        &self,
        coll: &str,
        key: &str,
        value: Option<serde_json::Value>,
        share: impl FnOnce(&records::WireRecord),
    ) -> Result<(), Fail> {
        let mut share = Some(share);
        let client = self.client.as_ref().ok_or("no account server")?;
        let (token, k) = {
            let s = self.saved.lock().unwrap();
            let k: AccountKey = s
                .account_key
                .as_deref()
                .and_then(crypto::key_from_text)
                .ok_or("not signed in")?;
            (s.token.clone().ok_or("not signed in")?, k)
        };
        let clock_guard = self.clock.lock().unwrap();
        let clock = clock_guard.as_ref().ok_or("not signed in")?;
        let held = {
            let synced = self.synced.lock().unwrap();
            // Another local save may have superseded this worker before it acquired the account lock.
            if coll == "wp" && synced.positions.get(key) != value.as_ref() {
                return Ok(());
            }
            synced
                .stamps
                .get(&(coll.to_string(), key.to_string()))
                .cloned()
        };
        let mut stamp = clock.next();
        // A nearby device's clock can be ahead.
        if held.as_deref().is_some_and(|h| h >= stamp.as_str()) {
            if self.in_app() && coll == "wp" {
                return Err(Fail::Later("newer position already held".into()));
            }
            stamp = clock.next_after(held.as_deref().unwrap_or(""));
        }
        let sealed = records::seal(&k, coll, key, &stamp, value.clone());
        if self.in_app() && coll == "wp" {
            let mut synced = self.synced.lock().unwrap();
            let at = (coll.to_string(), key.to_string());
            if synced.stamps.get(&at).is_some_and(|h| h >= &stamp) {
                return Ok(());
            }
            synced.stamps.insert(at, stamp.clone());
            drop(synced);
            if let Some(share) = share.take() {
                share(&sealed);
            }
        }
        let result = client.records_put(&token, &[sealed.clone()])?;
        clock.observe_server(result.now);
        if let Some(r) = result.rejected.first() {
            return Err(Fail::Refused(r.reason.clone()));
        }
        let mut synced = self.synced.lock().unwrap();
        if !self.still(&token) { return Ok(()); }
        Self::advance_own(&mut synced, &result);
        // An older one that waited is overtaken.
        synced.pending.remove(&(coll.to_string(), key.to_string()));
        if result.accepted.iter().any(|a| a.id == sealed.id) {
            if coll == "wp" && synced.pending_positions.get(key) == value.as_ref() {
                synced.pending_positions.remove(key);
            }
            // Taken: this is now the account's copy (catch-up skips what core wrote itself, by its stamp).
            // Nearby updates may already have advanced a position while the request was in flight.
            // Playlists and settings must take their value here too: their stamp alone would make every later
            // catch-up skip the record, and this device would go on serving the value it held before.
            if matches!(coll, "fv" | "cw" | "srcpref" | "sk" | "pl" | "st" | "xp") {
                if let Some(r) = records::open(&k, &sealed) {
                    Self::apply_client_record(Some(self), &mut synced, r);
                }
            } else {
                if !self.in_app() || coll != "wp" {
                    synced
                        .stamps
                        .insert((coll.to_string(), key.to_string()), stamp);
                }
                if matches!(coll, "lease" | "snap" | "core" | "cm" | "tv" | "pr" | "rm" | "xp" | "rec") {
                    match value {
                        Some(value) => synced.shared.insert((coll.to_string(), key.to_string()), value),
                        None => synced.shared.remove(&(coll.to_string(), key.to_string())),
                    };
                }
            }
        }
        // A newer copy at the server (another core wrote it at the same moment): that one is the account's.
        drop(synced);
        if KEPT.contains(&coll) && result.accepted.iter().any(|a| a.id == sealed.id) {
            if let Some(share) = share.take() {
                share(&sealed);
            }
        }
        for w in &result.stale {
            if let Some(r) = records::open(&k, w) {
                let mut synced = self.synced.lock().unwrap();
                // Playlists and settings take the winning copy too: only inserting its stamp would make
                // every later catch-up skip it (held == incoming) and strand the loser's value locally.
                if matches!(r.coll.as_str(), "wp" | "fv" | "cw" | "srcpref" | "pl" | "st" | "sk" | "xp") {
                    Self::apply_client_record(Some(self), &mut synced, r);
                    continue;
                }
                synced
                    .stamps
                    .insert((r.coll.clone(), r.key.clone()), r.stamp.clone());
                if matches!(r.coll.as_str(), "lease" | "snap" | "core" | "cm" | "tv" | "pr" | "rm" | "xp" | "rec") {
                    match r.value {
                        Some(v) => {
                            synced.shared.insert((r.coll, r.key), v);
                        }
                        None => {
                            synced.shared.remove(&(r.coll.clone(), r.key.clone()));
                        }
                    }
                }
            }
        }
        if matches!(coll, "wp" | "fv" | "cw" | "srcpref" | "pl" | "st" | "sk" | "cm" | "tv" | "pr" | "rm" | "xp" | "rec") {
            self.save_synced();
        }
        Ok(())
    }

    /// The server's clock, as core last saw it (ms), for judging how old a command is.
    pub fn server_now(&self) -> i64 {
        self.time.now()
    }

    /// Writes one record of [coll] under core's own id (its status, a command's result). Err: not signed in or refused.
    pub fn put_own(&self, coll: &str, value: serde_json::Value) -> Result<(), String> {
        let client = self.client.as_ref().ok_or("no account server")?;
        let (token, id, key) = {
            let s = self.saved.lock().unwrap();
            let key: AccountKey = s
                .account_key
                .as_deref()
                .and_then(crypto::key_from_text)
                .ok_or("not signed in")?;
            (
                s.token.clone().ok_or("not signed in")?,
                s.device_id.clone().ok_or("not signed in")?,
                key,
            )
        };
        let clock_guard = self.clock.lock().unwrap();
        let clock = clock_guard.as_ref().ok_or("not signed in")?;
        let stamp = clock.next();
        let result = client
            .records_put(
                &token,
                &[records::seal(&key, coll, &id, &stamp, Some(value))],
            )
            .map_err(|e| e.message)?;
        clock.observe_server(result.now);
        Self::advance_own(&mut self.synced.lock().unwrap(), &result);
        match result.rejected.first() {
            Some(r) => Err(r.reason.clone()),
            None => Ok(()),
        }
    }

    fn publish(&self, client: &AccountClient) -> Result<(), jasktv_engine::account::AccountError> {
        let (token, id, key, secret, legacy_rev) = {
            let s = self.saved.lock().unwrap();
            let key: AccountKey = s
                .account_key
                .as_deref()
                .and_then(crypto::key_from_text)
                .ok_or_else(|| missing("account key"))?;
            (
                s.token.clone().ok_or_else(|| missing("token"))?,
                s.device_id.clone().ok_or_else(|| missing("device id"))?,
                key,
                s.access_secret.clone(),
                s.record_rev,
            )
        };
        let clock_guard = self.clock.lock().unwrap();
        let clock = clock_guard.as_ref().expect("clock");
        self.catch_up(client, &token, &key, clock)?;
        self.save_synced();
        if !self.serves() {
            return self.withdraw(client, &token, &key, &id, clock);
        }
        let port = if self.in_app() { self.share_port() } else { self.port };
        let mut urls: Vec<String> = Some(self.public_url.lock().unwrap().clone())
            .filter(|u| !u.is_empty())
            .into_iter()
            .collect();
        // Our Tailscale address, if we're on a tailnet: devices of the account probe it after the
        // LAN addresses, so the server stays reachable over the internet through the tailnet
        // without any port forwarding (and without the account service carrying media).
        if let Some(ip) = tailnet_ip() {
            urls.push(format!("http://{ip}:{port}"));
        }
        let record = json!({
            "name": if self.in_app() { self.name() } else { device_name() },
            "version": env!("CARGO_PKG_VERSION"),
            "addresses": if self.advertise.is_empty() { lan_addresses() } else { self.advertise.clone() },
            "role": self.role,
            // Reaches core from anywhere (tried after the home-network addresses).
            "urls": urls,
            "port": port,
            "secret": secret,
            "capabilities": capabilities(&self.role),
        });
        self.clear_replaced(client, &token, &key, clock, port);
        let held = self
            .synced
            .lock()
            .unwrap()
            .stamps
            .get(&("core".to_string(), id.clone()))
            .cloned();
        // Every write reaches every connected device: write only when something in it changed (or it's missing).
        let same = self.synced.lock().unwrap().core_record.as_ref() == Some(&record);
        if same && held.is_some() {
            let email = self.saved.lock().unwrap().email.clone().unwrap_or_default();
            self.set_status(Status::SignedIn { email });
            return Ok(());
        }
        let stamp = clock.next_after(held.as_deref().unwrap_or(""));
        let result = client.records_put(
            &token,
            &[records::seal(
                &key,
                "core",
                &id,
                &stamp,
                Some(record.clone()),
            )],
        )?;
        clock.observe_server(result.now);
        Self::advance_own(&mut self.synced.lock().unwrap(), &result);
        if result
            .accepted
            .iter()
            .any(|a| a.id == records::id_of(&key, "core", &id))
        {
            let mut synced = self.synced.lock().unwrap();
            synced.core_record = Some(record);
            synced.stamps.insert(("core".into(), id.clone()), stamp);
        }
        if let Some(r) = result.rejected.first() {
            eprintln!(
                "jasktv-core: the account server refused core's record: {}",
                r.reason
            );
        }
        // The first version wrote a sync v1 item, which no device reads: remove it once.
        if legacy_rev > 0 {
            let gone = PushItem {
                kind: "core".into(),
                id: id.clone(),
                base_rev: legacy_rev,
                updated_at: now_ms(),
                deleted: true,
                data: None,
            };
            if client.push(&token, vec![gone]).is_ok() {
                self.saved.lock().unwrap().record_rev = 0;
                self.save();
            }
        }
        let email = self.saved.lock().unwrap().email.clone().unwrap_or_default();
        self.set_status(Status::SignedIn { email });
        Ok(())
    }

    /// The records of servers that were at this one's address before it: they aren't there any more, and whoever asks
    /// them gets this one, which knows nothing of their secret. One that starts again writes its record anew.
    fn clear_replaced(&self, client: &AccountClient, token: &str, key: &AccountKey, clock: &StampClock, port: u16) {
        let here = if self.advertise.is_empty() { lan_addresses() } else { self.advertise.clone() };
        let old: Vec<(String, String)> = {
            let synced = self.synced.lock().unwrap();
            replaced(&synced.shared, &here, port).into_iter()
                .filter(|id| Some(id) != self.saved.lock().unwrap().device_id.as_ref())
                .map(|id| { let held = synced.stamps.get(&("core".to_string(), id.clone())).cloned().unwrap_or_default(); (id, held) }).collect()
        };
        for (id, held) in old {
            let stamp = clock.next_after(&held);
            let Ok(result) = client.records_put(token, &[records::seal(key, "core", &id, &stamp, None)]) else { return };
            clock.observe_server(result.now);
            let mut synced = self.synced.lock().unwrap();
            Self::advance_own(&mut synced, &result);
            if !result.accepted.is_empty() {
                eprintln!("jasktv-core: another server was at this address before; its record is gone from the account");
                synced.shared.remove(&("core".to_string(), id.clone()));
                synced.stamps.insert(("core".to_string(), id), stamp);
            }
        }
    }

    /// An app that was a server and isn't one now: the other devices no longer look for it.
    fn withdraw(&self, client: &AccountClient, token: &str, key: &AccountKey, id: &str, clock: &StampClock) -> Result<(), jasktv_engine::account::AccountError> {
        let at = ("core".to_string(), id.to_string());
        let held = {
            let synced = self.synced.lock().unwrap();
            if synced.core_record.is_none() { return Ok(()); }
            synced.stamps.get(&at).cloned().unwrap_or_default()
        };
        let stamp = clock.next_after(&held);
        let result = client.records_put(token, &[records::seal(key, "core", id, &stamp, None)])?;
        clock.observe_server(result.now);
        let mut synced = self.synced.lock().unwrap();
        Self::advance_own(&mut synced, &result);
        if !result.accepted.is_empty() {
            synced.core_record = None;
            synced.stamps.insert(at, stamp);
        }
        Ok(())
    }

    /// LAN records have their own seals. They never advance the account pull cursor or run admin commands.
    pub fn receive_records(&self, key: &AccountKey, batch: &[serde_json::Value]) {
        for v in batch {
            let Ok(wire) = serde_json::from_value::<records::WireRecord>(v.clone()) else {
                continue;
            };
            let Some(record) = records::open(key, &wire) else {
                continue;
            };
            // Only what devices tell each other. The rest comes from the account, which knows who was taken off it: a
            // device that was still has the key.
            if !matches!(record.coll.as_str(), "wp" | "fv" | "cw" | "srcpref" | "xp" | "rec") {
                continue;
            }
            let mut synced = self.synced.lock().unwrap();
            if !self.identity().is_some_and(|(_, k)| k == *key) {
                return;
            }
            Self::apply_client_record(Some(self), &mut synced, record);
            self.keep_newer(&mut synced);
        }
    }

    fn apply_client_record(link: Option<&Link>, synced: &mut Synced, r: records::Record) {
        if r.coll == "sk" {
            // Per-field provenance outranks stamps: a fingerprint range ("fp", or legacy unmarked)
            // is never replaced by a classifier proposal ("model"), while missing fields can be
            // filled independently; equal provenance resolves newest-stamp-wins.
            let at = (r.coll.clone(), r.key.clone());
            let stamp_held = synced.stamps.get(&at).is_some_and(|h| h >= &r.stamp);
            match r.value {
                None => {
                    if stamp_held {
                        return;
                    }
                    synced.stamps.insert(at.clone(), r.stamp);
                    synced.shared.remove(&at);
                }
                Some(v) => {
                    let held = synced.shared.get(&at);
                    let held_stamp = synced.stamps.get(&at).map(String::as_str);
                    let merged = merge_skips_values(held, held_stamp, &v, &r.stamp);
                    if !stamp_held {
                        synced.stamps.insert(at.clone(), r.stamp);
                    }
                    synced.shared.insert(at, merged);
                }
            }
            return;
        }
        if matches!(r.coll.as_str(), "fv" | "cw" | "srcpref" | "xp") {
            let at = (r.coll, r.key);
            if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) {
                return;
            }
            synced.stamps.insert(at.clone(), r.stamp);
            match r.value {
                Some(v) => {
                    synced.shared.insert(at, v);
                }
                None => {
                    synced.shared.remove(&at);
                }
            }
            return;
        }
        if r.coll == "rec" {
            let at = (r.coll, r.key);
            if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) {
                return;
            }
            synced.stamps.insert(at.clone(), r.stamp);
            match r.value {
                Some(v) => {
                    synced.shared.insert(at, v);
                }
                None => {
                    synced.shared.remove(&at);
                }
            }
            if let Some(link) = link { crate::recordings::run::wake(link); }
            return;
        }
        if r.coll == "wp" {
            let at = (r.coll, r.key.clone());
            if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) {
                return;
            }
            let incoming_time = r
                .value
                .as_ref()
                .and_then(|v| v["t"].as_i64())
                .or_else(|| r.stamp.get(..13).and_then(|s| s.parse::<i64>().ok()))
                .unwrap_or(0);
            let pending_is_newer = synced
                .pending_positions
                .get(&r.key)
                .and_then(|v| v["t"].as_i64())
                .is_some_and(|t| t > incoming_time);
            synced.stamps.insert(at, r.stamp);
            if pending_is_newer {
                return;
            }
            synced.pending_positions.remove(&r.key);
            match r.value {
                Some(v) => {
                    synced.positions.insert(r.key, v);
                }
                None => {
                    synced.positions.remove(&r.key);
                }
            }
            return;
        }
        let mapped = matches!(r.coll.as_str(), "pl" | "st");
        let wakes = Link::wakes_data(&r.coll, &r.key);
        let map = match r.coll.as_str() {
            "pl" => &mut synced.playlists,
            "st" => &mut synced.settings,
            _ => return,
        };
        let at = (r.coll, r.key.clone());
        if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) {
            return;
        }
        synced.stamps.insert(at, r.stamp);
        match r.value {
            Some(v) => {
                map.insert(r.key, v);
            }
            None => {
                map.remove(&r.key);
            }
        }
        if mapped && wakes {
            if let Some(link) = link { link.wake_data(); }
        }
    }

    fn catch_up(
        &self,
        client: &AccountClient,
        token: &str,
        key: &AccountKey,
        clock: &StampClock,
    ) -> Result<(), jasktv_engine::account::AccountError> {
        let since = self.synced.lock().unwrap().seq;
        // The first time is the whole account; after that, moments.
        let _job = (since == 0).then(|| crate::jobs::doing("Your watchlist, history and settings", "your account"));
        let (got, seq) = client.records_all(token, key, clock, since)?;
        let applied = got.len();
        {
            let mut synced = self.synced.lock().unwrap();
            // Signed out while it was read: none of it may stay.
            if !self.still(token) { return Err(missing("token any more")); }
            self.apply_account(&mut synced, got);
            synced.seq = synced.seq.max(seq);
            (synced.read, synced.read_at) = (true, now_ms());
            self.join_local(&mut synced);
        }
        // Persist at once, whichever caller caught up (publish, a claim, the
        // sign-in read): a crash before the next save must not re-read the
        // account from an old point, and synced.json is what a relaunch loads.
        self.save_synced();
        if applied > 0 {
            eprintln!("jasktv-core: account records: applied {applied} (catch-up point {seq})");
        }
        Ok(())
    }

    /// The server sequence numbers of core's own accepted writes continue its catch-up point when nothing came in
    /// between: then the point moves past them, and the next push from another device doesn't look like a gap
    /// (which costs a catch-up read). The server never pushes a device's own writes back to it.
    fn advance_own(synced: &mut Synced, result: &records::PutResult) {
        let mut seqs: Vec<i64> = result.accepted.iter().map(|a| a.seq).collect();
        seqs.sort_unstable();
        for q in seqs {
            if q == synced.seq + 1 {
                synced.seq = q
            } else if q > synced.seq {
                break;
            }
        }
    }

    /// Records the server pushed over the live connection (`{"t":"records","seq","records":[…]}`), taken in as a
    /// catch-up would take them, without reading the account again. False: they don't continue core's catch-up
    /// point (it missed something, or is behind), so nothing was taken and the caller catches up instead.
    pub fn take_pushed(&self, text: &str) -> bool {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(text) else {
            return false;
        };
        let Some(list) = msg["records"].as_array() else {
            return false;
        };
        let Some((_, key)) = self.identity() else {
            return false;
        };
        let mut wires: Vec<records::WireRecord> = list
            .iter()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect();
        if wires.len() != list.len() || wires.iter().any(|w| w.seq <= 0) {
            return false;
        }
        wires.sort_by_key(|w| w.seq);
        let mut synced = self.synced.lock().unwrap();
        let mut cur = synced.seq;
        for w in &wires {
            if w.seq == cur + 1 {
                cur = w.seq
            } else if w.seq > cur {
                return false;
            }
        }
        let from = synced.seq;
        let got: Vec<records::Record> = wires
            .iter()
            .filter(|w| w.seq > from)
            .filter_map(|w| records::open(&key, w))
            .collect();
        self.apply_account(&mut synced, got);
        (synced.seq, synced.read_at) = (cur, now_ms());
        true
    }

    /// Takes in records read from the account (a catch-up, or a push over the live connection).
    fn apply_account(&self, synced: &mut Synced, got: Vec<records::Record>) {
        if got.iter().any(|r| matches!(r.coll.as_str(), "rm" | "pr" | "fv" | "cw")) { crate::notices::look(); }
        let rec = got.iter().any(|r| r.coll == "rec");
        for r in got {
            if matches!(r.coll.as_str(), "pl" | "st" | "wp" | "fv" | "cw" | "srcpref" | "sk" | "xp") {
                Self::apply_client_record(Some(self), synced, r);
                continue;
            }
            let at = (r.coll.clone(), r.key.clone());
            if synced.stamps.get(&at).is_some_and(|held| held >= &r.stamp) {
                continue;
            }
            synced.stamps.insert(at, r.stamp.clone());
            if r.coll == "core" && Some(&r.key) == self.saved.lock().unwrap().device_id.as_ref() {
                synced.core_record = r.value.clone();
                continue;
            }
            if matches!(r.coll.as_str(), "lease" | "snap" | "core" | "cm" | "tv" | "pr" | "rm" | "rec") {
                match r.value {
                    Some(v) => {
                        synced.shared.insert((r.coll, r.key), v);
                    }
                    None => {
                        synced.shared.remove(&(r.coll, r.key));
                    }
                }
                continue;
            }
            if r.coll == "cmd" {
                let mine = self
                    .saved
                    .lock()
                    .unwrap()
                    .device_id
                    .as_ref()
                    .is_some_and(|me| r.key.starts_with(&format!("{me}/")));
                if let (true, Some(v)) = (mine, r.value) {
                    if v.get("done").is_none_or(|d| d.is_null()) {
                        synced.commands.push((r.key, v));
                    }
                }
                continue;
            }
        }
        if rec { crate::recordings::run::wake(self); }
        self.keep_newer(synced);
    }
}

fn field_rank(v: &serde_json::Value, field: &str, src_field: &str) -> u8 {
    if v.get(field).is_none_or(serde_json::Value::is_null) {
        return 0;
    }
    match v
        .get(src_field)
        .or_else(|| v.get("src"))
        .and_then(serde_json::Value::as_str)
    {
        Some("model") => 1,
        _ => 2,
    }
}

fn field_src(v: &serde_json::Value, field: &str, src_field: &str) -> Option<&'static str> {
    if v.get(field).is_none_or(serde_json::Value::is_null) {
        return None;
    }
    Some(
        match v
            .get(src_field)
            .or_else(|| v.get("src"))
            .and_then(serde_json::Value::as_str)
        {
            Some("model") => "model",
            _ => "fp",
        },
    )
}

/// Merges two "sk" skip records per field (`intro` and `credits` independently): fingerprint
/// detections ("fp", or legacy unmarked) always outrank classifier proposals ("model"), and equal
/// provenance resolves newest-stamp-wins.
pub(crate) fn merge_skips_values(
    held: Option<&serde_json::Value>,
    held_stamp: Option<&str>,
    incoming: &serde_json::Value,
    in_stamp: &str,
) -> serde_json::Value {
    let pick = |field: &str, prints: &str, src_field: &str| {
        let hr = held.map_or(0, |v| field_rank(v, field, src_field));
        let ir = field_rank(incoming, field, src_field);
        let take_in = ir > hr || (ir == hr && ir > 0 && held_stamp.is_none_or(|h| in_stamp > h));
        let src_val = if take_in { Some(incoming) } else { held };
        let range = src_val
            .and_then(|v| v.get(field))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let refs = src_val
            .and_then(|v| v.get(prints))
            .cloned()
            .unwrap_or_else(|| json!([]));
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

/// Where the profile a device is on is kept, beside its state.
fn profile_path(state: &std::path::Path) -> PathBuf { state.with_file_name("profile") }

/// The profile the device was last on, before there is a core to ask.
pub(crate) fn saved_profile(state: &std::path::Path) -> String {
    std::fs::read_to_string(profile_path(state)).ok().map(|p| p.trim().to_string()).filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric())).unwrap_or_else(|| "main".into())
}

/// Moves what the profiles made here have to the account's of the same names. Which went where.
fn adopt_profiles(s: &mut Synced) -> Vec<(String, String)> {
    let name = |v: &serde_json::Value| v["name"].as_str().unwrap_or("").trim().to_lowercase();
    let here: Vec<(String, String)> = s.pending.iter().filter(|((c, k), _)| c == "pr" && k != "main").filter_map(|((_, k), w)| Some((k.clone(), name(w.value.as_ref()?)))).collect();
    let mut moved = Vec::new();
    for (from, called) in here {
        let there = s.shared.iter().find(|((c, k), v)| c == "pr" && *k != from && !s.pending.contains_key(&(c.clone(), k.clone())) && name(v) == called).map(|((_, k), _)| k.clone());
        let Some(to) = there else { continue };
        let key = |coll: &str, key: &str| -> Option<String> {
            let after = |k: &str| k.strip_prefix(from.as_str()).filter(|r| r.starts_with('|')).map(str::to_owned);
            match coll {
                "wp" | "cw" | "tv" | "rm" => after(key).map(|r| format!("{to}{r}")),
                "fv" => key.strip_prefix("p:").and_then(after).map(|r| if to == "main" { r[1..].to_string() } else { format!("p:{to}{r}") }),
                "xp" => key.strip_prefix("p:").and_then(after).map(|r| format!("p:{to}{r}")),
                _ => None,
            }
        };
        for ((coll, k), v) in std::mem::take(&mut s.pending) {
            if coll == "pr" && k == from { continue; }
            let k = key(&coll, &k).unwrap_or(k);
            s.pending.insert((coll, k), v);
        }
        for ((coll, k), v) in std::mem::take(&mut s.shared) {
            if coll == "pr" && k == from { continue; }
            match key(&coll, &k) {
                // The account's own is left for the upload to weigh against this one.
                Some(k) => { s.shared.entry((coll, k)).or_insert(v); }
                None => { s.shared.insert((coll, k), v); }
            }
        }
        for map in [&mut s.positions, &mut s.pending_positions] {
            for (k, v) in std::mem::take(map) {
                match key("wp", &k) { Some(k) => { map.entry(k).or_insert(v); } None => { map.insert(k, v); } }
            }
        }
        moved.push((from, to));
    }
    moved
}

/// Has the account server take this device off the account. False: it couldn't be reached, so ask again.
fn tell(left: &Left) -> bool {
    let away = |e: &jasktv_engine::account::AccountError| matches!(e.status, 0 | 408 | 429 | 500..);
    let client = AccountClient::new(&left.server);
    // Refused or not, the sign-out comes next: an account whose plan has ended takes no records.
    for some in left.records.chunks(100) {
        if client.records_put(&left.token, some).is_err_and(|e| away(&e)) { return false; }
    }
    match client.sign_out(&left.token) {
        Ok(_) => true,
        Err(e) => !away(&e),
    }
}

/// Where an address leads, the same for http and https, with or without the port they stand for.
fn place(url: &str) -> String {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let (host, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let host = host.to_lowercase();
    let usual = match scheme.to_lowercase().as_str() { "http" => ":80", "https" => ":443", _ => "" };
    format!("{}{}", host.strip_suffix(usual).unwrap_or(&host), path.trim_end_matches('/'))
}

/// The media-server connection settings, matched by key prefix: (setting, item prefix).
const SERVER_KINDS: [(&str, &str); 4] = [
    ("jellyfinConnection", "jf-"),
    ("embyConnection", "emby-"),
    ("siloConnection", "silo-"),
    ("plexConnection", "plex-"),
];

/// The media-server kind a connection setting key belongs to: `kind`'s setting or `<setting>:<id>`.
fn connection_kind(key: &str) -> Option<(&'static str, &'static str)> {
    SERVER_KINDS.into_iter().find(|(setting, _)| {
        key == *setting || key.strip_prefix(setting).is_some_and(|rest| rest.starts_with(':'))
    })
}

/// What two playlists ("pl") or media-server connections for the same kind (settings of that name) have in common when they are the same one.
fn same_as(coll: &str, key: &str, v: &serde_json::Value) -> Option<[String; 4]> {
    let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
    if coll == "pl" { return Some([text("kind"), place(&text("url")), text("username"), text("macAddress")]); }
    let (setting, _) = connection_kind(key)?;
    (!text("user").is_empty()).then(|| [setting.to_string(), place(&text("base")), text("user"), String::new()])
}

/// A setting that is a list, however it was written.
fn list_in(v: &serde_json::Value) -> Option<Vec<serde_json::Value>> {
    match v {
        serde_json::Value::String(t) => serde_json::from_str(t).ok(),
        v => v.as_array().cloned(),
    }
}

/// What makes an entry of a list the same as another: an add-on's address, in any form people paste it, or all of it.
fn entry(v: &serde_json::Value) -> String {
    let Some(url) = v["manifestUrl"].as_str() else { return v.to_string() };
    let (path, query) = url.trim().split_once('?').unwrap_or((url.trim(), ""));
    let path = path.split_once("://").map_or(path, |(_, rest)| rest).trim_end_matches('/');
    format!("{}?{query}", path.strip_suffix("/manifest.json").or(path.strip_suffix("/configure")).unwrap_or(path))
}

/// A media-server item ("own:<prefix><connection>-<item>") of one connection kind, from `from`'s connection as `to`'s.
fn server_item_for(setting: &str, prefix: &str, item: &str, from: &str, to: &str) -> Option<String> {
    let of = |c: &str| c.strip_prefix(&format!("{setting}:")).map_or(format!("own:{prefix}"), |id| format!("own:{prefix}{id}-"));
    item.strip_prefix(&of(from)).filter(|id| !id.contains('-')).map(|id| format!("{}{id}", of(to)))
}

/// The remap function for two connection keys of the same media-server kind, or None if they aren't.
fn server_item<'a>(from: &'a str, to: &'a str) -> Option<(&'static str, impl Fn(&str) -> Option<String> + 'a)> {
    let (setting, prefix) = connection_kind(from)?;
    let same = connection_kind(to).is_some_and(|(s, _)| s == setting);
    same.then(move || (setting, move |item: &str| server_item_for(setting, prefix, item, from, to)))
}

/// Gives records other keys (`key`, None: as it is) and has what's in them follow (`value`). Of two that come to the same
/// key the one there stays, but for places and cutoffs, where the later one does.
fn rename(s: &mut Synced, key: impl Fn(&str, &str) -> Option<String>, value: impl Fn(&str, &mut serde_json::Value)) {
    let t = |v: Option<&serde_json::Value>| v.and_then(|v| v["t"].as_i64()).unwrap_or(0);
    let mut moved = Vec::new();
    for ((coll, k), mut w) in std::mem::take(&mut s.pending) {
        if let Some(v) = &mut w.value { value(&coll, v); }
        match key(&coll, &k) { Some(to) => moved.push(((coll, to), w)), None => { s.pending.insert((coll, k), w); } }
    }
    for (at, w) in moved {
        let there = s.pending.get(&at);
        if there.is_none_or(|b| matches!(at.0.as_str(), "wp" | "cw") && t(w.value.as_ref()) > t(b.value.as_ref())) { s.pending.insert(at, w); }
    }
    let mut moved = Vec::new();
    for ((coll, k), mut v) in std::mem::take(&mut s.shared) {
        if KEPT.contains(&coll.as_str()) { value(&coll, &mut v); }
        match key(&coll, &k).filter(|_| KEPT.contains(&coll.as_str())) { Some(to) => moved.push(((coll, to), v)), None => { s.shared.insert((coll, k), v); } }
    }
    // The account's own is left for the upload to weigh against this one.
    for (at, v) in moved { s.shared.entry(at).or_insert(v); }
    let moves: Vec<(String, String)> = s.positions.keys().chain(s.pending_positions.keys()).filter_map(|k| Some((k.clone(), key("wp", k)?))).collect();
    for (from, to) in moves {
        let waits = s.pending_positions.remove(&from);
        if let Some(v) = s.positions.remove(&from) {
            if s.positions.get(&to).is_none_or(|b| t(Some(&v)) > t(Some(b))) { s.positions.insert(to.clone(), v); }
        }
        if let Some(v) = waits.filter(|v| s.positions.get(&to) == Some(v)) { s.pending_positions.insert(to, v); }
    }
}

/// A record key with playlist uid `from` replaced by `to`, or None if the key doesn't name that playlist.
/// Keys: wp "<profile>|<movie|ep>|<uid>|<id>" (uid third), fv "[p:<profile>|]<kind>|<uid>|<id>", cm "<uid>|<stream>";
/// tv, rm and cw name a channel or a title after the profile, which is "<uid>|<stream>" when nothing better is known.
fn rekey_uid(coll: &str, key: &str, from: &str, to: &str) -> Option<String> {
    let mut parts: Vec<&str> = key.split('|').collect();
    let at = match coll {
        "wp" if parts.len() >= 4 => 2,
        "fv" => 1 + usize::from(key.starts_with("p:")),
        "cm" => 0,
        "tv" | "rm" | "cw" => 1 + parts.iter().skip(1).position(|p| *p == from)?,
        _ => return None,
    };
    if parts.get(at) != Some(&from) { return None; }
    parts[at] = to;
    Some(parts.join("|"))
}

/// What a record says of playlist `from`, said of `to`: My TV's channels, a chosen source, a reminder's channels.
fn repoint(coll: &str, v: &mut serde_json::Value, from: &str, to: &str) {
    let named = |t: &str| t.split('|').any(|p| p == from).then(|| t.split('|').map(|p| if p == from { to } else { p }).collect::<Vec<_>>().join("|"));
    match coll {
        "tv" if v["s"] == from => v["s"] = json!(to),
        "srcpref" => if let Some(new) = v.as_str().and_then(named) { *v = json!(new); },
        "rm" => for k in v["keys"].as_array_mut().into_iter().flatten() {
            if let Some(new) = k.as_str().and_then(named) { *k = json!(new); }
        },
        _ => {}
    }
}

/// Whether a core state file on disk is a complete account sign-in. Used before a Link is built
/// (e.g. to decide whether a cached account-shaped API view may be served or preloaded).
pub(crate) fn saved_signed_in(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Saved>(&t).ok())
        .is_some_and(|s| account_complete(&s))
}

fn missing(what: &str) -> jasktv_engine::account::AccountError {
    jasktv_engine::account::AccountError {
        status: 0,
        code: "state".into(),
        message: format!("core's saved sign-in has no {what}"),
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The servers in the account whose records say they are at `here`, on `port`.
fn replaced<'a>(shared: impl IntoIterator<Item = (&'a (String, String), &'a serde_json::Value)>, here: &[String], port: u16) -> Vec<String> {
    shared.into_iter().filter(|((coll, _), rec)| {
        let at: Vec<&str> = rec["addresses"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str).collect();
        coll == "core" && rec["port"].as_i64().unwrap_or(7000) == i64::from(port) && !at.is_empty() && at.iter().any(|a| here.iter().any(|h| h == a))
    }).map(|((_, id), _)| id.clone()).collect()
}

pub fn device_name() -> String {
    format!("zedTV server on {}", hostname().unwrap_or_else(|| "this machine".into()))
}

pub(crate) fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|h| h.trim().to_string())
        })
        .or_else(|| std::env::var("HOSTNAME").ok())
        .filter(|h| !h.is_empty())
}

/// The machine's address on its main network: the one used to reach the outside. A UDP "connect" sends nothing.
/// What a core of [role] offers devices. A helper doesn't stream (no torrents, no Stremio add-on).
pub fn capabilities(role: &str) -> Vec<&'static str> {
    let mut c = vec![
        "xtream-cache",
        "guide",
        "guide-extra",
        "tmdb",
        "images",
        "deltas",
        "meta",
    ];
    if role != "helper" {
        c.extend(["live-cache", "releases", "play", "stremio", "library"]);
    }
    c
}

/// This machine's Tailscale IPv4 address, if the `tailscale` CLI is present and logged in.
/// Detected once per process (the address is stable while logged in); None when there's no tailnet.
fn tailnet_ip() -> Option<String> {
    static IP: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    IP.get_or_init(|| {
        let mut ts_cmd = std::process::Command::new("tailscale");
        ts_cmd.args(["ip", "-4"]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            ts_cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash from this GUI app
        }
        let out = ts_cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .next()
            .map(|l| l.trim().to_string())
            .filter(|s| s.parse::<std::net::Ipv4Addr>().is_ok())
    })
    .clone()
}

pub fn lan_addresses() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.0.2.1:9").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                out.push(addr.ip().to_string());
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn valid_key() -> String {
        crypto::key_to_text(&[7u8; 32])
    }

    fn complete_saved() -> Saved {
        Saved {
            access_secret: "access-secret-for-tests".into(),
            server: Some("https://example.invalid".into()),
            token: Some("jt1.test.token".into()),
            device_id: Some("device-1".into()),
            email: Some("tv@example.invalid".into()),
            account_key: Some(valid_key()),
            tag: "tagtag12".into(),
            ..Default::default()
        }
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jasktv-link-test-{name}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A Link loaded from a written state file in a fresh temp dir. No network is touched:
    /// load only reads files (the account client is just an address until run/login).
    fn load_saved(name: &str, saved: Saved, server: &str) -> (PathBuf, Arc<Link>) {
        let dir = test_dir(name);
        let path = dir.join("jasktv-core-state.json");
        std::fs::write(&path, serde_json::to_string(&saved).unwrap()).unwrap();
        (dir.clone(), Link::load(path, server, 7000, "full", vec![]))
    }

    /// An account server that accepts every record written to it, for `count` requests.
    fn accepting_server(count: usize) -> String { account_server(count).0 }

    /// The same, and what it was sent, each record numbered as it hands them on to the account's other devices.
    fn account_server(count: usize) -> (String, std::sync::mpsc::Receiver<serde_json::Value>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tell, sent_here) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for seq in 1..=count {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let mut sent: serde_json::Value = serde_json::from_slice(&body).unwrap();
                for r in sent["records"].as_array_mut().unwrap() { r["seq"] = json!(seq); }
                let _ = tell.send(json!({ "t": "records", "seq": seq, "records": sent["records"] }));
                let accepted: Vec<_> = sent["records"].as_array().unwrap().iter()
                    .map(|r| serde_json::json!({ "id": r["id"], "seq": seq }))
                    .collect();
                let reply = serde_json::json!({ "seq": seq, "accepted": accepted, "stale": [], "now": now_ms() }).to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
        });
        (url, sent_here)
    }

    /// Two on one account: what one asks for on the TV is on that one's phone and not on the other's, and a phone that goes
    /// over to them has theirs instead of what it had.
    #[test]
    fn a_reminder_reaches_only_the_phone_of_who_set_it() {
        use crate::reminders::{answer, of};
        let (url, sent) = account_server(8);
        let device = |name: &str| load_saved(name, Saved { server: Some(url.clone()), device_id: Some(name.into()), ..complete_saved() }, &url);
        let ((d1, tv), (d2, alex), (d3, sam)) = (device("tv"), device("phone-alex"), device("phone-sam"));
        let hand_on = || {
            let pushed = sent.recv_timeout(Duration::from_secs(5)).expect("the account was told").to_string();
            assert!(!pushed.contains("Lakers") && !pushed.contains("\"sam\"") && !pushed.contains("Sam"), "the account server can't read it");
            for phone in [&alex, &sam] { assert!(phone.take_pushed(&pushed)); }
        };
        let now = now_ms();
        tv.put_record("pr", "sam", json!({ "name": "Sam" })).unwrap();
        hand_on();
        tv.set_profile("sam");
        sam.set_profile("sam");
        assert_eq!((alex.profile(), sam.profile()), ("main".to_string(), "sam".to_string()));

        let game = json!({ "id": "espn:nba:1", "title": "76ers at Lakers", "at": now + 3_600_000, "keys": ["k"] });
        answer(&tv, &json!({ "set": game }), now);
        hand_on();
        answer(&tv, &json!({ "team": "nba:13", "on": true }), now);
        hand_on();
        let on = |l: &Link| { let r = of(l, &l.profile(), now); (r.reminders.iter().map(|r| r.title.clone()).collect::<Vec<_>>(), r.teams) };
        assert_eq!(on(&sam), (vec!["76ers at Lakers".to_string()], vec!["nba:13".to_string()]));
        assert_eq!(on(&alex), (vec![], vec![]));

        // Alex's own, and the phone handed to Sam: Sam's only, and back again.
        answer(&alex, &json!({ "team": "afl:4", "on": true }), now);
        assert_eq!(on(&alex), (vec![], vec!["afl:4".to_string()]));
        alex.set_profile("sam");
        assert_eq!(on(&alex), on(&sam));
        alex.set_profile("main");
        assert_eq!(on(&alex), (vec![], vec!["afl:4".to_string()]));

        // Taken back on the TV, gone from the phone.
        let _ = sent.recv_timeout(Duration::from_secs(5));
        answer(&tv, &json!({ "unset": "espn:nba:1" }), now);
        let gone = sent.recv_timeout(Duration::from_secs(5)).unwrap();
        // The third write here was another phone's, which this one has yet to read: it catches up in life, and here the next.
        let mut s = sam.synced.lock().unwrap();
        s.seq = gone["seq"].as_i64().unwrap() - 1;
        drop(s);
        assert!(sam.take_pushed(&gone.to_string()));
        assert_eq!(on(&sam), (vec![], vec!["nba:13".to_string()]));
        for d in [d1, d2, d3] { let _ = std::fs::remove_dir_all(d); }
    }

    /// Those an app kept on its own device become the ones of the profile it is on, and none that is there already changes.
    /// Without the internet they're here all the same, over a restart, and go up later.
    #[test]
    fn reminders_from_before_become_the_profiles_and_wait_for_the_internet() {
        use crate::reminders::{answer, of};
        // Nothing listens there.
        let (dir, link) = load_saved("adopt", Saved { server: Some("http://127.0.0.1:9".into()), ..complete_saved() }, "http://127.0.0.1:9");
        assert!(link.has_account());
        let now = now_ms();
        let r = |id: &str, title: &str| json!({ "id": id, "title": title, "at": now + 1000, "keys": [] });
        answer(&link, &json!({ "set": r("espn:nba:1", "As set since") }), now);
        let kept = json!({ "reminders": [r("espn:nba:1", "Old"), r("bbc|5", "News on BBC One"), { "id": "espn:nba:2", "title": "Long ago", "at": 5 }], "teams": ["nba:13"] });
        let got = answer(&link, &json!({ "adopt": kept }), now);
        assert_eq!(got["reminders"].as_array().unwrap().iter().map(|r| r["title"].as_str().unwrap()).collect::<Vec<_>>(), ["News on BBC One", "As set since"]);
        assert_eq!((&got["teams"], &got["profile"]), (&json!(["nba:13"]), &json!("main")));
        answer(&link, &json!({ "unset": "bbc|5" }), now);
        drop(link);
        let (url, sent) = account_server(4);
        let state = dir.join("jasktv-core-state.json");
        std::fs::write(&state, std::fs::read_to_string(&state).unwrap().replace("http://127.0.0.1:9", &url)).unwrap();
        let link = Link::load(dir.join("jasktv-core-state.json"), &url, 7000, "full", vec![]);
        let held = of(&link, "main", now);
        assert_eq!((held.reminders.len(), held.teams.len()), (1, 1), "over a restart, the one taken back too");
        link.send_waiting(false);
        let told: usize = sent.try_iter().map(|m| m["records"].as_array().unwrap().len()).sum();
        assert_eq!(told, 3, "both, and the one taken back");
        assert!(link.synced(|s| s.pending.is_empty()));
        assert_eq!(of(&link, "main", now), held);
        let mut s = Synced::default();
        s.shared.insert(("pr".into(), "there".into()), json!({ "name": "Sam" }));
        s.shared.insert(("rm".into(), "here|t|nba:13".into()), json!({}));
        s.pending.insert(("pr".into(), "here".into()), Unsent::here(json!({ "name": "Sam" })));
        s.pending.insert(("rm".into(), "here|t|nba:13".into()), Unsent::here(json!({})));
        adopt_profiles(&mut s);
        assert!(s.pending.contains_key(&("rm".into(), "there|t|nba:13".into())), "a profile that joins its namesake brings them");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A setting changed while signed in must read back changed, here and after a restart: keeping only
    /// its stamp left the old value in place for good, as catch-up then skips the record.
    #[test]
    fn accepted_settings_and_playlists_replace_the_local_value() {
        let url = accepting_server(4);
        let (dir, link) = load_saved("accepted", Saved { server: Some(url.clone()), ..complete_saved() }, &url);
        for value in [1, 2] {
            link.put_record("st", "desktop.subtitles", serde_json::json!(value)).unwrap();
            assert_eq!(link.synced(|s| s.settings.get("desktop.subtitles").cloned()), Some(serde_json::json!(value)));
        }
        link.put_record("pl", "p1", serde_json::json!({ "name": "One" })).unwrap();
        assert!(link.synced(|s| s.playlists.contains_key("p1")));
        link.remove_and_share("st", "desktop.subtitles", |_| {}).unwrap();
        assert!(link.synced(|s| !s.settings.contains_key("desktop.subtitles")));
        drop(link);
        let link = Link::load(dir.join("jasktv-core-state.json"), &url, 7000, "full", vec![]);
        assert!(link.synced(|s| s.playlists.contains_key("p1")), "kept across a restart");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_setting_write_only_wakes_data_waiters_for_the_tmdb_key() {
        let dir = test_dir("data-wake");
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        link.data_wakes.store(0, Ordering::Relaxed);
        link.put_record("st", "desktop.subtitles", json!(1)).unwrap();
        assert_eq!(link.data_wakes.load(Ordering::Relaxed), 0, "a setting no data waiter reads woke them");
        link.put_record("st", "tmdbKey", json!("key")).unwrap();
        assert_eq!(link.data_wakes.load(Ordering::Relaxed), 1, "the TMDB key did not wake the matcher");
        link.put_record("pl", "one", json!({ "name": "One" })).unwrap();
        assert_eq!(link.data_wakes.load(Ordering::Relaxed), 2, "a playlist write did not wake the waits");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only another device's id reaches the account server: never a path, and never this device's own.
    #[test]
    fn only_another_device_is_signed_out() {
        let saved = complete_saved();
        let own = saved.device_id.clone().unwrap();
        let (dir, link) = load_saved("device-remove", saved, "http://127.0.0.1:9");
        for id in ["", "../v1/account", "a/b", own.as_str()] {
            assert!(link.remove_account_device(id).is_err(), "{id}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gate_and_load_status() {
        let complete = complete_saved();
        assert_eq!(account_gate(&complete), (true, false));
        assert!(
            matches!(load_status(true, &complete), Status::SignedIn { email } if email == "tv@example.invalid")
        );
        assert!(
            matches!(load_status(false, &complete), Status::Standalone),
            "no account configured: standalone whatever is saved"
        );
        // Every missing or unusable piece makes the saved sign-in partial, never signed in.
        for broken in [
            Saved {
                token: None,
                ..complete.clone()
            },
            Saved {
                device_id: None,
                ..complete.clone()
            },
            Saved {
                email: None,
                ..complete.clone()
            },
            Saved {
                account_key: None,
                ..complete.clone()
            },
            Saved {
                account_key: Some("not-a-key".into()),
                ..complete.clone()
            },
        ] {
            assert_eq!(account_gate(&broken), (false, true));
            assert!(matches!(load_status(true, &broken), Status::Waiting(_)));
        }
        // Nothing saved at all is neither complete nor partial: pair straight away.
        assert_eq!(account_gate(&Saved::default()), (false, false));
        assert!(matches!(
            load_status(true, &Saved::default()),
            Status::Waiting(_)
        ));
        // A leftover legacy revision alone still counts as partial state to clear.
        assert_eq!(
            account_gate(&Saved {
                record_rev: 3,
                ..Default::default()
            }),
            (false, true)
        );
    }

    #[test]
    fn load_from_disk_signed_in_only_when_complete() {
        let (dir, link) = load_saved("complete", complete_saved(), "https://example.invalid");
        assert!(
            matches!(link.status(), Status::SignedIn { email } if email == "tv@example.invalid")
        );
        {
            let s = link.saved.lock().unwrap();
            assert_eq!(account_gate(&s), (true, false));
        }
        let _ = std::fs::remove_dir_all(&dir);

        let mut partial = complete_saved();
        partial.account_key = Some("junk".into());
        let (dir, link) = load_saved("partial", partial, "https://example.invalid");
        assert!(
            matches!(link.status(), Status::Waiting(_)),
            "an unusable account key is not signed in"
        );
        {
            let s = link.saved.lock().unwrap();
            assert_eq!(account_gate(&s), (false, true));
        }
        let _ = std::fs::remove_dir_all(&dir);

        // Saved for a different account server: start over there (state wiped, tag remade).
        let (dir, link) = load_saved(
            "other-server",
            complete_saved(),
            "https://other.example.invalid",
        );
        assert!(matches!(link.status(), Status::Waiting(_)));
        {
            let s = link.saved.lock().unwrap();
            assert!(
                s.token.is_none()
                    && s.device_id.is_none()
                    && s.email.is_none()
                    && s.account_key.is_none()
            );
            assert!(!s.tag.is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, link) = load_saved("standalone", complete_saved(), "");
        assert!(matches!(link.status(), Status::Standalone));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logout_clears_account_preserves_tag_and_local_records() {
        let (dir, link) = load_saved("logout", complete_saved(), "");
        {
            let mut sy = link.synced.lock().unwrap();
            // Account-synced copies (not queued in pending): dropped on logout, not demoted.
            sy.playlists.insert(
                "account-pl".into(),
                serde_json::json!({ "url": "http://account-provider.example" }),
            );
            sy.settings
                .insert("tmdbKey".into(), serde_json::json!("account-tmdb-key"));
            sy.settings
                .insert("omdbKey".into(), serde_json::json!("account-omdb-key"));
            sy.positions.insert(
                "p|movie|account-pl|1".into(),
                serde_json::json!({ "p": 5, "t": 1 }),
            );
            sy.shared.insert(
                ("fv".into(), "show|tmdb|93740".into()),
                serde_json::json!(true),
            );
            // Records written while signed out: queued in pending before the reset, so they stay.
            sy.playlists.insert(
                "pl1".into(),
                serde_json::json!({ "url": "http://provider.example" }),
            );
            sy.pending.insert(
                ("pl".into(), "pl1".into()),
                Unsent::here(serde_json::json!({ "url": "http://provider.example" })),
            );
            sy.settings
                .insert("localSetting".into(), serde_json::json!("local-value"));
            sy.pending.insert(
                ("st".into(), "localSetting".into()),
                Unsent::here(serde_json::json!("local-value")),
            );
            sy.positions.insert(
                "p|movie|pl1|42".into(),
                serde_json::json!({ "p": 10, "t": 123 }),
            );
            sy.pending.insert(
                ("wp".into(), "p|movie|pl1|42".into()),
                Unsent::here(serde_json::json!({ "p": 10, "t": 123 })),
            );
            sy.pending_positions.insert(
                "p|movie|pl1|42".into(),
                serde_json::json!({ "p": 11, "t": 124 }),
            );
            sy.shared.insert(
                ("fv".into(), "show|tmdb|123".into()),
                serde_json::json!(true),
            );
            sy.pending.insert(
                ("fv".into(), "show|tmdb|123".into()),
                Unsent::here(serde_json::json!(true)),
            );
            // A pending_positions entry with no pending record is not a pending local write: dropped.
            sy.positions.insert(
                "p|movie|pl1|99".into(),
                serde_json::json!({ "p": 1, "t": 9 }),
            );
            sy.pending_positions.insert(
                "p|movie|pl1|99".into(),
                serde_json::json!({ "p": 1, "t": 9 }),
            );
        }
        link.save_synced();
        let old_secret = link.saved.lock().unwrap().access_secret.clone();
        let epoch = link.run_epoch.load(Ordering::SeqCst);
        link.logout().unwrap(); // no account client configured: no network
        {
            let s = link.saved.lock().unwrap();
            assert!(
                s.token.is_none()
                    && s.device_id.is_none()
                    && s.email.is_none()
                    && s.account_key.is_none()
                    && s.server.is_none()
                    && s.record_rev == 0
            );
            assert_eq!(s.tag, "tagtag12", "the stamp tag survives logout");
            assert!(!s.access_secret.is_empty() && s.access_secret != old_secret);
        }
        assert!(matches!(link.status(), Status::Standalone));
        assert!(
            link.woke_since(epoch),
            "logout wakes the run loop so a fresh code is minted at once"
        );
        // Only the pre-existing pending local writes stay, queued to seed the account on the
        // next sign-in; every account-synced copy is dropped, not turned into a local record.
        link.synced(|sy| {
            assert!(
                sy.playlists.contains_key("pl1") && !sy.playlists.contains_key("account-pl"),
                "account playlist dropped, pending local playlist kept"
            );
            assert_eq!(
                sy.pending.get(&("pl".into(), "pl1".into())).and_then(|w| w.value.clone()),
                Some(serde_json::json!({ "url": "http://provider.example" }))
            );
            assert!(!sy.pending.contains_key(&("pl".into(), "account-pl".into())));
            assert!(
                sy.settings.contains_key("localSetting")
                    && !sy.settings.contains_key("tmdbKey")
                    && !sy.settings.contains_key("omdbKey"),
                "account TMDB/OMDb keys dropped, pending local setting kept"
            );
            assert_eq!(
                sy.pending.get(&("st".into(), "localSetting".into())).and_then(|w| w.value.clone()),
                Some(serde_json::json!("local-value"))
            );
            assert!(!sy.pending.contains_key(&("st".into(), "tmdbKey".into())));
            assert!(
                sy.positions.contains_key("p|movie|pl1|42")
                    && !sy.positions.contains_key("p|movie|account-pl|1")
                    && !sy.positions.contains_key("p|movie|pl1|99"),
                "account progress and pending_positions-only progress dropped"
            );
            assert_eq!(
                sy.positions.get("p|movie|pl1|42"),
                Some(&serde_json::json!({ "p": 11, "t": 124 })),
                "the latest pending position wins for a pending wp record"
            );
            assert_eq!(
                sy.pending_positions.get("p|movie|pl1|42"),
                Some(&serde_json::json!({ "p": 11, "t": 124 }))
            );
            assert!(!sy.pending_positions.contains_key("p|movie|pl1|99"));
            assert!(sy
                .pending
                .contains_key(&("wp".into(), "p|movie|pl1|42".into())));
            assert!(
                sy.shared
                    .contains_key(&("fv".into(), "show|tmdb|123".into()))
                    && !sy
                        .shared
                        .contains_key(&("fv".into(), "show|tmdb|93740".into())),
                "pending local watchlist stays, account watchlist dropped"
            );
        });
        let saved_synced = std::fs::read_to_string(dir.join("synced.json")).unwrap();
        assert!(saved_synced.contains("pl1"));
        assert!(
            !saved_synced.contains("account-provider.example")
                && !saved_synced.contains("account-tmdb-key")
                && !saved_synced.contains("account-omdb-key"),
            "dropped account copies are not persisted either"
        );
        let on_disk: Saved = serde_json::from_str(
            &std::fs::read_to_string(dir.join("jasktv-core-state.json")).unwrap(),
        )
        .unwrap();
        assert!(
            on_disk.token.is_none() && on_disk.account_key.is_none() && on_disk.tag == "tagtag12"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_account_shared_data_is_gated_when_signed_out() {
        let dir = test_dir("stale-shared");
        let path = dir.join("jasktv-core-state.json");
        std::fs::write(&path, serde_json::to_string(&Saved::default()).unwrap()).unwrap();
        let synced = serde_json::json!({
            "pl": {
                "account-pl": { "url": "http://account-provider.example" },
                "local-pl": { "url": "http://local-provider.example" }
            },
            "st": { "tmdbKey": "account-tmdb-key", "omdbKey": "account-omdb-key", "localSetting": "local-value" },
            "wp": { "p|movie|pl1|1": { "p": 5, "t": 1 }, "p|movie|pl1|2": { "p": 9, "t": 2 } },
            "pendingWp": {},
            "pending": [
                ["pl", "local-pl", { "url": "http://local-provider.example" }],
                ["st", "localSetting", "local-value"],
                ["fv", "show|tmdb|123", true],
                ["wp", "p|movie|pl1|2", { "p": 9, "t": 2 }]
            ],
            "shared": [
                ["fv", "show|tmdb|93740", true],
                ["fv", "show|tmdb|123", true],
                ["core", "pc-1", { "name": "PC", "addresses": ["192.168.20.28"], "port": 7000, "secret": "old-secret" }],
                ["lease", "x", {}]
            ]
        });
        std::fs::write(dir.join("synced.json"), synced.to_string()).unwrap();
        let link = Link::load(path, "https://example.invalid", 7000, "full", vec![]);
        assert!(matches!(link.status(), Status::Waiting(_)));
        link.synced(|sy| {
            assert!(
                !sy.playlists.contains_key("account-pl") && sy.playlists.contains_key("local-pl"),
                "stale account playlist is not restored; pending local playlist survives"
            );
            assert!(
                !sy.settings.contains_key("tmdbKey")
                    && !sy.settings.contains_key("omdbKey")
                    && sy.settings.contains_key("localSetting"),
                "stale account TMDB/OMDb keys are not restored; pending local setting survives"
            );
            assert!(
                !sy.shared
                    .contains_key(&("fv".into(), "show|tmdb|93740".into())),
                "stale account watchlist is not restored while signed out"
            );
            assert!(
                sy.shared
                    .contains_key(&("fv".into(), "show|tmdb|123".into())),
                "a local watchlist record queued in pending survives"
            );
            assert!(!sy.shared.keys().any(|(c, _)| c == "core" || c == "lease"));
            assert!(
                !sy.positions.contains_key("p|movie|pl1|1"),
                "stale account progress is not restored"
            );
            assert!(
                sy.positions.contains_key("p|movie|pl1|2"),
                "local pending progress survives"
            );
        });
        assert!(
            link.servers().is_empty(),
            "no LAN core secret is exposed while signed out"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signed_in_core_keeps_account_shared_records_and_servers() {
        let dir = test_dir("signed-shared");
        let path = dir.join("jasktv-core-state.json");
        std::fs::write(&path, serde_json::to_string(&complete_saved()).unwrap()).unwrap();
        let synced = serde_json::json!({
            "pl": { "account-pl": { "url": "http://account-provider.example" } },
            "st": { "tmdbKey": "account-tmdb-key", "omdbKey": "account-omdb-key" },
            "wp": { "p|movie|pl1|1": { "p": 5, "t": 1 } }, "pendingWp": {},
            "pending": [],
            "shared": [
                ["fv", "show|tmdb|93740", true],
                ["core", "pc-1", { "name": "PC", "addresses": ["192.168.20.28"], "port": 7000, "secret": "lan-secret" }]
            ]
        });
        std::fs::write(dir.join("synced.json"), synced.to_string()).unwrap();
        let link = Link::load(path, "https://example.invalid", 7000, "full", vec![]);
        assert!(matches!(link.status(), Status::SignedIn { .. }));
        link.synced(|sy| {
            assert!(
                sy.playlists.contains_key("account-pl"),
                "signed in: account playlist loads"
            );
            assert!(
                sy.settings.contains_key("tmdbKey") && sy.settings.contains_key("omdbKey"),
                "signed in: account TMDB/OMDb keys load"
            );
            assert!(sy
                .shared
                .contains_key(&("fv".into(), "show|tmdb|93740".into())));
            assert!(sy.shared.contains_key(&("core".into(), "pc-1".into())));
            assert!(sy.positions.contains_key("p|movie|pl1|1"));
        });
        assert_eq!(
            link.servers(),
            vec![(
                "http://192.168.20.28:7000".to_string(),
                "lan-secret".to_string()
            )]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A helper across the world isn't asked before the server at home, whichever was read first.
    #[test]
    fn the_home_server_is_asked_before_a_helper() {
        let dir = test_dir("server-order");
        let path = dir.join("jasktv-core-state.json");
        std::fs::write(&path, serde_json::to_string(&complete_saved()).unwrap()).unwrap();
        let core = |id: &str, name: &str, role: &str, near: &str, far: &str| serde_json::json!(["core", id, { "name": name, "role": role, "addresses": [near], "urls": [far], "port": 7000, "secret": id }]);
        std::fs::write(dir.join("synced.json"), serde_json::json!({ "pl": {}, "st": {}, "wp": {}, "pendingWp": {}, "pending": [],
            "shared": [core("a", "jasktv-core on a VPS", "helper", "100.64.0.1", "https://far.example"), core("b", "jasktv-core on DESKTOP", "full", "192.168.1.2", "https://home.example")] }).to_string()).unwrap();
        let link = Link::load(path, "https://example.invalid", 7000, "full", vec![]);
        let order: Vec<String> = link.servers().into_iter().map(|s| s.0).collect();
        assert_eq!(order, ["http://192.168.1.2:7000", "https://home.example", "http://100.64.0.1:7000", "https://far.example"]);
        assert_eq!(link.server_name("https://home.example").as_deref(), Some("DESKTOP"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn synced_seq_persists_for_the_saved_sign_in_only() {
        // Signed in on load: the saved catch-up point is restored (and re-saved), so a
        // restart does not re-read every account record from zero.
        let dir = test_dir("synced-seq");
        let path = dir.join("jasktv-core-state.json");
        std::fs::write(&path, serde_json::to_string(&complete_saved()).unwrap()).unwrap();
        // One from before profiles were read passed them by: that start reads everything once more.
        std::fs::write(dir.join("synced.json"), serde_json::json!({ "seq": 42, "pl": {}, "st": {}, "wp": {}, "pendingWp": {}, "pending": [], "shared": [] }).to_string()).unwrap();
        assert_eq!(Link::load(path.clone(), "https://example.invalid", 7000, "full", vec![]).synced(|s| s.seq), 0);
        std::fs::write(dir.join("synced.json"), serde_json::json!({ "seq": 42, "profiles": true, "reminders": true, "pl": {}, "st": {}, "wp": {}, "pendingWp": {}, "pending": [], "shared": [] }).to_string()).unwrap();
        let link = Link::load(
            path.clone(),
            "https://example.invalid",
            7000,
            "full",
            vec![],
        );
        assert_eq!(
            link.synced(|s| s.seq),
            42,
            "the saved sequence is the catch-up point"
        );
        link.synced.lock().unwrap().seq = 43;
        link.save_synced();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("synced.json")).unwrap())
                .unwrap();
        assert_eq!(saved["seq"], 43, "catch-up advances the persisted sequence");
        let _ = std::fs::remove_dir_all(&dir);

        // Signed out on load: a stale sequence in the file is never trusted (it belongs to
        // the previous sign-in; trusting it could skip the new account's records forever).
        let dir = test_dir("synced-seq-signed-out");
        let path = dir.join("jasktv-core-state.json");
        std::fs::write(&path, serde_json::to_string(&Saved::default()).unwrap()).unwrap();
        std::fs::write(dir.join("synced.json"), serde_json::json!({ "seq": 42, "profiles": true, "reminders": true, "pl": {}, "st": {}, "wp": {}, "pendingWp": {}, "pending": [], "shared": [] }).to_string()).unwrap();
        let link = Link::load(path, "https://example.invalid", 7000, "full", vec![]);
        assert_eq!(link.synced(|s| s.seq), 0, "signed out: catch up from zero");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deferral_ends_on_sign_in_epoch_move() {
        let span = Duration::from_secs(600);
        // Ordinary relaunch: the epoch never moves, the full span waits.
        assert!(!deferral_over(0, 0, Duration::from_secs(599), span));
        assert!(deferral_over(0, 0, Duration::from_secs(600), span));
        // A sign-in during the wait ends it at once, however little elapsed.
        assert!(deferral_over(0, 1, Duration::ZERO, span));
        assert!(deferral_over(7, 8, Duration::from_secs(3), span));
    }

    #[test]
    fn embedded_deferrals_are_staggered_provider_first() {
        let spans = [
            embedded_deferral(DeferredJob::ProviderLists),
            embedded_deferral(DeferredJob::Matcher),
            embedded_deferral(DeferredJob::Slots),
            embedded_deferral(DeferredJob::Guides),
        ];
        assert_eq!(spans[0], Duration::from_secs(600));
        assert!(
            spans.windows(2).all(|w| w[0] < w[1]),
            "no two heavy passes share a start: {spans:?}"
        );
    }

    #[test]
    fn same_account_sign_in_keeps_the_catch_up_point_new_account_resets_it() {
        let previous = complete_saved();
        assert!(same_account_sign_in(
            &previous,
            Some("device-1"),
            Some("tv@example.invalid")
        ));
        assert!(!same_account_sign_in(
            &previous,
            Some("device-2"),
            Some("tv@example.invalid")
        ));
        assert!(!same_account_sign_in(
            &previous,
            Some("device-1"),
            Some("other@example.invalid")
        ));
        assert!(!same_account_sign_in(
            &Saved::default(),
            Some("device-1"),
            Some("tv@example.invalid")
        ));
    }

    #[test]
    fn begin_sign_in_catchup_bumps_epoch_and_resets_a_new_account() {
        // New account: the epoch moves (deferred passes wake and catch up at
        // once), the old catch-up point and account copies are dropped so the
        // account is re-read from zero, and pending local writes stay.
        let (dir, link) = load_saved("catchup-new", complete_saved(), "https://example.invalid");
        {
            let mut sy = link.synced.lock().unwrap();
            sy.seq = 42;
            sy.playlists
                .insert("old-pl".into(), serde_json::json!({ "url": "http://old.example" }));
            sy.pending.insert(
                ("pl".into(), "local-pl".into()),
                Unsent::here(serde_json::json!({ "url": "http://local.example" })),
            );
        }
        let previous = link.saved.lock().unwrap().clone();
        {
            let mut s = link.saved.lock().unwrap();
            s.device_id = Some("device-2".into());
            s.email = Some("other@example.invalid".into());
        }
        let epoch = link.sign_in_epoch();
        link.begin_sign_in_catchup(&previous);
        assert_eq!(link.sign_in_epoch(), epoch + 1, "deferred passes wake");
        link.synced(|sy| {
            assert_eq!(sy.seq, 0, "a new account re-reads from zero");
            assert!(
                !sy.playlists.contains_key("old-pl"),
                "old account copies are dropped"
            );
            assert!(
                sy.playlists.contains_key("local-pl"),
                "pending local playlist kept"
            );
            assert!(sy.pending.contains_key(&("pl".into(), "local-pl".into())));
        });

        // Same account signing in again: the epoch still moves, but the
        // incremental catch-up point is kept.
        let (dir2, link2) =
            load_saved("catchup-same", complete_saved(), "https://example.invalid");
        link2.synced.lock().unwrap().seq = 42;
        let previous = link2.saved.lock().unwrap().clone();
        let epoch = link2.sign_in_epoch();
        link2.begin_sign_in_catchup(&previous);
        assert_eq!(link2.sign_in_epoch(), epoch + 1);
        assert_eq!(
            link2.synced(|sy| sy.seq),
            42,
            "same account: incremental point kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn logout_removes_account_only_shared_records() {
        let (dir, link) = load_saved("logout-shared", complete_saved(), "");
        {
            let mut sy = link.synced.lock().unwrap();
            // Account-synced watch state and server records (not in pending): dropped on logout.
            sy.shared.insert(
                ("fv".into(), "show|tmdb|93740".into()),
                serde_json::json!(true),
            );
            sy.shared.insert(
                ("core".into(), "pc-1".into()),
                serde_json::json!({ "secret": "old" }),
            );
            // Local watch state queued in pending while signed out: kept.
            sy.shared.insert(
                ("fv".into(), "show|tmdb|123".into()),
                serde_json::json!(true),
            );
            sy.pending.insert(
                ("fv".into(), "show|tmdb|123".into()),
                Unsent::here(serde_json::json!(true)),
            );
        }
        link.logout().unwrap();
        link.synced(|sy| {
            assert!(
                sy.shared
                    .contains_key(&("fv".into(), "show|tmdb|123".into())),
                "pending local watch state stays"
            );
            assert!(
                !sy.shared
                    .contains_key(&("fv".into(), "show|tmdb|93740".into())),
                "account watchlist is dropped, not demoted"
            );
            assert!(
                !sy.shared.contains_key(&("core".into(), "pc-1".into())),
                "stale server record is dropped"
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_reset_drops_synced_records_keeps_only_pending() {
        // The 401/stale-sign-in repair path (run loop) goes through clear_saved_account, like logout.
        let (dir, link) = load_saved("reset", complete_saved(), "");
        {
            let mut sy = link.synced.lock().unwrap();
            sy.playlists.insert(
                "account-pl".into(),
                serde_json::json!({ "url": "http://account-provider.example" }),
            );
            sy.settings
                .insert("tmdbKey".into(), serde_json::json!("account-tmdb-key"));
            sy.positions.insert(
                "p|movie|account-pl|1".into(),
                serde_json::json!({ "p": 5, "t": 1 }),
            );
            sy.shared.insert(
                ("cw".into(), "main|show|tmdb|93740".into()),
                serde_json::json!({ "t": 7 }),
            );
            sy.settings
                .insert("localSetting".into(), serde_json::json!("local-value"));
            sy.pending.insert(
                ("st".into(), "localSetting".into()),
                Unsent::here(serde_json::json!("local-value")),
            );
        }
        link.clear_saved_account(true);
        link.synced(|sy| {
            assert!(
                sy.playlists.is_empty()
                    && !sy.settings.contains_key("tmdbKey")
                    && sy.positions.is_empty()
                    && sy.shared.is_empty(),
                "reset drops account-synced settings/playlists/watch state"
            );
            assert_eq!(
                sy.settings.get("localSetting"),
                Some(&serde_json::json!("local-value")),
                "a pre-existing pending local write survives the reset"
            );
            assert_eq!(sy.pending.len(), 1);
            assert!(
                sy.stamps.is_empty()
                    && sy.seq == 0
                    && sy.commands.is_empty()
                    && sy.core_record.is_none()
            );
        });
        let s = link.saved.lock().unwrap();
        assert!(
            s.token.is_none()
                && s.email.is_none()
                && s.account_key.is_none()
                && s.tag == "tagtag12"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logout_with_account_server_waits_and_wakes() {
        // No token saved: logout touches no network (nothing to sign out remotely).
        let mut saved = complete_saved();
        saved.token = None;
        let (dir, link) = load_saved("logout-waiting", saved, "https://example.invalid");
        assert!(matches!(link.status(), Status::Waiting(_)));
        let epoch = link.run_epoch.load(Ordering::SeqCst);
        link.logout().unwrap();
        assert!(matches!(link.status(), Status::Waiting(m) if m == "Starting sign-in…"));
        assert!(link.woke_since(epoch));
        assert_eq!(link.saved.lock().unwrap().tag, "tagtag12");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_for_sign_in_rests_until_the_epoch_moves_or_its_time_ends() {
        let (dir, link) = load_saved("sign-in-rest", Saved::default(), "");
        let epoch = link.sign_in_epoch();
        link.reset_rest_checks();
        let noisy = link.clone();
        let noise = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            noisy.wake_run();
        });
        let at = Instant::now();
        assert!(!link.wait_sign_in_change(epoch, Duration::from_millis(1200)), "nothing changed");
        noise.join().unwrap();
        assert!(at.elapsed() >= Duration::from_millis(1100), "the wait ended early");
        let checks = link.rest_checks();
        assert_eq!(checks, 1, "a quiet wait checked {checks} times in 1.2 s");
        let other = link.clone();
        let mover = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            other.sign_in_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            other.wake_run();
        });
        let at = Instant::now();
        assert!(link.wait_sign_in_change(epoch, Duration::from_secs(5)), "the sign-in moved the epoch");
        let elapsed = at.elapsed();
        mover.join().unwrap();
        assert!(elapsed < Duration::from_millis(200), "a sign-in took {elapsed:?} to wake the wait");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_data_wait_rests_through_a_spurious_wake() {
        let (dir, link) = load_saved("data-spurious", Saved::default(), "");
        let seen = link.data_epoch();
        let noisy = link.clone();
        let noise = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            noisy.spurious_data_wake_for_test();
        });
        let at = Instant::now();
        link.wait_data_change(seen, Duration::from_millis(900));
        noise.join().unwrap();
        assert!(at.elapsed() >= Duration::from_millis(850), "a spurious data wake ended the wait early");
        assert_eq!(link.data_epoch(), seen, "nothing moved the data epoch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_wait_rests_through_a_spurious_wake() {
        let (dir, link) = load_saved("run-spurious", Saved::default(), "");
        let seen = link.run_epoch.load(Ordering::SeqCst);
        let noisy = link.clone();
        let noise = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            noisy.spurious_run_wake_for_test();
        });
        let at = Instant::now();
        link.wait_run_since(seen, Duration::from_millis(900));
        noise.join().unwrap();
        assert!(at.elapsed() >= Duration::from_millis(850), "a spurious run wake ended the wait early");
        assert_eq!(link.run_epoch.load(Ordering::SeqCst), seen, "nothing moved the run epoch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_run_since_returns_on_wake() {
        let (dir, link) = load_saved("wake", Saved::default(), "");
        // A wake that already landed since the epoch was read: return at once, not at timeout.
        let epoch = link.run_epoch.load(Ordering::SeqCst);
        link.wake_run();
        let at = Instant::now();
        link.wait_run_since(epoch, Duration::from_secs(30));
        assert!(at.elapsed() < Duration::from_secs(5));
        // A wake during the wait (the logout-during-publish case): return then.
        let epoch = link.run_epoch.load(Ordering::SeqCst);
        let other = link.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            other.wake_run();
        });
        let at = Instant::now();
        link.wait_run_since(epoch, Duration::from_secs(30));
        assert!(
            at.elapsed() < Duration::from_secs(5),
            "waited {:?}",
            at.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_pair_code_canonicalises_typed_codes() {
        assert_eq!(normalize_pair_code("ab12-cd34"), "AB12CD34");
        assert_eq!(normalize_pair_code(" AB12 CD34 "), "AB12CD34");
        assert_eq!(normalize_pair_code("ab12/cd34"), "AB12CD34");
        assert_eq!(normalize_pair_code(""), "");
    }

    #[test]
    fn pair_codes_are_eight_unambiguous_characters() {
        const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
        for _ in 0..100 {
            let code = pair_code();
            assert_eq!(code.len(), 8);
            assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
        }
    }

    #[test]
    fn status_message_only_for_waiting_and_standalone() {
        assert_eq!(
            Status::Waiting("Starting sign-in…".into())
                .message()
                .as_deref(),
            Some("Starting sign-in…")
        );
        let standalone = Status::Standalone.message().unwrap();
        assert!(standalone.contains("No account server"));
        // No message while a code is showing, and the signed-in address is never it.
        assert_eq!(
            Status::Pairing {
                code: "AB12CD34".into(),
                link: "https://example.invalid/pair".into(),
                fingerprint: "123456".into()
            }
            .message(),
            None
        );
        assert_eq!(
            Status::SignedIn {
                email: "tv@example.invalid".into()
            }
            .message(),
            None
        );
    }

    #[test]
    fn many_records_at_once_are_idempotent_and_a_failed_batch_keeps_what_was_taken() {
        use std::io::{BufRead, BufReader, Read, Write};
        #[derive(Default)]
        struct Fake {
            records: std::collections::BTreeMap<String, (String, String)>,
            seq: i64,
            refuse: Option<String>,
            down: bool,
            requests: usize,
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(Fake::default()));
        let at = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut length, mut line) = (0usize, String::new());
                loop {
                    line.clear();
                    if reader.read_line(&mut line).is_err() { break; }
                    if line.trim().is_empty() { break; }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                if length == 0 { continue; }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() { continue; }
                let sent: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let mut s = at.lock().unwrap();
                s.requests += 1;
                if s.down {
                    let reply = json!({ "error": "server_error", "message": "The account server is busy" }).to_string();
                    let _ = write!(stream, "HTTP/1.1 500 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                    continue;
                }
                let (mut accepted, mut stale, mut rejected) = (Vec::new(), Vec::new(), Vec::new());
                for r in sent["records"].as_array().into_iter().flatten() {
                    let (id, stamp) = (r["id"].as_str().unwrap_or("").to_string(), r["stamp"].as_str().unwrap_or("").to_string());
                    if s.refuse.as_deref() == Some(id.as_str()) {
                        rejected.push(json!({ "id": id, "reason": "Bad record data" }));
                        continue;
                    }
                    if let Some(cur) = s.records.get(&id) {
                        if cur.0 >= stamp {
                            if cur.0 == stamp { accepted.push(json!({ "id": id, "seq": s.seq })); }
                            else { stale.push(json!({ "id": id, "stamp": cur.0, "data": cur.1, "seq": s.seq })); }
                            continue;
                        }
                    }
                    s.seq += 1;
                    let seq = s.seq;
                    accepted.push(json!({ "id": id, "seq": seq }));
                    s.records.insert(id, (stamp, r["data"].as_str().unwrap_or("").to_string()));
                }
                let reply = json!({ "seq": s.seq, "accepted": accepted, "stale": stale, "rejected": rejected, "now": now_ms() }).to_string();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
            }
        });
        let key: AccountKey = [7u8; 32];
        let (dir, link) = load_saved("put-many", Saved { server: Some(url.clone()), ..complete_saved() }, &url);
        let shared = Mutex::new(Vec::new());
        let rows = |pairs: &[(&str, serde_json::Value)]| pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<Vec<_>>();

        link.put_many("xp", rows(&[("old", json!(1))]), |r| shared.lock().unwrap().push(r.clone())).unwrap();
        { let s = state.lock().unwrap(); assert_eq!((s.records.len(), s.requests), (1, 1)); }
        // One record refused: the other is taken and shared, the refused one isn't kept, and the error names why.
        state.lock().unwrap().refuse = Some(records::id_of(&key, "xp", "b"));
        let err = link.put_many("xp", rows(&[("a", json!(2)), ("b", json!(3))]), |r| shared.lock().unwrap().push(r.clone())).unwrap_err();
        assert_eq!(err, "Bad record data");
        { let s = state.lock().unwrap(); assert_eq!((s.records.len(), s.requests), (2, 2), "both rows went in one put"); }
        assert_eq!(link.shared("xp", "old"), Some(json!(1)));
        assert_eq!(link.shared("xp", "a"), Some(json!(2)));
        assert!(link.shared("xp", "b").is_none(), "the refused one isn't kept");
        // Account unreachable: a kept collection keeps the row here until it can be sent.
        state.lock().unwrap().refuse = None;
        state.lock().unwrap().down = true;
        link.put_many("xp", rows(&[("c", json!(4))]), |r| shared.lock().unwrap().push(r.clone())).unwrap();
        assert_eq!(link.shared("xp", "c"), Some(json!(4)));
        assert_eq!(state.lock().unwrap().records.len(), 2);
        assert!(link.synced(|s| s.pending.contains_key(&("xp".into(), "c".into()))));
        // Back up: sending the rows again lands all of them, keeps the earlier ones, and clears the waiting copy.
        state.lock().unwrap().down = false;
        link.put_many("xp", rows(&[("a", json!(2)), ("b", json!(3)), ("c", json!(4))]), |r| shared.lock().unwrap().push(r.clone())).unwrap();
        assert_eq!(state.lock().unwrap().records.len(), 4);
        assert_eq!((link.shared("xp", "a"), link.shared("xp", "b"), link.shared("xp", "c")), (Some(json!(2)), Some(json!(3)), Some(json!(4))));
        assert!(link.synced(|s| s.pending.is_empty()));
        // The same rows again change nothing and leave one record per key.
        link.put_many("xp", rows(&[("a", json!(2)), ("b", json!(3)), ("c", json!(4))]), |r| shared.lock().unwrap().push(r.clone())).unwrap();
        assert_eq!(state.lock().unwrap().records.len(), 4);
        let b = state.lock().unwrap().records.get(&records::id_of(&key, "xp", "b")).cloned().unwrap();
        let wire = records::WireRecord { id: records::id_of(&key, "xp", "b"), stamp: b.0, data: b.1, seq: 0 };
        assert_eq!(records::open(&key, &wire).and_then(|r| r.value), Some(json!(3)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_peer_may_send_imported_rows_but_not_playlists_or_settings() {
        let (dir, link) = load_saved("lan-xp", complete_saved(), "https://example.invalid");
        let key: AccountKey = [7u8; 32];
        let wire = |coll: &str, k: &str, v: serde_json::Value| {
            serde_json::to_value(records::seal(&key, coll, k, "9999999999999-0000-tagtag12", Some(v))).unwrap()
        };
        let xp_key = "p:main|ext|movie|tt9|";
        let xp = json!({ "p": 1, "d": 2, "t": 3, "saved": true, "watched": false, "meta": { "id": "tt9", "type": "movie", "name": "Film" } });
        link.receive_records(&key, &[
            wire("st", "stremioAddons", json!([{ "manifestUrl": "http://addon.example/manifest.json" }])),
            wire("pl", "uid1", json!({ "url": "http://provider.example" })),
            wire("xp", xp_key, xp.clone()),
        ]);
        assert!(link.synced(|s| s.settings.get("stremioAddons").is_none()), "settings come only from the account");
        assert!(link.synced(|s| s.playlists.get("uid1").is_none()), "playlists come only from the account");
        assert_eq!(link.shared("xp", xp_key), Some(xp), "imported rows still travel directly between devices");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_big_import_frees_the_account_lock_after_each_batch() {
        let (url, _sent) = account_server(2);
        let (dir, link) = load_saved("put-many-lock", Saved { server: Some(url.clone()), ..complete_saved() }, &url);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let rows: Vec<(String, serde_json::Value)> = (0..60).map(|i| (format!("row{i}"), json!(i))).collect();
        let importer = {
            let link = link.clone();
            std::thread::spawn(move || {
                let first = std::sync::atomic::AtomicBool::new(true);
                link.put_many("xp", rows, |_| {
                    if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        let _ = entered_tx.send(());
                        let _ = release_rx.recv_timeout(Duration::from_secs(5));
                    }
                })
            })
        };
        entered_rx.recv_timeout(Duration::from_secs(5)).expect("the first batch was accepted and is being shared");
        let free = link.clock.try_lock().is_ok();
        let _ = release_tx.send(());
        let got = importer.join().unwrap();
        assert!(free, "the account write lock is free once one batch is applied");
        assert_eq!(got, Ok(()));
        assert!(link.synced(|s| s.shared.contains_key(&("xp".into(), "row59".into()))), "both batches landed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imported_rows_written_signed_out_win_on_their_time_and_keep_the_marks() {
        let (url, sent) = account_server(1);
        let (dir, link) = load_saved("xp-seed", Saved { server: Some(url.clone()), ..complete_saved() }, &url);
        let key = "p:main|ext|movie|tt5|";
        let account_id: AccountKey = [7u8; 32];
        let local = json!({ "p": 1800, "d": 2000, "t": 6000, "saved": false, "watched": true, "meta": { "id": "tt5", "type": "movie", "name": "Film" } });
        let older = json!({ "p": 1000, "d": 2000, "t": 5000, "saved": true, "watched": false, "meta": { "id": "tt5", "type": "movie", "name": "Film" } });
        {
            let mut s = link.synced.lock().unwrap();
            s.read = true;
            s.pending.insert(("xp".into(), key.into()), Unsent { value: Some(local), at: now_ms(), seed: true, ..Default::default() });
        }
        let old_stamp = format!("{:013}-{:04x}-otherdev", now_ms() - 60_000, 1);
        let wire = serde_json::to_value(records::seal(&account_id, "xp", key, &old_stamp, Some(older))).unwrap();
        link.receive_records(&account_id, &[wire]);
        assert_eq!(link.shared("xp", key).as_ref().and_then(|v| v["p"].as_i64()), Some(1000));
        link.flush_pending();
        let pushed = sent.recv_timeout(Duration::from_secs(2)).expect("the newer signed-out row is sent");
        let wire: records::WireRecord = serde_json::from_value(pushed["records"][0].clone()).unwrap();
        let opened = records::open(&account_id, &wire).expect("opened with the account key");
        let value = opened.value.expect("a value, not a removal");
        assert_eq!((value["p"].as_i64(), value["t"].as_i64()), (Some(1800), Some(6000)));
        assert_eq!((value["saved"].as_bool(), value["watched"].as_bool()), (Some(true), Some(true)), "the account's saved mark and the local watched mark both stay");
        assert!(link.synced(|s| s.pending.is_empty()), "nothing left to send");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_imported_mark_written_signed_out_joins_a_newer_account_row() {
        let (url, sent) = account_server(1);
        let (dir, link) = load_saved("xp-mark-seed", Saved { server: Some(url.clone()), ..complete_saved() }, &url);
        let key = "p:main|ext|movie|tt5|";
        let account_id: AccountKey = [7u8; 32];
        let account = json!({ "p": 5000, "d": 10000, "t": 6000, "saved": false, "watched": false, "meta": { "id": "tt5", "type": "movie", "name": "Film" } });
        let local = json!({ "p": 0, "d": 0, "t": 1000, "saved": true, "watched": false, "meta": { "id": "tt5", "type": "movie", "name": "Film" } });
        {
            let mut s = link.synced.lock().unwrap();
            s.read = true;
            s.pending.insert(("xp".into(), key.into()), Unsent { value: Some(local), at: now_ms(), seed: true, ..Default::default() });
        }
        let old_stamp = format!("{:013}-{:04x}-otherdev", now_ms() - 60_000, 1);
        let wire = serde_json::to_value(records::seal(&account_id, "xp", key, &old_stamp, Some(account))).unwrap();
        link.receive_records(&account_id, &[wire]);
        link.flush_pending();
        let pushed = sent.recv_timeout(Duration::from_secs(2)).expect("the saved mark is sent with the account's newer progress");
        let wire: records::WireRecord = serde_json::from_value(pushed["records"][0].clone()).unwrap();
        let opened = records::open(&account_id, &wire).expect("opened with the account key");
        let value = opened.value.expect("a value, not a removal");
        assert_eq!(
            (value["p"].as_i64(), value["d"].as_i64(), value["t"].as_i64()),
            (Some(5000), Some(10000), Some(6000)),
            "the account's newer progress stays"
        );
        assert_eq!((value["saved"].as_bool(), value["watched"].as_bool()), (Some(true), Some(false)), "the saved mark made signed out is kept");
        let kept = link.shared("xp", key).unwrap();
        assert_eq!((kept["saved"].as_bool(), kept["p"].as_i64()), (Some(true), Some(5000)), "this device has the merged row too");
        assert!(link.synced(|s| s.pending.is_empty()), "nothing left to send");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_a_profile_still_removes_a_queued_removal_from_the_account() {
        let (url, sent) = account_server(1);
        let (dir, link) = load_saved("forget-pending", Saved { server: Some(url.clone()), ..complete_saved() }, &url);
        let key = "p:del|movie|tmdb|1";
        let at = ("fv".to_string(), key.to_string());
        {
            let mut s = link.synced.lock().unwrap();
            s.pending.insert(at.clone(), Unsent { value: None, at: now_ms(), ..Default::default() });
        }
        link.forget_profile("del");
        let pushed = sent.recv_timeout(Duration::from_secs(2)).expect("the queued removal is sent to the account");
        let wire: records::WireRecord = serde_json::from_value(pushed["records"][0].clone()).unwrap();
        let account_id: AccountKey = [7u8; 32];
        let opened = records::open(&account_id, &wire).expect("sealed with the account key");
        assert_eq!((opened.coll.as_str(), opened.key.as_str(), opened.value.is_none()), ("fv", key, true));
        for _ in 0..100 {
            if link.synced(|s| s.stamps.contains_key(&at)) { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn a_profile_made_before_signing_in_joins_its_namesake() {
        let mut s = Synced::default();
        let of = |c: &str, k: &str| (c.to_string(), k.to_string());
        for (k, v) in [("here1", json!({"name": "Sam"})), ("here2", json!({"name": "Alex"}))] {
            s.shared.insert(of("pr", k), v.clone());
            s.pending.insert(of("pr", k), Unsent::here(v));
        }
        s.shared.insert(of("pr", "there"), json!({"name": "sam "}));
        s.shared.insert(of("fv", "p:there|movie|tmdb|1"), json!(true));
        for (c, k) in [("fv", "p:here1|movie|tmdb|2"), ("tv", "here1|abc"), ("tv", "here2|abc")] {
            s.shared.insert(of(c, k), json!(true));
            s.pending.insert(of(c, k), Unsent::here(json!(true)));
        }
        s.positions.insert("here1|movie|a|1".into(), json!({"p": 5, "t": 9}));
        s.positions.insert("there|movie|a|1".into(), json!({"p": 1, "t": 2}));
        s.pending.insert(of("wp", "here1|movie|a|1"), Unsent::here(json!({"p": 5, "t": 9})));
        assert_eq!(adopt_profiles(&mut s), [("here1".to_string(), "there".to_string())]);
        let has = |c: &str, k: &str| s.shared.contains_key(&of(c, k));
        assert!(has("fv", "p:there|movie|tmdb|1") && has("fv", "p:there|movie|tmdb|2") && has("tv", "there|abc") && has("tv", "here2|abc") && has("pr", "here2"));
        assert!(!has("pr", "here1") && !has("tv", "here1|abc") && !s.pending.contains_key(&of("pr", "here1")));
        assert_eq!(s.positions["there|movie|a|1"]["p"], 1, "the account's stays until the newer one is sent");
        assert_eq!(s.pending[&of("wp", "there|movie|a|1")].value.as_ref().unwrap()["p"], 5);
    }

    #[test]
    fn recording_records_are_kept_and_shared_locally_and_from_the_account() {
        assert!(KEPT.contains(&"rec"));
        let mut s = Synced::default();
        let at = ("rec".to_string(), "rule|r1".to_string());
        Link::apply_local(&mut s, "rec", "rule|r1", &Some(json!({ "id": "r1" })));
        assert_eq!(s.shared.get(&at), Some(&json!({ "id": "r1" })));
        // An account copy also lands in shared, and a newer one replaces it; a removal deletes it.
        Link::apply_client_record(None, &mut s, records::Record { coll: "rec".into(), key: "rule|r1".into(), stamp: "2".into(), value: Some(json!({ "id": "r1", "off": true })), seq: 2 });
        assert_eq!(s.shared[&at]["off"], json!(true));
        Link::apply_client_record(None, &mut s, records::Record { coll: "rec".into(), key: "rule|r1".into(), stamp: "3".into(), value: None, seq: 3 });
        assert!(!s.shared.contains_key(&at));
    }

    #[test]
    fn a_recording_record_written_signed_out_is_shared_at_once_and_can_be_removed() {
        let dir = std::env::temp_dir().join(format!("jasktv-link-rec-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        link.keep("rec", "rule|r1", Some(json!({ "id": "r1" })));
        assert_eq!(link.shared("rec", "rule|r1"), Some(json!({ "id": "r1" })), "rec is visible locally without an account");
        assert!(link.synced(|s| s.pending.contains_key(&("rec".into(), "rule|r1".into()))), "and waits to sync");
        link.keep("rec", "rule|r1", None);
        assert_eq!(link.shared("rec", "rule|r1"), None);
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod server_connection_tests {
    use super::*;

    #[test]
    fn every_server_kind_joins_by_kind_and_remaps_its_own_prefix_only() {
        for (setting, prefix) in SERVER_KINDS {
            let a = format!("{setting}:aa");
            let b = format!("{setting}:bb");
            let v = json!({ "base": "http://one.test", "token": "t", "user": "u" });
            assert!(same_as("st", &a, &v).is_some(), "{setting} connections must join");
            let item = format!("own:{prefix}aa-123");
            assert_eq!(server_item_for(setting, prefix, &item, &a, &b), Some(format!("own:{prefix}bb-123")));
            assert_eq!(server_item_for(setting, prefix, &item, &b, &a), None, "another connection's item is not remapped");
            let (_, remap) = server_item(&a, &b).expect("same kind connections remap their items");
            assert_eq!(remap(&item), Some(format!("own:{prefix}bb-123")));
        }
        let jellyfin = json!({ "base": "http://one.test", "token": "t", "user": "u" });
        let plex = json!({ "base": "http://one.test", "token": "t", "user": "u" });
        assert_ne!(
            same_as("st", "jellyfinConnection:aa", &jellyfin),
            same_as("st", "plexConnection:aa", &plex),
            "two kinds of server that happen to share an address and user are not the same connection"
        );
        assert!(server_item("jellyfinConnection:aa", "plexConnection:bb").is_none());
    }
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod sign_in_tests;
