//! Bringing things over from elsewhere, in two steps: a preview says what would change without writing
//! anything, then an apply makes only the additions that are still missing.
//!
//! Pending plans live in memory for ten minutes and hold anything sensitive only in RAM. Stremio is
//! read here; IPTV detection, TiviMate refusal and Nuvio backups live in their own files beside this one.
//! Every apply is additive and safe to repeat: existing add-ons, playlists and imported rows stay, and
//! a failure is reported per item rather than undoing what already succeeded.

use super::*;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(super) mod iptv;
pub(super) mod nuvio;
pub(super) mod stremio;
pub(super) mod tivimate;

const PLAN_LIFE: Duration = Duration::from_secs(600);
const MOST_PLANS: usize = 32;
const MOST_SAMPLES: usize = 12;
const MOST_WARNINGS: usize = 20;
const MOST_PROFILES: usize = 8;
const MOST_WATCHED: usize = 20_000;
/// How many series one preview looks up episode lists for, and how long all of those lookups may take together.
const MOST_LOOKUPS: usize = 8;
const LOOKUP_DEADLINE: Duration = Duration::from_secs(10);
const LOOKUP_WORKERS: usize = 4;
const VIDEOS_KEPT: Duration = Duration::from_secs(600);
const VIDEOS_LEFT_ALONE: Duration = Duration::from_secs(20);
const MOST_CACHED_VIDEOS: usize = 256;
const STREMIO_SETTING: &str = "stremioAddons";
static PLAYLIST_ADD: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PlanId(pub(super) String);

impl PlanId {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone)]
pub(super) struct PlaylistDraft {
    pub name: String,
    pub kind: String,
    pub url: String,
    pub username: String,
    pub password: String,
    pub mac: Option<String>,
    pub agent: Option<String>,
}

impl fmt::Debug for PlaylistDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaylistDraft")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("url", &"[hidden]")
            .field("username", &self.username)
            .field("password", &"[hidden]")
            .field("mac", &self.mac.as_ref().map(|_| "[hidden]"))
            .field("agent", &self.agent)
            .finish()
    }
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Preview {
    pub(super) plan: PlanId,
    pub(super) source: &'static str,
    pub(super) summary: Value,
    pub(super) warnings: Vec<String>,
    pub(super) samples: Vec<Value>,
    pub(super) apply: bool,
}

impl Preview {
    /// When the pending plan disappears, in milliseconds since the epoch.
    pub(super) fn expires(&self) -> i64 {
        plans().lock().unwrap().get(self.plan.as_str()).map_or(0, |p| p.expires)
    }
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Report {
    pub(super) added: Value,
    pub(super) unchanged: u32,
    pub(super) failed: Vec<Value>,
}

#[derive(Clone)]
pub(super) enum Source {
    Stremio { addons: Vec<String>, items: Vec<Value> },
    Iptv(PlaylistDraft),
    Nuvio(Value),
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Stremio { addons, items } => f.debug_struct("Stremio").field("addons", &addons.len()).field("items", &items.len()).finish(),
            Source::Iptv(d) => f.debug_tuple("Iptv").field(d).finish(),
            Source::Nuvio(_) => f.write_str("Nuvio([hidden])"),
        }
    }
}

#[derive(Clone)]
pub(super) struct Plan {
    pub source: Source,
    pub include_secrets: bool,
    pub target: String,
}

impl fmt::Debug for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plan").field("source", &self.source).field("include_secrets", &self.include_secrets).field("target", &self.target).finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Origin {
    core: usize,
    epoch: u64,
    account: [u8; 8],
}

#[derive(Clone, Debug)]
struct Pending {
    plan: Plan,
    preview: Preview,
    expires: i64,
    origin: Option<Origin>,
}

fn plans() -> &'static Mutex<HashMap<String, Pending>> {
    static PLANS: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    PLANS.get_or_init(|| Mutex::new(HashMap::new()))
}

thread_local! {
    static BINDING: RefCell<Option<Origin>> = const { RefCell::new(None) };
}

fn signed_in_email(status: &crate::link::Status) -> Option<&str> {
    match status {
        crate::link::Status::SignedIn { email } => Some(email),
        _ => None,
    }
}

fn oracle_parts(core: usize, epoch: u64, email: Option<&str>, identity: Option<(&str, &str)>) -> Origin {
    let mut h = Sha256::new();
    match email {
        Some(email) => { h.update(b"account"); h.update(email.as_bytes()); }
        None => h.update(b"signed-out"),
    }
    if let Some((device, key)) = identity {
        h.update(device.as_bytes());
        h.update(key.as_bytes());
    }
    let out = h.finalize();
    let mut account = [0u8; 8];
    account.copy_from_slice(&out[..8]);
    Origin { core, epoch, account }
}

fn oracle(core: &Core) -> Origin {
    let status = core.link.status();
    let email = signed_in_email(&status).map(str::to_string);
    let identity = core.link.identity().map(|(d, k)| (d, jasktv_engine::crypto::key_to_text(&k)));
    oracle_parts(core as *const Core as usize, core.link.sign_in_epoch(), email.as_deref(), identity.as_ref().map(|(d, k)| (d.as_str(), k.as_str())))
}

fn current_origin() -> Option<Origin> {
    BINDING.with(|b| b.borrow().clone()).or_else(|| crate::share::core().map(|c| oracle(&c)))
}

fn with_origin<R>(origin: Option<Origin>, f: impl FnOnce() -> R) -> R {
    struct Put(Option<Origin>);
    impl Drop for Put {
        fn drop(&mut self) { BINDING.with(|b| *b.borrow_mut() = self.0.take()); }
    }
    let old = BINDING.with(|b| b.replace(origin));
    let _put = Put(old);
    f()
}

fn sweep(map: &mut HashMap<String, Pending>) {
    let now = crate::link::now_ms();
    map.retain(|_, p| p.expires > now);
}

fn reap() {
    let mut map = plans().lock().unwrap();
    sweep(&mut map);
}

/// Keeps a plan in memory and hands back its id, stamped on the preview. No network or disk is touched.
pub(super) fn store(plan: Plan, preview: Preview) -> Result<Preview, String> {
    store_with_origin(plan, preview, current_origin())
}

fn store_with_origin(plan: Plan, mut preview: Preview, origin: Option<Origin>) -> Result<Preview, String> {
    let mut map = plans().lock().unwrap();
    sweep(&mut map);
    if map.len() >= MOST_PLANS {
        if let Some(first) = map.iter().min_by_key(|(_, p)| p.expires).map(|(id, _)| id.clone()) {
            map.remove(&first);
        }
    }
    let id = loop {
        let id = jasktv_engine::crypto::random_secret(24);
        if !map.contains_key(&id) {
            break id;
        }
    };
    preview.plan = PlanId(id.clone());
    let expires = crate::link::now_ms().saturating_add(PLAN_LIFE.as_millis() as i64);
    map.insert(id, Pending { plan, preview: preview.clone(), expires, origin });
    Ok(preview)
}

fn pending(id: &str) -> Result<Pending, String> {
    let mut map = plans().lock().unwrap();
    sweep(&mut map);
    map.get(id).cloned().ok_or_else(|| "That import plan is no longer here. Preview it again.".into())
}

fn claim_pending(id: &str, current: Option<&Origin>) -> Result<Pending, String> {
    let stale = || "That import plan belongs to another account. Preview it again.".to_string();
    let not_here = || "That import plan is no longer here. Preview it again.".to_string();
    let mut map = plans().lock().unwrap();
    sweep(&mut map);
    let before = map.get(id).cloned();
    if let Some(now) = current {
        if before.as_ref().is_some_and(|p| p.origin.as_ref().is_some_and(|o| o != now)) {
            map.remove(id);
            return Err(stale());
        }
        map.retain(|_, p| p.origin.as_ref().is_none_or(|o| o == now));
        return before.filter(|p| p.origin.as_ref().is_none_or(|o| o == now)).ok_or_else(not_here);
    }
    let Some(p) = before else { return Err(not_here()); };
    if p.origin.is_some() { return Err(stale()); }
    Ok(p)
}

fn zero_summary() -> Value {
    json!({ "addons": 0, "playlists": 0, "saved": 0, "watched": 0, "progress": 0, "secrets": 0, "skipped": 0 })
}

fn choose_target(active: &str, wanted: Option<&str>, known: &[String]) -> Result<String, String> {
    let active = if active.is_empty() { "main" } else { active };
    let Some(wanted) = wanted.map(str::trim).filter(|w| !w.is_empty()) else {
        return Ok(active.to_string());
    };
    if wanted == active || wanted == "main" || known.iter().any(|k| k == wanted) {
        Ok(wanted.to_string())
    } else {
        Err("That profile isn’t here.".into())
    }
}

/// A preview of a JSON import request. It may ask a provider or Stremio, but writes nothing durable.
pub(super) fn preview(core: &Core, req: &Value) -> Result<Preview, String> {
    let origin = oracle(core);
    with_origin(Some(origin), || preview_for(core, req))
}

fn preview_for(core: &Core, req: &Value) -> Result<Preview, String> {
    if let Some(now) = current_origin() {
        let mut map = plans().lock().unwrap();
        sweep(&mut map);
        map.retain(|_, p| p.origin.as_ref().is_none_or(|o| o == &now));
    } else {
        reap();
    }
    if !req.is_object() {
        return Err("Expected an import request.".into());
    }
    let source = req["source"].as_str().unwrap_or("").trim().to_ascii_lowercase();
    let include_secrets = req["includeSecrets"].as_bool().unwrap_or(false);
    let active = core.link.profile();
    let known: Vec<String> = core.link.synced(|s| {
        s.shared.keys().filter(|(c, _)| c == "pr").map(|(_, k)| k.clone()).collect()
    });
    let target = choose_target(&active, req["profile"].as_str(), &known)?;
    match source.as_str() {
        "stremio" => {
            let email = req["email"].as_str().unwrap_or("").trim().to_string();
            let password = req["password"].as_str().unwrap_or("").to_string();
            if email.is_empty() || password.is_empty() {
                return Err("Enter your Stremio email and password.".into());
            }
            let fetched = stremio::fetch(&email, &password);
            stremio_preview_with(target, fetched, include_secrets, |id| {
                lookup_series_videos(id, series_videos, |id| addon_series_videos(core, id))
            })
        }
        "iptv" => {
            let draft = iptv::detect(core, req)?;
            let secrets = draft_secrets(&draft);
            let name = draft_label(&draft);
            let plan = Plan { source: Source::Iptv(draft), include_secrets, target };
            let preview = Preview {
                plan: PlanId(String::new()),
                source: "iptv",
                summary: json!({ "addons": 0, "playlists": 1, "saved": 0, "watched": 0, "progress": 0, "secrets": secrets, "skipped": 0 }),
                warnings: Vec::new(),
                samples: vec![json!({ "what": "playlist", "name": name })],
                apply: true,
            };
            store(plan, preview)
        }
        "nuvio" => Err("Nuvio backups are read from a file.".into()),
        _ => Err("Choose something to import.".into()),
    }
}

fn stremio_preview(target: String, fetched: Result<stremio::RawStremio, String>, include_secrets: bool) -> Result<Preview, String> {
    stremio_preview_with(target, fetched, include_secrets, |id| lookup_series_videos(id, series_videos, |_| None))
}

fn stremio_preview_with(
    target: String,
    fetched: Result<stremio::RawStremio, String>,
    include_secrets: bool,
    fetch: impl Fn(&str) -> Option<Vec<Value>> + Sync,
) -> Result<Preview, String> {
    let (plan, preview) = match fetched {
        Err(why) => (
            Plan { source: Source::Stremio { addons: Vec::new(), items: Vec::new() }, include_secrets, target },
            Preview {
                plan: PlanId(String::new()),
                source: "stremio",
                summary: zero_summary(),
                warnings: vec![why],
                samples: Vec::new(),
                apply: false,
            },
        ),
        Ok(raw) => {
            let (planned, _, mut skipped) = split_addons(&raw.addons);
            let mut plan_addons = Vec::with_capacity(planned.len());
            let mut valid_addons: Vec<String> = Vec::new();
            let (mut secrets, mut left_out) = (0u32, 0u32);
            for url in planned {
                if valid_addon_url(&url) && super::addons::carries_secret(&url) {
                    if include_secrets {
                        secrets = secrets.saturating_add(1);
                        valid_addons.push(url.clone());
                        plan_addons.push(url);
                    } else {
                        skipped = skipped.saturating_add(1);
                        left_out = left_out.saturating_add(1);
                    }
                } else {
                    if valid_addon_url(&url) {
                        valid_addons.push(url.clone());
                    }
                    plan_addons.push(url);
                }
            }
            let (items, not_looked) = enrich_items_bounded(&raw.items, fetch, MOST_LOOKUPS, LOOKUP_DEADLINE);
            let (rows, mut warnings, item_skips) = map_items(&items);
            skipped += item_skips;
            if left_out > 0 && warnings.len() < MOST_WARNINGS {
                warnings.push("Add-ons whose addresses hold keys were left out unless secrets are included.".into());
            }
            if not_looked > 0 && warnings.len() < MOST_WARNINGS {
                warnings.push(format!("Skipped episode lookups for {not_looked} show(s); their watched history may be incomplete."));
            }
            if skipped > 0 && warnings.len() < MOST_WARNINGS {
                warnings.push(format!("Skipped {skipped} item(s) that can’t be imported."));
            }
            let saved = rows.iter().filter(|r| r.saved).map(|r| (r.show, r.item.as_str())).collect::<HashSet<_>>().len() as u32;
            let watched = rows.iter().filter(|r| r.watched).count() as u32;
            let progress = rows.iter().filter(|r| r.p > 0).count() as u32;
            let summary = json!({ "addons": valid_addons.len(), "playlists": 0, "saved": saved, "watched": watched,
                "progress": progress, "secrets": secrets, "skipped": skipped });
            let mut samples = Vec::new();
            for url in &valid_addons {
                if samples.len() >= MOST_SAMPLES { break; }
                push_sample(&mut samples, "addon", &host_of(url));
            }
            for row in &rows {
                if samples.len() >= MOST_SAMPLES { break; }
                let what = if row.p > 0 { "progress" } else if row.watched { "watched" } else { "saved" };
                push_sample(&mut samples, what, &safe_label(&row.label, "Item", &[]));
            }
            (
                Plan { source: Source::Stremio { addons: plan_addons, items }, include_secrets, target },
                Preview {
                    plan: PlanId(String::new()),
                    source: "stremio",
                    summary,
                    warnings,
                    samples,
                    apply: true,
                },
            )
        }
    };
    store(plan, preview)
}

fn push_sample(samples: &mut Vec<Value>, what: &str, name: &str) {
    if samples.len() < MOST_SAMPLES {
        samples.push(json!({ "what": what, "name": name }));
    }
}

