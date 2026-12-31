//! Nuvio backups: the `nuvio-backup` version 1 JSON that Nuvio's own sync tables produce (and the third-party
//! NuvioBackup tool reads and writes). Nothing else is guessed: another shape is refused, and the file is read whole
//! in memory only when someone opens the import wizard.
//!
//! What comes over: add-ons (account-wide URLs), and each profile's progress, watched history and library as
//! external-id rows for the active profiles' `xp` records (J1's `ExtTitles::remember` on apply). Profiles match this
//! account's by trimmed, case-insensitive name; unmatched ones are created only while under the eight-profile cap
//! (api/profiles.rs:7). Overflows, unknown categories, and settings/collections/plugins are listed and skipped.
//! Saved keys and media-server logins are never copied or shown; they are only counted when secrets were asked for.
//! Add-ons with a configured address are treated as secrets too: left out unless included, then kept for their profile.
//!
//! J6's `Source::Nuvio(Value)` carries `{"profiles":[{"target":id|null,"name":name|null,"addons":[url…],
//! "items":[{show,item,at,p,d,t,saved,watched,meta}…]}]}`; J8 only plans, J6 applies it.

use super::*;
use std::collections::{HashMap, HashSet};

const FORMAT: &str = "nuvio-backup";
const VERSION: u64 = 1;
/// The file route's limit (lib.rs, 64 MiB). Checked before the JSON is parsed.
const MOST_BYTES: usize = 64 << 20;
/// Profiles core keeps, main included (api/profiles.rs MOST).
const MOST_PROFILES: usize = 8;
const MOST_ADDONS: usize = 200;
/// The most rows one plan may hold, so a huge history cannot take the account's record limits at once.
const MOST_ROWS: usize = 20_000;
const MOST_SAMPLES: usize = 12;

/// One profile as the backup file has it: its display name and its category object.
#[derive(Debug)]
pub(super) struct BackupProfile {
    pub name: String,
    pub data: Value,
}

/// zedTV profile names hold 24 characters (api/profiles.rs:43); match and plan with the same cut.
fn cut(name: &str) -> String {
    name.trim().chars().take(24).collect::<String>().trim().to_string()
}

/// Reads a `nuvio-backup` v1 file. Anything else, damaged, or over [`MOST_BYTES`] is refused with a plain reason.
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<BackupProfile>, String> {
    parse_up_to(bytes, MOST_BYTES)
}

fn parse_up_to(bytes: &[u8], most: usize) -> Result<Vec<BackupProfile>, String> {
    if bytes.len() > most {
        return Err("That Nuvio backup is too large.".into());
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| "That file isn't a Nuvio backup.".to_string())?;
    if root["format"].as_str() != Some(FORMAT) {
        return Err("That file isn't a Nuvio backup.".into());
    }
    if root["version"].as_u64() != Some(VERSION) {
        return Err("Only Nuvio backups of version 1 can be brought over.".into());
    }
    let list = root["profiles"].as_array().ok_or("That Nuvio backup has no profiles in it.")?;
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        if !entry["profile"].is_object() || !entry["profile"]["profile_index"].is_i64() {
            return Err("That Nuvio backup is damaged: a profile has no number.".into());
        }
        if !entry["data"].is_object() {
            return Err("That Nuvio backup is damaged: a profile has no data.".into());
        }
        // A missing name still needs a label for matching and the preview; the profile's own number is not a secret.
        let index = entry["profile"]["profile_index"].as_i64().unwrap_or(0);
        let name = cut(entry["profile"]["name"].as_str().unwrap_or(""));
        let name = if name.is_empty() { format!("Profile {index}") } else { name };
        out.push(BackupProfile { name, data: entry["data"].clone() });
    }
    Ok(out)
}

/// Builds a preview plan from the backup bytes and remembers it in J6's pending plans (RAM only). Reads this
/// account's profiles, never writes any record or fetches anything on the network.
pub(in crate::api) fn plan(core: &Core, bytes: &[u8], targets: &Value, include_secrets: bool) -> Result<Preview, String> {
    let backup = parse(bytes)?;
    let here = profiles_here(core);
    let Mapped { addons, profiles, summary, warnings, samples, apply } = map(&backup, &here, targets, include_secrets, &core.link.profile())?;
    // J6's apply reads {"profiles":[{"target":id|null,"name":…,"addons":[…],"items":[…]}]}; account add-ons go once.
    let mut entries: Vec<Value> = Vec::new();
    if !addons.is_empty() {
        entries.push(json!({ "target": "main", "name": "", "addons": addons, "items": [] }));
    }
    for p in profiles {
        entries.push(json!({ "target": p["profile"], "name": p["new"], "items": p["items"] }));
    }
    let id = jasktv_engine::crypto::random_secret(18);
    let plan = Plan {
        source: Source::Nuvio(json!({ "profiles": entries })),
        include_secrets,
        target: core.link.profile(),
    };
    let preview = Preview {
        plan: PlanId(id),
        source: "nuvio",
        summary,
        warnings,
        samples,
        apply,
    };
    super::store(plan, preview)
}

/// This account's profiles as (id, display name), main always there (api/profiles.rs:13).
fn profiles_here(core: &Core) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = core.link.synced(|s| {
        s.shared
            .iter()
            .filter(|((c, _), _)| c == "pr")
            .map(|((_, id), v)| (id.clone(), v["name"].as_str().unwrap_or("").trim().to_string()))
            .collect()
    });
    if !all.iter().any(|(id, _)| id == "main") {
        all.push(("main".into(), String::new()));
    }
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// The mapping the request may give: `{"profiles":{"<name>":"<existing id>"}}` (or that object by itself).
fn target_map(targets: &Value) -> HashMap<String, String> {
    let obj = targets.get("profiles").and_then(Value::as_object).or_else(|| targets.as_object());
    obj.into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.trim().to_lowercase(), v.as_str()?.trim().to_string())))
        .filter(|(_, id)| !id.is_empty())
        .collect()
}

