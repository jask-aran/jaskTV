//! Bringing things over from elsewhere, in two steps: a preview says what would change without writing
//! anything, then an apply makes only the additions that are still missing.
//!
//! Pending plans live in memory for ten minutes and hold anything sensitive only in RAM. Stremio is
//! read here; IPTV detection, TiviMate refusal and Nuvio backups live in their own files beside this one.
//! Every apply is additive and safe to repeat: existing add-ons, playlists and imported rows stay, and
//! a failure is reported per item rather than undoing what already succeeded.

use super::ext_titles::ImportedRow;
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub(super) mod iptv;
pub(super) mod nuvio;
pub(super) mod stremio;
pub(super) mod tivimate;

const PLAN_LIFE: Duration = Duration::from_secs(600);
const MOST_PLANS: usize = 32;
const MOST_SAMPLES: usize = 12;
const MOST_WARNINGS: usize = 20;
const STREMIO_SETTING: &str = "stremioAddons";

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

#[derive(Clone)]
struct Pending {
    plan: Plan,
    preview: Preview,
    expires: i64,
}

fn plans() -> &'static Mutex<HashMap<String, Pending>> {
    static PLANS: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    PLANS.get_or_init(|| Mutex::new(HashMap::new()))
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
pub(super) fn store(plan: Plan, mut preview: Preview) -> Result<Preview, String> {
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
    map.insert(id, Pending { plan, preview: preview.clone(), expires });
    Ok(preview)
}