fn valid_addon_url(url: &str) -> bool {
    let url = url.trim();
    (url.starts_with("http://") || url.starts_with("https://")) && !url.contains(|c: char| c.is_whitespace() || c.is_control())
}

/// Split a Stremio collection into valid unique URLs to import and entries kept for per-item failures.
fn split_addons(raw: &[String]) -> (Vec<String>, Vec<String>, u32) {
    let mut plan = Vec::new();
    let mut valid = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped = 0;
    for raw in raw {
        let url = raw.trim();
        if !valid_addon_url(url) {
            plan.push(raw.clone());
            skipped += 1;
            continue;
        }
        if !seen.insert(norm_addon(url)) {
            skipped += 1;
            continue;
        }
        plan.push(url.to_string());
        valid.push(url.to_string());
    }
    (plan, valid, skipped)
}

fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").rsplit('@').next().unwrap_or("");
    let host: String = host.chars().filter(|c| !c.is_control()).take(80).collect();
    safe_label(&host, "Add-on", &[])
}

fn opaque_id(text: &str) -> bool {
    let text = text.trim();
    let tt = text.strip_prefix("tt").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
    let hex = text.len() >= 16 && text.bytes().all(|b| b.is_ascii_hexdigit());
    tt || hex
}

/// A label for a person to read. IDs, links, query strings and anything holding a known secret become
/// the fallback rather than being echoed into previews or reports.
fn safe_label(text: &str, fallback: &str, secrets: &[&str]) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).take(120).collect();
    let clean = clean.trim();
    if clean.is_empty() || secrets.iter().any(|s| !s.is_empty() && clean.contains(*s)) {
        return fallback.into();
    }
    let lower = clean.to_ascii_lowercase();
    let address = clean.contains("://") || lower.starts_with("www.") || lower.contains("token=")
        || lower.contains("password=") || lower.contains("passwd=") || (clean.contains('@') && !clean.contains(char::is_whitespace));
    let query = clean.contains('?') && (clean.contains('=') || clean.contains('&'));
    if address || query || opaque_id(clean) {
        return fallback.into();
    }
    clean.to_string()
}

fn draft_label(draft: &PlaylistDraft) -> String {
    let mac = draft.mac.as_deref().unwrap_or("");
    let agent = draft.agent.as_deref().unwrap_or("");
    safe_label(&draft.name, "Playlist", &[&draft.url, &draft.username, &draft.password, mac, agent])
}

fn norm_addon(input: &str) -> String {
    let mut text = input.trim().to_string();
    if let Some((_, inside)) = text.split_once("addon=") {
        text = crate::decode(inside.split('&').next().unwrap_or(""));
    }
    if let Some(rest) = text.strip_prefix("stremio://") {
        text = format!("https://{rest}");
    }
    let (path, query) = text.split_once('?').map_or((text.as_str(), ""), |(p, q)| (p, q));
    let path = path.split('#').next().unwrap_or(path).trim_end_matches('/');
    let path = path.strip_suffix("/manifest.json").or_else(|| path.strip_suffix("/configure")).unwrap_or(path);
    format!("{}{}", path, if query.is_empty() { String::new() } else { format!("?{query}") })
}

fn draft_secrets(draft: &PlaylistDraft) -> u32 {
    u32::from(!draft.password.is_empty()) + u32::from(draft.mac.as_deref().is_some_and(|m| !m.trim().is_empty()))
}

fn whole(v: &Value) -> i64 {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
        .unwrap_or(0)
        .max(0)
}

fn stamp(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    let text = v.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().ok();
    }
    let t = time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()?;
    Some(t.unix_timestamp().saturating_mul(1000).saturating_add(i64::from(t.millisecond())))
}

fn parse_at(item: &str, video: &str) -> Option<(i64, i64)> {
    let rest = video.strip_prefix(item)?.strip_prefix(':')?;
    let mut parts = rest.split(':');
    let season = parts.next()?.parse().ok()?;
    let episode = parts.next()?.parse().ok()?;
    (parts.next().is_none() && season >= 0 && episode >= 0).then_some((season, episode))
}

/// Decode Stremio's `{videoId}:{anchorLength}:{base64(zlib(bits))}` watched bitfield, bounded in both bits and bytes.
fn decode_watched(bitfield: &str) -> Result<Option<(String, usize, Vec<bool>)>, String> {
    let bitfield = bitfield.trim();
    if bitfield.is_empty() {
        return Ok(None);
    }
    let bad = || "watched history isn’t in a form this import can read".to_string();
    let (head, packed) = bitfield.rsplit_once(':').ok_or_else(bad)?;
    let (anchor, anchor_len) = head.rsplit_once(':').ok_or_else(bad)?;
    if anchor.is_empty() || packed.len() > 400_000 {
        return Err(bad());
    }
    let anchor_len: usize = anchor_len.parse().map_err(|_| bad())?;
    if anchor_len == 0 || anchor_len > MOST_WATCHED {
        return Err(bad());
    }
    let packed = base64::engine::general_purpose::STANDARD.decode(packed.trim()).map_err(|_| bad())?;
    // The compressed bytes cover the whole show, not just the anchor episode.
    let most_bytes = MOST_WATCHED / 8 + 1;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&packed[..]).take(most_bytes as u64 + 1).read_to_end(&mut raw).map_err(|_| bad())?;
    if raw.len() > most_bytes {
        return Err(bad());
    }
    let mut bits = Vec::with_capacity(raw.len() * 8);
    for i in 0..raw.len() * 8 {
        bits.push(raw[i / 8] & (1u8 << (i % 8)) != 0);
    }
    Ok(Some((anchor.to_string(), anchor_len, bits)))
}

fn video_entries(item: &Value, item_id: &str) -> Option<Vec<(Option<String>, (i64, i64))>> {
    let list = item["videos"].as_array().or_else(|| item["meta"]["videos"].as_array())?;
    let out: Vec<_> = list.iter().take(4000).filter_map(|v| {
        let id = v["id"].as_str().map(str::to_string);
        let at = match (v["season"].as_i64().or_else(|| v["season_number"].as_i64()), v["episode"].as_i64().or_else(|| v["episode_number"].as_i64()).or_else(|| v["number"].as_i64())) {
            (Some(s), Some(e)) => (s, e),
            _ => parse_at(item_id, id.as_deref()?)?,
        };
        Some((id, at))
    }).collect();
    (!out.is_empty()).then_some(out)
}

fn watched_episodes(item: &Value, item_id: &str, anchor: &str, anchor_len: usize, bits: &[bool]) -> (BTreeSet<(i64, i64)>, usize) {
    let entries = video_entries(item, item_id);
    let anchor_at = parse_at(item_id, anchor);
    let found = entries.as_ref().and_then(|all| {
        let by_id = all.iter().position(|(id, _)| id.as_deref() == Some(anchor));
        let by_at = || anchor_at.and_then(|at| all.iter().position(|(_, a)| *a == at));
        by_id.or_else(by_at)
    });
    let mut watched = BTreeSet::new();
    let mut unresolved = 0;
    for i in (0..bits.len()).filter(|i| bits[*i]) {
        let mapped = match (entries.as_ref(), found) {
            (Some(all), Some(anchor_index)) => {
                let offset = anchor_len as i64 - anchor_index as i64 - 1;
                let j = i as i64 - offset;
                (j >= 0).then(|| all.get(j as usize).map(|(_, at)| *at)).flatten()
            }
            (None, _) => parse_at(item_id, anchor).and_then(|(season, episode)| {
                let ep = episode - anchor_len as i64 + 1 + i as i64;
                (ep >= 1).then_some((season, ep))
            }),
            _ => None,
        };
        match mapped {
            Some(at) => { watched.insert(at); }
            None => unresolved += 1,
        }
    }
    (watched, unresolved)
}

type VideoCache = Mutex<HashMap<String, (Instant, Option<Vec<Value>>)>>;

fn enrich_items(items: &[Value], fetch: impl Fn(&str) -> Option<Vec<Value>> + Sync) -> Vec<Value> {
    enrich_items_bounded(items, fetch, MOST_LOOKUPS, LOOKUP_DEADLINE).0
}

/// Looks up the episode lists a series' watched bitfield needs, a bounded number concurrently, each id at most once.
/// Returns how many series were left without a lookup because of the cap or the deadline.
fn enrich_items_bounded(
    items: &[Value],
    fetch: impl Fn(&str) -> Option<Vec<Value>> + Sync,
    limit: usize,
    deadline: Duration,
) -> (Vec<Value>, u32) {
    let mut out = items.to_vec();
    let mut order: Vec<String> = Vec::new();
    let mut targets: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, item) in out.iter().enumerate() {
        let watched = item["state"]["watched"].as_str().unwrap_or("").trim();
        let has_videos = item["videos"].is_array() || item["meta"]["videos"].is_array();
        if item["type"].as_str() == Some("series") && !watched.is_empty() && !has_videos {
            if let Some(id) = item["_id"].as_str().or_else(|| item["id"].as_str()).map(str::trim).filter(|id| !id.is_empty()) {
                if !targets.contains_key(id) {
                    order.push(id.to_string());
                }
                targets.entry(id.to_string()).or_default().push(i);
            }
        }
    }
    let mut skipped = order.len().saturating_sub(limit) as u32;
    let wanted: Vec<String> = order.into_iter().take(limit).collect();
    if wanted.is_empty() {
        return (out, skipped);
    }
    let until = Instant::now() + deadline;
    let slots: Vec<Mutex<Option<Option<Vec<Value>>>>> = wanted.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let workers = wanted.len().min(LOOKUP_WORKERS.max(1));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                if Instant::now() >= until { break; }
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(id) = wanted.get(i) else { break; };
                let got = fetch(id);
                *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(got);
            });
        }
    });
    for (id, slot) in wanted.iter().zip(slots) {
        let got = slot.into_inner().unwrap_or_else(|e| e.into_inner());
        match got {
            Some(Some(videos)) if !videos.is_empty() => {
                for i in targets.get(id).into_iter().flatten().copied() {
                    out[i]["videos"] = Value::Array(videos.clone());
                }
            }
            Some(_) => {}
            None => skipped = skipped.saturating_add(1),
        }
    }
    (out, skipped)
}

fn tt_id(id: &str) -> bool {
    id.strip_prefix("tt").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

/// Episode lists come from Cinemeta only for IMDb ids; any other id is asked of the enabled add-ons' meta resource.
fn lookup_series_videos(
    id: &str,
    cinemeta: impl FnOnce(&str) -> Option<Vec<Value>>,
    addons: impl FnOnce(&str) -> Option<Vec<Value>>,
) -> Option<Vec<Value>> {
    if tt_id(id) { cinemeta(id) } else { addons(id) }
}

/// One cached answer per id, with the fetch done outside the cache lock so one slow lookup can't block another preview.
fn cached_videos(cache: &VideoCache, id: &str, fetch: impl FnOnce() -> Option<Vec<Value>>) -> Option<Vec<Value>> {
    {
        let mut held = cache.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|_, (at, videos)| at.elapsed() < if videos.is_some() { VIDEOS_KEPT } else { VIDEOS_LEFT_ALONE });
        if let Some((_, videos)) = held.get(id) {
            return videos.clone();
        }
    }
    let fetched = fetch();
    let mut held = cache.lock().unwrap_or_else(|e| e.into_inner());
    if held.len() >= MOST_CACHED_VIDEOS {
        if let Some(oldest) = held.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone()) {
            held.remove(&oldest);
        }
    }
    held.insert(id.to_string(), (Instant::now(), fetched.clone()));
    fetched
}

fn normalise_videos(list: &[Value]) -> Vec<Value> {
    list.iter().take(4000).filter_map(|v| {
        let vid = v["id"].as_str()?;
        let at = match (v["season"].as_i64().or_else(|| v["season_number"].as_i64()), v["episode"].as_i64().or_else(|| v["episode_number"].as_i64()).or_else(|| v["number"].as_i64())) {
            (Some(s), Some(e)) => (s, e),
            _ => return None,
        };
        Some(json!({ "id": vid, "season": at.0, "episode": at.1 }))
    }).collect()
}

/// As subtitle add-ons read a manifest: a short resource takes the manifest's types and prefixes; a full resource's own
/// prefixes replace them, and none means any id, while its empty types still fall back to the manifest's.
fn declares_meta(m: &super::addons::Manifest, kind: &str, id: &str) -> bool {
    let fits = |types: &[String], prefixes: &[String]| {
        let types: &[String] = if types.is_empty() { &m.types } else { types };
        (types.is_empty() || types.iter().any(|t| t == kind))
            && (prefixes.is_empty() || prefixes.iter().any(|p| !p.is_empty() && id.starts_with(p)))
    };
    m.resources.iter().any(|r| match r {
        super::addons::ManifestResource::Short(name) => name == "meta" && fits(&m.types, &m.prefixes),
        super::addons::ManifestResource::Full { name, types, prefixes } => name == "meta" && fits(types, prefixes),
    })
}

#[cfg(test)]
fn series_videos(_id: &str) -> Option<Vec<Value>> {
    None
}

#[cfg(not(test))]
fn series_videos(id: &str) -> Option<Vec<Value>> {
    if !tt_id(id) { return None; }
    static CACHE: OnceLock<VideoCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    cached_videos(cache, id, || fetch_series_videos(id))
}

#[cfg(not(test))]
fn fetch_series_videos(id: &str) -> Option<Vec<Value>> {
    if !tt_id(id) { return None; }
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(4)).timeout(Duration::from_secs(4)).user_agent("jaskTV").build()
    });
    let url = format!("https://v3-cinemeta.strem.io/meta/series/{}.json", crate::search::enc(id));
    let reply = agent.get(&url).call().ok()?;
    let mut body = Vec::new();
    reply.into_reader().take(2 << 20).read_to_end(&mut body).ok()?;
    let answer: Value = serde_json::from_slice(&body).ok()?;
    let list = answer["meta"]["videos"].as_array()?;
    Some(normalise_videos(list))
}

/// Asks the add-ons that declare a matching meta resource, in add-on order, for the title's ordered videos.
fn meta_videos<T>(
    manifests: &[(T, super::addons::Manifest)],
    kind: &str,
    id: &str,
    mut fetch: impl FnMut(&T, &str, &str, &str) -> Option<Value>,
) -> Option<Vec<Value>> {
    for (addon, manifest) in manifests {
        if !declares_meta(manifest, kind, id) { continue; }
        let Some(answer) = fetch(addon, "meta", kind, id) else { continue; };
        let Some(list) = answer["meta"]["videos"].as_array() else { continue; };
        let videos = normalise_videos(list);
        if !videos.is_empty() { return Some(videos); }
    }
    None
}