#[derive(Clone)]
enum Slot {
    /// An existing profile of this account, by id.
    Here(String),
    /// A profile this plan would create, by name.
    New(String),
    /// The eight-profile cap is reached: skipped and reported.
    Full,
}

fn same_slot(a: &Slot, b: &Slot) -> bool {
    match (a, b) {
        (Slot::Here(x), Slot::Here(y)) => x == y,
        (Slot::New(x), Slot::New(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

struct Row {
    show: bool,
    item: String,
    at: Option<(i64, i64)>,
    p: i64,
    d: i64,
    /// Progress time: kept apart from watched/library times so saving an old place never raises it.
    progress_t: i64,
    other_t: i64,
    saved: bool,
    watched: bool,
    has_progress: bool,
    meta: Value,
}

impl Default for Row {
    fn default() -> Row {
        Row { show: false, item: String::new(), at: None, p: 0, d: 0, progress_t: 0, other_t: 0, saved: false, watched: false, has_progress: false, meta: json!({}) }
    }
}

struct Mapped {
    addons: Vec<String>,
    profiles: Vec<Value>,
    summary: Value,
    warnings: Vec<String>,
    samples: Vec<Value>,
    apply: bool,
}

fn map(backup: &[BackupProfile], here: &[(String, String)], targets: &Value, include_secrets: bool, fallback: &str) -> Result<Mapped, String> {
    let mut warnings: Vec<String> = Vec::new();
    let mut samples: Vec<Value> = Vec::new();
    let mut addons: Vec<String> = Vec::new();
    let mut scoped: Vec<(Slot, Vec<String>)> = Vec::new();
    let mut planned: Vec<(Slot, Vec<Row>)> = Vec::new();
    let mut made: Vec<(String, String)> = Vec::new();
    let mut addon_urls: HashSet<String> = HashSet::new();
    let mut secret_urls: HashSet<(String, String)> = HashSet::new();
    let mut addon_count = 0usize;
    let (mut saved, mut watched, mut progress, mut secrets, mut skipped) = (0u32, 0u32, 0u32, 0u32, 0u32);
    let mut total_rows = 0usize;
    let overrides = target_map(targets);

    for p in backup {
        let name = cut(&p.name);
        let key = name.to_lowercase();

        let mut rows: Vec<Row> = Vec::new();
        let (mut p_saved, mut p_watched, mut p_progress) = (0u32, 0u32, 0u32);

        if let Some(v) = p.data.get("progress") {
            match v.as_array() {
                None if !v.is_null() => {
                    skipped += 1;
                    push_once(&mut warnings, "A profile's progress list wasn't readable and was skipped.");
                }
                None => {}
                Some(list) => {
                    for e in list {
                        let Some((show, item, at)) = identify(e) else {
                            skipped += 1;
                            continue;
                        };
                        let t = epoch_ms(number(e, "last_watched"));
                        let p = number(e, "position").max(0);
                        let d = number(e, "duration").max(0);
                        let meta = meta_of(show, &item, e, false);
                        let row = row_of(&mut rows, show, &item, at, &mut total_rows)?;
                        // Two progress rows for one episode (or an old backup): the newer one stands.
                        if !row.has_progress || t > row.progress_t {
                            (row.p, row.d, row.progress_t, row.has_progress) = (p, d, t, true);
                        }
                        absorb_meta(&mut row.meta, &meta);
                        p_progress += 1;
                    }
                }
            }
        }

        if let Some(v) = p.data.get("watched") {
            match v.as_array() {
                None if !v.is_null() => {
                    skipped += 1;
                    push_once(&mut warnings, "A profile's watched list wasn't readable and was skipped.");
                }
                None => {}
                Some(list) => {
                    for e in list {
                        let Some((show, item, at)) = identify(e) else {
                            skipped += 1;
                            continue;
                        };
                        let t = epoch_ms(number(e, "watched_at"));
                        let meta = meta_of(show, &item, e, false);
                        let row = row_of(&mut rows, show, &item, at, &mut total_rows)?;
                        row.watched = true;
                        row.other_t = row.other_t.max(t);
                        absorb_meta(&mut row.meta, &meta);
                        p_watched += 1;
                    }
                }
            }
        }

        if let Some(v) = p.data.get("library") {
            match v.as_array() {
                None if !v.is_null() => {
                    skipped += 1;
                    push_once(&mut warnings, "A profile's library wasn't readable and was skipped.");
                }
                None => {}
                Some(list) => {
                    for e in list {
                        let Some((show, item, at)) = identify(e) else {
                            skipped += 1;
                            continue;
                        };
                        let t = epoch_ms(number(e, "added_at"));
                        let meta = meta_of(show, &item, e, true);
                        let row = row_of(&mut rows, show, &item, at, &mut total_rows)?;
                        row.saved = true;
                        row.other_t = row.other_t.max(t);
                        absorb_meta(&mut row.meta, &meta);
                        p_saved += 1;
                    }
                }
            }
        }

        let has_items = rows.iter().any(|r| r.saved || r.watched || r.has_progress);
        let chosen = overrides.get(&key).and_then(|id| here.iter().any(|(i, _)| i == id).then(|| id.to_string()));
        let existing = chosen.or_else(|| {
            here.iter().find(|(_, n)| !cut(n).is_empty() && cut(n).to_lowercase() == key).map(|(i, _)| i.clone())
        });
        // A profile with no rows takes no slot: its add-ons still belong to the account, but nothing would create it.
        let slot = if !has_items {
            None
        } else {
            Some(if let Some(id) = existing.clone() {
                Slot::Here(id)
            } else if let Some((_, name)) = made.iter().find(|(k, _)| *k == key) {
                Slot::New(name.clone())
            } else if here.len() + made.len() < MOST_PROFILES {
                made.push((key.clone(), name.clone()));
                Slot::New(name.clone())
            } else {
                Slot::Full
            })
        };
        // Where add-ons carrying a key go: the profile this backup profile lands on, else the active target.
        let addon_slot = if let Some(id) = existing {
            Slot::Here(id)
        } else if let Some((_, name)) = made.iter().find(|(k, _)| *k == key) {
            Slot::New(name.clone())
        } else {
            Slot::Here(fallback.to_string())
        };
        if let Some(Slot::Full) = &slot {
            warnings.push(format!("Profile “{name}” wasn't brought over: there can be at most {MOST_PROFILES} profiles."));
            skipped = skipped.saturating_add(entries_in(&p.data));
            add_sample(&mut samples, "Skipped profile", &name);
            continue;
        }
        match &slot {
            Some(Slot::Here(id)) => {
                let label = here.iter().find(|(i, _)| i == id).map(|(_, n)| if n.is_empty() { id.clone() } else { n.clone() }).unwrap_or_else(|| id.clone());
                add_sample(&mut samples, "Profile", &format!("{name} → {label}"));
            }
            Some(Slot::New(new)) => add_sample(&mut samples, "Profile", &format!("{name} → {new} (new)")),
            _ => {}
        }

        // Plain add-ons are the account's, so one URL from any profile is added once. A configured address can hold a
        // key: it is left out unless secrets are included, and then kept for the one profile it came from. Never shown.
        if let Some(v) = p.data.get("addons") {
            if let Some(list) = v.as_array() {
                for a in list {
                    if a["enabled"] == false {
                        skipped += 1;
                        continue;
                    }
                    let url = a["url"].as_str().map(str::trim).unwrap_or("");
                    let usable = (url.starts_with("http://") || url.starts_with("https://"))
                        && url.len() <= 2048
                        && !url.contains(|c: char| c.is_whitespace() || c.is_control());
                    if !usable {
                        skipped += 1;
                        push_once(&mut warnings, "An add-on in the backup had no usable address and was skipped.");
                        continue;
                    }
                    let configured = super::super::addons::carries_secret(url);
                    let sample_name = || {
                        let safe = super::super::addons::safe_name(a["name"].as_str().unwrap_or(""), url);
                        super::safe_label(&safe, "Add-on", &[url])
                    };
                    if configured {
                        let scope_key = match &addon_slot {
                            Slot::Here(id) => format!("id:{id}"),
                            Slot::New(name) => format!("new:{}", name.to_lowercase()),
                            Slot::Full => String::new(),
                        };
                        if !secret_urls.insert((scope_key, url.to_string())) { continue; }
                        if !include_secrets {
                            skipped += 1;
                            push_once(&mut warnings, "Configured add-ons whose addresses hold keys were left out unless secrets are included.");
                            continue;
                        }
                        if addon_count >= MOST_ADDONS {
                            secret_urls.remove(&(match &addon_slot {
                                Slot::Here(id) => format!("id:{id}"),
                                Slot::New(name) => format!("new:{}", name.to_lowercase()),
                                Slot::Full => String::new(),
                            }, url.to_string()));
                            skipped += 1;
                            push_once(&mut warnings, "The backup had more add-ons than zedTV keeps; the extras were skipped.");
                            continue;
                        }
                        addon_count += 1;
                        secrets = secrets.saturating_add(1);
                        let name = sample_name();
                        add_sample(&mut samples, "Add-on", &name);
                        if let Some((_, list)) = scoped.iter_mut().find(|(s, _)| same_slot(s, &addon_slot)) {
                            list.push(url.to_string());
                        } else {
                            scoped.push((addon_slot.clone(), vec![url.to_string()]));
                        }
                    } else if addon_urls.insert(url.to_string()) {
                        if addon_count < MOST_ADDONS {
                            addons.push(url.to_string());
                            addon_count += 1;
                            let name = sample_name();
                            add_sample(&mut samples, "Add-on", &name);
                        } else {
                            addon_urls.remove(url);
                            skipped += 1;
                            push_once(&mut warnings, "The backup had more add-ons than zedTV keeps; the extras were skipped.");
                        }
                    }
                }
            } else if !v.is_null() {
                skipped += 1;
                push_once(&mut warnings, "The backup's add-on list wasn't readable and was skipped.");
            }
        }

        if let Some(slot) = slot {
            saved = saved.saturating_add(p_saved);
            watched = watched.saturating_add(p_watched);
            progress = progress.saturating_add(p_progress);
            for r in &rows {
                if !r.saved && !r.watched && !r.has_progress {
                    continue;
                }
                let title = r.meta["name"].as_str().unwrap_or("");
                let what = if r.saved { "Library" } else if r.watched { "Watched" } else { "Progress" };
                if !title.is_empty() {
                    add_sample(&mut samples, what, title);
                }
            }
            // Two backup profiles that land on the same zedTV profile share one entry, one row per title or episode.
            if let Some((_, into)) = planned.iter_mut().find(|(s, _)| same_slot(s, &slot)) {
                for r in rows {
                    fold_row(into, r);
                }
            } else {
                planned.push((slot, rows));
            }
        }

        // Everything else the backup may carry, never copied and never echoed by value.
        for (cat, v) in p.data.as_object().into_iter().flatten() {
            match cat.as_str() {
                "addons" | "progress" | "watched" | "library" => {}
                "settings" | "collections" | "plugins" => {
                    let n = match v {
                        Value::Array(a) => a.len() as u32,
                        Value::Null => 0,
                        _ => 1,
                    };
                    skipped = skipped.saturating_add(n);
                    let what = match cat.as_str() {
                        "settings" => "Settings",
                        "collections" => "Collections",
                        _ => "Plugins",
                    };
                    push_once(&mut warnings, &format!("{what} in Nuvio aren't brought over; they were skipped."));
                }
                "credentials" | "mediaServers" => {
                    let n = secret_count(v);
                    if include_secrets {
                        secrets = secrets.saturating_add(n);
                        if n > 0 {
                            push_once(&mut warnings, "Saved Nuvio keys and media-server logins are counted but not copied: set up Debrid and Jellyfin in Settings.");
                        }
                    } else {
                        skipped = skipped.saturating_add(n);
                        if n > 0 {
                            push_once(&mut warnings, "Saved Nuvio keys and media-server logins were left out. Tick secrets to count them when previewing.");
                        }
                    }
                }
                other => {
                    skipped = skipped.saturating_add(1);
                    let shown: String = other.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(40).collect();
                    if shown.is_empty() {
                        push_once(&mut warnings, "An unknown part of the backup was skipped.");
                    } else {
                        push_once(&mut warnings, &format!("Unknown category “{shown}” was skipped."));
                    }
                }
            }
        }
    }

    let mut profiles: Vec<Value> = Vec::new();
    for (slot, rows) in planned {
        // A progress entry carries no title: borrow the name its library or watched row has for the same title.
        let names: HashMap<(bool, &str), &str> = rows
            .iter()
            .filter_map(|r| {
                let name = r.meta["name"].as_str().map(str::trim).filter(|n| !n.is_empty())?;
                Some(((r.show, r.item.as_str()), name))
            })
            .collect();
        let items: Vec<Value> = rows
            .iter()
            .filter(|r| r.saved || r.watched || r.has_progress)
            .map(|r| {
                let mut meta = r.meta.clone();
                if meta["name"].as_str().is_none_or(|n| n.trim().is_empty()) {
                    if let Some(&name) = names.get(&(r.show, r.item.as_str())) {
                        meta["name"] = json!(name);
                    }
                }
                json!({
                    "show": r.show, "item": r.item, "at": r.at.map(|(s, e)| json!([s, e])),
                    "p": r.p, "d": r.d, "t": if r.has_progress { r.progress_t } else { r.other_t },
                    "saved": r.saved, "watched": r.watched, "meta": meta,
                })
            })
            .collect();
        if items.is_empty() {
            continue;
        }
        let slot_addons: Vec<String> = scoped.iter().find(|(s, _)| same_slot(s, &slot)).map(|(_, list)| list.clone()).unwrap_or_default();
        let (profile, new) = match slot {
            Slot::Here(id) => (json!(id), Value::Null),
            Slot::New(name) => (Value::Null, json!(name)),
            Slot::Full => (Value::Null, Value::Null),
        };
        profiles.push(json!({ "profile": profile, "new": new, "items": items, "addons": slot_addons }));
    }
    for (slot, list) in scoped {
        if list.is_empty() || profiles.iter().any(|p| match &slot {
            Slot::Here(id) => p["profile"].as_str() == Some(id.as_str()),
            Slot::New(name) => p["new"].as_str() == Some(name.as_str()),
            Slot::Full => false,
        }) {
            continue;
        }
        let (profile, new) = match slot {
            Slot::Here(id) => (json!(id), Value::Null),
            Slot::New(name) => (Value::Null, json!(name)),
            Slot::Full => (Value::Null, Value::Null),
        };
        profiles.push(json!({ "profile": profile, "new": new, "items": [], "addons": list }));
    }

    let apply = !addons.is_empty() || !profiles.is_empty();
    let summary = json!({
        "addons": addon_count, "playlists": 0, "saved": saved, "watched": watched,
        "progress": progress, "secrets": secrets, "skipped": skipped,
    });
    Ok(Mapped { addons, profiles, summary, warnings, samples, apply })
}

/// Folds a row from another backup profile that maps to the same zedTV profile: flags add, progress keeps the newer.
fn fold_row(into: &mut Vec<Row>, r: Row) {
    if let Some(old) = into.iter_mut().find(|o| o.show == r.show && o.item == r.item && o.at == r.at) {
        old.saved |= r.saved;
        old.watched |= r.watched;
        old.other_t = old.other_t.max(r.other_t);
        if r.has_progress && (!old.has_progress || r.progress_t > old.progress_t) {
            old.p = r.p;
            old.d = r.d;
            old.progress_t = r.progress_t;
            old.has_progress = true;
        }
        absorb_meta(&mut old.meta, &r.meta);
    } else {
        into.push(r);
    }
}

/// A row's identity from a progress, watched or library entry: (show, external id, season:episode).
fn identify(e: &Value) -> Option<(bool, String, Option<(i64, i64)>)> {
    let item: String = e["content_id"].as_str().unwrap_or("").trim().chars().take(128).collect();
    if item.is_empty() || item.chars().any(char::is_control) {
        return None;
    }
    let type_name = e["content_type"].as_str().unwrap_or("").trim().to_ascii_lowercase();
    let at = match (e["season"].as_i64(), e["episode"].as_i64()) {
        (Some(s), Some(ep)) if s >= 0 && ep >= 0 => Some((s, ep)),
        _ => None,
    };
    let show = match type_name.as_str() {
        "movie" => false,
        "series" | "show" | "tv" => true,
        "" => at.is_some(),
        _ => return None,
    };
    Some((show, item, if show { at } else { None }))
}

/// Nuvio stores times in ms; an older backup may hold seconds.
fn epoch_ms(n: i64) -> i64 {
    if (1_000_000_000..10_000_000_000).contains(&n) {
        n.saturating_mul(1000)
    } else {
        n.max(0)
    }
}

fn number(v: &Value, k: &str) -> i64 {
    v[k].as_i64().or_else(|| v[k].as_f64().filter(|f| f.is_finite()).map(|f| f.clamp(i64::MIN as f64, i64::MAX as f64) as i64)).unwrap_or(0)
}

fn words(s: &str, most: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().to_string()
}

/// The Stremio-shaped metadata kept with the title for cards and the minimal page.
fn meta_of(show: bool, item: &str, e: &Value, library: bool) -> Value {
    let mut m = json!({ "id": item, "type": if show { "series" } else { "movie" } });
    let name = words(e["name"].as_str().unwrap_or(""), 300);
    let title = words(e["title"].as_str().unwrap_or(""), 300);
    let name = if name.is_empty() { title } else { name };
    if !name.is_empty() {
        m["name"] = json!(name);
    }
    for k in ["poster", "background", "logo", "description"] {
        let s = words(e[k].as_str().unwrap_or(""), if k == "description" { 2000 } else { 2048 });
        if !s.is_empty() {
            m[k] = json!(s);
        }
    }
    if library {
        let release = words(e["release_info"].as_str().unwrap_or(""), 80);
        if !release.is_empty() {
            m["releaseInfo"] = json!(release);
        }
        let rating = e["imdb_rating"].as_f64().or_else(|| e["imdb_rating"].as_str().and_then(|s| s.trim().parse::<f64>().ok()));
        if let Some(r) = rating.filter(|r| r.is_finite()) {
            m["imdbRating"] = json!(r);
        }
        let genres: Vec<String> = e["genres"].as_array().into_iter().flatten().filter_map(|g| g.as_str()).map(|g| words(g, 60)).filter(|g| !g.is_empty()).collect();
        if !genres.is_empty() {
            m["genres"] = json!(genres);
        }
    }
    m
}

/// Adds what a later entry knows that an earlier one didn't (a library row's poster after a progress row).
fn absorb_meta(into: &mut Value, from: &Value) {
    if !into.is_object() {
        *into = json!({});
    }
    let Some(to) = into.as_object_mut() else { return };
    for (k, v) in from.as_object().into_iter().flatten() {
        let blank = to.get(k).is_none_or(|o| o.is_null() || o.as_str().is_some_and(str::is_empty));
        if blank && !v.is_null() && v.as_str() != Some("") {
            to.insert(k.clone(), v.clone());
        }
    }
}

fn row_of<'a>(rows: &'a mut Vec<Row>, show: bool, item: &str, at: Option<(i64, i64)>, total: &mut usize) -> Result<&'a mut Row, String> {
    if let Some(n) = rows.iter().position(|r| r.show == show && r.item == item && r.at == at) {
        return Ok(&mut rows[n]);
    }
    if *total >= MOST_ROWS {
        return Err("That Nuvio backup has too many items to bring over.".into());
    }
    *total += 1;
    rows.push(Row { show, item: item.to_string(), at, ..Default::default() });
    Ok(rows.last_mut().unwrap())
}

fn secret_count(v: &Value) -> u32 {
    match v {
        Value::Array(a) => a.len() as u32,
        Value::Object(o) => match o.get("servers_json").and_then(Value::as_array) {
            Some(a) => a.len() as u32,
            None => u32::from(!o.is_empty()),
        },
        Value::Null => 0,
        _ => 1,
    }
}

fn entries_in(data: &Value) -> u32 {
    data.as_object().map(|o| o.iter().map(|(_, v)| match v {
        Value::Array(a) => a.len() as u32,
        Value::Null => 0,
        _ => 1,
    }).fold(0u32, u32::saturating_add)).unwrap_or(0)
}

fn add_sample(samples: &mut Vec<Value>, what: &str, name: &str) {
    if samples.len() < MOST_SAMPLES && !name.is_empty() {
        samples.push(json!({ "what": what, "name": name }));
    }
}

fn push_once(list: &mut Vec<String>, line: &str) {
    if !list.iter().any(|l| l == line) {
        list.push(line.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn backup(profiles: Value) -> Vec<u8> {
        json!({ "format": FORMAT, "version": 1, "exported_at": "2026-12-31T00:00:00Z", "source_email": "sam@example.invalid", "profiles": profiles })
            .to_string()
            .into_bytes()
    }

    fn sample_bytes() -> Vec<u8> {
        backup(json!([{ "profile": { "profile_index": 1, "name": "Sam" }, "data": {
            "addons": [
                { "url": "https://one.example/manifest.json", "name": "One", "enabled": true, "sort_order": 0 },
                { "url": "https://two.example/secret-key/manifest.json", "name": "Two", "enabled": true, "sort_order": 1 },
                { "url": "https://one.example/manifest.json", "name": "One again", "enabled": true, "sort_order": 2 },
                { "url": "https://three.example/manifest.json", "name": "Off", "enabled": false, "sort_order": 3 }
            ],
            "progress": [{ "content_id": "tt0111161", "content_type": "movie", "video_id": "tt0111161", "position": 120000, "duration": 600000, "last_watched": 1700000000000i64, "progress_key": "tt0111161|tt0111161" }],
            "watched": [{ "content_id": "tt0068646", "content_type": "movie", "title": "The Godfather", "watched_at": 1700000001000i64 }],
            "library": [{ "content_id": "tt0903747", "content_type": "series", "name": "Breaking Bad", "poster": "https://img.example/bb.jpg", "background": null, "logo": null, "description": "Chemistry.", "release_info": "2008–2013", "imdb_rating": 9.5, "genres": ["Crime", "Drama"], "addon_base_url": "https://one.example", "added_at": 1700000002000i64 }]
        } }]))
    }

    #[test]
    fn a_nuvio_backup_of_version_one_is_read_by_profile() {
        let got = parse(&sample_bytes()).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "Sam");
        assert_eq!(got[0].data["addons"].as_array().unwrap().len(), 4);
        // A profile with no name still gets a label from its number.
        let unnamed = parse(&backup(json!([{ "profile": { "profile_index": 2 }, "data": {} }]))).unwrap();
        assert_eq!(unnamed[0].name, "Profile 2");
    }

    #[test]
    fn other_files_and_damaged_ones_are_refused() {
        assert!(parse(b"").is_err());
        assert!(parse(b"not json").is_err());
        assert!(parse(&json!({ "format": "other", "version": 1, "profiles": [] }).to_string().into_bytes()).is_err());
        assert!(parse(&json!({ "format": FORMAT, "version": 2, "profiles": [] }).to_string().into_bytes()).is_err());
        assert!(parse(&json!({ "format": FORMAT, "version": 1 }).to_string().into_bytes()).is_err());
        assert!(parse(&backup(json!([{ "profile": {}, "data": {} }]))).is_err(), "no profile number");
        assert!(parse(&backup(json!([{ "profile": { "profile_index": 1 }, "data": "no" }]))).is_err(), "data isn't an object");
        // The size is checked before parsing, and nothing of the file comes back in the reason.
        let huge = parse_up_to(&sample_bytes(), 16).unwrap_err();
        assert!(huge.contains("too large"));
        assert!(!huge.contains("Sam"));
    }

    #[test]
    fn a_valid_backup_maps_addons_progress_watched_and_library() {
        let backup = parse(&sample_bytes()).unwrap();
        let here = [("main".to_string(), String::new()), ("sam".to_string(), "Sam".to_string())];
        let got = map(&backup, &here, &json!({}), false, "main").unwrap();
        assert_eq!(got.addons, ["https://one.example/manifest.json"], "duplicates, disabled and keyed ones left out");
        assert_eq!(got.summary, json!({ "addons": 1, "playlists": 0, "saved": 1, "watched": 1, "progress": 1, "secrets": 0, "skipped": 2 }));
        assert_eq!(got.profiles.len(), 1);
        let p = &got.profiles[0];
        assert_eq!((p["profile"].as_str(), &p["new"]), (Some("sam"), &Value::Null));
        let items = p["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        let film = items.iter().find(|i| i["item"] == "tt0111161").unwrap();
        assert_eq!((film["show"].as_bool(), film["p"].as_i64(), film["d"].as_i64(), film["t"].as_i64()), (Some(false), Some(120000), Some(600000), Some(1700000000000)));
        assert_eq!((film["saved"].as_bool(), film["watched"].as_bool()), (Some(false), Some(false)));
        let seen = items.iter().find(|i| i["item"] == "tt0068646").unwrap();
        assert_eq!((seen["watched"].as_bool(), seen["t"].as_i64(), seen["meta"]["name"].as_str()), (Some(true), Some(1700000001000), Some("The Godfather")));
        let show = items.iter().find(|i| i["item"] == "tt0903747").unwrap();
        assert_eq!((show["show"].as_bool(), show["saved"].as_bool()), (Some(true), Some(true)));
        assert_eq!((show["meta"]["name"].as_str(), show["meta"]["genres"].as_array().unwrap().len()), (Some("Breaking Bad"), 2));
        assert_eq!(show["meta"]["imdbRating"].as_f64(), Some(9.5));
        // An add-on URL can hold a key: left out here, and never in the preview's words or samples.
        let shown = json!({ "warnings": got.warnings, "samples": got.samples }).to_string();
        assert!(!shown.contains("secret-key") && !shown.contains("https://"), "{shown}");
        let planned = json!({ "addons": got.addons, "profiles": got.profiles }).to_string();
        assert!(!planned.contains("secret-key"), "{planned}");
        assert!(got.apply);
    }

    #[test]
    fn configured_addons_are_counted_and_scoped_to_their_profile_only_when_secrets_are_included() {
        let read = parse(&sample_bytes()).unwrap();
        let here = [("main".to_string(), String::new()), ("sam".to_string(), "Sam".to_string())];
        let got = map(&read, &here, &json!({}), true, "main").unwrap();
        assert_eq!(got.addons, ["https://one.example/manifest.json"], "the plain add-on stays account-wide");
        assert_eq!(got.summary, json!({ "addons": 2, "playlists": 0, "saved": 1, "watched": 1, "progress": 1, "secrets": 1, "skipped": 1 }));
        assert_eq!(got.profiles[0]["addons"], json!(["https://two.example/secret-key/manifest.json"]), "the keyed one is scoped to Sam");
        let shown = json!({ "warnings": got.warnings, "samples": got.samples }).to_string();
        assert!(!shown.contains("secret-key") && !shown.contains("https://"), "{shown}");

        // A supplied name echoing the key is not repeated in a preview sample.
        let bytes = backup(json!([{ "profile": { "profile_index": 1, "name": "Sam" }, "data": {
            "addons": [{ "url": "https://x.example/echo-key-123/manifest.json", "name": "https://x.example/echo-key-123/manifest.json", "enabled": true }],
            "progress": [{ "content_id": "tt1", "content_type": "movie", "position": 1, "duration": 2, "last_watched": 1 }]
        } }]));
        let got = map(&parse(&bytes).unwrap(), &here, &json!({}), true, "main").unwrap();
        let shown = json!({ "warnings": got.warnings, "samples": got.samples }).to_string();
        assert!(!shown.contains("echo-key-123") && !shown.contains("x.example"), "{shown}");
        assert!(got.samples.iter().any(|s| s["what"] == "Add-on" && s["name"] == "Add-on"), "{:?}", got.samples);
        // Without secrets the keyed address never reaches the plan even under another name.
        let left = map(&parse(&bytes).unwrap(), &here, &json!({}), false, "main").unwrap();
        assert!(left.addons.is_empty());
        assert!(left.profiles.iter().all(|p| p["addons"].as_array().is_none_or(Vec::is_empty)));
        assert_eq!(left.summary["secrets"], 0);
        assert_eq!(left.summary["skipped"], 1);
    }

    #[test]
    fn unknown_categories_warn_and_secrets_are_left_out_unless_asked_for() {
        let bytes = backup(json!([{ "profile": { "profile_index": 1, "name": "Sam" }, "data": {
            "addons": [], "progress": [], "watched": [], "library": [],
            "settings": { "theme": "dark" },
            "collections": [{ "id": "c1" }],
            "plugins": [{ "url": "https://plugin.example" }],
            "credentials": [{ "provider": "realdebrid", "credential_json": "SECRET-DEBRID-TOKEN" }],
            "mediaServers": { "servers_json": [{ "password": "SECRET-PLEX-PASSWORD" }] },
            "mystery": { "value": "SECRET-UNKNOWN-VALUE" }
        } }]));
        let backup = parse(&bytes).unwrap();
        let here = [("main".to_string(), String::new())];
        let left_out = map(&backup, &here, &json!({}), false, "main").unwrap();
        assert_eq!(left_out.summary["secrets"], 0);
        assert_eq!(left_out.summary["skipped"], 6, "settings, one collection, one plugin, one key, one server and the unknown category");
        assert!(left_out.warnings.iter().any(|w| w.contains("mystery")), "{:?}", left_out.warnings);
        assert!(!left_out.apply, "nothing usable is planned");
        let all = json!({ "summary": left_out.summary, "warnings": left_out.warnings, "samples": left_out.samples, "addons": left_out.addons, "profiles": left_out.profiles }).to_string();
        for secret in ["SECRET-DEBRID-TOKEN", "SECRET-PLEX-PASSWORD", "SECRET-UNKNOWN-VALUE"] {
            assert!(!all.contains(secret), "{secret} leaked: {all}");
        }
        let counted = map(&backup, &here, &json!({}), true, "main").unwrap();
        assert_eq!(counted.summary["secrets"], 2, "debrid key + one media server");
        let all = json!({ "summary": counted.summary, "warnings": counted.warnings, "samples": counted.samples }).to_string();
        for secret in ["SECRET-DEBRID-TOKEN", "SECRET-PLEX-PASSWORD"] {
            assert!(!all.contains(secret), "{secret} leaked: {all}");
        }
    }

    #[test]
    fn profiles_map_by_name_and_new_ones_stop_at_eight() {
        let mut here: Vec<(String, String)> = vec![("main".into(), String::new())];
        for n in 1..=6 {
            here.push((format!("id{n}"), format!("A{n}")));
        }
        assert_eq!(here.len(), 7);
        let names = ["a3", "New One", "New Two", "new one"];
        let profiles: Vec<Value> = names.iter().enumerate().map(|(n, name)| json!({
            "profile": { "profile_index": 1, "name": name },
            "data": { "progress": [{ "content_id": format!("tt{:07}", n + 1), "content_type": "movie", "position": 1, "duration": 2, "last_watched": 1 }] }
        })).collect();
        let backup = parse(&backup(Value::Array(profiles))).unwrap();
        let got = map(&backup, &here, &json!({}), false, "main").unwrap();
        let planned = &got.profiles;
        assert_eq!(planned.len(), 2, "matched, and one new profile that the later same-name profile joins; overflow skipped");
        assert_eq!(planned[0]["profile"].as_str(), Some("id3"));
        assert_eq!(planned[1]["profile"], Value::Null);
        assert_eq!(planned[1]["new"].as_str(), Some("New One"));
        assert_eq!(planned[1]["items"].as_array().unwrap().len(), 2, "the two New One profiles' rows are in one entry");
        assert!(got.warnings.iter().any(|w| w.contains("New Two") && w.contains('8')), "{:?}", got.warnings);
        assert_eq!(got.summary["progress"], 3, "the overflow profile's item is not counted as planned");
        assert!(got.summary["skipped"].as_u64().unwrap() >= 1);
        // A target named in the request overrides matching by name.
        let forced = map(&backup[..1], &here, &json!({ "profiles": { "a3": "id1" } }), false, "main").unwrap();
        assert_eq!(forced.profiles[0]["profile"].as_str(), Some("id1"));
    }

    #[test]
    fn newer_progress_wins_when_a_backup_carries_two_of_the_same() {
        let bytes = backup(json!([{ "profile": { "profile_index": 1, "name": "Sam" }, "data": {
            "progress": [
                { "content_id": "tt0111161", "content_type": "movie", "position": 10, "duration": 100, "last_watched": 100 },
                { "content_id": "tt0111161", "content_type": "movie", "position": 20, "duration": 100, "last_watched": 200 },
                { "content_id": "tt0111161", "content_type": "movie", "position": 15, "duration": 100, "last_watched": 150 }
            ],
            "watched": [
                { "content_id": "tt0111161", "content_type": "movie", "title": "The Shawshank Redemption", "watched_at": 50 }
            ]
        } }]));
        let read = parse(&bytes).unwrap();
        let here = [("main".to_string(), String::new())];
        let got = map(&read, &here, &json!({}), false, "main").unwrap();
        let items = got.profiles[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "the library, watched and progress rows for one film are one row");
        assert_eq!((items[0]["p"].as_i64(), items[0]["t"].as_i64()), (Some(20), Some(200)));
        assert_eq!(items[0]["watched"].as_bool(), Some(true));
        assert_eq!(items[0]["meta"]["name"].as_str(), Some("The Shawshank Redemption"));
        // Seconds in an old backup become milliseconds, never a date in 1970.
        let old = backup(json!([{ "profile": { "profile_index": 1, "name": "Sam" }, "data": {
            "progress": [{ "content_id": "tt1", "content_type": "movie", "position": 5, "duration": 50, "last_watched": 1700000000 }]
        } }]));
        let got = map(&parse(&old).unwrap(), &here, &json!({}), false, "main").unwrap();
        assert_eq!(got.profiles[0]["items"][0]["t"].as_i64(), Some(1700000000000));
    }

    #[test]
    fn watched_and_library_times_do_not_make_old_progress_newer() {
        let bytes = backup(json!([{ "profile": { "profile_index": 1, "name": "Sam" }, "data": {
            "progress": [{ "content_id": "tt0111161", "content_type": "movie", "position": 600000, "duration": 6000000, "last_watched": 1700000000000i64 }],
            "watched": [{ "content_id": "tt0111161", "content_type": "movie", "title": "The Shawshank Redemption", "watched_at": 1760000000000i64 }],
            "library": [{ "content_id": "tt0111161", "content_type": "movie", "name": "The Shawshank Redemption", "added_at": 1750000000000i64 }]
        } }]));
        let read = parse(&bytes).unwrap();
        let here = [("main".to_string(), String::new())];
        let got = map(&read, &here, &json!({}), false, "main").unwrap();
        let items = got.profiles[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["t"].as_i64(), Some(1700000000000), "progress keeps last_watched even when saved or watched later");
        assert_eq!(items[0]["p"].as_i64(), Some(600000));
        assert_eq!((items[0]["saved"].as_bool(), items[0]["watched"].as_bool()), (Some(true), Some(true)));
        // A row that never had progress still takes the library's or watched item's time.
        let bytes = backup(json!([{ "profile": { "profile_index": 1, "name": "Sam" }, "data": {
            "watched": [{ "content_id": "tt0068646", "content_type": "movie", "title": "The Godfather", "watched_at": 1760000000000i64 }],
            "library": [{ "content_id": "tt0068646", "content_type": "movie", "name": "The Godfather", "added_at": 1750000000000i64 }]
        } }]));
        let got = map(&parse(&bytes).unwrap(), &here, &json!({}), false, "main").unwrap();
        assert_eq!(got.profiles[0]["items"][0]["t"].as_i64(), Some(1760000000000));
    }

    #[test]
    fn an_empty_profile_takes_no_slot_before_one_with_history() {
        let mut here: Vec<(String, String)> = vec![("main".into(), String::new())];
        for n in 1..=6 {
            here.push((format!("id{n}"), format!("A{n}")));
        }
        assert_eq!(here.len(), 7);
        let bytes = backup(json!([
            { "profile": { "profile_index": 1, "name": "Spare" }, "data": {
                "addons": [{ "url": "https://spare.example/manifest.json", "name": "Spare add-on", "enabled": true }],
                "progress": []
            } },
            { "profile": { "profile_index": 2, "name": "Kids" }, "data": {
                "progress": [{ "content_id": "tt1", "content_type": "movie", "position": 5, "duration": 50, "last_watched": 100 }]
            } }
        ]));
        let got = map(&parse(&bytes).unwrap(), &here, &json!({}), false, "main").unwrap();
        assert_eq!(got.profiles.len(), 1, "Spare has no rows so no profile is planned; Kids still fits in the eighth slot");
        assert_eq!(got.profiles[0]["new"].as_str(), Some("Kids"));
        assert_eq!(got.summary["progress"], 1);
        assert!(got.addons.iter().any(|a| a.contains("spare.example")), "Spare's add-on is account-wide and still imported");
        assert!(!got.samples.iter().any(|s| s["what"] == "Profile" && s["name"].as_str().is_some_and(|n| n.starts_with("Spare →"))), "{:?}", got.samples);
        assert!(!got.warnings.iter().any(|w| w.contains("Kids")), "{:?}", got.warnings);
    }

    #[test]
    fn names_are_cut_to_twenty_four_like_profiles_here() {
        let existing = "The Living Room Televisi";
        assert_eq!(existing.chars().count(), 24);
        let here = [("main".to_string(), String::new()), ("p1".to_string(), existing.to_string())];
        let long_new = "A Very Long Profile Name Indeed X";
        let bytes = backup(json!([
            { "profile": { "profile_index": 1, "name": "The Living Room Television" }, "data": {
                "progress": [{ "content_id": "tt1", "content_type": "movie", "position": 1, "duration": 2, "last_watched": 1 }]
            } },
            { "profile": { "profile_index": 2, "name": long_new }, "data": {
                "progress": [{ "content_id": "tt2", "content_type": "movie", "position": 1, "duration": 2, "last_watched": 1 }]
            } }
        ]));
        let got = map(&parse(&bytes).unwrap(), &here, &json!({}), false, "main").unwrap();
        assert_eq!(got.profiles.len(), 2);
        assert_eq!(got.profiles[0]["profile"].as_str(), Some("p1"), "the longer backup name matches the stored 24-character profile");
        assert_eq!(got.profiles[1]["new"].as_str(), Some("A Very Long Profile Name"), "a new profile's planned name is cut to 24");
        assert!(got.profiles[1]["new"].as_str().unwrap().chars().count() <= 24);
    }

    #[test]
    fn the_same_backup_plans_the_same_rows_and_joined_profiles_share_one_entry() {
        let bytes = backup(json!([
            { "profile": { "profile_index": 1, "name": "Sam" }, "data": {
                "progress": [{ "content_id": "tt0111161", "content_type": "movie", "position": 100000, "duration": 6000000, "last_watched": 1700000000000i64 }],
                "watched": [{ "content_id": "tt0068646", "content_type": "movie", "title": "The Godfather", "watched_at": 1700000001000i64 }],
                "library": [{ "content_id": "tt0903747", "content_type": "series", "name": "Breaking Bad", "added_at": 1700000002000i64 }]
            } },
            { "profile": { "profile_index": 2, "name": "sam" }, "data": {
                "progress": [{ "content_id": "tt0111161", "content_type": "movie", "position": 200000, "duration": 6000000, "last_watched": 1710000000000i64 }],
                "library": [{ "content_id": "tt0903747", "content_type": "series", "name": "Breaking Bad", "poster": "https://img.example/bb.jpg", "added_at": 1700000009000i64 }]
            } }
        ]));
        let read = parse(&bytes).unwrap();
        let here = [("main".to_string(), String::new()), ("sam".to_string(), "Sam".to_string())];
        let one = map(&read, &here, &json!({}), false, "main").unwrap();
        let two = map(&read, &here, &json!({}), false, "main").unwrap();
        assert_eq!(one.profiles, two.profiles, "planning the same backup twice gives the same rows");
        assert_eq!(one.summary, two.summary);
        assert_eq!(one.warnings, two.warnings);
        assert_eq!(one.samples, two.samples);
        assert_eq!(one.profiles.len(), 1, "both backup profiles join this account's Sam");
        let items = one.profiles[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 3, "one row per title or episode even when two backup profiles both have it");
        let film = items.iter().find(|i| i["item"] == "tt0111161").unwrap();
        assert_eq!((film["p"].as_i64(), film["t"].as_i64()), (Some(200000), Some(1710000000000)), "the newer progress across joined profiles wins");
        let show = items.iter().find(|i| i["item"] == "tt0903747").unwrap();
        assert_eq!(show["meta"]["poster"].as_str(), Some("https://img.example/bb.jpg"));
        assert_eq!(show["meta"]["name"].as_str(), Some("Breaking Bad"));
        // No key appears twice among the planned rows.
        let mut keys: Vec<(bool, String, Option<(i64, i64)>)> = items.iter().map(|i| {
            let at = i["at"].as_array().map(|a| (a[0].as_i64().unwrap(), a[1].as_i64().unwrap()));
            (i["show"].as_bool().unwrap(), i["item"].as_str().unwrap().to_string(), at)
        }).collect();
        let before = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), before);
    }
}