fn pending(id: &str) -> Result<Pending, String> {
    let mut map = plans().lock().unwrap();
    sweep(&mut map);
    map.get(id).cloned().ok_or_else(|| "That import plan is no longer here. Preview it again.".into())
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
    reap();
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
            stremio_preview(target, fetched, include_secrets)
        }
        "iptv" => {
            let draft = iptv::detect(core, req)?;
            let secrets = draft_secrets(&draft);
            let name = safe_label(&draft.name, "Playlist");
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
            let (addons, mut skipped) = candidate_addons(&raw.addons);
            let (rows, mut warnings, item_skips) = map_items(&raw.items);
            skipped += item_skips;
            if skipped > 0 && warnings.len() < MOST_WARNINGS {
                warnings.push(format!("Skipped {skipped} item(s) that can’t be imported."));
            }
            let saved = rows.iter().filter(|r| r.saved).map(|r| (r.show, r.item.as_str())).collect::<HashSet<_>>().len() as u32;
            let watched = rows.iter().filter(|r| r.watched).count() as u32;
            let progress = rows.iter().filter(|r| r.p > 0).count() as u32;
            let summary = json!({ "addons": addons.len(), "playlists": 0, "saved": saved, "watched": watched,
                "progress": progress, "secrets": 0, "skipped": skipped });
            let mut samples = Vec::new();
            for url in &addons {
                if samples.len() >= MOST_SAMPLES { break; }
                push_sample(&mut samples, "addon", &host_of(url));
            }
            for row in &rows {
                if samples.len() >= MOST_SAMPLES { break; }
                let what = if row.p > 0 { "progress" } else if row.watched { "watched" } else { "saved" };
                push_sample(&mut samples, what, &safe_label(&row.name, "Item"));
            }
            (
                Plan { source: Source::Stremio { addons, items: raw.items }, include_secrets, target },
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

fn candidate_addons(raw: &[String]) -> (Vec<String>, u32) {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped = 0;
    for raw in raw {
        let url = raw.trim();
        let ok = (url.starts_with("http://") || url.starts_with("https://")) && !url.contains(|c: char| c.is_whitespace() || c.is_control());
        if !ok || !seen.insert(norm_addon(url)) {
            skipped += 1;
            continue;
        }
        out.push(url.to_string());
    }
    (out, skipped)
}

fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").rsplit('@').next().unwrap_or("");
    let host: String = host.chars().filter(|c| !c.is_control()).take(80).collect();
    if host.is_empty() { "Add-on".into() } else { host }
}

fn safe_label(text: &str, fallback: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).take(120).collect();
    let clean = clean.trim();
    if clean.is_empty() { fallback.into() } else { clean.to_string() }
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

/// The last-watched video id from Stremio's `{videoId}:{length}:{packed}` watched bitfield.
fn watched_anchor(bitfield: &str) -> Option<String> {
    let bitfield = bitfield.trim();
    if bitfield.is_empty() {
        return None;
    }
    let (head, _) = bitfield.rsplit_once(':')?;
    let (id, _) = head.rsplit_once(':')?;
    (!id.is_empty()).then(|| id.to_string())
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
}

fn map_items(items: &[Value]) -> (Vec<PlannedRow>, Vec<String>, u32) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let mut skipped = 0u32;
    for item in items {
        if !item.is_object() {
            skipped += 1;
            continue;
        }
        let id = item["_id"].as_str().or_else(|| item["id"].as_str()).unwrap_or("").trim();
        let kind = item["type"].as_str().unwrap_or("").trim();
        if id.is_empty() || !matches!(kind, "movie" | "series") {
            skipped += 1;
            if warnings.len() < MOST_WARNINGS {
                warnings.push("Skipped a library item that isn’t a film or show.".into());
            }
            continue;
        }
        let show = kind == "series";
        let raw_name = item["name"].as_str().unwrap_or("").trim();
        let name = if raw_name.is_empty() { id } else { raw_name }.to_string();
        let mut meta = json!({ "id": id, "type": kind, "name": name });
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
        let watched_raw = st["watched"].as_str().unwrap_or("").trim();
        let anchor = watched_anchor(watched_raw);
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
            name: name.clone(),
        };
        if !show {
            let done = flagged > 0 || times > 0 || (d > 0 && time_watched >= d) || anchor.is_some();
            out.push(row(None, p, d, done));
        } else {
            let current_at = parse_at(id, video);
            let anchor_at = anchor.as_deref().and_then(|v| parse_at(id, v));
            match current_at {
                Some(at) => {
                    let done = anchor_at == Some(at) || (anchor_at.is_none() && (flagged > 0 || times > 0)) || (d > 0 && time_watched >= d);
                    out.push(row(Some(at), p, d, done));
                    if let Some(anchor_at) = anchor_at.filter(|a| *a != at) {
                        out.push(row(Some(anchor_at), 0, 0, true));
                    }
                }
                None => {
                    let at = anchor_at;
                    let done = anchor.is_some() || flagged > 0 || times > 0 || (d > 0 && time_watched >= d);
                    out.push(row(at, p, d, done));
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

trait Target {
    fn has_addon(&self, normalized: &str) -> bool;
    fn add_addon(&self, url: &str) -> Result<(), String>;
    fn xp_time(&self, profile: &str, row: &PlannedRow) -> Option<i64>;
    fn remember(&self, profile: &str, row: &PlannedRow) -> Result<(), String>;
    fn draft_exists(&self, draft: &PlaylistDraft) -> bool;
    fn profile_for(&self, name: &str) -> Result<String, String>;
}

fn xp_key(profile: &str, row: &PlannedRow) -> String {
    let kind = if row.show { "series" } else { "movie" };
    let at = row.at.map_or_else(|| "0:0".to_string(), |(s, e)| format!("{s}:{e}"));
    format!("p:{profile}|ext|{kind}|{}|{at}", row.item)
}

fn addon_urls(core: &Core) -> Vec<String> {
    let setting = core.link.synced(|s| s.settings.get(STREMIO_SETTING).cloned());
    let parsed = setting.and_then(|v| if let Some(text) = v.as_str() { serde_json::from_str::<Value>(text).ok() } else { Some(v) });
    parsed.and_then(|v| v.as_array().cloned()).unwrap_or_default().into_iter().filter_map(|a| {
        a["manifestUrl"].as_str().or_else(|| a.as_str()).map(norm_addon)
    }).collect()
}

struct CoreTarget<'a> {
    core: &'a Core,
}

impl Target for CoreTarget<'_> {
    fn has_addon(&self, normalized: &str) -> bool {
        addon_urls(self.core).iter().any(|u| u == normalized)
    }

    fn add_addon(&self, url: &str) -> Result<(), String> {
        self.core.api.addons.add_any(self.core, url)
    }

    fn xp_time(&self, profile: &str, row: &PlannedRow) -> Option<i64> {
        self.core.link.shared("xp", &xp_key(profile, row)).and_then(|v| v["t"].as_i64())
    }

    fn remember(&self, profile: &str, row: &PlannedRow) -> Result<(), String> {
        let imported = ImportedRow {
            show: row.show,
            item: row.item.clone(),
            at: row.at,
            p: row.p,
            d: row.d,
            t: row.t,
            saved: row.saved,
            watched: row.watched,
            meta: row.meta.clone(),
        };
        // ExtTitles::remember keys xp by the active profile; a chosen target is made active for this write and put back.
        let active = self.core.link.profile();
        if active == profile {
            return self.core.api.titles.remember(self.core, imported);
        }
        self.core.link.set_profile(profile);
        let done = self.core.api.titles.remember(self.core, imported);
        self.core.link.set_profile(&active);
        done
    }

    fn draft_exists(&self, draft: &PlaylistDraft) -> bool {
        let want_url = draft.url.trim().trim_end_matches('/');
        self.core.link.synced(|s| s.playlists.values().any(|p| {
            let t = |k: &str| p[k].as_str().unwrap_or("").trim();
            t("kind").eq_ignore_ascii_case(&draft.kind)
                && t("url").trim_end_matches('/') == want_url
                && t("username") == draft.username.trim()
        }))
    }

    fn profile_for(&self, name: &str) -> Result<String, String> {
        let name = name.trim();
        let found = |v: &Value| v["profiles"].as_array().into_iter().flatten().find_map(|p| {
            (p["name"].as_str().unwrap_or("").trim().eq_ignore_ascii_case(name)).then(|| p["id"].as_str().map(str::to_string))?
        });
        if let Some(id) = found(&self.core.api.profiles(self.core)) {
            return Ok(id);
        }
        let made = self.core.api.set_profile(self.core, &json!({ "name": name }))?;
        found(&made).ok_or_else(|| "That profile couldn’t be made.".into())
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
        let normalized = norm_addon(url);
        if target.has_addon(&normalized) {
            *unchanged += 1;
            continue;
        }
        match target.add_addon(url) {
            Ok(()) => tally.addons += 1,
            Err(why) => failed.push(json!({ "what": "addon", "name": host_of(url), "why": redact(&why, &[url.as_str()]) })),
        }
    }
    let (rows, _, _) = map_items(items);
    let mut saved_seen: HashSet<(bool, String)> = HashSet::new();
    for row in rows {
        let old = target.xp_time(&plan.target, &row);
        if old.is_some_and(|t| row.t <= t) {
            *unchanged += 1;
            continue;
        }
        match target.remember(&plan.target, &row) {
            Ok(()) => {
                if row.saved && saved_seen.insert((row.show, row.item.clone())) {
                    tally.saved += 1;
                }
                if row.watched {
                    tally.watched += 1;
                }
                if row.p > 0 {
                    tally.progress += 1;
                }
            }
            Err(why) => failed.push(json!({ "what": "item", "name": safe_label(&row.name, "Item"), "why": redact(&why, &[]) })),
        }
    }
}

fn apply_iptv(draft: &PlaylistDraft, sink: &dyn PlaylistSink, target: &dyn Target, tally: &mut Tally, unchanged: &mut u32, failed: &mut Vec<Value>) {
    if target.draft_exists(draft) {
        *unchanged += 1;
        return;
    }
    match sink.add(draft.clone()) {
        Ok(_) => {
            tally.playlists += 1;
            tally.secrets += draft_secrets(draft);
        }
        Err(why) => {
            let mac = draft.mac.as_deref().unwrap_or("");
            failed.push(json!({ "what": "playlist", "name": safe_label(&draft.name, "Playlist"),
                "why": redact(&why, &[draft.url.as_str(), draft.password.as_str(), mac]) }));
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
    let name = v["meta"]["name"].as_str().or_else(|| v["name"].as_str()).unwrap_or(item).trim().to_string();
    let mut meta = v["meta"].clone();
    if !meta.is_object() {
        meta = json!({ "id": item, "type": if show { "series" } else { "movie" }, "name": name });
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
        name,
    })
}

fn apply_nuvio(value: &Value, include_secrets: bool, target: &dyn Target, tally: &mut Tally, unchanged: &mut u32, failed: &mut Vec<Value>) {
    // `nuvio::plan` stores profiles already mapped to local profile ids here:
    // {"profiles":[{"target":"<id>","name":"…","addons":[url…],"rows":[{show,item,at,p,d,t,saved,watched,meta}]}]}.
    let entries = value["profiles"].as_array().cloned().or_else(|| value.as_array().cloned()).unwrap_or_default();
    for entry in entries {
        let name = entry["name"].as_str().unwrap_or("").trim();
        let target_id = match entry["target"].as_str().or_else(|| entry["id"].as_str()) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ if !name.is_empty() => match target.profile_for(name) {
                Ok(id) => id,
                Err(why) => {
                    failed.push(json!({ "what": "profile", "name": safe_label(name, "Profile"), "why": redact(&why, &[]) }));
                    continue;
                }
            },
            _ => continue,
        };
        let addons: Vec<String> = entry["addons"].as_array().into_iter().flatten().filter_map(|a| {
            a.as_str().or_else(|| a["url"].as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        }).collect();
        apply_stremio(&Plan { source: Source::Stremio { addons: Vec::new(), items: Vec::new() }, include_secrets, target: target_id.clone() }, &addons, &[], target, tally, unchanged, failed);
        let rows: Vec<PlannedRow> = entry["rows"].as_array().or_else(|| entry["items"].as_array()).into_iter().flatten().filter_map(planned_of).collect();
        let mut saved_seen: HashSet<(bool, String)> = HashSet::new();
        for row in rows {
            let old = target.xp_time(&target_id, &row);
            if old.is_some_and(|t| row.t <= t) {
                *unchanged += 1;
                continue;
            }
            match target.remember(&target_id, &row) {
                Ok(()) => {
                    if row.saved && saved_seen.insert((row.show, row.item.clone())) {
                        tally.saved += 1;
                    }
                    if row.watched {
                        tally.watched += 1;
                    }
                    if row.p > 0 {
                        tally.progress += 1;
                    }
                }
                Err(why) => failed.push(json!({ "what": "item", "name": safe_label(&row.name, "Item"), "why": redact(&why, &[]) })),
            }
        }
        if include_secrets {
            tally.secrets += entry["secrets"].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
        }
    }
}

fn run_apply(plan: &Plan, target: &dyn Target, sink: &dyn PlaylistSink) -> Result<Report, String> {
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
    let pending = pending(plan)?;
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

    struct FakeSink {
        items: Mutex<Vec<PlaylistDraft>>,
        fail: Option<String>,
    }

    impl FakeSink {
        fn new() -> Self {
            FakeSink { items: Mutex::new(Vec::new()), fail: None }
        }
        fn failing(why: &str) -> Self {
            FakeSink { items: Mutex::new(Vec::new()), fail: Some(why.into()) }
        }
    }

    impl PlaylistSink for FakeSink {
        fn add(&self, item: PlaylistDraft) -> Result<String, String> {
            if let Some(why) = &self.fail {
                return Err(why.clone());
            }
            if self.items.lock().unwrap().iter().any(|d| d.url == item.url && d.username == item.username) {
                return Err("There is one of those already.".into());
            }
            self.items.lock().unwrap().push(item);
            Ok("uid".into())
        }
    }

    #[derive(Default)]
    struct FakeState {
        addons: HashSet<String>,
        xp: HashMap<String, i64>,
        playlists: Vec<PlaylistDraft>,
        profiles: HashMap<String, String>,
        remembered: usize,
    }

    struct FakeTarget {
        state: Mutex<FakeState>,
        bad_addon: Option<String>,
    }

    impl FakeTarget {
        fn new() -> Self {
            FakeTarget { state: Mutex::new(FakeState { profiles: [("main".to_string(), "main".to_string())].into_iter().collect(), ..Default::default() }), bad_addon: None }
        }
        fn with_addon(url: &str) -> Self {
            let t = Self::new();
            t.state.lock().unwrap().addons.insert(norm_addon(url));
            t
        }
    }

    impl Target for FakeTarget {
        fn has_addon(&self, normalized: &str) -> bool {
            self.state.lock().unwrap().addons.contains(normalized)
        }
        fn add_addon(&self, url: &str) -> Result<(), String> {
            if self.bad_addon.as_deref() == Some(url) {
                return Err(format!("Couldn’t add that add-on: it didn’t answer at {url}"));
            }
            self.state.lock().unwrap().addons.insert(norm_addon(url));
            Ok(())
        }
        fn xp_time(&self, profile: &str, row: &PlannedRow) -> Option<i64> {
            self.state.lock().unwrap().xp.get(&xp_key(profile, row)).copied()
        }
        fn remember(&self, profile: &str, row: &PlannedRow) -> Result<(), String> {
            let mut s = self.state.lock().unwrap();
            let key = xp_key(profile, row);
            if s.xp.get(&key).is_some_and(|old| row.t <= *old) {
                return Ok(());
            }
            s.xp.insert(key, row.t);
            s.remembered += 1;
            Ok(())
        }
        fn draft_exists(&self, draft: &PlaylistDraft) -> bool {
            self.state.lock().unwrap().playlists.iter().any(|d| d.url == draft.url && d.username == draft.username)
        }
        fn profile_for(&self, name: &str) -> Result<String, String> {
            let mut s = self.state.lock().unwrap();
            if let Some(id) = s.profiles.get(&name.to_lowercase()) {
                return Ok(id.clone());
            }
            let id = format!("p{}", s.profiles.len());
            s.profiles.insert(name.to_lowercase(), id.clone());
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
                "video_id": "tt0944947:1:2", "watched": "tt0944947:1:1:1:AAAA", "flaggedWatched": 0, "timesWatched": 0 }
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
        assert_eq!(p.warnings, ["Stremio didn’t take that email and password."]);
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
    fn stremio_addons_progress_watched_and_library_map_to_rows() {
        let (addons, skipped_addons) = candidate_addons(&raw().addons);
        assert_eq!((addons.len(), skipped_addons), (1, 1));
        assert_eq!(host_of(&addons[0]), "good.example");
        let (rows, warnings, skipped) = map_items(&raw().items);
        assert_eq!(skipped, 1);
        assert_eq!(warnings.len(), 1);
        let movie = rows.iter().find(|r| r.item == "tt0133093").unwrap();
        assert_eq!((movie.show, movie.saved, movie.watched, movie.at), (false, true, false, None));
        assert_eq!((movie.p, movie.d, movie.t), (120_000, 1_360_000, 1_767_323_045_000));
        assert_eq!((movie.meta["name"].as_str(), movie.meta["poster"].as_str()), (Some("The Matrix"), Some("https://img.example/matrix.jpg")));
        let ep = rows.iter().find(|r| r.item == "tt0944947" && r.saved && r.at == Some((1, 2))).unwrap();
        assert_eq!((ep.p, ep.d, ep.watched), (60_000, 3_600_000, false));
        let watched = rows.iter().find(|r| r.item == "tt0944947" && r.at == Some((1, 1))).unwrap();
        assert!(watched.watched && watched.saved);
    }

    #[test]
    fn a_removed_stremio_item_keeps_history_but_is_not_saved() {
        let (rows, _, _) = map_items(&[show_item(true)]);
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| !r.saved), "a removed item never returns to the library");
        assert!(rows.iter().any(|r| r.at == Some((1, 2)) && r.p == 60_000), "its progress stays as history");
        assert!(rows.iter().any(|r| r.at == Some((1, 1)) && r.watched), "and what was watched stays watched");
        let p = stremio_preview("main".into(), Ok(stremio::RawStremio { addons: vec![], items: vec![show_item(true)] }), false).unwrap();
        assert_eq!((p.summary["saved"].as_u64(), p.summary["watched"].as_u64(), p.summary["progress"].as_u64()), (Some(0), Some(2), Some(1)));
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
    fn an_older_import_does_not_replace_newer_progress() {
        let mut item = movie_item();
        item["_mtime"] = json!("2025-01-01T00:00:00Z");
        item["state"]["lastWatched"] = json!("2025-01-01T00:00:00Z");
        let mut newer = movie_item();
        newer["state"]["timeOffset"] = json!(900000);
        let (rows, _, _) = map_items(&[newer]);
        let newer_row = rows[0].clone();
        let target = FakeTarget::new();
        {
            let mut s = target.state.lock().unwrap();
            s.xp.insert(xp_key("main", &newer_row), 9_999_999_999_999);
        }
        let older_plan = stremio_plan(vec![item], vec![]);
        let report = run_apply(&older_plan, &target, &FakeSink::new()).unwrap();
        assert_eq!((report.added["progress"].as_u64(), report.unchanged), (Some(0), 1));
        assert_eq!(target.state.lock().unwrap().xp[&xp_key("main", &newer_row)], 9_999_999_999_999);
    }

    #[test]
    fn one_bad_addon_fails_in_the_report_while_good_additions_and_existing_data_remain() {
        let good = "https://good.example/manifest.json?token=secret-path-token";
        let bad = "https://bad.example/private-key/manifest.json?token=secret-bad";
        let old = "https://old.example/manifest.json";
        let target = FakeTarget::with_addon(old);
        target.state.lock().unwrap().addons.insert(norm_addon(old));
        let sink = FakeSink::new();
        let plan = stremio_plan(vec![movie_item()], vec![old.into(), good.into(), bad.into()]);
        let mut target = target;
        target.bad_addon = Some("https://bad.example/private-key/manifest.json?token=secret-bad".into());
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
            name: "Home TV".into(),
            kind: "XTREAM".into(),
            url: "http://tv.example".into(),
            username: "sam".into(),
            password: "very-secret-tv-pass".into(),
            mac: Some("test-mac-credential".into()),
            agent: None,
        };
        let target = FakeTarget::new();
        let sink = FakeSink::new();
        let plan = Plan { source: Source::Iptv(draft.clone()), include_secrets: true, target: "main".into() };
        let first = run_apply(&plan, &target, &sink).unwrap();
        assert_eq!((first.added["playlists"].as_u64(), first.added["secrets"].as_u64()), (Some(1), Some(2)));
        assert_eq!(sink.items.lock().unwrap().len(), 1);
        {
            target.state.lock().unwrap().playlists.push(draft.clone());
        }
        let second = run_apply(&plan, &target, &sink).unwrap();
        assert_eq!((second.added["playlists"].as_u64(), second.unchanged), (Some(0), 1));
        assert_eq!(sink.items.lock().unwrap().len(), 1);
        let failing = FakeSink::failing("The provider refused very-secret-tv-pass at http://tv.example");
        let target2 = FakeTarget::new();
        let report = run_apply(&plan, &target2, &failing).unwrap();
        assert_eq!(report.failed.len(), 1);
        let why = report.failed[0]["why"].as_str().unwrap();
        assert!(!why.contains("very-secret-tv-pass") && !why.contains("http://tv.example"), "{why}");
    }

    #[test]
    fn a_stremio_preview_stores_a_plan_in_memory_without_writing_or_showing_secrets() {
        let p = stremio_preview("main".into(), Ok(raw()), false).unwrap();
        assert_eq!(p.source, "stremio");
        assert!(p.apply);
        assert_eq!(p.summary["addons"], 1);
        assert_eq!(p.summary["skipped"], 2, "one bad add-on and one non-title item");
        assert_eq!(p.summary["secrets"], 0);
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("secret-path-token") && !text.contains("https://good.example"), "{text}");
        assert!(p.samples.iter().any(|s| s["what"] == "addon" && s["name"] == "good.example"));
        let stored = pending(p.plan.as_str()).unwrap();
        assert_eq!(stored.plan.target, "main");
        cancel(p.plan.as_str());
    }

    #[test]
    fn a_password_never_appears_in_debug_or_an_error() {
        let draft = PlaylistDraft {
            name: "TV".into(),
            kind: "XTREAM".into(),
            url: "http://u:pass@tv.example".into(),
            username: "sam".into(),
            password: "hunter2-secret".into(),
            mac: Some("other-test-mac".into()),
            agent: None,
        };
        let plan = Plan { source: Source::Iptv(draft), include_secrets: true, target: "main".into() };
        let text = format!("{plan:?}");
        assert!(!text.contains("hunter2-secret") && !text.contains("pass@tv") && !text.contains("other-test-mac"), "{text}");
        let failure = redact("bad hunter2-secret http://u:pass@tv.example", &["hunter2-secret"]);
        assert!(!failure.contains("hunter2-secret") && !failure.contains("http://"));
    }
}