fn addon_series_videos(core: &Core, id: &str) -> Option<Vec<Value>> {
    if tt_id(id) { return None; }
    static CACHE: OnceLock<VideoCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    cached_videos(cache, id, || {
        let manifests = core.api.addons.manifests(core);
        meta_videos(&manifests, "series", id, |addon, res, kind, id| {
            core.api.addons.resource_json(core, addon, res, kind, id, &[]).ok()
        })
    })
}

#[derive(Clone, Debug)]
struct PlannedRow {
    show: bool,
    item: String,
    at: Option<(i64, i64)>,
    p: i64,
    d: i64,
    t: i64,
    saved: bool,
    watched: bool,
    meta: Value,
    name: String,
    label: String,
}

fn map_items(items: &[Value]) -> (Vec<PlannedRow>, Vec<String>, u32) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let mut skipped = 0u32;
    let mut warn = |text: &str| {
        if warnings.len() < MOST_WARNINGS {
            warnings.push(text.to_string());
        }
    };
    for item in items {
        if !item.is_object() {
            skipped += 1;
            continue;
        }
        let id = item["_id"].as_str().or_else(|| item["id"].as_str()).unwrap_or("").trim();
        let kind = item["type"].as_str().unwrap_or("").trim();
        if id.is_empty() || !matches!(kind, "movie" | "series") {
            skipped += 1;
            warn("Skipped a library item that isn’t a film or show.");
            continue;
        }
        let show = kind == "series";
        let raw_name = item["name"].as_str().unwrap_or("").trim();
        let label = safe_label(raw_name, if show { "Show" } else { "Film" }, &[]);
        let meta_name = if raw_name.is_empty() { id } else { raw_name };
        let mut meta = json!({ "id": id, "type": kind, "name": meta_name });
        for key in ["poster", "background", "logo"] {
            if let Some(url) = item[key].as_str().filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
                meta[key] = json!(url);
            }
        }
        if let Some(description) = item["description"].as_str().filter(|s| !s.trim().is_empty()) {
            meta["description"] = json!(description.trim());
        }
        let saved = !item["removed"].as_bool().unwrap_or(false);
        let st = &item["state"];
        let p = whole(&st["timeOffset"]);
        let d = whole(&st["duration"]);
        let time_watched = whole(&st["timeWatched"]);
        let flagged = whole(&st["flaggedWatched"]);
        let times = whole(&st["timesWatched"]);
        let t = stamp(&st["lastWatched"]).or_else(|| stamp(&item["_mtime"])).unwrap_or(0);
        let watched_raw = st["watched"].as_str().unwrap_or("");
        let video = st["video_id"].as_str().or_else(|| st["videoId"].as_str()).unwrap_or("").trim();
        let row = |at: Option<(i64, i64)>, p: i64, d: i64, watched: bool| PlannedRow {
            show,
            item: id.to_string(),
            at,
            p,
            d,
            t,
            saved,
            watched,
            meta: meta.clone(),
            name: meta_name.to_string(),
            label: label.clone(),
        };
        let keep = |p: i64, watched: bool| saved || p > 0 || watched;
        let mut push = |at: Option<(i64, i64)>, p: i64, d: i64, watched: bool| {
            if keep(p, watched) {
                out.push(row(at, p, d, watched));
            }
        };
        let decoded = match decode_watched(watched_raw) {
            Ok(bits) => bits,
            Err(_) => {
                skipped += 1;
                warn("Skipped watched history in a title that couldn’t be read.");
                None
            }
        };
        if !show {
            let done = match &decoded {
                Some((anchor, _, bits)) => anchor.as_str() == id && bits.iter().any(|b| *b),
                None => flagged > 0 || times > 0 || (d > 0 && time_watched >= d),
            };
            push(None, p, d, done);
        } else {
            let current_at = parse_at(id, video);
            let (watched, unresolved) = match &decoded {
                Some((anchor, len, bits)) => watched_episodes(item, id, anchor, *len, bits),
                None => (BTreeSet::new(), 0),
            };
            if unresolved > 0 {
                skipped = skipped.saturating_add(unresolved.min(u32::MAX as usize) as u32);
                warn("Skipped watched episodes that couldn’t be matched to a season and episode.");
            }
            let completed = d > 0 && time_watched >= d;
            match current_at {
                Some(at) => {
                    let done = watched.contains(&at) || completed;
                    push(Some(at), p, d, done);
                    for ep in watched.iter().filter(|ep| **ep != at) {
                        push(Some(*ep), 0, 0, true);
                    }
                }
                None => {
                    for ep in &watched {
                        push(Some(*ep), 0, 0, true);
                    }
                    if p > 0 || watched.is_empty() {
                        push(None, p, d, false);
                    }
                }
            }
        }
    }
    (out, warnings, skipped)
}

// ---- applying ---------------------------------------------------------------------------------------------------------

pub(super) trait PlaylistSink {
    fn add(&self, item: PlaylistDraft) -> Result<String, String>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct XpChange {
    changed: bool,
    saved: bool,
    watched: bool,
    progress: bool,
}

trait Target {
    fn has_addon(&self, profile: &str, normalized: &str) -> bool;
    fn add_addon(&self, profile: &str, url: &str) -> Result<(), String>;
    fn profile_exists(&self, profile: &str) -> bool;
    fn remember(&self, profile: &str, row: &PlannedRow) -> Result<XpChange, String>;
    fn draft_exists(&self, draft: &PlaylistDraft) -> bool;
    fn profile_for(&self, name: &str) -> Result<String, String>;
}

fn xp_key(profile: &str, row: &PlannedRow) -> String {
    let kind = if row.show { "series" } else { "movie" };
    let at = row.at.map(|(s, e)| format!("{s}:{e}")).unwrap_or_default();
    format!("p:{profile}|ext|{kind}|{}|{at}", row.item)
}

/// Whether the incoming row's time is newer than the stored record's, as [merge_xp] sees it.
fn xp_is_newer(existing: Option<&Value>, row: &PlannedRow) -> bool {
    let old = existing.filter(|v| v.is_object());
    let old_t = old.and_then(|v| v["t"].as_i64()).unwrap_or(0);
    old.is_none() || row.t > old_t
}

fn merge_xp(existing: Option<&Value>, row: &PlannedRow) -> (Value, XpChange) {
    let old = existing.filter(|v| v.is_object());
    let old_p = old.map_or(0, |v| whole(&v["p"]));
    let old_d = old.map_or(0, |v| whole(&v["d"]));
    let old_t = old.and_then(|v| v["t"].as_i64()).unwrap_or(0);
    let old_saved = old.is_some_and(|v| v["saved"].as_bool().unwrap_or(false));
    let old_watched = old.is_some_and(|v| v["watched"].as_bool().unwrap_or(false));
    let old_meta = old.map(|v| v["meta"].clone()).unwrap_or(Value::Null);
    let newer = xp_is_newer(existing, row);
    // A newer saved/watched flag alone is not a newer position: never erase an existing place with p=0. A newer
    // completion (watched with Stremio's p=0) does clear the old place, keeping its duration only when none came.
    let completion = newer && row.watched && row.p == 0 && old.is_some();
    let take_position = newer && (old.is_none() || row.p > 0 || (row.watched && row.p == 0));
    let (p, d, t) = if take_position {
        (row.p, if row.d == 0 && completion { old_d } else { row.d }, row.t)
    } else {
        (old_p, old_d, old_t)
    };
    let saved = old_saved || row.saved;
    let watched = old_watched || row.watched;
    let mut meta = json!({});
    super::ext_titles::merge_meta(&mut meta, &old_meta, false);
    super::ext_titles::merge_meta(&mut meta, &row.meta, newer);
    let saved_changed = row.saved && !old_saved;
    let watched_changed = row.watched && !old_watched;
    let progress_changed = if old.is_none() {
        row.p > 0
    } else {
        newer && (row.p > 0 || (completion && old_p > 0)) && (row.p != old_p || d != old_d || row.t != old_t)
    };
    let changed = saved_changed || watched_changed || progress_changed || (old.is_none() && (row.saved || row.watched || row.p > 0));
    (json!({ "p": p, "d": d, "t": t, "saved": saved, "watched": watched, "meta": meta }),
        XpChange { changed, saved: saved_changed, watched: watched_changed, progress: progress_changed })
}

fn addon_urls(core: &Core, profile: &str) -> Vec<String> {
    let private = format!("{STREMIO_SETTING}:{profile}");
    let settings: Vec<Value> = core.link.synced(|s| {
        [s.settings.get(STREMIO_SETTING).cloned(), s.settings.get(&private).cloned()].into_iter().flatten().collect()
    });
    let mut out = Vec::new();
    for setting in settings {
        let parsed = if let Some(text) = setting.as_str() { serde_json::from_str::<Value>(text).ok() } else { Some(setting) };
        out.extend(parsed.and_then(|v| v.as_array().cloned()).unwrap_or_default().into_iter().filter_map(|a| {
            a["manifestUrl"].as_str().or_else(|| a.as_str()).map(norm_addon)
        }));
    }
    out
}

fn playlist_identity(kind: &str, url: &str, username: &str, mac: &str) -> String {
    let kind = kind.trim().to_ascii_uppercase();
    let url = url.trim().trim_end_matches('/');
    match kind.as_str() {
        "STALKER" => format!("STALKER|{url}|{}", mac.trim().to_ascii_lowercase()),
        "XTREAM" => format!("XTREAM|{url}|{}", username.trim()),
        "M3U" => format!("M3U|{url}"),
        _ => format!("{kind}|{url}|{}", username.trim()),
    }
}

fn draft_identity(draft: &PlaylistDraft) -> String {
    playlist_identity(&draft.kind, &draft.url, &draft.username, draft.mac.as_deref().unwrap_or(""))
}

fn stored_playlist_identity(v: &Value) -> String {
    let t = |k: &str| v[k].as_str().unwrap_or("");
    let mac = if t("macAddress").is_empty() { t("mac") } else { t("macAddress") };
    playlist_identity(t("kind"), t("url"), t("username"), mac)
}

/// The name a profile is stored under: cut to 24 characters, then trimmed, as profiles.rs does.
pub(super) fn profile_name(raw: &str) -> String {
    raw.trim().chars().take(24).collect::<String>().trim().to_string()
}

fn link_profile_exists(link: &crate::link::Link, id: &str) -> bool {
    id == "main" || link.shared("pr", id).is_some()
}

fn link_profile_for(link: &crate::link::Link, name: &str, share: impl Fn(&jasktv_engine::records::WireRecord)) -> Result<String, String> {
    let name = profile_name(name);
    if name.is_empty() {
        return Err("Give it a name.".into());
    }
    let records: Vec<(String, Value)> = link.synced(|s| {
        s.shared.iter().filter(|((c, _), _)| c == "pr").map(|((_, k), v)| (k.clone(), v.clone())).collect()
    });
    let wanted = name.to_lowercase();
    if let Some((id, _)) = records.iter().find(|(_, v)| v["name"].as_str().unwrap_or("").trim().to_lowercase() == wanted) {
        return Ok(id.clone());
    }
    if records.len() >= MOST_PROFILES {
        return Err(format!("There can be {MOST_PROFILES} profiles."));
    }
    let id: String = loop {
        let id: String = jasktv_engine::crypto::random_secret(9).chars().filter(char::is_ascii_alphanumeric).collect();
        if id != "main" && !records.iter().any(|(k, _)| *k == id) { break id; }
    };
    let record = json!({ "at": crate::link::now_ms(), "name": name, "c": 0 });
    link.put_many("pr", vec![(id.clone(), record)], share)?;
    Ok(id)
}

/// Reads, merges and writes one profile's row for one title under the shared xp lock, retrying if the record changed
/// while the title was being stored. The title's metadata is merged without discarding existing fields, used for the
/// row too, and put back if the row can't be saved.
fn link_remember_with(
    link: &crate::link::Link,
    profile: &str,
    row: &PlannedRow,
    mut register: impl FnMut(&Value, bool) -> Result<(Value, Option<super::ext_titles::TitleUndo>), String>,
    mut restore: impl FnMut(super::ext_titles::TitleUndo) -> Result<(), String>,
    mut write: impl FnMut(Vec<(String, Value)>) -> Result<(), String>,
) -> Result<XpChange, String> {
    let _one = super::ext_titles::XP_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let key = xp_key(profile, row);
    for _ in 0..8 {
        if !link_profile_exists(link, profile) {
            return Err("That profile isn’t here any more.".into());
        }
        let existing = link.shared("xp", &key);
        let (mut value, change) = merge_xp(existing.as_ref(), row);
        if !change.changed {
            return Ok(change);
        }
        let old_meta = existing.as_ref().map(|v| v["meta"].clone()).unwrap_or(Value::Null);
        let newer = xp_is_newer(existing.as_ref(), row);
        let (merged, undo) = register(&old_meta, newer)?;
        value["meta"] = super::ext_titles::compact_meta(&merged);
        if link.shared("xp", &key) != existing || !link_profile_exists(link, profile) {
            if let Some(undo) = undo {
                let _ = restore(undo);
            }
            continue;
        }
        match write(vec![(key.clone(), value)]) {
            Ok(()) => return Ok(change),
            Err(why) => {
                if let Some(undo) = undo {
                    if let Err(put_back) = restore(undo) {
                        return Err(format!("{why} The title’s details couldn’t be put back: {put_back}"));
                    }
                }
                return Err(why);
            }
        }
    }
    Err("That title kept changing while it was being imported. Try again.".into())
}

fn link_remember(
    link: &crate::link::Link,
    profile: &str,
    row: &PlannedRow,
    register: impl FnMut(&Value, bool) -> Result<(Value, Option<super::ext_titles::TitleUndo>), String>,
    restore: impl FnMut(super::ext_titles::TitleUndo) -> Result<(), String>,
    share: impl Fn(&jasktv_engine::records::WireRecord),
) -> Result<XpChange, String> {
    link_remember_with(link, profile, row, register, restore, |rows| link.put_many("xp", rows, |r| share(r)))
}

struct CoreTarget<'a> {
    core: &'a Core,
}

impl Target for CoreTarget<'_> {
    fn has_addon(&self, profile: &str, normalized: &str) -> bool {
        addon_urls(self.core, profile).iter().any(|u| u == normalized)
    }

    fn add_addon(&self, profile: &str, url: &str) -> Result<(), String> {
        self.core.api.addons.add_any(self.core, profile, url)
    }

    fn profile_exists(&self, profile: &str) -> bool {
        link_profile_exists(self.core.link.as_ref(), profile)
    }

    fn remember(&self, profile: &str, row: &PlannedRow) -> Result<XpChange, String> {
        // The key names the destination profile explicitly: importing never switches the active one.
        let titles = &self.core.api.titles;
        link_remember(
            self.core.link.as_ref(),
            profile,
            row,
            |old_meta, newer| titles.put_imported(row.show, &row.item, &row.meta, old_meta, newer),
            |undo| titles.undo_imported(undo),
            |r| self.core.lan.share(r),
        )
    }

    fn draft_exists(&self, draft: &PlaylistDraft) -> bool {
        let want = draft_identity(draft);
        self.core.link.synced(|s| s.playlists.values().any(|p| stored_playlist_identity(p) == want))
    }

    fn profile_for(&self, name: &str) -> Result<String, String> {
        link_profile_for(self.core.link.as_ref(), name, |r| self.core.lan.share(r))
    }
}

fn redact(text: &str, extra: &[&str]) -> String {
    let mut out = text.to_string();
    for &needle in extra.iter().filter(|n| !n.is_empty()) {
        out = out.replace(needle, "[hidden]");
    }
    out.split_whitespace().map(|w| if w.contains("://") { "[address]" } else { w }).collect::<Vec<_>>().join(" ")
}

#[derive(Default)]
struct Tally {
    addons: u32,
    playlists: u32,
    saved: u32,
    watched: u32,
    progress: u32,
    secrets: u32,
}

impl Tally {
    fn value(&self) -> Value {
        json!({ "addons": self.addons, "playlists": self.playlists, "saved": self.saved,
            "watched": self.watched, "progress": self.progress, "secrets": self.secrets })
    }
}

fn apply_stremio(plan: &Plan, addons: &[String], items: &[Value], target: &dyn Target, tally: &mut Tally, unchanged: &mut u32, failed: &mut Vec<Value>) {
    for url in addons {
        if !valid_addon_url(url) {
            failed.push(json!({ "what": "addon", "name": "Add-on", "why": "That add-on’s address isn’t usable." }));
            continue;
        }
        if super::addons::carries_secret(url) && !plan.include_secrets {
            failed.push(json!({ "what": "addon", "name": host_of(url), "why": "That add-on’s address holds a key; include secrets to import it." }));
            continue;
        }
        let normalized = norm_addon(url);
        if target.has_addon(&plan.target, &normalized) {
            *unchanged += 1;
            continue;
        }
        match target.add_addon(&plan.target, url) {
            Ok(()) => tally.addons += 1,
            Err(why) => failed.push(json!({ "what": "addon", "name": host_of(url), "why": redact(&why, &[url.as_str()]) })),
        }
    }
    let (rows, _, _) = map_items(items);
    let mut saved_seen: HashSet<(bool, String)> = HashSet::new();
    for row in rows {
        match target.remember(&plan.target, &row) {
            Ok(change) => {
                if !change.changed {
                    *unchanged += 1;
                    continue;
                }
                if change.saved && saved_seen.insert((row.show, row.item.clone())) {
                    tally.saved += 1;
                }
                if change.watched {
                    tally.watched += 1;
                }
                if change.progress {
                    tally.progress += 1;
                }
            }
            Err(why) => {
                let label = safe_label(&row.label, "Item", &[row.item.as_str()]);
                failed.push(json!({ "what": "item", "name": label, "why": redact(&why, &[row.item.as_str()]) }));
            }
        }
    }
}

fn apply_iptv(draft: &PlaylistDraft, sink: &dyn PlaylistSink, target: &dyn Target, tally: &mut Tally, unchanged: &mut u32, failed: &mut Vec<Value>) {
    // Checking and adding under one lock makes two confirmations of the same login leave one playlist.
    let _one_at_a_time = PLAYLIST_ADD.lock().unwrap_or_else(|e| e.into_inner());
    if target.draft_exists(draft) {
        *unchanged += 1;
        return;
    }
    let label = draft_label(draft);
    match sink.add(draft.clone()) {
        Ok(_) => {
            tally.playlists += 1;
            tally.secrets += draft_secrets(draft);
        }
        Err(why) => {
            let mac = draft.mac.as_deref().unwrap_or("");
            let agent = draft.agent.as_deref().unwrap_or("");
            failed.push(json!({ "what": "playlist", "name": label,
                "why": redact(&why, &[draft.url.as_str(), draft.username.as_str(), draft.password.as_str(), mac, agent]) }));
        }
    }
}

fn planned_of(v: &Value) -> Option<PlannedRow> {
    let show = v["show"].as_bool().unwrap_or(v["type"].as_str() == Some("series") || v["kind"].as_str() == Some("series"));
    let item = v["item"].as_str().or_else(|| v["id"].as_str())?.trim();
    if item.is_empty() {
        return None;
    }
    let at = match &v["at"] {
        Value::Array(a) if a.len() == 2 => Some((whole(&a[0]), whole(&a[1]))),
        _ => None,
    };
    let raw_name = v["name"].as_str().or_else(|| v["meta"]["name"].as_str()).unwrap_or("").trim();
    let meta_name = if raw_name.is_empty() { item } else { raw_name };
    let label = safe_label(raw_name, "Item", &[]);
    let mut meta = v["meta"].clone();
    if !meta.is_object() {
        meta = json!({ "id": item, "type": if show { "series" } else { "movie" }, "name": meta_name });
    } else if meta["name"].as_str().is_none_or(|n| n.trim().is_empty()) {
        // A Nuvio progress row often has no title; the id stands in, as Stremio's map_items does, so check_meta accepts it.
        meta["name"] = json!(meta_name);
    }
    Some(PlannedRow {
        show,
        item: item.to_string(),
        at,
        p: whole(&v["p"]),
        d: whole(&v["d"]),
        t: whole(&v["t"]),
        saved: v["saved"].as_bool().unwrap_or(false),
        watched: v["watched"].as_bool().unwrap_or(false),
        meta,
        name: meta_name.to_string(),
        label,
    })
}

fn apply_nuvio(value: &Value, include_secrets: bool, target: &dyn Target, tally: &mut Tally, unchanged: &mut u32, failed: &mut Vec<Value>) {
    // `nuvio::plan` stores profiles already mapped to local profile ids here:
    // {"profiles":[{"target":"<id>","name":"…","addons":[url…],"rows":[{show,item,at,p,d,t,saved,watched,meta}]}]}.
    let entries = value["profiles"].as_array().cloned().or_else(|| value.as_array().cloned()).unwrap_or_default();
    for entry in entries {
        let name = entry["name"].as_str().unwrap_or("").trim();
        let target_id = match entry["target"].as_str().or_else(|| entry["id"].as_str()) {
            Some(id) if !id.is_empty() => {
                if !target.profile_exists(id) {
                    failed.push(json!({ "what": "profile", "name": safe_label(name, "Profile", &[]), "why": "That profile isn’t here any more." }));
                    continue;
                }
                id.to_string()
            }
            _ if !name.is_empty() => match target.profile_for(name) {
                Ok(id) => id,
                Err(why) => {
                    failed.push(json!({ "what": "profile", "name": safe_label(name, "Profile", &[]), "why": redact(&why, &[]) }));
                    continue;
                }
            },
            _ => continue,
        };
        let addons: Vec<String> = entry["addons"].as_array().into_iter().flatten().map(|a| {
            a.as_str().or_else(|| a["url"].as_str()).map(|s| s.trim().to_string()).unwrap_or_default()
        }).collect();
        apply_stremio(&Plan { source: Source::Stremio { addons: Vec::new(), items: Vec::new() }, include_secrets, target: target_id.clone() }, &addons, &[], target, tally, unchanged, failed);
        let rows: Vec<PlannedRow> = entry["rows"].as_array().or_else(|| entry["items"].as_array()).into_iter().flatten().filter_map(planned_of).collect();
        let mut saved_seen: HashSet<(bool, String)> = HashSet::new();
        for row in rows {
            match target.remember(&target_id, &row) {
                Ok(change) => {
                    if !change.changed {
                        *unchanged += 1;
                        continue;
                    }
                    if change.saved && saved_seen.insert((row.show, row.item.clone())) {
                        tally.saved += 1;
                    }
                    if change.watched {
                        tally.watched += 1;
                    }
                    if change.progress {
                        tally.progress += 1;
                    }
                }
                Err(why) => {
                    let label = safe_label(&row.label, "Item", &[row.item.as_str()]);
                    failed.push(json!({ "what": "item", "name": label, "why": redact(&why, &[row.item.as_str()]) }));
                }
            }
        }
        if include_secrets {
            tally.secrets += entry["secrets"].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
        }
    }
}

fn run_apply(plan: &Plan, target: &dyn Target, sink: &dyn PlaylistSink) -> Result<Report, String> {
    if matches!(&plan.source, Source::Stremio { .. }) && !target.profile_exists(&plan.target) {
        return Err("That profile isn’t here any more.".into());
    }
    let mut tally = Tally::default();
    let mut unchanged = 0u32;
    let mut failed = Vec::new();
    match &plan.source {
        Source::Stremio { addons, items } => apply_stremio(plan, addons, items, target, &mut tally, &mut unchanged, &mut failed),
        Source::Iptv(draft) => apply_iptv(draft, sink, target, &mut tally, &mut unchanged, &mut failed),
        Source::Nuvio(value) => apply_nuvio(value, plan.include_secrets, target, &mut tally, &mut unchanged, &mut failed),
    }
    Ok(Report { added: tally.value(), unchanged, failed })
}

/// Confirms a previewed plan. Additions already present are counted as unchanged; failures are listed
/// and never roll back what succeeded. The plan stays until it expires or is cancelled, so a retry is
/// another apply of the same id.
pub(super) fn apply(core: &Core, plan: &str, sink: &dyn PlaylistSink) -> Result<Report, String> {
    let origin = oracle(core);
    let pending = claim_pending(plan, Some(&origin))?;
    if !pending.preview.apply {
        return Err("That import can’t be applied. Check the preview warnings.".into());
    }
    let target = CoreTarget { core };
    let report = run_apply(&pending.plan, &target, sink)?;
    let _ = core.lan.tell_all(json!({ "type": "settingsChanged", "what": "import" }));
    Ok(report)
}

/// Forgets a pending plan. Cancelling one that is already gone does nothing.
pub(super) fn cancel(plan: &str) {
    let mut map = plans().lock().unwrap();
    sweep(&mut map);
    map.remove(plan);
}

fn preview_expired_for_test_after(id: &str, ms: i64) {
    let mut map = plans().lock().unwrap();
    if let Some(p) = map.get_mut(id) {
        p.expires = crate::link::now_ms() - ms;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::{Arc, Barrier, Mutex};

    fn fresh_link(tag: &str) -> (Arc<crate::link::Link>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("jasktv-import-{tag}-{}-{}", std::process::id(), crate::link::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        (link, dir)
    }

    struct FakeSink {
        own: Mutex<Vec<PlaylistDraft>>,
        shared: Option<Arc<Mutex<FakeState>>>,
        fail: Option<String>,
        delay_ms: u64,
    }

    impl FakeSink {
        fn new() -> Self { FakeSink { own: Mutex::new(Vec::new()), shared: None, fail: None, delay_ms: 0 } }
        fn failing(why: &str) -> Self { FakeSink { own: Mutex::new(Vec::new()), shared: None, fail: Some(why.into()), delay_ms: 0 } }
        fn shared(state: Arc<Mutex<FakeState>>, delay_ms: u64) -> Self {
            FakeSink { own: Mutex::new(Vec::new()), shared: Some(state), fail: None, delay_ms }
        }
    }

    impl PlaylistSink for FakeSink {
        fn add(&self, item: PlaylistDraft) -> Result<String, String> {
            if let Some(why) = &self.fail { return Err(why.clone()); }
            if self.delay_ms > 0 { std::thread::sleep(Duration::from_millis(self.delay_ms)); }
            if let Some(shared) = &self.shared {
                shared.lock().unwrap().playlists.push(item);
            } else {
                self.own.lock().unwrap().push(item);
            }
            Ok("uid".into())
        }
    }

    #[derive(Default)]
    struct FakeState {
        addons: HashSet<String>,
        addon_scope: Vec<(String, String)>,
        xp: HashMap<String, Value>,
        playlists: Vec<PlaylistDraft>,
        profiles: Vec<(String, String)>,
        active: String,
        positions: Vec<(String, i64)>,
        remembered: usize,
    }

    struct FakeTarget {
        state: Arc<Mutex<FakeState>>,
        bad_addon: Option<String>,
        hook: Mutex<Option<Box<dyn Fn(&mut FakeState) + Send>>>,
    }

    impl FakeTarget {
        fn new() -> Self {
            let state = FakeState {
                profiles: vec![("main".into(), "main".into()), ("sam".into(), "sam".into())],
                active: "main".into(),
                ..Default::default()
            };
            FakeTarget { state: Arc::new(Mutex::new(state)), bad_addon: None, hook: Mutex::new(None) }
        }
        fn with_addon(url: &str) -> Self {
            let t = Self::new();
            t.state.lock().unwrap().addons.insert(norm_addon(url));
            t
        }
        fn sink(&self) -> FakeSink { FakeSink::shared(self.state.clone(), 0) }
        fn sink_slow(&self, ms: u64) -> FakeSink { FakeSink::shared(self.state.clone(), ms) }
    }

    impl Target for FakeTarget {
        fn has_addon(&self, _profile: &str, normalized: &str) -> bool { self.state.lock().unwrap().addons.contains(normalized) }
        fn add_addon(&self, profile: &str, url: &str) -> Result<(), String> {
            if self.bad_addon.as_deref() == Some(url) {
                return Err(format!("Couldn’t add that add-on: it didn’t answer at {url}"));
            }
            let mut s = self.state.lock().unwrap();
            s.addons.insert(norm_addon(url));
            s.addon_scope.push((profile.to_string(), norm_addon(url)));
            Ok(())
        }
        fn profile_exists(&self, profile: &str) -> bool {
            self.state.lock().unwrap().profiles.iter().any(|(id, _)| id == profile)
        }
        fn remember(&self, profile: &str, row: &PlannedRow) -> Result<XpChange, String> {
            let mut s = self.state.lock().unwrap();
            if !s.profiles.iter().any(|(id, _)| id == profile) {
                return Err("That profile isn’t here any more.".into());
            }
            if let Some(hook) = self.hook.lock().unwrap().take() { hook(&mut *s); }
            let key = xp_key(profile, row);
            let (value, change) = merge_xp(s.xp.get(&key), row);
            if change.changed {
                s.xp.insert(key, value);
                s.remembered += 1;
            }
            Ok(change)
        }
        fn draft_exists(&self, draft: &PlaylistDraft) -> bool {
            let want = draft_identity(draft);
            self.state.lock().unwrap().playlists.iter().any(|d| draft_identity(d) == want)
        }
        fn profile_for(&self, name: &str) -> Result<String, String> {
            let name = profile_name(name);
            if name.is_empty() { return Err("Give it a name.".into()); }
            let mut s = self.state.lock().unwrap();
            let wanted = name.to_lowercase();
            if let Some((id, _)) = s.profiles.iter().find(|(_, n)| n.trim().to_lowercase() == wanted) {
                return Ok(id.clone());
            }
            if s.profiles.len() >= MOST_PROFILES { return Err(format!("There can be {MOST_PROFILES} profiles.")); }
            let id = format!("p{}", s.profiles.len());
            s.profiles.push((id.clone(), name));
            Ok(id)
        }
    }

    fn movie_item() -> Value {
        json!({
            "_id": "tt0133093", "name": "The Matrix", "type": "movie", "poster": "https://img.example/matrix.jpg", "removed": false,
            "_mtime": "2026-01-02T03:04:05Z",
            "state": { "timeOffset": 120000, "duration": 1360000, "lastWatched": "2026-01-02T03:04:05Z", "flaggedWatched": 0, "timesWatched": 0 }
        })
    }

    fn show_item(removed: bool) -> Value {
        json!({
            "_id": "tt0944947", "name": "Game of Thrones", "type": "series", "removed": removed,
            "_mtime": "2026-01-03T00:00:00Z",
            "state": { "timeOffset": 60000, "duration": 3600000, "timeWatched": 3000000, "lastWatched": "2026-01-03T00:00:00Z",
                "video_id": "tt0944947:1:2", "watched": "tt0944947:1:1:1:eJxjBAAAAgAC", "flaggedWatched": 0, "timesWatched": 0 }
        })
    }

    fn show_bitmap(watched: &str, video: &str) -> Value {
        json!({
            "_id": "tt2934286", "name": "A Show", "type": "series", "removed": false,
            "_mtime": "2026-01-03T00:00:00Z",
            "state": { "timeOffset": 60000, "duration": 3600000, "timeWatched": 60000, "lastWatched": "2026-01-03T00:00:00Z",
                "video_id": video, "watched": watched, "flaggedWatched": 0, "timesWatched": 1 }
        })
    }

    fn raw() -> stremio::RawStremio {
        stremio::RawStremio {
            addons: vec!["https://good.example/manifest.json?token=secret-path-token".into(), "not a url".into()],
            items: vec![movie_item(), show_item(false), show_item(true), json!({ "_id": "x", "type": "other", "name": "Thing" })],
        }
    }

    fn stremio_plan(items: Vec<Value>, addons: Vec<String>) -> Plan {
        Plan { source: Source::Stremio { addons, items }, include_secrets: false, target: "main".into() }
    }

    #[test]
    fn a_stremio_login_failure_comes_back_as_a_preview_that_cannot_be_applied() {
        let p = stremio_preview("main".into(), Err("Stremio didn’t take that email and password.".into()), false).unwrap();
        assert!(!p.apply);
        assert!(p.summary["addons"] == 0 && p.summary["saved"] == 0 && p.summary["watched"] == 0 && p.summary["progress"] == 0);
        assert_eq!(p.warnings, vec!["Stremio didn’t take that email and password.".to_string()]);
        assert!(p.samples.is_empty());
        assert!(!p.plan.as_str().is_empty());
        assert_eq!(status_of(&pending(p.plan.as_str()).unwrap().plan.source), "stremio");
        cancel(p.plan.as_str());
        let offline = stremio_preview("main".into(), Err("Couldn’t reach Stremio. Check your connection and try again.".into()), false).unwrap();
        assert!(!offline.apply);
        assert!(offline.summary.as_object().unwrap().values().all(|v| v.as_u64() == Some(0)));
        cancel(offline.plan.as_str());
    }

    fn status_of(s: &Source) -> &'static str {
        match s {
            Source::Stremio { .. } => "stremio",
            Source::Iptv(_) => "iptv",
            Source::Nuvio(_) => "nuvio",
        }
    }

    #[test]
    fn malformed_addon_entries_are_counted_and_fail_individually_without_echoes() {
        let (plan_addons, valid, skipped) = split_addons(&raw().addons);
        assert_eq!((valid.len(), skipped, plan_addons.len()), (1, 1, 2));
        let good = "https://good.example/manifest.json?token=secret-path-token".to_string();
        let (plan_addons, valid, skipped) = split_addons(&["".into(), "not a url".into(), good.clone(), good]);
        assert_eq!((valid.len(), skipped, plan_addons.len()), (1, 3, 3));
        let target = FakeTarget::new();
        let plan = Plan { include_secrets: true, ..stremio_plan(vec![], plan_addons) };
        let report = run_apply(&plan, &target, &FakeSink::new()).unwrap();
        assert_eq!(report.added["addons"], 1);
        assert_eq!(report.failed.len(), 2, "each unusable address is its own failed addition");
        for f in &report.failed {
            assert_eq!((f["what"].as_str(), f["name"].as_str()), (Some("addon"), Some("Add-on")));
            assert_eq!(f["why"].as_str(), Some("That add-on’s address isn’t usable."));
        }
        let text = serde_json::to_string(&report).unwrap();
        assert!(!text.contains("not a url") && !text.contains("secret-path-token"), "{text}");
    }

    #[test]
    fn stremio_addons_progress_watched_and_library_map_to_rows() {
        let (plan_addons, valid, skipped_addons) = split_addons(&raw().addons);
        assert_eq!((plan_addons.len(), valid.len(), skipped_addons), (2, 1, 1));
        assert_eq!(host_of(&valid[0]), "good.example");
        let (rows, warnings, skipped) = map_items(&raw().items);
        assert_eq!(skipped, 1);
        assert_eq!(warnings.len(), 1);
        let movie = rows.iter().find(|r| r.item == "tt0133093").unwrap();
        assert_eq!((movie.show, movie.saved, movie.watched, movie.at), (false, true, false, None));
        assert_eq!((movie.p, movie.d, movie.t), (120_000, 1_360_000, 1_767_323_045_000));
        assert_eq!((movie.meta["name"].as_str(), movie.meta["poster"].as_str()), (Some("The Matrix"), Some("https://img.example/matrix.jpg")));
        let ep = rows.iter().find(|r| r.item == "tt0944947" && r.saved && r.at == Some((1, 2))).unwrap();
        assert_eq!((ep.p, ep.d, ep.watched), (60_000, 3_600_000, false));
        let watched = rows.iter().find(|r| r.item == "tt0944947" && r.saved && r.at == Some((1, 1))).unwrap();
        assert!(watched.watched && watched.saved);
        assert_eq!(rows.iter().filter(|r| r.item == "tt0944947" && r.watched).count(), 2, "one per version, not timesWatched");
    }

    #[test]
    fn a_stremio_watched_bitmap_marks_every_watched_episode_and_not_the_partial_one() {
        let (rows, warnings, skipped) = map_items(&[show_bitmap("tt2934286:1:5:5:eJyTZwAAAEAAIA==", "tt2934286:1:6")]);
        assert_eq!((skipped, warnings.len()), (0, 0));
        let watched: Vec<Option<(i64, i64)>> = rows.iter().filter(|r| r.watched).map(|r| r.at).collect();
        assert_eq!(watched, vec![Some((1, 1)), Some((1, 2)), Some((1, 3)), Some((1, 4)), Some((1, 5))]);
        let partial = rows.iter().find(|r| r.at == Some((1, 6))).unwrap();
        assert_eq!((partial.p, partial.watched), (60_000, false));
        let (rows, _, _) = map_items(&[show_bitmap("tt2934286:1:5:5:eJwTBQAAFgAW", "tt2934286:1:6")]);
        assert_eq!(rows.iter().filter(|r| r.watched).map(|r| r.at).collect::<Vec<_>>(), vec![Some((1, 1)), Some((1, 3)), Some((1, 5))], "gaps stay unwatched");
        let (rows, _, _) = map_items(&[show_bitmap("tt2934286:1:5:5:eJxjAAAAAQAB", "tt2934286:1:6")]);
        assert!(rows.iter().all(|r| !r.watched), "an empty bitmap marks nothing watched");
        let mut no_bitmap = show_bitmap("", "tt2934286:1:2");
        no_bitmap["state"]["timesWatched"] = json!(1);
        no_bitmap["state"]["flaggedWatched"] = json!(0);
        let (rows, _, _) = map_items(&[no_bitmap]);
        assert!(rows.iter().all(|r| !r.watched), "a series-wide count does not mark the current episode watched");
    }

    #[test]
    fn unreadable_or_unresolved_watched_history_is_reported() {
        let (rows, warnings, skipped) = map_items(&[show_bitmap("tt2934286:1:2:2:AAAA", "tt2934286:1:3")]);
        assert_eq!(skipped, 1);
        assert!(warnings.iter().any(|w| w.contains("couldn’t be read")), "{warnings:?}");
        assert!(rows.iter().all(|r| !r.watched));
        let (_, warnings, skipped) = map_items(&[show_bitmap("tt2934286:1:1:3:eJxjBwAACAAI", "tt2934286:1:2")]);
        assert_eq!(skipped, 2);
        assert!(warnings.iter().any(|w| w.contains("couldn’t be matched")), "{warnings:?}");
    }

    #[test]
    fn a_removed_stremio_item_keeps_history_but_is_not_saved() {
        let (rows, _, skipped) = map_items(&[show_item(true)]);
        assert_eq!(skipped, 0);
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| !r.saved), "a removed item never returns to the library");
        assert!(rows.iter().any(|r| r.at == Some((1, 2)) && r.p == 60_000 && !r.watched), "its progress stays as history");
        assert!(rows.iter().any(|r| r.at == Some((1, 1)) && r.watched), "and what was watched stays watched");
        assert_eq!(rows.iter().filter(|r| r.watched).count(), 1, "only the bitmap's episode is watched");
        let p = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![show_item(true)] }), false).unwrap();
        assert_eq!((p.summary["saved"].as_u64(), p.summary["watched"].as_u64(), p.summary["progress"].as_u64()), (Some(0), Some(1), Some(1)));
        cancel(p.plan.as_str());
    }

    #[test]
    fn an_empty_removed_item_makes_no_row_sample_or_write() {
        let gone = json!({ "_id": "tt777", "name": "Gone", "type": "movie", "removed": true, "state": {} });
        let (rows, warnings, skipped) = map_items(&[gone.clone()]);
        assert!(rows.is_empty() && warnings.is_empty() && skipped == 0);
        let p = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![gone] }), false).unwrap();
        assert!(p.samples.is_empty());
        assert_eq!((p.summary["saved"].as_u64(), p.summary["watched"].as_u64(), p.summary["progress"].as_u64()), (Some(0), Some(0), Some(0)));
        let stored = pending(p.plan.as_str()).unwrap();
        let target = FakeTarget::new();
        let report = run_apply(&stored.plan, &target, &FakeSink::new()).unwrap();
        assert_eq!((report.added["saved"].as_u64(), report.unchanged), (Some(0), 0));
        assert_eq!(target.state.lock().unwrap().remembered, 0);
        cancel(p.plan.as_str());
    }

    #[test]
    fn the_target_profile_is_the_chosen_one_or_the_active_one() {
        let known = vec!["main".into(), "sam".into()];
        assert_eq!(choose_target("main", None, &known), Ok("main".into()));
        assert_eq!(choose_target("main", Some("sam"), &known), Ok("sam".into()));
        assert!(choose_target("main", Some("nobody"), &known).is_err());
        let p = stremio_preview("sam".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![movie_item()] }), false).unwrap();
        let pending = pending(p.plan.as_str()).unwrap();
        assert_eq!(pending.plan.target, "sam");
        cancel(p.plan.as_str());
    }

    #[test]
    fn a_deleted_target_is_refused_at_apply_not_sent_to_main() {
        let target = FakeTarget::new();
        target.state.lock().unwrap().profiles.retain(|(id, _)| id.as_str() != "sam");
        let plan = Plan { target: "sam".into(), ..stremio_plan(vec![movie_item()], vec!["https://one.example/manifest.json".into()]) };
        let err = run_apply(&plan, &target, &FakeSink::new()).unwrap_err();
        assert_eq!(err, "That profile isn’t here any more.");
        let s = target.state.lock().unwrap();
        assert!(s.xp.is_empty() && s.addons.is_empty() && s.remembered == 0, "nothing was written, least of all into main");
    }

    #[test]
    fn importing_into_another_profile_leaves_a_position_save_and_profile_switch_alone() {
        let target = FakeTarget::new();
        *target.hook.lock().unwrap() = Some(Box::new(|s| {
            let playing = s.active.clone();
            s.positions.push((playing, 123_000));
            s.active = "third".into();
        }));
        let plan = Plan { target: "sam".into(), ..stremio_plan(vec![movie_item()], vec![]) };
        let report = run_apply(&plan, &target, &FakeSink::new()).unwrap();
        assert_eq!(report.added["saved"], 1);
        let s = target.state.lock().unwrap();
        assert_eq!(s.active, "third", "the profile selected during the import stays selected");
        assert_eq!(s.positions, vec![("main".to_string(), 123_000)], "the playing profile's position stays its own");
        assert!(s.xp.contains_key("p:sam|ext|movie|tt0133093|"));
        assert!(!s.xp.contains_key("p:main|ext|movie|tt0133093|"));
    }

    #[test]
    fn an_invalid_or_expired_plan_is_refused() {
        assert!(pending("not-a-plan").is_err());
        let p = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![] }), false).unwrap();
        preview_expired_for_test_after(p.plan.as_str(), 1);
        assert!(pending(p.plan.as_str()).is_err(), "an expired plan is gone");
        assert!(plans().lock().unwrap().get(p.plan.as_str()).is_none(), "and reaped on the next look");
        cancel("not-a-plan");
        let p2 = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![] }), false).unwrap();
        cancel(p2.plan.as_str());
        assert!(pending(p2.plan.as_str()).is_err(), "cancelled plans cannot be applied");
    }

    #[test]
    fn applying_the_same_stremio_plan_twice_changes_nothing_the_second_time() {
        let plan = stremio_plan(vec![movie_item()], vec!["https://one.example/manifest.json".into()]);
        let target = FakeTarget::new();
        let sink = FakeSink::new();
        let first = run_apply(&plan, &target, &sink).unwrap();
        assert_eq!((first.added["addons"].as_u64(), first.added["saved"].as_u64(), first.added["progress"].as_u64()), (Some(1), Some(1), Some(1)));
        assert_eq!((first.unchanged, first.failed.len()), (0, 0));
        let second = run_apply(&plan, &target, &sink).unwrap();
        assert_eq!((second.added["addons"].as_u64(), second.added["saved"].as_u64(), second.unchanged), (Some(0), Some(0), 2));
        assert!(second.failed.is_empty());
        assert_eq!(target.state.lock().unwrap().remembered, 1);
    }

    #[test]
    fn missing_saved_and_watched_flags_merge_without_overwriting_newer_progress() {
        let mut old = movie_item();
        old["removed"] = json!(true);
        old["state"]["lastWatched"] = json!("2026-01-01T00:00:00Z");
        let target = FakeTarget::new();
        let first = run_apply(&stremio_plan(vec![old], vec![]), &target, &FakeSink::new()).unwrap();
        assert_eq!((first.added["saved"].as_u64(), first.added["progress"].as_u64()), (Some(0), Some(1)));
        let key = "p:main|ext|movie|tt0133093|";
        let before = target.state.lock().unwrap().xp.get(key).cloned().unwrap();
        assert_eq!((before["saved"].as_bool(), before["p"].as_i64()), (Some(false), Some(120_000)));
        let mut saved = movie_item();
        saved["state"]["lastWatched"] = json!("2026-01-01T00:00:00Z");
        saved["_mtime"] = json!("2026-06-01T00:00:00Z");
        saved["state"]["timeOffset"] = json!(50_000);
        let second = run_apply(&stremio_plan(vec![saved], vec![]), &target, &FakeSink::new()).unwrap();
        assert_eq!((second.added["saved"].as_u64(), second.added["progress"].as_u64(), second.unchanged), (Some(1), Some(0), 0));
        let after = target.state.lock().unwrap().xp.get(key).cloned().unwrap();
        assert_eq!((after["saved"].as_bool(), after["p"].as_i64()), (Some(true), Some(120_000)), "saved is added while older progress stays put");
    }

    #[test]
    fn nuvio_flags_merge_independently_and_only_newer_progress_advances() {
        let row = |p: i64, t: i64, saved: bool, watched: bool| json!({
            "show": false, "item": "tt777", "at": null, "p": p, "d": 1000, "t": t, "saved": saved, "watched": watched,
            "meta": { "id": "tt777", "type": "movie", "name": "A Film" }
        });
        let plan = |r: Value| Plan {
            source: Source::Nuvio(json!({ "profiles": [{ "target": "main", "name": "Main", "addons": [], "rows": [r] }] })),
            include_secrets: false, target: "main".into(),
        };
        let target = FakeTarget::new();
        let _ = run_apply(&plan(row(500, 100, false, false)), &target, &FakeSink::new()).unwrap();
        let second = run_apply(&plan(row(900, 50, true, true)), &target, &FakeSink::new()).unwrap();
        assert_eq!((second.added["saved"].as_u64(), second.added["watched"].as_u64(), second.added["progress"].as_u64()), (Some(1), Some(1), Some(0)));
        let key = "p:main|ext|movie|tt777|";
        let s = target.state.lock().unwrap();
        let v = s.xp.get(key).unwrap();
        assert_eq!((v["p"].as_i64(), v["t"].as_i64(), v["saved"].as_bool(), v["watched"].as_bool()), (Some(500), Some(100), Some(true), Some(true)));
        drop(s);
        let third = run_apply(&plan(row(900, 200, true, true)), &target, &FakeSink::new()).unwrap();
        assert_eq!(third.added["progress"], 1);
        let v = target.state.lock().unwrap().xp.get(key).cloned().unwrap();
        assert_eq!((v["p"].as_i64(), v["t"].as_i64()), (Some(900), Some(200)));
    }

    #[test]
    fn an_older_import_does_not_replace_newer_progress() {
        let mut item = movie_item();
        item["_mtime"] = json!("2025-01-01T00:00:00Z");
        item["state"]["lastWatched"] = json!("2025-01-01T00:00:00Z");
        let newer = movie_item();
        let (rows, _, _) = map_items(&[newer]);
        let newer_row = rows[0].clone();
        let target = FakeTarget::new();
        {
            let (value, _) = merge_xp(None, &newer_row);
            let mut value = value;
            value["p"] = json!(900_000);
            value["t"] = json!(9_999_999_999_999i64);
            target.state.lock().unwrap().xp.insert(xp_key("main", &newer_row), value);
        }
        let older_plan = stremio_plan(vec![item], vec![]);
        let report = run_apply(&older_plan, &target, &FakeSink::new()).unwrap();
        assert_eq!((report.added["progress"].as_u64(), report.unchanged), (Some(0), 1));
        let v = target.state.lock().unwrap().xp.get(&xp_key("main", &newer_row)).cloned().unwrap();
        assert_eq!((v["p"].as_i64(), v["t"].as_i64()), (Some(900_000), Some(9_999_999_999_999)));
    }

    #[test]
    fn one_bad_addon_fails_in_the_report_while_good_additions_and_existing_data_remain() {
        let good = "https://good.example/manifest.json?token=secret-path-token";
        let bad = "https://bad.example/private-key/manifest.json?token=secret-bad";
        let old = "https://old.example/manifest.json";
        let mut target = FakeTarget::with_addon(old);
        target.bad_addon = Some(bad.into());
        let sink = FakeSink::new();
        let plan = Plan { include_secrets: true, ..stremio_plan(vec![movie_item()], vec![old.into(), good.into(), bad.into()]) };
        let report = run_apply(&plan, &target, &sink).unwrap();
        assert_eq!(report.added["addons"], 1);
        assert_eq!(report.added["saved"], 1);
        assert_eq!(report.unchanged, 1, "the old add-on is untouched");
        assert!(target.state.lock().unwrap().addons.contains(&norm_addon(old)));
        assert!(target.state.lock().unwrap().addons.contains(&norm_addon(good)));
        assert_eq!(report.failed.len(), 1);
        let failure = &report.failed[0];
        assert_eq!((failure["what"].as_str(), failure["name"].as_str()), (Some("addon"), Some("bad.example")));
        let why = failure["why"].as_str().unwrap();
        assert!(!why.contains("secret-bad") && !why.contains("private-key") && !why.contains("https://"), "{why}");
    }

    #[test]
    fn an_iptv_plan_is_added_once_and_its_credentials_stay_out_of_the_report() {
        let draft = PlaylistDraft {
            name: "Home TV".into(), kind: "XTREAM".into(), url: "http://tv.example".into(), username: "sam".into(),
            password: "very-secret-tv-pass".into(), mac: Some("test-mac-credential".into()), agent: None,
        };
        let target = FakeTarget::new();
        let sink = target.sink();
        let plan = Plan { source: Source::Iptv(draft), include_secrets: true, target: "main".into() };
        let first = run_apply(&plan, &target, &sink).unwrap();
        assert_eq!((first.added["playlists"].as_u64(), first.added["secrets"].as_u64()), (Some(1), Some(2)));
        assert_eq!(target.state.lock().unwrap().playlists.len(), 1);
        let second = run_apply(&plan, &target, &sink).unwrap();
        assert_eq!((second.added["playlists"].as_u64(), second.unchanged), (Some(0), 1));
        assert_eq!(target.state.lock().unwrap().playlists.len(), 1);
        let failing = FakeSink::failing("The provider refused very-secret-tv-pass at http://tv.example for sam");
        let report = run_apply(&plan, &FakeTarget::new(), &failing).unwrap();
        assert_eq!(report.failed.len(), 1);
        let why = report.failed[0]["why"].as_str().unwrap();
        assert!(!why.contains("very-secret-tv-pass") && !why.contains("http://tv.example") && !why.contains("sam"), "{why}");
    }

    #[test]
    fn stalker_logins_with_different_macs_are_different_playlists() {
        let target = FakeTarget::new();
        let sink = target.sink();
        let make = |mac: &str| PlaylistDraft {
            name: "Portal".into(), kind: "STALKER".into(), url: "http://portal.example/c/".into(), username: String::new(),
            password: String::new(), mac: Some(mac.into()), agent: None,
        };
        let one = Plan { source: Source::Iptv(make("mac-one")), include_secrets: true, target: "main".into() };
        let two = Plan { source: Source::Iptv(make("mac-two")), include_secrets: true, target: "main".into() };
        assert_eq!(run_apply(&one, &target, &sink).unwrap().added["playlists"], 1);
        let second = run_apply(&two, &target, &sink).unwrap();
        assert_eq!(second.added["playlists"], 1, "another MAC is another login");
        assert_eq!(target.state.lock().unwrap().playlists.len(), 2);
        let duplicate = run_apply(&one, &target, &sink).unwrap();
        assert_eq!(duplicate.unchanged, 1);
        assert_eq!(target.state.lock().unwrap().playlists.len(), 2);
    }

    #[test]
    fn concurrent_confirmations_add_one_playlist_to_one_store() {
        let target = Arc::new(FakeTarget::new());
        let plan = Arc::new(Plan {
            source: Source::Iptv(PlaylistDraft {
                name: "Home TV".into(), kind: "XTREAM".into(), url: "http://tv.example".into(), username: "sam".into(),
                password: "secret".into(), mac: None, agent: None,
            }),
            include_secrets: true, target: "main".into(),
        });
        let gate = Arc::new(Barrier::new(2));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let (target, plan, gate) = (target.clone(), plan.clone(), gate.clone());
            let sink = target.sink_slow(20);
            threads.push(std::thread::spawn(move || {
                gate.wait();
                let report = run_apply(&plan, &*target, &sink).unwrap();
                (report.added["playlists"].as_u64().unwrap(), report.unchanged)
            }));
        }
        let results: Vec<(u64, u32)> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(results.iter().map(|(a, _)| *a).sum::<u64>(), 1, "{results:?}");
        assert_eq!(results.iter().map(|(_, u)| *u).sum::<u32>(), 1, "{results:?}");
        assert_eq!(target.state.lock().unwrap().playlists.len(), 1);
    }

    #[test]
    fn a_new_nuvio_profile_is_made_inactive_and_keeps_the_long_name_rule() {
        let long = "1234567890123456789012345";
        assert_eq!(profile_name(long).as_str(), "123456789012345678901234");
        assert_eq!(profile_name("  short  ").as_str(), "short");
        let target = FakeTarget::new();
        let plan = Plan {
            source: Source::Nuvio(json!({ "profiles": [{
                "name": long, "addons": [],
                "rows": [{ "show": false, "item": "tt5", "p": 10, "d": 100, "t": 5, "saved": true, "watched": false,
                    "meta": { "id": "tt5", "type": "movie", "name": "A Film" } }]
            }] })),
            include_secrets: false, target: "main".into(),
        };
        let report = run_apply(&plan, &target, &FakeSink::new()).unwrap();
        assert_eq!(report.added["saved"], 1);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let s = target.state.lock().unwrap();
        assert_eq!(s.active, "main", "making an import profile does not select it");
        assert!(s.profiles.iter().any(|(_, name)| name == "123456789012345678901234"));
        assert!(s.xp.keys().any(|k| k.contains("|ext|movie|tt5|")));
        drop(s);
        let again = run_apply(&plan, &target, &FakeSink::new()).unwrap();
        assert_eq!((again.added["saved"].as_u64(), again.unchanged), (Some(0), 1));
        assert_eq!(target.state.lock().unwrap().profiles.len(), 3, "no second profile with the same shortened name");
    }

    #[test]
    fn a_stremio_preview_stores_a_plan_in_memory_without_writing_or_showing_secrets() {
        let p = stremio_preview("main".into(), Ok(raw()), false).unwrap();
        assert_eq!(p.source, "stremio");
        assert!(p.apply);
        assert_eq!(p.summary["addons"], 0, "the keyed add-on is left out unless secrets are included");
        assert_eq!(p.summary["skipped"], 3, "the keyed add-on, one bad add-on and one non-title item");
        assert_eq!(p.summary["secrets"], 0);
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("secret-path-token") && !text.contains("good.example"), "{text}");
        let stored = pending(p.plan.as_str()).unwrap();
        match &stored.plan.source {
            Source::Stremio { addons, .. } => {
                assert!(addons.iter().all(|a| !a.contains("secret-path-token") && !a.contains("good.example")), "{addons:?}");
                assert_eq!(addons.len(), 1, "only the unusable entry stays for apply to report");
            }
            _ => panic!("wrong source"),
        }
        assert_eq!(stored.plan.target, "main");
        cancel(p.plan.as_str());
        let p = stremio_preview("main".into(), Ok(raw()), true).unwrap();
        assert_eq!((p.summary["addons"].as_u64(), p.summary["secrets"].as_u64(), p.summary["skipped"].as_u64()), (Some(1), Some(1), Some(2)));
        let text = serde_json::to_string(&p).unwrap();
        // The person chose to bring it: its host is named, its key never.
        assert!(!text.contains("secret-path-token"), "{text}");
        assert!(p.samples.iter().any(|s| s["what"] == "addon" && s["name"] == "good.example"));
        cancel(p.plan.as_str());
    }

    #[test]
    fn opaque_ids_and_credential_names_become_generic_labels() {
        let mut item = movie_item();
        item["_id"] = json!("https://private.example/film?token=private-id");
        item["name"] = json!("");
        let p = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![item] }), false).unwrap();
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("private-id") && !text.contains("private.example") && !text.contains("token="), "{text}");
        assert!(p.samples.iter().any(|s| s["name"] == "Film"), "{:?}", p.samples);
        cancel(p.plan.as_str());
        let mut item = movie_item();
        item["name"] = json!("Watch http://u:secret@private.example/x?token=private-name");
        let p = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![item] }), false).unwrap();
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("u:secret") && !text.contains("private") && !text.contains("token=private"), "{text}");
        assert!(p.samples.iter().any(|s| s["name"] == "Film"));
        cancel(p.plan.as_str());
        let draft = PlaylistDraft {
            name: "http://u:secretpass@tv.example/login?token=private".into(), kind: "XTREAM".into(),
            url: "http://u:secretpass@tv.example".into(), username: "sam".into(), password: "secretpass".into(),
            mac: None, agent: None,
        };
        assert_eq!(draft_label(&draft).as_str(), "Playlist");
        let sink = FakeSink::failing("failed at http://u:secretpass@tv.example with secretpass");
        let report = run_apply(&Plan { source: Source::Iptv(draft), include_secrets: true, target: "main".into() }, &FakeTarget::new(), &sink).unwrap();
        let text = serde_json::to_string(&report).unwrap();
        assert!(!text.contains("secretpass") && !text.contains("tv.example") && !text.contains("token=private"), "{text}");
        assert_eq!(report.failed[0]["name"], "Playlist");
    }

    #[test]
    fn a_pending_plan_is_bound_to_the_core_and_account_that_previewed_it() {
        let a = Origin { core: 1, epoch: 7, account: [1; 8] };
        let b = Origin { core: 1, epoch: 8, account: [2; 8] };
        let make = |origin: &Origin| with_origin(Some(origin.clone()), || {
            stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![movie_item()] }), false).unwrap()
        });
        let p = make(&a);
        let err = claim_pending(p.plan.as_str(), Some(&b)).unwrap_err();
        assert_eq!(err, "That import plan belongs to another account. Preview it again.");
        assert!(plans().lock().unwrap().get(p.plan.as_str()).is_none(), "a stale plan is discarded before any write");
        let p2 = make(&a);
        assert!(claim_pending(p2.plan.as_str(), Some(&a)).is_ok());
        cancel(p2.plan.as_str());
        let p3 = make(&b);
        cancel(p3.plan.as_str());
    }

    #[test]
    fn a_watched_bitmap_spanning_two_seasons_uses_ordered_video_ids() {
        let episodes = |extra: bool| {
            let mut list: Vec<Value> = Vec::new();
            if extra {
                list.push(json!({ "id": "tt10:0:1", "season": 0, "episode": 1 }));
                list.push(json!({ "id": "tt10:0:2", "season": 0, "episode": 2 }));
            }
            for e in 1..=6 {
                list.push(json!({ "id": format!("tt10:1:{e}"), "season": 1, "episode": e }));
            }
            for e in 1..=3 {
                list.push(json!({ "id": format!("tt10:2:{e}"), "season": 2, "episode": e }));
            }
            list
        };
        let mut item = show_bitmap("tt10:2:3:9:eJz7zwgAAgEBAQ==", "tt10:2:4");
        item["_id"] = json!("tt10");
        for shifted in [false, true] {
            let videos = episodes(shifted);
            let enriched = enrich_items(&[item.clone()], |id| (id == "tt10").then(|| videos.clone()));
            let (rows, warnings, skipped) = map_items(&enriched);
            assert_eq!((skipped, warnings.len()), (0, 0), "{warnings:?}");
            let watched: Vec<Option<(i64, i64)>> = rows.iter().filter(|r| r.watched).map(|r| r.at).collect();
            let wanted: Vec<Option<(i64, i64)>> = (1..=6).map(|e| Some((1, e))).chain((1..=3).map(|e| Some((2, e)))).collect();
            assert_eq!(watched, wanted, "shifted={shifted}");
            let partial = rows.iter().find(|r| r.at == Some((2, 4))).unwrap();
            assert!(!partial.watched);
        }
    }

    #[test]
    fn episode_lookups_run_concurrently_and_are_capped_with_a_deadline() {
        let series = |i: usize| json!({
            "_id": format!("tt{}", 100 + i), "type": "series", "name": "Show",
            "state": { "watched": format!("tt{}:1:1:1:eJxjBAAAAgAC", 100 + i) }
        });
        let items: Vec<Value> = (0..4).map(series).collect();
        let active = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let calls = AtomicUsize::new(0);
        let start = Instant::now();
        let _ = enrich_items(&items, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            let now = active.fetch_add(1, Ordering::Relaxed) + 1;
            most.fetch_max(now, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(100));
            active.fetch_sub(1, Ordering::Relaxed);
            None
        });
        assert!(most.load(Ordering::Relaxed) >= 2, "lookups overlap instead of running one after another");
        assert!(start.elapsed() < Duration::from_millis(300), "four lookups take one wave, not four: {:?}", start.elapsed());

        let many: Vec<Value> = (0..20).map(series).collect();
        let looked = AtomicUsize::new(0);
        let videos = vec![json!({ "id": "tt100:1:1", "season": 1, "episode": 1 })];
        let (out, skipped) = enrich_items_bounded(&many, |_| {
            looked.fetch_add(1, Ordering::Relaxed);
            Some(videos.clone())
        }, 3, Duration::from_secs(5));
        assert_eq!(looked.load(Ordering::Relaxed), 3, "only the cap's worth of ids is looked up");
        assert_eq!(skipped, 17, "the rest are reported so a warning can be shown");
        assert!(out[0]["videos"].is_array() && out[2]["videos"].is_array() && !out[3]["videos"].is_array());

        let five: Vec<Value> = (0..5).map(series).collect();
        let (_, skipped) = enrich_items_bounded(&five, |_| panic!("deadline has already passed"), 5, Duration::ZERO);
        assert_eq!(skipped, 5, "an expired deadline skips the remaining lookups");
    }

    #[test]
    fn video_cache_fetches_outside_its_lock() {
        use std::sync::mpsc;
        let cache: VideoCache = Mutex::new(HashMap::new());
        cache.lock().unwrap().insert("known".into(), (Instant::now(), Some(vec![json!({ "id": "tt1:1:1", "season": 1, "episode": 1 })])));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let shared = &cache;
            let waiter = scope.spawn(move || cached_videos(shared, "slow", || {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(1));
                None
            }));
            started_rx.recv_timeout(Duration::from_secs(1)).expect("the slow fetch started");
            let at = Instant::now();
            let hit = cached_videos(&cache, "known", || panic!("a cached id must not be fetched again"));
            assert!(hit.is_some());
            assert!(at.elapsed() < Duration::from_millis(500), "a cached read didn't wait for the slow fetch: {:?}", at.elapsed());
            let _ = release_tx.send(());
            waiter.join().unwrap();
        });
    }

    #[test]
    fn a_non_tt_show_resolves_two_seasons_from_addon_meta_not_cinemeta() {
        let meta = json!({ "meta": { "videos": [
            { "id": "kitsu:7442:1:1", "season": 1, "episode": 1 }, { "id": "kitsu:7442:1:2", "season": 1, "episode": 2 },
            { "id": "kitsu:7442:1:3", "season": 1, "episode": 3 }, { "id": "kitsu:7442:1:4", "season": 1, "episode": 4 },
            { "id": "kitsu:7442:1:5", "season": 1, "episode": 5 }, { "id": "kitsu:7442:1:6", "season": 1, "episode": 6 },
            { "id": "kitsu:7442:2:1", "season": 2, "episode": 1 }, { "id": "kitsu:7442:2:2", "season": 2, "episode": 2 },
            { "id": "kitsu:7442:2:3", "season": 2, "episode": 3 }
        ] } });
        let videos = normalise_videos(meta["meta"]["videos"].as_array().unwrap());
        let mut item = show_bitmap("kitsu:7442:2:3:9:eJz7zwgAAgEBAQ==", "kitsu:7442:2:4");
        item["_id"] = json!("kitsu:7442");
        let cinemeta = AtomicUsize::new(0);
        let addons = AtomicUsize::new(0);
        let enriched = enrich_items(&[item], |id| lookup_series_videos(id,
            |_| { cinemeta.fetch_add(1, Ordering::Relaxed); None },
            |got| { addons.fetch_add(1, Ordering::Relaxed); (got == "kitsu:7442").then(|| videos.clone()) }));
        assert_eq!((cinemeta.load(Ordering::Relaxed), addons.load(Ordering::Relaxed)), (0, 1), "a custom id never goes to Cinemeta");
        let (rows, warnings, skipped) = map_items(&enriched);
        assert_eq!((skipped, warnings.len()), (0, 0), "{warnings:?}");
        let watched: Vec<Option<(i64, i64)>> = rows.iter().filter(|r| r.watched).map(|r| r.at).collect();
        let wanted: Vec<Option<(i64, i64)>> = (1..=6).map(|e| Some((1, e))).chain((1..=3).map(|e| Some((2, e)))).collect();
        assert_eq!(watched, wanted, "both seasons are matched in order");
        assert!(!rows.iter().find(|r| r.at == Some((2, 4))).unwrap().watched);

        let manifest = super::super::addons::Manifest {
            prefixes: Default::default(),
            name: "Meta".into(), catalogs: vec![], types: vec![],
            resources: vec![super::super::addons::ManifestResource::Full {
                name: "meta".into(), types: vec!["series".into()], prefixes: vec!["kitsu:".into()],
            }],
        };
        assert!(declares_meta(&manifest, "series", "kitsu:7442"));
        assert!(!declares_meta(&manifest, "series", "tt7442") && !declares_meta(&manifest, "movie", "kitsu:7442"));
        let mut tt_calls = 0;
        assert!(lookup_series_videos("tt10", |_| { tt_calls += 1; Some(vec![]) }, |_| None).is_some());
        assert_eq!(tt_calls, 1, "an IMDb id goes to Cinemeta");
    }

    #[test]
    fn a_full_meta_resource_without_prefixes_takes_any_id_whatever_the_manifest_says() {
        let manifest = |resources| super::super::addons::Manifest {
            prefixes: vec!["tt".into()], name: "Meta".into(), catalogs: vec![], types: vec!["series".into()], resources,
        };
        let full = |types: &[&str], prefixes: &[&str]| super::super::addons::ManifestResource::Full {
            name: "meta".into(),
            types: types.iter().map(|s| s.to_string()).collect(),
            prefixes: prefixes.iter().map(|s| s.to_string()).collect(),
        };
        let any = manifest(vec![full(&["series"], &[])]);
        assert!(declares_meta(&any, "series", "kitsu:7442"), "a full resource without idPrefixes is not limited by the manifest's prefixes");
        assert!(!declares_meta(&any, "movie", "kitsu:7442"));
        let short = manifest(vec![super::super::addons::ManifestResource::Short("meta".into())]);
        assert!(declares_meta(&short, "series", "tt7442"));
        assert!(!declares_meta(&short, "series", "kitsu:7442"), "a short resource follows the manifest's prefixes");
        let inherited_types = manifest(vec![full(&[], &["kitsu:"])]);
        assert!(declares_meta(&inherited_types, "series", "kitsu:7442"), "empty resource types fall back to the manifest's");
        assert!(!declares_meta(&inherited_types, "movie", "kitsu:7442"));
    }

    #[test]
    fn addon_meta_is_asked_only_for_matching_manifests_and_returns_two_seasons_in_order() {
        let manifest = |resources| super::super::addons::Manifest {
            prefixes: vec![], name: "Meta".into(), catalogs: vec![], types: vec!["series".into()], resources,
        };
        let full = |name: &str, types: &[&str], prefixes: &[&str]| super::super::addons::ManifestResource::Full {
            name: name.into(),
            types: types.iter().map(|s| s.to_string()).collect(),
            prefixes: prefixes.iter().map(|s| s.to_string()).collect(),
        };
        let manifests = vec![
            ("movies-only", manifest(vec![full("meta", &["movie"], &[])])),
            ("other-prefix", manifest(vec![full("meta", &["series"], &["tt"])])),
            ("streams-only", manifest(vec![super::super::addons::ManifestResource::Short("stream".into())])),
            ("empty-meta", manifest(vec![full("meta", &["series"], &["kitsu:"])])),
            ("meta-addon", manifest(vec![full("meta", &["series"], &["kitsu:"])])),
        ];
        let mut asked: Vec<(String, String, String, String)> = Vec::new();
        let videos = meta_videos(&manifests, "series", "kitsu:7442", |addon, res, kind, id| {
            asked.push((addon.to_string(), res.to_string(), kind.to_string(), id.to_string()));
            if *addon == "empty-meta" { return None; }
            Some(json!({ "meta": { "videos": [
                { "id": "kitsu:7442:1:1", "season": 1, "episode": 1 }, { "id": "kitsu:7442:1:2", "season": 1, "episode": 2 },
                { "id": "kitsu:7442:1:3", "season": 1, "episode": 3 }, { "id": "kitsu:7442:1:4", "season": 1, "episode": 4 },
                { "id": "kitsu:7442:1:5", "season": 1, "episode": 5 }, { "id": "kitsu:7442:1:6", "season": 1, "episode": 6 },
                { "id": "kitsu:7442:2:1", "season": 2, "episode": 1 }, { "id": "kitsu:7442:2:2", "season": 2, "episode": 2 },
                { "id": "kitsu:7442:2:3", "season": 2, "episode": 3 }
            ] } }))
        }).unwrap();
        let asked: Vec<(&str, &str, &str, &str)> = asked.iter().map(|a| (a.0.as_str(), a.1.as_str(), a.2.as_str(), a.3.as_str())).collect();
        assert_eq!(asked, vec![
            ("empty-meta", "meta", "series", "kitsu:7442"),
            ("meta-addon", "meta", "series", "kitsu:7442"),
        ], "only add-ons declaring meta for series kitsu ids are asked, in add-on order");
        let wanted: Vec<(Option<i64>, Option<i64>)> = (1..=6).map(|e| (Some(1), Some(e))).chain((1..=3).map(|e| (Some(2), Some(e)))).collect();
        let got: Vec<_> = videos.iter().map(|v| (v["season"].as_i64(), v["episode"].as_i64())).collect();
        assert_eq!(got, wanted, "both seasons come back in order");
    }

    #[test]
    fn a_newer_stremio_completion_clears_the_old_resume_position() {
        let target = FakeTarget::new();
        let key = "p:main|ext|movie|tt777|";
        target.state.lock().unwrap().xp.insert(key.into(), json!({
            "p": 1_200_000, "d": 7_200_000, "t": 100, "saved": true, "watched": false,
            "meta": { "id": "tt777", "type": "movie", "name": "A Film" }
        }));
        let mut item = movie_item();
        item["_id"] = json!("tt777");
        item["state"]["timeOffset"] = json!(0);
        item["state"]["duration"] = json!(7_200_000);
        item["state"]["timeWatched"] = json!(7_200_000);
        item["state"]["lastWatched"] = json!("2026-06-01T00:00:00Z");
        let report = run_apply(&stremio_plan(vec![item], vec![]), &target, &FakeSink::new()).unwrap();
        assert_eq!((report.added["watched"].as_u64(), report.added["progress"].as_u64()), (Some(1), Some(1)));
        let s = target.state.lock().unwrap();
        let v = s.xp.get(key).unwrap();
        assert_eq!((v["p"].as_i64(), v["d"].as_i64(), v["watched"].as_bool()), (Some(0), Some(7_200_000), Some(true)));
        assert_eq!(v["t"].as_i64(), stamp(&json!("2026-06-01T00:00:00Z")), "the newer timestamp replaces the old one");
    }

    #[test]
    fn a_newer_completion_without_a_duration_keeps_the_old_one() {
        let target = FakeTarget::new();
        let key = "p:main|ext|movie|tt777|";
        target.state.lock().unwrap().xp.insert(key.into(), json!({
            "p": 1_200_000, "d": 7_200_000, "t": 100, "saved": true, "watched": false,
            "meta": { "id": "tt777", "type": "movie", "name": "A Film" }
        }));
        let mut item = movie_item();
        item["_id"] = json!("tt777");
        item["state"]["timeOffset"] = json!(0);
        item["state"].as_object_mut().unwrap().remove("duration");
        item["state"]["flaggedWatched"] = json!(1);
        item["state"]["lastWatched"] = json!("2026-06-01T00:00:00Z");
        let report = run_apply(&stremio_plan(vec![item], vec![]), &target, &FakeSink::new()).unwrap();
        assert_eq!((report.added["watched"].as_u64(), report.added["progress"].as_u64()), (Some(1), Some(1)));
        let s = target.state.lock().unwrap();
        let v = s.xp.get(key).unwrap();
        assert_eq!((v["p"].as_i64(), v["d"].as_i64(), v["watched"].as_bool()), (Some(0), Some(7_200_000), Some(true)));
        assert_eq!(v["t"].as_i64(), stamp(&json!("2026-06-01T00:00:00Z")), "the newer timestamp replaces the old one");
    }

    #[test]
    fn a_title_with_a_question_mark_keeps_its_real_name() {
        let mut item = movie_item();
        item["name"] = json!("Who Framed Roger Rabbit?");
        let (rows, _, _) = map_items(&[item]);
        let row = &rows[0];
        assert_eq!(row.meta["name"].as_str(), Some("Who Framed Roger Rabbit?"));
        assert_eq!(row.label.as_str(), "Who Framed Roger Rabbit?");
        let mut item = movie_item();
        item["_id"] = json!("Doc");
        item["name"] = json!("What's Up, Doc?");
        let p = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![item] }), false).unwrap();
        assert!(p.samples.iter().any(|s| s["name"] == "What's Up, Doc?"), "{:?}", p.samples);
        let stored = pending(p.plan.as_str()).unwrap();
        let Source::Stremio { items, .. } = &stored.plan.source else { panic!() };
        let (rows, _, _) = map_items(items);
        assert_eq!(rows[0].meta["name"].as_str(), Some("What's Up, Doc?"));
        assert_eq!(rows[0].label.as_str(), "What's Up, Doc?");
        cancel(p.plan.as_str());
    }

    #[test]
    fn a_newer_saved_row_without_a_position_keeps_existing_progress() {
        let target = FakeTarget::new();
        let key = "p:main|ext|movie|tt777|";
        target.state.lock().unwrap().xp.insert(key.into(), json!({
            "p": 1_200_000, "d": 7_200_000, "t": 100, "saved": false, "watched": false,
            "meta": { "id": "tt777", "type": "movie", "name": "A Film" }
        }));
        let plan = Plan {
            source: Source::Nuvio(json!({ "profiles": [{ "target": "main", "name": "Main", "addons": [], "rows": [{
                "show": false, "item": "tt777", "at": null, "p": 0, "d": 0, "t": 200, "saved": true, "watched": false,
                "meta": { "id": "tt777", "type": "movie", "name": "A Film" }
            }] }] })),
            include_secrets: false, target: "main".into(),
        };
        let report = run_apply(&plan, &target, &FakeSink::new()).unwrap();
        assert_eq!((report.added["saved"].as_u64(), report.added["progress"].as_u64()), (Some(1), Some(0)));
        let s = target.state.lock().unwrap();
        let v = s.xp.get(key).unwrap();
        assert_eq!((v["p"].as_i64(), v["d"].as_i64(), v["t"].as_i64(), v["saved"].as_bool()), (Some(1_200_000), Some(7_200_000), Some(100), Some(true)));
    }

    #[test]
    fn signed_out_status_marks_are_the_same_origin() {
        let pairing = crate::link::Status::Pairing { code: "c".into(), link: "l".into(), fingerprint: "f".into() };
        let waiting = crate::link::Status::Waiting("waiting".into());
        let standalone = crate::link::Status::Standalone;
        let signed = crate::link::Status::SignedIn { email: "sam@example.test".into() };
        assert_eq!((signed_in_email(&pairing), signed_in_email(&waiting), signed_in_email(&standalone)), (None, None, None));
        let a = oracle_parts(1, 3, signed_in_email(&pairing), None);
        let b = oracle_parts(1, 3, signed_in_email(&waiting), None);
        let c = oracle_parts(1, 3, signed_in_email(&standalone), None);
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_ne!(a.account, oracle_parts(1, 3, signed_in_email(&signed), None).account);
    }

    #[test]
    fn link_xp_writes_use_the_named_profile_without_switching() {
        let (link, dir) = fresh_link("xp");
        link.put_record("pr", "sam", json!({ "at": 1, "name": "Sam", "c": 1 })).unwrap();
        link.put_record("pr", "third", json!({ "at": 2, "name": "Third", "c": 2 })).unwrap();
        let (rows, _, _) = map_items(&[movie_item()]);
        let row = rows[0].clone();
        let shared = Cell::new(0u32);
        let change = link_remember(&link, "sam", &row, |_, _| {
            link.remember_position("main|movie|playing", json!({ "p": 1000, "d": 2000, "t": 50 }));
            link.set_profile("third");
            Ok((row.meta.clone(), None))
        }, |_| Ok(()), |_| shared.set(shared.get() + 1)).unwrap();
        assert!(change.changed && change.saved);
        assert_eq!(link.profile().as_str(), "third", "a profile switch made during the write stays");
        assert_eq!(link.synced(|s| s.positions.get("main|movie|playing").cloned()).unwrap()["p"].as_i64(), Some(1000));
        assert!(link.shared("xp", "p:sam|ext|movie|tt0133093|").is_some());
        assert!(link.shared("xp", "p:main|ext|movie|tt0133093|").is_none());
        assert_eq!(link.synced(|s| s.shared.keys().filter(|(c, _)| c == "xp").count()), 1, "one record for one profile");
        assert_eq!(shared.get(), 0, "signed out: there is no sealed record to share");
        let err = link_remember(&link, "deleted", &row, |_, _| Ok((row.meta.clone(), None)), |_| Ok(()), |_| {}).unwrap_err();
        assert_eq!(err, "That profile isn’t here any more.");
        assert!(link.shared("xp", "p:main|ext|movie|tt0133093|").is_none());
        drop(link);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn link_profile_creation_does_not_switch_active_and_respects_names() {
        let (link, dir) = fresh_link("profiles");
        let shared = Cell::new(0u32);
        let cut = "12345678901234567890123 x";
        assert_eq!(profile_name(cut).as_str(), "12345678901234567890123");
        let id1 = link_profile_for(&link, cut, |_| shared.set(shared.get() + 1)).unwrap();
        assert_eq!(link.profile().as_str(), "main", "making a profile leaves the active one alone");
        assert_eq!(link.shared("pr", &id1).unwrap()["name"].as_str(), Some("12345678901234567890123"));
        assert_eq!(link_profile_for(&link, cut, |_| shared.set(shared.get() + 1)).unwrap().as_str(), id1.as_str(), "the cut name is found on retry");
        let emile = link_profile_for(&link, "Émile", |_| shared.set(shared.get() + 1)).unwrap();
        assert_eq!(link_profile_for(&link, "émile", |_| shared.set(shared.get() + 1)).unwrap().as_str(), emile.as_str(), "case-insensitive Unicode name matching");
        assert_eq!(link.synced(|s| s.shared.keys().filter(|(c, _)| c == "pr").count()), 2, "two profiles are created once each");
        assert_eq!(shared.get(), 0, "signed out: there is no sealed record to share");
        assert_eq!(link.profile().as_str(), "main");
        drop(link);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_password_never_appears_in_debug_or_an_error() {
        let draft = PlaylistDraft {
            name: "TV".into(), kind: "XTREAM".into(), url: "http://u:pass@tv.example".into(), username: "sam".into(),
            password: "hunter2-secret".into(), mac: Some("other-test-mac".into()), agent: None,
        };
        let plan = Plan { source: Source::Iptv(draft), include_secrets: true, target: "main".into() };
        let text = format!("{plan:?}");
        assert!(!text.contains("hunter2-secret") && !text.contains("pass@tv") && !text.contains("other-test-mac"), "{text}");
        let failure = redact("bad hunter2-secret http://u:pass@tv.example", &["hunter2-secret"]);
        assert!(!failure.contains("hunter2-secret") && !failure.contains("http://"));
    }

    #[test]
    fn a_nuvio_row_without_a_title_takes_its_id_as_the_metadata_name() {
        let row = |meta: Value| planned_of(&json!({ "show": false, "item": "tt0111161", "at": null,
            "p": 120_000, "d": 600_000, "t": 1_700_000_000_000i64, "saved": false, "watched": false, "meta": meta })).unwrap();
        let nameless = row(json!({ "id": "tt0111161", "type": "movie" }));
        assert_eq!(nameless.meta["name"].as_str(), Some("tt0111161"), "a progress row often has no title, so its id stands in");
        assert_eq!(nameless.label.as_str(), "Item");
        assert_eq!(row(json!({ "id": "tt0111161", "type": "movie", "name": "  " })).meta["name"].as_str(), Some("tt0111161"));
        assert_eq!(row(json!({ "id": "tt0111161", "type": "movie", "name": "The Shawshank Redemption" })).meta["name"].as_str(), Some("The Shawshank Redemption"));
        assert!(row(json!("not an object")).meta.is_object());
    }

    #[test]
    fn an_older_import_keeps_richer_title_details_and_uses_the_merged_metadata() {
        let (link, dir) = fresh_link("merge-meta");
        let titles = crate::api::ext_titles::ExtTitles::at(&dir);
        let complete = json!({
            "id": "tt42", "type": "movie", "name": "Complete Film",
            "poster": "https://img.example/p.jpg", "description": "Rich details.", "genres": ["Drama"]
        });
        let local = titles.put(false, "tt42", complete.clone()).unwrap();
        let key = "p:main|ext|movie|tt42|";
        let minimal = json!({ "id": "tt42", "type": "movie", "name": "Complete Film" });
        link.put_record("xp", key, json!({ "p": 500_000, "d": 1_000_000, "t": 5000, "saved": false, "watched": false, "meta": minimal.clone() })).unwrap();
        let row = PlannedRow {
            show: false, item: "tt42".into(), at: None, p: 10_000, d: 1_000_000, t: 1000,
            saved: true, watched: false, meta: minimal, name: "Complete Film".into(), label: "Complete Film".into(),
        };
        let change = link_remember(&link, "main", &row,
            |old_meta, newer| titles.put_imported(false, "tt42", &row.meta, old_meta, newer),
            |undo| titles.undo_imported(undo),
            |_| {}).unwrap();
        assert!(change.changed && change.saved && !change.progress);
        let stored = link.shared("xp", key).unwrap();
        assert_eq!((stored["p"].as_i64(), stored["t"].as_i64(), stored["saved"].as_bool()), (Some(500_000), Some(5000), Some(true)));
        assert_eq!(stored["meta"]["poster"].as_str(), Some("https://img.example/p.jpg"), "the profile row keeps the complete details: {stored}");
        assert_eq!(stored["meta"]["genres"], json!(["Drama"]));
        let title = titles.get(false, local).unwrap();
        assert_eq!(title.meta["description"].as_str(), Some("Rich details."));
        assert_eq!(title.meta["poster"].as_str(), Some("https://img.example/p.jpg"));
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_profile_write_puts_the_title_back_as_it_was() {
        let (link, dir) = fresh_link("rollback-meta");
        let titles = crate::api::ext_titles::ExtTitles::at(&dir);
        let original = json!({
            "id": "tt43", "type": "movie", "name": "Original Film",
            "poster": "https://img.example/old.jpg", "description": "Old details."
        });
        let local = titles.put(false, "tt43", original.clone()).unwrap();
        let row = PlannedRow {
            show: false, item: "tt43".into(), at: None, p: 20_000, d: 1_000_000, t: 9000,
            saved: true, watched: false,
            meta: json!({ "id": "tt43", "type": "movie", "name": "Changed Film", "description": "New details." }),
            name: "Changed Film".into(), label: "Changed Film".into(),
        };
        let err = link_remember_with(&link, "main", &row,
            |old_meta, newer| titles.put_imported(false, "tt43", &row.meta, old_meta, newer),
            |undo| titles.undo_imported(undo),
            |_| Err("The account refused the record.".into())).unwrap_err();
        assert_eq!(err, "The account refused the record.");
        let kept = titles.get(false, local).unwrap();
        assert_eq!(kept.meta["name"].as_str(), Some("Original Film"));
        assert_eq!(kept.meta["description"].as_str(), Some("Old details."), "the title file was put back");
        let reloaded = crate::api::ext_titles::ExtTitles::at(&dir);
        assert_eq!(reloaded.get(false, local).unwrap().meta, original);
        assert!(link.shared("xp", "p:main|ext|movie|tt43|").is_none());
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_made_while_the_title_is_registered_is_merged_not_lost() {
        let (link, dir) = fresh_link("xp-race");
        let titles = crate::api::ext_titles::ExtTitles::at(&dir);
        let key = "p:main|ext|movie|tt44|";
        let row = PlannedRow {
            show: false, item: "tt44".into(), at: None, p: 100_000, d: 1_000_000, t: 1000,
            saved: true, watched: false,
            meta: json!({ "id": "tt44", "type": "movie", "name": "Race Film" }),
            name: "Race Film".into(), label: "Race Film".into(),
        };
        let mut changed_once = false;
        let change = link_remember(&link, "main", &row,
            |old_meta, newer| {
                if !changed_once {
                    changed_once = true;
                    link.put_record("xp", key, json!({
                        "p": 900_000, "d": 1_000_000, "t": 2000, "saved": false, "watched": true,
                        "meta": { "id": "tt44", "type": "movie", "name": "Race Film", "description": "Updated meanwhile" }
                    })).unwrap();
                }
                titles.put_imported(false, "tt44", &row.meta, old_meta, newer)
            },
            |undo| titles.undo_imported(undo),
            |_| {}).unwrap();
        assert!(change.saved);
        let stored = link.shared("xp", key).unwrap();
        assert_eq!((stored["p"].as_i64(), stored["t"].as_i64(), stored["watched"].as_bool()), (Some(900_000), Some(2000), Some(true)));
        assert_eq!(stored["saved"].as_bool(), Some(true), "both the intervening update and the import survive: {stored}");
        assert_eq!(stored["meta"]["description"].as_str(), Some("Updated meanwhile"));
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stremio_import_excludes_keyed_addons_unless_allowed_and_scopes_them_to_the_target() {
        let target = FakeTarget::new();
        let plan = stremio_plan(vec![], vec!["https://two.example/key/manifest.json".into()]);
        let report = run_apply(&plan, &target, &FakeSink::new()).unwrap();
        assert_eq!(report.added["addons"], 0);
        assert_eq!(report.failed.len(), 1);
        let why = report.failed[0]["why"].as_str().unwrap();
        assert!(why.contains("holds a key") && !why.contains("two.example/key") && !why.contains("https://"), "{why}");
        assert!(target.state.lock().unwrap().addons.is_empty());
        let allowed = Plan { include_secrets: true, target: "sam".into(), ..plan };
        let report = run_apply(&allowed, &target, &FakeSink::new()).unwrap();
        assert_eq!(report.added["addons"], 1);
        assert_eq!(target.state.lock().unwrap().addon_scope, vec![("sam".to_string(), norm_addon("https://two.example/key/manifest.json"))]);
    }
}
