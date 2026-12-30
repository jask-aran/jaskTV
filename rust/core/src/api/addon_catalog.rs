//! Add-on catalog rows and local titles' metadata.
//!
//! Home and the Movies and Shows pages add each enabled catalog row as a shelf: `addon:<add-on>:<kind>:<catalog>`, with
//! cards made from the catalog's preview metadata. A card's `tmdb` is the stable local id (`ExtTitles`), so opening it
//! takes the same title and sources routes as any other title. Opening a title fills in its metadata from an add-on
//! that declares `meta` for it, then from Cinemeta by its IMDb id, and keeps the catalog's preview labels when neither
//! answers. No TMDB key or TMDB request is used here. A page's previews are stored in one batch write and capped.
//! Add-on answers, failures included, are cached by `Addons`. Catalogs that require an extra argument are skipped.
//!
//!  - GET  /api/addons: the add-ons and their catalog rows, with whether each row is on (`addonRows` setting).
//!  - POST /api/addons/rows {"addon", "kind", "catalog", "on"}: saves one row's choice in the account's settings.
//!
//! Row choices and shelf ids include the kind, because add-ons commonly use one catalog id for films and shows.
//!
//! An add-on's address can hold a key, so nothing here puts it in a shelf, a card or an error.

use super::addons::Addons;
use super::*;
use super::addons::{all_in_parallel, all_in_parallel_early, Addon, Catalog, Manifest, ManifestResource};
use super::ext_titles::{local_id, ExtTitle, ExtTitles};
use std::io::Read;

const ROWS: &str = "addonRows";
/// The most add-on shelves one page adds, and the most cards one shelf holds: an add-on's answer can be very large.
pub(super) const MOST_ROWS: usize = 24;
pub(super) const MOST_CARDS: usize = 60;
/// The most catalog rows the settings checklist lists.
const MOST_CATALOGS: usize = 200;
const CINEMETA_BASE: &str = "https://v3-cinemeta.strem.io";
/// How long Cinemeta's answer, an empty one, and a failure are each trusted, and how long one may take.
const QUICK: Duration = Duration::from_secs(4);
const KEPT: Duration = Duration::from_secs(600);
const KEPT_EMPTY: Duration = Duration::from_secs(60);
const LEFT_ALONE: Duration = Duration::from_secs(20);
const LARGEST_META: u64 = 4 << 20;
const CACHED_META: usize = 400;

/// What an add-on request for a local title names: its Stremio `kind` ("movie" or "series"), the external `id` it is
/// kept under, and for a film the single video id stream and subtitle requests use (`Some(id)`). A series has a
/// different video id for each episode, so `video` is None until an episode is named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StreamTarget {
    pub kind: String,
    pub id: String,
    pub video: Option<String>,
}

/// One catalog row in the settings checklist and its on/off choice.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub(super) struct AddonCatalog {
    pub addon: String,
    pub id: String,
    pub name: String,
    pub kind: String,
    pub on: bool,
}

fn kind_word(show: bool) -> &'static str {
    if show { "series" } else { "movie" }
}

/// The account's row choices: `{"<add-on>:<kind>:<catalog>": true|false}`. Rows not named in it are shown.
fn row_setting(link: &crate::link::Link) -> Value {
    link.synced(|s| s.settings.get(ROWS).cloned()).unwrap_or(Value::Null)
}

fn row_key(addon: &str, kind: &str, catalog: &str) -> String {
    format!("{addon}:{kind}:{catalog}")
}

/// The catalogue's public identifier: a local hash, never the add-on's own id, which can hold a configured key.
pub(super) fn catalog_id(addon: &str, kind: &str, id: &str) -> String {
    super::addons::short(&format!("catalog\0{addon}\0{kind}\0{id}"))
}

/// Whether a row is on: its opaque id first, else the old setting key that held the add-on's own id.
fn row_on(setting: &Value, addon: &str, kind: &str, public: &str, original: &str) -> bool {
    if let Some(on) = setting.get(row_key(addon, kind, public).as_str()).and_then(Value::as_bool) {
        return on;
    }
    setting.get(row_key(addon, kind, original).as_str()).and_then(Value::as_bool).unwrap_or(true)
}

/// A catalog that needs an extra argument (search, genre, lastWatched) can't be shown as a plain row.
fn needs_extra(c: &Catalog) -> bool {
    c.extra.iter().any(|e| e.get("isRequired").and_then(Value::as_bool) == Some(true))
}

/// The same bounds `ExtTitles::put` puts on an external id (ext_titles.rs `check_item`).
fn valid_item(item: &str) -> bool {
    !item.is_empty() && item.len() <= 200 && !item.chars().any(|c| c == '|' || c.is_control())
}

/// Whether an add-on's manifest declares the metadata resource for this kind and id, using a full entry's own types
/// and prefixes when it has them (as subtitle add-ons do).
fn declares_meta(m: &Manifest, kind: &str, id: &str) -> bool {
    let fits = |types: &[String], prefixes: &[String]| {
        (types.is_empty() || types.iter().any(|t| t == kind))
            && (prefixes.is_empty() || prefixes.iter().any(|p| !p.is_empty() && id.starts_with(p)))
    };
    m.resources.iter().any(|r| match r {
        ManifestResource::Short(name) => name == "meta" && fits(&m.types, &m.prefixes),
        ManifestResource::Full { name, types, prefixes } if name == "meta" => {
            let types = if types.is_empty() { &m.types } else { types };
            fits(types, prefixes)
        }
        _ => false,
    })
}

/// A card for a stored local title, using the same fields as `ExtTitles::imported`.
fn card_of(titles: &ExtTitles, show: bool, local: i64) -> Option<Value> {
    titles.card(show, local)
}

fn text_of(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn image_of(v: &Value) -> Option<String> {
    text_of(v).filter(|u| u.starts_with("http://") || u.starts_with("https://"))
}

/// A card from a catalog entry whose metadata couldn't be stored (it has no name, or is malformed). The card still
/// opens the local id, and a page load for it fails cleanly with `None` when no metadata can be fetched.
fn bare_card(show: bool, local: i64, item: &str, meta: &Value) -> Value {
    let title = text_of(&meta["name"]).unwrap_or_else(|| item.to_string());
    let overview = text_of(&meta["description"]).or_else(|| text_of(&meta["overview"]));
    let original = text_of(&meta["originalTitle"]).unwrap_or_else(|| title.clone());
    let year = meta["year"].as_i64().or_else(|| meta["year"].as_str().and_then(|y| y.trim().parse::<i64>().ok()));
    let rating = meta["imdbRating"].as_f64().or_else(|| meta["imdbRating"].as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        .or_else(|| meta["rating"].as_f64()).filter(|n| *n > 0.0 && *n <= 10.0);
    json!({
        "key": format!("{}:{local}", if show { "show" } else { "movie" }),
        "title": title, "poster": image_of(&meta["poster"]),
        "backdrop": image_of(&meta["background"]).or_else(|| image_of(&meta["backdrop"])),
        "year": year, "rating": rating, "overview": overview, "tmdb": local, "show": show,
        "genres": [], "originalLanguage": text_of(&meta["originalLanguage"]).or_else(|| text_of(&meta["language"])),
        "nsfw": meta["nsfw"] == true || meta["adult"] == true, "quality": 0, "originalTitle": original,
    })
}

/// A catalog entry's item and local id, when it names a title of this kind.
fn preview_meta(show: bool, meta: &Value) -> Option<(String, i64)> {
    if !meta.is_object() { return None; }
    let item = meta.get("id")?.as_str()?.trim();
    if !valid_item(item) { return None; }
    if let Some(t) = meta.get("type").filter(|v| !v.is_null()) {
        if t.as_str() != Some(kind_word(show)) { return None; }
    }
    Some((item.to_string(), local_id(show, item)))
}

/// One card waiting for its page's preview batch: already built, or its preview stored at this batch index.
enum Draft {
    Ready(Value),
    Batch { at: usize, local: i64, item: String, bare: Value },
}

fn catalogs_from(all: &[(String, Manifest)], setting: &Value) -> Vec<AddonCatalog> {
    let mut out = Vec::new();
    for (addon, m) in all {
        for c in &m.catalogs {
            if !matches!(c.kind.as_str(), "movie" | "series") || needs_extra(c) {
                continue;
            }
            if out.len() >= MOST_CATALOGS {
                return out;
            }
            let public = catalog_id(addon, &c.kind, &c.id);
            out.push(AddonCatalog {
                addon: addon.clone(),
                id: public.clone(),
                name: c.name.clone(),
                kind: c.kind.clone(),
                on: row_on(setting, addon, &c.kind, &public, &c.id),
            });
        }
    }
    out
}

fn row_choice(body: &Value) -> Result<(String, String, String, bool), String> {
    let part = |key: &str, most: usize, no_colon: bool| -> Option<String> {
        let text = body[key].as_str()?.trim();
        let ok = !text.is_empty() && text.len() <= most && !text.chars().any(|c| c.is_control() || (no_colon && c == ':'));
        ok.then(|| text.to_string())
    };
    let addon = part("addon", 64, true).ok_or("Choose an add-on.")?;
    let catalog = part("catalog", 200, false).ok_or("Choose a catalog.")?;
    let kind = match body["kind"].as_str() {
        Some("movie") => "movie",
        Some("series") => "series",
        _ => return Err("Choose a catalog kind.".into()),
    };
    let on = body["on"].as_bool().ok_or("Say whether the row is shown.")?;
    Ok((addon, kind.to_string(), catalog, on))
}

static ROW_EDIT: Mutex<()> = Mutex::new(());

/// Saves one choice under the lock, so two toggles at once keep each other's rows.
fn set_row_in(link: &crate::link::Link, addon: &str, kind: &str, catalog: &str, on: bool, share: impl FnOnce(&jasktv_engine::records::WireRecord)) -> Result<(), String> {
    let _one = ROW_EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = match link.synced(|s| s.settings.get(ROWS).cloned()) {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    map.insert(row_key(addon, kind, catalog), Value::Bool(on));
    link.put_and_share("st", ROWS, Value::Object(map), share)
}

fn stream_target_of(title: &ExtTitle, show: bool) -> StreamTarget {
    let id = title.item.clone();
    StreamTarget { kind: kind_word(show).to_string(), id: id.clone(), video: (!show).then_some(id) }
}

/// Cinemeta metadata kept in memory: answers, empty answers and failures alike, until their time is up.
struct CinemetaState {
    cache: Mutex<HashMap<String, (Instant, Result<Value, String>)>>,
    flights: crate::flight::Flights<Value>,
}

impl CinemetaState {
    fn new() -> Self {
        CinemetaState { cache: Mutex::new(HashMap::new()), flights: crate::flight::Flights::new() }
    }
}

static CINEMETA: std::sync::OnceLock<CinemetaState> = std::sync::OnceLock::new();

fn valid_imdb(imdb: &str) -> bool {
    let Some(rest) = imdb.strip_prefix("tt") else { return false };
    !rest.is_empty() && rest.len() <= 12 && rest.bytes().all(|b| b.is_ascii_digit())
}

fn lasts_meta(got: &Result<Value, String>) -> Duration {
    match got {
        Ok(v) if v.is_null() => KEPT_EMPTY,
        Ok(_) => KEPT,
        Err(_) => LEFT_ALONE,
    }
}

/// The cached answer for a key: `Some(None)` for a known miss or failure, `None` when nothing is kept.
fn cinemeta_read(cache: &Mutex<HashMap<String, (Instant, Result<Value, String>)>>, key: &str) -> Option<Option<Value>> {
    let mut all = cache.lock().unwrap();
    all.retain(|_, (at, got)| at.elapsed() < lasts_meta(got));
    all.get(key).map(|(_, got)| got.as_ref().ok().filter(|v| v.is_object()).cloned())
}

/// Cinemeta's answer for one IMDb id, kept ten minutes; failures and empty answers are retried after twenty seconds
/// and a minute. Concurrent asks for the same key share one fetch.
fn cinemeta_cached(state: &CinemetaState, base: &str, wait: Duration, show: bool, imdb: &str) -> Option<Value> {
    if !valid_imdb(imdb) {
        return None;
    }
    let key = format!("{}|{imdb}", kind_word(show));
    if let Some(answer) = cinemeta_read(&state.cache, &key) {
        return answer;
    }
    state.flights.get(std::path::PathBuf::from(key.as_str()), || {
        if let Some(answer) = cinemeta_read(&state.cache, &key) {
            return answer;
        }
        let got = cinemeta_get(base, show, imdb, wait);
        let answer = got.as_ref().ok().filter(|v| v.is_object()).cloned();
        let mut all = state.cache.lock().unwrap();
        all.retain(|_, (at, got)| at.elapsed() < lasts_meta(got));
        if all.len() >= CACHED_META {
            if let Some(oldest) = all.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone()) {
                all.remove(&oldest);
            }
        }
        all.insert(key.clone(), (Instant::now(), got));
        answer
    })
}

fn cinemeta_saved(show: bool, imdb: &str) -> Option<Value> {
    let state = CINEMETA.get_or_init(CinemetaState::new);
    cinemeta_cached(state, CINEMETA_BASE, QUICK, show, imdb)
}

/// GET /meta/{movie|series}/{imdb}.json from Cinemeta, one deadline for the whole exchange including redirects,
/// at most 4 MiB read. A 404 or a null `meta` is no metadata; a malformed answer or failure is an error.
fn cinemeta_get(base: &str, show: bool, imdb: &str, wait: Duration) -> Result<Value, String> {
    if !valid_imdb(imdb) {
        return Ok(Value::Null);
    }
    let away = || "Cinemeta didn’t answer.".to_string();
    let odd = || "Cinemeta’s answer wasn’t what was expected.".to_string();
    let start = format!("{}/meta/{}/{}.json", base.trim_end_matches('/'), kind_word(show), crate::search::enc(imdb));
    let until = Instant::now() + wait;
    let mut at = start;
    for _ in 0..5 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(away());
        }
        let agent = ureq::AgentBuilder::new().redirects(0).timeout_connect(left).timeout(left).user_agent("jaskTV").build();
        let reply = match agent.get(&at).timeout(left).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(404, _)) => return Ok(Value::Null),
            Err(ureq::Error::Status(code, _)) => return Err(format!("Cinemeta answered with error {code}.")),
            Err(_) => return Err(away()),
        };
        if (300..400).contains(&reply.status()) {
            let Some(to) = reply.header("Location") else { return Err(away()) };
            let current = agent.get(&at).request_url().map_err(|_| away())?;
            let next = current.as_url().join(to.trim()).map_err(|_| away())?;
            if !matches!(next.scheme(), "http" | "https") || next.host_str().is_none() || !next.username().is_empty() || next.password().is_some() {
                return Err(away());
            }
            at = next.as_str().to_string();
            continue;
        }
        if reply.status() != 200 {
            return Err(format!("Cinemeta answered with error {}.", reply.status()));
        }
        if reply.header("Content-Length").and_then(|n| n.trim().parse::<u64>().ok()).is_some_and(|n| n > LARGEST_META) {
            return Err("That title’s details from Cinemeta are too large.".into());
        }
        let mut body = Vec::new();
        reply.into_reader().take(LARGEST_META + 1).read_to_end(&mut body).map_err(|_| "Cinemeta’s answer stopped halfway.".to_string())?;
        if body.len() as u64 > LARGEST_META {
            return Err("That title’s details from Cinemeta are too large.".into());
        }
        let v: Value = serde_json::from_slice(&body).map_err(|_| odd())?;
        let Some(meta) = v.get("meta").cloned() else { return Err(odd()) };
        if meta.is_null() {
            return Ok(meta);
        }
        let named = meta["name"].as_str().is_some_and(|n| !n.trim().is_empty() && n.trim().chars().count() <= 500);
        let right_kind = meta["type"].is_null() || meta["type"].as_str() == Some(kind_word(show));
        return if meta.is_object() && named && right_kind { Ok(meta) } else { Err(odd()) };
    }
    Err(away())
}

/// Stores a valid add-on meta answer for `wanted`, if it names that same title; None when it is for another or malformed.
fn store_meta(titles: &ExtTitles, show: bool, local: i64, wanted: &str, v: &Value) -> Option<ExtTitle> {
    let meta = v.get("meta").filter(|m| m.is_object())?;
    if meta.get("id").and_then(Value::as_str).is_some_and(|id| id.trim() != wanted) {
        return None;
    }
    titles.put(show, wanted, meta.clone()).ok()?;
    titles.get(show, local)
}

impl Addons {
    /// Enabled movie or series catalog shelves, in the add-ons' order. Each card has the title's local id and stores
    /// the catalog's preview metadata; metadata already kept for that title (an import or a loaded page) is not
    /// replaced. A failed, empty or malformed catalog omits only its own row.
    pub(super) fn rows(&self, core: &Core, titles: &ExtTitles, show: bool) -> Vec<Value> {
        let setting = row_setting(&core.link);
        let all: Vec<(Addon, String, String, Manifest)> = self.manifests(core).into_iter()
            .map(|(a, m)| { let (id, name) = (a.id.clone(), a.name.clone()); (a, id, name, m) }).collect();
        let batch = self.batch();
        let deadline = batch.deadline();
        let ready_batch = batch.clone();
        let ready = move |a: &Addon, res: &str, kind: &str, id: &str, extra: &[(&str, &str)]| ready_batch.resource_cached(a, res, kind, id, extra);
        let ask = move |a: &Addon, res: &str, kind: &str, id: &str, extra: &[(&str, &str)]| batch.resource(a, res, kind, id, extra, deadline);
        self.rows_from_ready(all, &setting, show, titles, ready, ask)
    }

    fn rows_from<T: Clone + Send + Sync + 'static>(
        &self,
        all: Vec<(T, String, String, Manifest)>,
        setting: &Value,
        show: bool,
        titles: &ExtTitles,
        ask: impl Fn(&T, &str, &str, &str, &[(&str, &str)]) -> Result<Value, String> + Send + Sync + 'static,
    ) -> Vec<Value> {
        self.rows_from_ready(all, setting, show, titles, |_, _, _, _, _| None, ask)
    }

    fn rows_from_ready<T: Clone + Send + Sync + 'static>(
        &self,
        all: Vec<(T, String, String, Manifest)>,
        setting: &Value,
        show: bool,
        titles: &ExtTitles,
        ready: impl Fn(&T, &str, &str, &str, &[(&str, &str)]) -> Option<Result<Value, String>>,
        ask: impl Fn(&T, &str, &str, &str, &[(&str, &str)]) -> Result<Value, String> + Send + Sync + 'static,
    ) -> Vec<Value> {
        let kind = kind_word(show);
        let mut jobs: Vec<(&T, &str, &str, &str, &str, &str)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (item, addon_id, addon_name, manifest) in &all {
            for c in &manifest.catalogs {
                if jobs.len() >= MOST_ROWS {
                    break;
                }
                let public = catalog_id(addon_id, &c.kind, &c.id);
                if c.kind != kind || needs_extra(c) || !row_on(setting, addon_id, &c.kind, &public, &c.id) {
                    continue;
                }
                if !seen.insert(format!("{addon_id}:{kind}:{public}")) {
                    continue;
                }
                jobs.push((item, addon_id.as_str(), addon_name.as_str(), c.id.as_str(), public.as_str(), c.name.as_str()));
            }
            if jobs.len() >= MOST_ROWS {
                break;
            }
        }
        if jobs.is_empty() {
            return Vec::new();
        }
        let mut answers: Vec<Option<Result<Value, String>>> = jobs.iter().map(|_| None).collect();
        let mut waiting: Vec<usize> = Vec::new();
        for (i, job) in jobs.iter().enumerate() {
            let (item, _, _, original, _, _) = *job;
            match ready(item, "catalog", kind, original, &[]) {
                Some(got) => answers[i] = Some(got),
                None => waiting.push(i),
            }
        }
        if !waiting.is_empty() {
            let work: Vec<(T, String)> = waiting.iter().map(|&i| {
                let (item, _, _, original, _, _) = jobs[i];
                (item.clone(), original.to_string())
            }).collect();
            let got = all_in_parallel(&work, move |job: &(T, String)| ask(&job.0, "catalog", kind, &job.1, &[]));
            for (i, got) in waiting.into_iter().zip(got) {
                answers[i] = Some(got);
            }
        }
        let answers: Vec<Result<Value, String>> = answers.into_iter().map(|a| a.expect("each catalog asked or ready")).collect();
        struct Row { addon_id: String, addon_name: String, catalog_id: String, catalog_name: String, drafts: Vec<Draft> }
        let mut rows: Vec<Row> = Vec::new();
        let mut batch: Vec<(bool, String, Value)> = Vec::new();
        for ((_, addon_id, addon_name, _, catalog_id, catalog_name), answer) in jobs.into_iter().zip(answers) {
            let Ok(v) = answer else { continue };
            if v.is_null() {
                continue;
            }
            let Some(metas) = v["metas"].as_array() else { continue };
            let mut drafts: Vec<Draft> = Vec::new();
            let mut seen_cards: HashSet<i64> = HashSet::new();
            for meta in metas {
                if drafts.len() >= MOST_CARDS {
                    break;
                }
                let Some((item, local)) = preview_meta(show, meta) else { continue };
                match titles.matches_title(show, local, &item) {
                    Some(true) => {
                        if let Some(card) = card_of(titles, show, local) {
                            if seen_cards.insert(local) { drafts.push(Draft::Ready(card)); }
                        }
                        continue;
                    }
                    Some(false) => continue,
                    None => {}
                }
                if !seen_cards.insert(local) { continue; }
                let at = batch.len();
                let bare = bare_card(show, local, &item, meta);
                batch.push((show, item.clone(), meta.clone()));
                drafts.push(Draft::Batch { at, local, item, bare });
            }
            if drafts.is_empty() {
                continue;
            }
            rows.push(Row {
                addon_id: addon_id.to_string(), addon_name: addon_name.to_string(),
                catalog_id: catalog_id.to_string(), catalog_name: catalog_name.to_string(), drafts,
            });
        }
        let results = titles.put_previews(batch);
        let mut out = Vec::new();
        for row in rows {
            let Row { addon_id, addon_name, catalog_id, catalog_name, drafts } = row;
            let mut items: Vec<Value> = Vec::new();
            for draft in drafts {
                let card = match draft {
                    Draft::Ready(card) => Some(card),
                    Draft::Batch { at, local, item, bare } => {
                        if results.get(at).is_some_and(|r| r.is_ok()) {
                            card_of(titles, show, local).or(Some(bare))
                        } else {
                            match titles.matches_title(show, local, &item) {
                                Some(true) => card_of(titles, show, local),
                                Some(false) => None,
                                None => Some(bare),
                            }
                        }
                    }
                };
                if let Some(card) = card { items.push(card); }
            }
            if items.is_empty() {
                continue;
            }
            out.push(json!({
                "id": format!("addon:{addon_id}:{kind}:{catalog_id}"),
                "title": format!("{addon_name} · {catalog_name}"),
                "style": "posters",
                "items": items,
            }));
        }
        out
    }

    /// Every movie or series catalog the add-ons declare, in add-on order, with whether Home shows it.
    pub(super) fn catalogs(&self, core: &Core) -> Vec<AddonCatalog> {
        let setting = row_setting(&core.link);
        let all: Vec<(String, Manifest)> = self.manifests(core).into_iter().map(|(a, m)| (a.id, m)).collect();
        catalogs_from(&all, &setting)
    }

    /// Saves one row's on/off choice in the account's "addonRows" setting and shares that record.
    pub(super) fn set_row(&self, core: &Core, body: &Value) -> Result<(), String> {
        let (addon, kind, catalog, on) = row_choice(body)?;
        set_row_in(&core.link, &addon, &kind, &catalog, on, |r| core.lan.share(r))
    }

    /// Resolves a local title's metadata for its page: an add-on's `meta` first, then Cinemeta by IMDb id, then what
    /// the catalog preview or import stored. Nothing is asked for an id not in the registry, and TMDB is never asked.
    pub(super) fn load_title(&self, core: &Core, titles: &ExtTitles, show: bool, local: i64) -> Option<ExtTitle> {
        let all = self.manifests(core);
        let batch = self.batch();
        let deadline = batch.deadline();
        let ready_batch = batch.clone();
        let ready = move |a: &Addon, kind: &str, id: &str| ready_batch.resource_cached(a, "meta", kind, id, &[]);
        let ask = move |a: &Addon, kind: &str, id: &str| batch.resource(a, "meta", kind, id, &[], deadline);
        self.load_title_from_ready(titles, show, local, &all, ready, ask, |show, imdb| cinemeta_saved(show, imdb))
    }

    fn load_title_from<T: Clone + Send + Sync + 'static>(
        &self,
        titles: &ExtTitles,
        show: bool,
        local: i64,
        all: &[(T, Manifest)],
        ask: impl Fn(&T, &str, &str) -> Result<Value, String> + Send + Sync + 'static,
        cinemeta: impl Fn(bool, &str) -> Option<Value>,
    ) -> Option<ExtTitle> {
        self.load_title_from_ready(titles, show, local, all, |_, _, _| None, ask, cinemeta)
    }

    fn load_title_from_ready<T: Clone + Send + Sync + 'static>(
        &self,
        titles: &ExtTitles,
        show: bool,
        local: i64,
        all: &[(T, Manifest)],
        ready: impl Fn(&T, &str, &str) -> Option<Result<Value, String>>,
        ask: impl Fn(&T, &str, &str) -> Result<Value, String> + Send + Sync + 'static,
        cinemeta: impl Fn(bool, &str) -> Option<Value>,
    ) -> Option<ExtTitle> {
        let known = titles.get(show, local)?;
        let kind = kind_word(show);
        let wanted = known.item.as_str();
        let jobs: Vec<T> = all.iter().filter(|entry| declares_meta(&entry.1, kind, wanted)).map(|entry| entry.0.clone()).collect();
        if !jobs.is_empty() {
            let mut misses: Vec<T> = Vec::new();
            let mut loaded: Option<ExtTitle> = None;
            for item in &jobs {
                match ready(item, kind, wanted) {
                    Some(Ok(v)) => {
                        if let Some(found) = store_meta(titles, show, local, wanted, &v) {
                            loaded = Some(found);
                            break;
                        }
                    }
                    Some(Err(_)) => {}
                    None => misses.push(item.clone()),
                }
            }
            if loaded.is_none() && !misses.is_empty() {
                let wanted_owned = wanted.to_string();
                let ask = Arc::new(ask);
                all_in_parallel_early(&misses, move |item| ask(item, kind, &wanted_owned), |_, answer| {
                    if let Ok(v) = answer {
                        if let Some(found) = store_meta(titles, show, local, wanted, &v) {
                            loaded = Some(found);
                            return false;
                        }
                    }
                    true
                });
            }
            if loaded.is_some() {
                return loaded;
            }
        }
        if let Some(imdb) = known.imdb.as_deref() {
            if let Some(meta) = cinemeta(show, imdb) {
                if meta.is_object() && titles.put(show, &known.item, meta).is_ok() {
                    if let Some(found) = titles.get(show, local) {
                        return Some(found);
                    }
                }
            }
        }
        // A preview that was opened becomes a title in its own file, so pruning previews can't empty its page later.
        if titles.put(show, &known.item, known.meta.clone()).is_ok() {
            if let Some(found) = titles.get(show, local) {
                return Some(found);
            }
        }
        Some(known)
    }

    /// Where an add-on asks about this local title: its kind, external id and (for a film) video id. Metadata is
    /// loaded first so a custom id gets its add-on's or Cinemeta's labels.
    pub(super) fn stream_target(&self, core: &Core, titles: &ExtTitles, show: bool, local: i64) -> Option<StreamTarget> {
        let title = self.load_title(core, titles, show, local)?;
        Some(stream_target_of(&title, show))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::addons::Catalog;
    use crate::link::Link;
    use std::sync::{Arc, Mutex};

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("jasktv-addon-catalog-{name}-{}-{}", std::process::id(), crate::link::now_ms()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn manifest(catalogs: Vec<Catalog>, resources: Vec<ManifestResource>, types: &[&str], prefixes: &[&str]) -> Manifest {
        Manifest {
            name: "Any".into(),
            resources,
            catalogs,
            types: types.iter().map(|s| s.to_string()).collect(),
            prefixes: prefixes.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn catalog(kind: &str, id: &str, name: &str) -> Catalog {
        Catalog { kind: kind.into(), id: id.into(), name: name.into(), extra: Vec::new() }
    }

    fn meta(id: &str, kind: &str, name: &str) -> Value {
        json!({
            "id": id, "type": kind, "name": name,
            "poster": format!("https://img.example/{id}.jpg"), "description": "About it",
            "releaseInfo": "2020", "imdbRating": "7.5", "genres": ["Drama"],
        })
    }

    fn serve(reply: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let reply = Arc::new(reply);
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let url = r.url().to_string();
                log.lock().unwrap().push(url.clone());
                let reply = reply.clone();
                std::thread::spawn(move || {
                    let (status, body) = reply(&url);
                    let _ = r.respond(tiny_http::Response::from_string(body).with_status_code(status));
                });
            }
        });
        (base, asked)
    }

    #[test]
    fn rows_show_only_enabled_movie_and_series_catalogs() {
        let d = dir("enabled");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let a = manifest(vec![catalog("movie", "top", "Top films"), catalog("movie", "off", "Hidden"), catalog("series", "shows", "Shows"), catalog("other", "x", "Other")],
            vec![ManifestResource::Short("catalog".into())], &["movie", "series"], &[]);
        let b = manifest(vec![catalog("series", "drama", "Drama")], vec![ManifestResource::Short("catalog".into())], &["series"], &[]);
        let all = vec![
            ("a".to_string(), "a".to_string(), "Alpha".to_string(), a),
            ("b".to_string(), "b".to_string(), "Beta".to_string(), b),
        ];
        let setting = json!({ "a:movie:off": false, "b:series:drama": true });
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        let ask = move |who: &String, res: &str, kind: &str, id: &str, _extra: &[(&str, &str)]| -> Result<Value, String> {
            log.lock().unwrap().push(format!("{who}|{res}|{kind}|{id}"));
            Ok(json!({ "metas": [meta(&format!("{who}:{id}"), kind, "A Title")] }))
        };
        let movies = addons.rows_from(all.clone(), &setting, false, &titles, ask.clone());
        let top = catalog_id("a", "movie", "top");
        assert_eq!(movies.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), [format!("addon:a:movie:{top}")], "a movie row is only a movie catalog that is on");
        assert_eq!((movies[0]["title"].as_str(), movies[0]["style"].as_str()), (Some("Alpha · Top films"), Some("posters")));
        assert_eq!(*asked.lock().unwrap(), ["a|catalog|movie|top"]);
        let shows = addons.rows_from(all.clone(), &setting, true, &titles, ask);
        let shows_id = catalog_id("a", "series", "shows");
        let drama = catalog_id("b", "series", "drama");
        assert_eq!(shows.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), [format!("addon:a:series:{shows_id}"), format!("addon:b:series:{drama}")]);
        assert_eq!(shows.iter().map(|r| r["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Alpha · Shows", "Beta · Drama"]);
        let asked = asked.lock().unwrap().clone();
        assert!(asked.contains(&"a|catalog|series|shows".to_string()) && asked.contains(&"b|catalog|series|drama".to_string()));
        assert!(!asked.iter().any(|a| a.contains("|other|") || a.contains("|x") || a.contains(":off")), "the other kind and disabled rows were never asked: {asked:?}");
        let cats: Vec<(String, Manifest)> = all.iter().map(|(_, id, _, m)| (id.clone(), m.clone())).collect();
        let list = catalogs_from(&cats, &setting);
        let off = catalog_id("a", "movie", "off");
        assert_eq!(list.iter().map(|c| (c.addon.as_str(), c.id.as_str(), c.kind.as_str(), c.on)).collect::<Vec<_>>(),
            [("a", top.as_str(), "movie", true), ("a", off.as_str(), "movie", false), ("a", shows_id.as_str(), "series", true), ("b", drama.as_str(), "series", true)]);
        assert_eq!(serde_json::to_value(&list[0]).unwrap(), json!({ "addon": "a", "id": top, "name": "Top films", "kind": "movie", "on": true }));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rows_keep_addon_order_and_prune_oversized_answers() {
        let d = dir("order");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let mut metas = vec![
            json!({ "name": "No id" }), json!({ "id": "", "name": "Empty" }), json!({ "id": "x".repeat(201), "name": "Long" }),
            json!({ "id": "bad:type", "type": "series", "name": "Wrong kind" }), Value::Null,
        ];
        for i in 0..MOST_CARDS + 25 {
            metas.push(meta(&format!("tt{i:05}"), "movie", &format!("Film {i}")));
        }
        let first = manifest(vec![catalog("movie", "top", "Top")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let second = manifest(vec![catalog("movie", "two", "Two")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let all = vec![
            ("first".to_string(), "first".to_string(), "First".to_string(), first),
            ("second".to_string(), "second".to_string(), "Second".to_string(), second),
        ];
        let metas = Arc::new(metas);
        let ask = move |who: &String, _: &str, _kind: &str, _: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            if who == "first" {
                std::thread::sleep(Duration::from_millis(60));
                Ok(json!({ "metas": metas.as_ref().clone() }))
            } else {
                Ok(json!({ "metas": [meta("tt99999", "movie", "Second Film")] }))
            }
        };
        let movies = addons.rows_from(vec![all[0].clone()], &Value::Null, false, &titles, ask.clone());
        assert_eq!(movies.len(), 1);
        let items = movies[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), MOST_CARDS, "an oversized catalog is cut to the limit");
        assert_eq!(items[0]["title"].as_str(), Some("Film 0"));
        let last = format!("Film {}", MOST_CARDS - 1);
        assert_eq!(items[MOST_CARDS - 1]["title"].as_str(), Some(last.as_str()));
        let local = local_id(false, "tt00000");
        assert_eq!(items[0]["tmdb"].as_i64(), Some(local));
        assert_eq!((items[0]["poster"].as_str(), items[0]["year"].as_i64(), items[0]["rating"].as_f64(), items[0]["overview"].as_str()),
            (Some("https://img.example/tt00000.jpg"), Some(2020), Some(7.5), Some("About it")));
        assert_eq!(items[0]["genres"], json!(["Drama"]));
        assert_eq!(titles.get(false, local).unwrap().item.as_str(), "tt00000", "the preview metadata is stored for the page");
        assert!(!items.iter().any(|c| c["title"] == "Wrong kind" || c["title"] == "Long" || c["title"] == "Empty"));
        // The slow add-on's row stays first, and reversing the add-ons reverses the rows.
        let both = addons.rows_from(all.clone(), &Value::Null, false, &titles, ask.clone());
        let first_id = format!("addon:first:movie:{}", catalog_id("first", "movie", "top"));
        let second_id = format!("addon:second:movie:{}", catalog_id("second", "movie", "two"));
        assert_eq!(both.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), [first_id.clone(), second_id.clone()]);
        assert_eq!(both[1]["items"][0]["title"], "Second Film");
        let mut reversed = all.clone();
        reversed.reverse();
        let movies = addons.rows_from(reversed, &Value::Null, false, &titles, ask);
        assert_eq!(movies.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), [second_id, first_id]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn custom_non_tt_ids_work_in_rows_and_stream_targets() {
        let d = dir("custom");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let cat = manifest(vec![catalog("movie", "custom", "Custom picks")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let preview = json!({ "id": "custom:film", "type": "movie", "name": "Custom Film", "poster": "https://img.example/c.jpg" });
        let shown_card = preview.clone();
        let rows = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), cat)], &Value::Null, false, &titles,
            move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(json!({ "metas": [shown_card.clone()] })));
        let local = local_id(false, "custom:film");
        assert_eq!((rows[0]["items"][0]["tmdb"].as_i64(), rows[0]["items"][0]["title"].as_str()), (Some(local), Some("Custom Film")));
        assert_eq!(titles.get(false, local).unwrap().item.as_str(), "custom:film");

        let m = manifest(vec![], vec![ManifestResource::Full { name: "meta".into(), types: vec!["movie".into()], prefixes: vec!["custom:".into()] }], &["movie"], &[]);
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let ask_meta = move |_: &String, kind: &str, id: &str| -> Result<Value, String> {
            log.lock().unwrap().push(format!("{kind}|{id}"));
            Ok(json!({ "meta": { "id": id, "type": kind, "name": "Custom Film Loaded", "description": "Loaded." } }))
        };
        let loaded = addons.load_title_from(&titles, false, local, &[("a".to_string(), m)], ask_meta, |_, _| panic!("Cinemeta asked though the add-on had meta")).unwrap();
        assert_eq!((loaded.item.as_str(), loaded.meta["name"].as_str()), ("custom:film", Some("Custom Film Loaded")));
        assert_eq!(titles.details(false, local).unwrap()["title"], "Custom Film Loaded");
        assert_eq!(*seen.lock().unwrap(), ["movie|custom:film"]);
        assert_eq!(stream_target_of(&loaded, false), StreamTarget { kind: "movie".into(), id: "custom:film".into(), video: Some("custom:film".into()) });

        let show_local = titles.put(true, "custom:show", json!({ "id": "custom:show", "type": "series", "name": "Custom Show" })).unwrap();
        let sm = manifest(vec![], vec![ManifestResource::Full { name: "meta".into(), types: vec!["series".into()], prefixes: vec!["custom:".into()] }], &["series"], &[]);
        let shown = addons.load_title_from(&titles, true, show_local, &[("s".to_string(), sm)], |_: &String, kind: &str, id: &str| {
            assert_eq!((kind, id), ("series", "custom:show"));
            Ok(json!({ "meta": { "id": id, "type": kind, "name": "Custom Show Loaded" } }))
        }, |_, _| panic!("Cinemeta asked")).unwrap();
        let target = stream_target_of(&shown, true);
        assert_eq!((target.kind.as_str(), target.id.as_str(), target.video), ("series", "custom:show", None));

        // A meta add-on that takes only tt ids is not asked for a custom id.
        let tt_only = manifest(vec![], vec![ManifestResource::Full { name: "meta".into(), types: vec!["movie".into()], prefixes: vec!["tt".into()] }], &["movie"], &[]);
        let kept = addons.load_title_from(&titles, false, local, &[("t".to_string(), tt_only)],
            |_: &String, _: &str, _: &str| panic!("asked an add-on whose prefixes don’t fit"), |_, _| None).unwrap();
        assert_eq!(kept.meta["name"], "Custom Film Loaded");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_meta_still_makes_a_preview_card_and_loads_to_none() {
        let d = dir("bare");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let bare = json!({ "id": "custom:bare", "type": "movie" });
        let cat = manifest(vec![catalog("movie", "list", "List")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let bare_card = bare.clone();
        let rows = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), cat)], &Value::Null, false, &titles,
            move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(json!({ "metas": [bare_card.clone()] })));
        assert_eq!(rows.len(), 1);
        let card = &rows[0]["items"][0];
        let local = local_id(false, "custom:bare");
        assert_eq!((card["tmdb"].as_i64(), card["title"].as_str()), (Some(local), Some("custom:bare")));
        assert!(titles.get(false, local).is_none(), "the entry without a name isn't stored as metadata");
        let m = manifest(vec![], vec![ManifestResource::Short("meta".into())], &["movie"], &[]);
        let loaded = addons.load_title_from(&titles, false, local, &[("a".to_string(), m)],
            |_: &String, _: &str, _: &str| panic!("asked meta for an id with no registry entry"),
            |_, _| panic!("asked Cinemeta for an id with no registry entry"));
        assert!(loaded.is_none(), "a page with no metadata fails cleanly");

        // With only a stored preview, no add-on and no Cinemeta, the page still gets the preview fields.
        let local2 = titles.put(false, "tt77", json!({ "id": "tt77", "type": "movie", "name": "Preview Film", "poster": "https://img.example/p.jpg" })).unwrap();
        let no_addons: Vec<(String, Manifest)> = Vec::new();
        let loaded2 = addons.load_title_from(&titles, false, local2, &no_addons, |_: &String, _: &str, _: &str| Ok(Value::Null), |_, _| None).unwrap();
        assert_eq!(loaded2.meta["name"], "Preview Film");
        let page = titles.details(false, local2).unwrap();
        assert_eq!((page["title"].as_str(), page["poster"].as_str()), (Some("Preview Film"), Some("https://img.example/p.jpg")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn titles_load_from_addon_meta_then_cinemeta_without_tmdb() {
        let d = dir("load");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let m = manifest(vec![], vec![ManifestResource::Full { name: "meta".into(), types: vec!["movie".into()], prefixes: vec!["tt".into()] }], &["movie"], &["tt"]);
        let local = titles.put(false, "tt100", json!({ "id": "tt100", "type": "movie", "name": "Preview" })).unwrap();
        let got = addons.load_title_from(&titles, false, local, &[("a".to_string(), m.clone())],
            |_: &String, kind: &str, id: &str| { assert_eq!((kind, id), ("movie", "tt100")); Ok(json!({ "meta": { "id": id, "type": kind, "name": "From Add-on" } })) },
            |_, _| panic!("Cinemeta asked after the add-on answered")).unwrap();
        assert_eq!(got.meta["name"], "From Add-on");

        let local2 = titles.put(false, "tt200", json!({ "id": "tt200", "type": "movie", "name": "Preview Two" })).unwrap();
        let no_addons: Vec<(String, Manifest)> = Vec::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let got2 = addons.load_title_from(&titles, false, local2, &no_addons, |_: &String, _: &str, _: &str| panic!("no add-on declares meta"),
            |show, imdb| {
                log.lock().unwrap().push(format!("{show}|{imdb}"));
                Some(json!({ "id": "tt200", "type": "movie", "name": "From Cinemeta", "poster": "https://img.example/cm.jpg" }))
            }).unwrap();
        assert_eq!((got2.meta["name"].as_str(), got2.meta["poster"].as_str()), (Some("From Cinemeta"), Some("https://img.example/cm.jpg")));
        assert_eq!(*seen.lock().unwrap(), ["false|tt200"]);
        assert_eq!(titles.details(false, local2).unwrap()["title"], "From Cinemeta");

        // A failed add-on meta falls through to Cinemeta; a bad answer doesn't replace the stored preview.
        let local3 = titles.put(false, "tt300", json!({ "id": "tt300", "type": "movie", "name": "Preview Three" })).unwrap();
        let got3 = addons.load_title_from(&titles, false, local3, &[("a".to_string(), m)],
            |_: &String, _: &str, _: &str| Err("it didn’t answer".into()),
            |show, imdb| { assert_eq!((show, imdb), (false, "tt300")); Some(json!({ "id": "tt300", "type": "movie", "name": "Cinemeta Three" })) }).unwrap();
        assert_eq!(got3.meta["name"], "Cinemeta Three");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn malformed_empty_or_failed_catalogs_drop_only_their_row() {
        let d = dir("partial");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let m = |id: &str| manifest(vec![catalog("movie", id, id)], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let all = vec![
            ("good".to_string(), "good".to_string(), "Good".to_string(), m("ok")),
            ("empty".to_string(), "empty".to_string(), "Empty".to_string(), m("empty")),
            ("gone".to_string(), "gone".to_string(), "Gone".to_string(), m("gone")),
            ("bad".to_string(), "bad".to_string(), "Bad".to_string(), m("bad")),
            ("error".to_string(), "error".to_string(), "Error".to_string(), m("error")),
        ];
        let ask = |who: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| -> Result<Value, String> { match who.as_str() {
            "good" => Ok(json!({ "metas": [meta("tt1", "movie", "Good Film")] })),
            "empty" => Ok(json!({ "metas": [] })),
            "gone" => Ok(Value::Null),
            "bad" => Ok(json!({ "metas": "not a list" })),
            "error" => Err("it answered with error 500".into()),
            _ => unreachable!(),
        } };
        let rows = addons.rows_from(all, &Value::Null, false, &titles, ask);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], format!("addon:good:movie:{}", catalog_id("good", "movie", "ok")));
        assert_eq!(rows[0]["items"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn row_choices_are_read_and_written_in_the_account_setting() {
        let d = dir("rows-setting");
        let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        set_row_in(&link, "a", "movie", "top", false, |_| {}).unwrap();
        assert_eq!(row_setting(&link), json!({ "a:movie:top": false }));
        set_row_in(&link, "a", "movie", "more", true, |_| {}).unwrap();
        set_row_in(&link, "a", "movie", "off", false, |_| {}).unwrap();
        assert_eq!(row_setting(&link), json!({ "a:movie:top": false, "a:movie:more": true, "a:movie:off": false }));
        set_row_in(&link, "a", "movie", "top", true, |_| {}).unwrap();
        let setting = row_setting(&link);
        assert_eq!(setting, json!({ "a:movie:top": true, "a:movie:more": true, "a:movie:off": false }));
        let m = manifest(vec![catalog("movie", "top", "Top"), catalog("movie", "more", "More"), catalog("movie", "off", "Off")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let rows = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), m)], &setting, false, &titles,
            |_: &String, _: &str, _: &str, id: &str, _: &[(&str, &str)]| Ok(json!({ "metas": [meta(&format!("tt{id}"), "movie", id)] })));
        let top = catalog_id("a", "movie", "top");
        let more = catalog_id("a", "movie", "more");
        assert_eq!(rows.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), [format!("addon:a:movie:{top}"), format!("addon:a:movie:{more}")]);
        for (body, want) in [
            (json!({ "catalog": "top", "kind": "movie", "on": true }), "Choose an add-on."),
            (json!({ "addon": "a", "kind": "movie", "on": true }), "Choose a catalog."),
            (json!({ "addon": "a", "kind": "movie", "catalog": "top" }), "Say whether the row is shown."),
            (json!({ "addon": "a", "catalog": "top", "on": true }), "Choose a catalog kind."),
            (json!({ "addon": "a", "kind": "other", "catalog": "top", "on": true }), "Choose a catalog kind."),
            (json!({ "addon": "a:b", "kind": "movie", "catalog": "top", "on": true }), "Choose an add-on."),
            (json!({ "addon": "secret-token", "kind": "movie", "catalog": "c".repeat(300), "on": true }), "Choose a catalog."),
        ] {
            let why = row_choice(&body).unwrap_err();
            assert_eq!(why, want);
            assert!(!why.contains("secret"), "{why}");
        }
        let (addon, kind, catalog, on) = row_choice(&json!({ "addon": "a", "kind": "series", "catalog": "top", "on": false })).unwrap();
        assert_eq!((addon.as_str(), kind.as_str(), catalog.as_str(), on), ("a", "series", "top", false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn row_choices_and_shelf_ids_include_the_catalog_kind() {
        let d = dir("kinds");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
        let both = manifest(vec![catalog("movie", "top", "Top films"), catalog("series", "top", "Top shows")], vec![ManifestResource::Short("catalog".into())], &["movie", "series"], &[]);
        let all = vec![("a".to_string(), "a".to_string(), "A".to_string(), both.clone())];
        let ask = |_: &String, _: &str, kind: &str, id: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            Ok(json!({ "metas": [meta(&format!("{kind}:{id}"), kind, &format!("{kind} {id}"))] }))
        };
        let movies = addons.rows_from(all.clone(), &Value::Null, false, &titles, ask.clone());
        let shows = addons.rows_from(all.clone(), &Value::Null, true, &titles, ask);
        assert_eq!(movies[0]["id"], format!("addon:a:movie:{}", catalog_id("a", "movie", "top")));
        assert_eq!(shows[0]["id"], format!("addon:a:series:{}", catalog_id("a", "series", "top")));
        assert_ne!(movies[0]["id"], shows[0]["id"], "one catalog id for both kinds gets two distinct shelves");

        // Turning off the film row leaves the series row on, in the setting and in the checklist.
        set_row_in(&link, "a", "movie", "top", false, |_| {}).unwrap();
        let setting = row_setting(&link);
        assert_eq!(setting, json!({ "a:movie:top": false }));
        let cats: Vec<(String, Manifest)> = vec![("a".into(), both.clone())];
        let list = catalogs_from(&cats, &setting);
        let movie_top = catalog_id("a", "movie", "top");
        let series_top = catalog_id("a", "series", "top");
        assert_eq!(list.iter().map(|c| (c.kind.as_str(), c.id.as_str(), c.on)).collect::<Vec<_>>(),
            [("movie", movie_top.as_str(), false), ("series", series_top.as_str(), true)]);
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        let ask_log = move |_: &String, _: &str, kind: &str, id: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            log.lock().unwrap().push(format!("{kind}:{id}"));
            Ok(json!({ "metas": [meta(&format!("{kind}:{id}"), kind, "A Title")] }))
        };
        assert!(addons.rows_from(all.clone(), &setting, false, &titles, ask_log.clone()).is_empty());
        let shows = addons.rows_from(all.clone(), &setting, true, &titles, ask_log);
        assert_eq!(shows.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), [format!("addon:a:series:{series_top}")]);
        assert_eq!(*asked.lock().unwrap(), ["series:top"], "the film row's off choice never silences the series row");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn catalogs_that_need_an_extra_are_skipped_in_rows_and_the_checklist() {
        let d = dir("required-extra");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let search = Catalog { kind: "movie".into(), id: "search".into(), name: "Search".into(), extra: vec![json!({ "name": "search", "isRequired": true })] };
        let genre = Catalog { kind: "movie".into(), id: "genre".into(), name: "Genre".into(), extra: vec![json!({ "name": "genre", "options": ["Drama"] })] };
        let top = catalog("movie", "top", "Top");
        let m = manifest(vec![search, genre, top], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let cats: Vec<(String, Manifest)> = vec![("a".into(), m.clone())];
        let list = catalogs_from(&cats, &Value::Null);
        assert_eq!(list.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), [catalog_id("a", "movie", "genre"), catalog_id("a", "movie", "top")], "the search-only catalog is not offered in the checklist");
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        let ask = move |_: &String, _: &str, _: &str, id: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            log.lock().unwrap().push(id.to_string());
            Ok(json!({ "metas": [meta(&format!("tt{id}"), "movie", id)] }))
        };
        let rows = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), m)], &Value::Null, false, &titles, ask);
        assert_eq!(rows.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(),
            [format!("addon:a:movie:{}", catalog_id("a", "movie", "genre")), format!("addon:a:movie:{}", catalog_id("a", "movie", "top"))]);
        // They're asked side by side, in no order.
        let mut seen = asked.lock().unwrap().clone();
        seen.sort();
        assert_eq!(seen, ["genre", "top"], "the search-only catalog is never asked");

        // Twenty-four search-only catalogs don't take the row slots from a real one after them.
        let mut many: Vec<Catalog> = (0..MOST_ROWS).map(|i| Catalog {
            kind: "movie".into(), id: format!("search{i}"), name: "Search".into(),
            extra: vec![json!({ "name": "search", "isRequired": true })],
        }).collect();
        many.push(catalog("movie", "real", "Real"));
        let m = manifest(many, vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        let ask = move |_: &String, _: &str, _: &str, id: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            log.lock().unwrap().push(id.to_string());
            Ok(json!({ "metas": [meta(&format!("tt{id}"), "movie", id)] }))
        };
        let rows = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), m)], &Value::Null, false, &titles, ask);
        assert_eq!(rows.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), [format!("addon:a:movie:{}", catalog_id("a", "movie", "real"))]);
        assert_eq!(*asked.lock().unwrap(), ["real"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn catalog_previews_are_stored_in_one_batch_and_pruned_past_the_cap() {
        let d = dir("previews");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let m = manifest(vec![catalog("movie", "one", "One"), catalog("movie", "two", "Two")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let ask = |_: &String, _: &str, _: &str, id: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            let metas: Vec<Value> = (0..30).map(|i| meta(&format!("{id}-{i}"), "movie", &format!("Film {id} {i}"))).collect();
            Ok(json!({ "metas": metas }))
        };
        let rows = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), m)], &Value::Null, false, &titles, ask.clone());
        assert_eq!(rows.len(), 2);
        let per_title = d.join("ext-titles");
        assert!(!per_title.exists() || std::fs::read_dir(&per_title).unwrap().next().is_none(), "previews must not write one file per card");
        assert!(d.join("ext-previews.json").exists(), "the page's previews are written together");
        let local = local_id(false, "one-0");
        assert_eq!(titles.get(false, local).unwrap().item.as_str(), "one-0");
        let again = ExtTitles::at(&d);
        assert_eq!(again.get(false, local).unwrap().meta["name"], "Film one 0", "the batch loads again");
        let before = std::fs::metadata(d.join("ext-previews.json")).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let same = manifest(vec![catalog("movie", "one", "One"), catalog("movie", "two", "Two")],
            vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let rows2 = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), same)], &Value::Null, false, &again, ask);
        assert_eq!(rows2.len(), 2);
        assert_eq!(std::fs::metadata(d.join("ext-previews.json")).unwrap().modified().unwrap(), before, "an unchanged page does not rewrite the preview file");

        // A saved or imported row and an opened page survive pruning; old untouched previews don't.
        let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
        link.put_record("xp", "p:main|ext|movie|saved-one|", json!({ "p": 0, "d": 0, "t": 1, "saved": true, "watched": false, "meta": meta("saved-one", "movie", "Saved") })).unwrap();
        link.put_record("xp", "p:main|ext|movie|imported-one|", json!({ "p": 1000, "d": 2000, "t": 2, "saved": false, "watched": false, "meta": meta("imported-one", "movie", "Imported") })).unwrap();
        let opened = titles.put(false, "opened-one", meta("opened-one", "movie", "Opened")).unwrap();
        let mut old = vec![
            (false, "saved-one".to_string(), meta("saved-one", "movie", "Saved")),
            (false, "imported-one".to_string(), meta("imported-one", "movie", "Imported")),
        ];
        for i in 0..crate::api::ext_titles::MOST_PREVIEWS - 2 {
            let item = format!("bulk-{i}");
            old.push((false, item.clone(), meta(&item, "movie", &item)));
        }
        let results = titles.put_previews(old);
        assert!(results.iter().all(|r| r.is_ok()));
        let last_bulk = crate::api::ext_titles::MOST_PREVIEWS - 3;
        let batch = vec![
            (false, "new-0".to_string(), meta("new-0", "movie", "New 0")),
            (false, "new-1".to_string(), meta("new-1", "movie", "New 1")),
        ];
        let results = titles.put_previews(batch);
        assert!(results.iter().all(|r| r.is_ok()));
        for keep in ["saved-one", "imported-one", "opened-one", "new-0", "new-1"] {
            assert!(titles.get(false, local_id(false, keep)).is_some(), "{keep} must survive the cap");
        }
        assert!(titles.get(false, local_id(false, "bulk-0")).is_none(), "oldest unprotected preview is pruned");
        assert!(titles.get(false, local_id(false, "bulk-1")).is_none(), "the second oldest unprotected preview is pruned too");
        assert!(titles.get(false, local_id(false, "bulk-2")).is_some());
        assert!(titles.get(false, local_id(false, &format!("bulk-{last_bulk}"))).is_some());
        let file: Value = serde_json::from_slice(&std::fs::read(d.join("ext-previews.json")).unwrap()).unwrap();
        assert_eq!(file["rows"].as_array().unwrap().len(), crate::api::ext_titles::MOST_PREVIEWS, "the file itself is capped");
        let reloaded = ExtTitles::at(&d);
        assert!(reloaded.get(false, local_id(false, "saved-one")).is_some(), "saved preview survives a restart");
        assert!(reloaded.get(false, opened).is_some());
        assert!(reloaded.get(false, local_id(false, "bulk-0")).is_none());
        drop(link);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_preview_batch_is_never_evicted_by_its_own_pruning() {
        let d = dir("batch-kept");
        let titles = ExtTitles::at(&d);
        let mut batch = Vec::new();
        for i in 0..crate::api::ext_titles::MOST_PREVIEWS + 2 {
            let item = format!("own-{i}");
            batch.push((false, item.clone(), meta(&item, "movie", &item)));
        }
        let results = titles.put_previews(batch);
        assert!(results.iter().all(|r| r.is_ok()));
        for keep in [0, 1, crate::api::ext_titles::MOST_PREVIEWS + 1] {
            let item = format!("own-{keep}");
            assert!(titles.get(false, local_id(false, &item)).is_some(), "this batch's own preview {keep} was pruned");
        }
        // The next batch prunes the oldest old previews, bringing the file back to the cap.
        let next = vec![
            (false, "later-0".to_string(), meta("later-0", "movie", "Later 0")),
            (false, "later-1".to_string(), meta("later-1", "movie", "Later 1")),
        ];
        assert!(titles.put_previews(next).iter().all(|r| r.is_ok()));
        assert!(titles.get(false, local_id(false, "own-0")).is_none());
        assert!(titles.get(false, local_id(false, "own-4")).is_some());
        assert!(titles.get(false, local_id(false, "later-1")).is_some());
        let file: Value = serde_json::from_slice(&std::fs::read(d.join("ext-previews.json")).unwrap()).unwrap();
        assert_eq!(file["rows"].as_array().unwrap().len(), crate::api::ext_titles::MOST_PREVIEWS, "the next write caps the file");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn opening_a_preview_moves_it_out_of_the_capped_preview_store() {
        let d = dir("promote");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let cat = manifest(vec![catalog("movie", "list", "List")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let rows = addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), cat)], &Value::Null, false, &titles,
            |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(json!({ "metas": [meta("custom:film", "movie", "Preview Film")] })));
        let local = rows[0]["items"][0]["tmdb"].as_i64().unwrap();
        assert_eq!(local, local_id(false, "custom:film"));
        assert!(titles.get(false, local).is_some());
        let own = d.join("ext-titles").join(format!("{local}.json"));
        assert!(!own.exists(), "a catalog preview is not a per-title file yet");
        let no_addons: Vec<(String, Manifest)> = Vec::new();
        let opened = addons.load_title_from(&titles, false, local, &no_addons, |_: &String, _: &str, _: &str| Ok(Value::Null), |_, _| None).unwrap();
        assert_eq!(opened.meta["name"].as_str(), Some("Preview Film"));
        assert!(own.exists(), "opening the preview moved it into the title's own file");
        let mut batch = Vec::new();
        for i in 0..crate::api::ext_titles::MOST_PREVIEWS {
            let item = format!("other-{i}");
            batch.push((false, item.clone(), meta(&item, "movie", &item)));
        }
        assert!(titles.put_previews(batch).iter().all(|r| r.is_ok()));
        let reloaded = ExtTitles::at(&d);
        let page = reloaded.details(false, local).expect("the opened preview survives preview pruning and a restart");
        assert_eq!(page["title"].as_str(), Some("Preview Film"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn saved_watchlist_titles_keep_their_previews_past_the_cap_and_a_restart() {
        let d = dir("fv-keep");
        let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let movie = manifest(vec![catalog("movie", "list", "List")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let show = manifest(vec![catalog("series", "list", "List")], vec![ManifestResource::Short("catalog".into())], &["series"], &[]);
        let ask = |_: &String, _: &str, kind: &str, _: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            let item = if kind == "series" { "saved-show" } else { "saved-film" };
            Ok(json!({ "metas": [meta(item, kind, "Saved")] }))
        };
        assert_eq!(addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), movie)], &Value::Null, false, &titles, ask.clone()).len(), 1);
        assert_eq!(addons.rows_from(vec![("a".to_string(), "a".into(), "A".into(), show)], &Value::Null, true, &titles, ask).len(), 1);
        let film = local_id(false, "saved-film");
        let series = local_id(true, "saved-show");
        link.put_record("fv", &format!("movie|tmdb|{film}"), json!(true)).unwrap();
        link.put_record("fv", &format!("p:other|show|tmdb|{series}"), json!(true)).unwrap();
        let mut batch = Vec::new();
        for i in 0..crate::api::ext_titles::MOST_PREVIEWS + 2 {
            let item = format!("other-{i}");
            batch.push((false, item.clone(), meta(&item, "movie", &item)));
        }
        assert!(titles.put_previews(batch).iter().all(|r| r.is_ok()));
        assert!(titles.get(false, film).is_some(), "a saved film's preview survives the cap");
        assert!(titles.get(true, series).is_some(), "a saved show on another profile survives the cap");
        let reloaded = ExtTitles::at(&d);
        assert!(reloaded.details(false, film).is_some(), "a saved film still resolves after a restart");
        assert!(reloaded.details(true, series).is_some(), "a saved show still resolves after a restart");
        drop(link);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn both_home_kinds_at_the_row_and_card_limits_keep_their_previews_open() {
        let d = dir("both-kinds");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let mut cats = Vec::new();
        for i in 0..MOST_ROWS {
            cats.push(catalog("movie", &format!("m{i}"), &format!("Movies {i}")));
            cats.push(catalog("series", &format!("s{i}"), &format!("Shows {i}")));
        }
        let m = manifest(cats, vec![ManifestResource::Short("catalog".into())], &["movie", "series"], &[]);
        let all = vec![("a".to_string(), "a".into(), "A".into(), m)];
        let ask = |_: &String, _: &str, kind: &str, id: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            let metas: Vec<Value> = (0..MOST_CARDS).map(|i| meta(&format!("{kind}-{id}-{i}"), kind, &format!("Title {id} {i}"))).collect();
            Ok(json!({ "metas": metas }))
        };
        let movies = addons.rows_from(all.clone(), &Value::Null, false, &titles, ask.clone());
        let shows = addons.rows_from(all, &Value::Null, true, &titles, ask);
        assert_eq!((movies.len(), shows.len()), (MOST_ROWS, MOST_ROWS));
        let first = movies[0]["items"][0]["tmdb"].as_i64().unwrap();
        let no_addons: Vec<(String, Manifest)> = Vec::new();
        let opened = addons.load_title_from(&titles, false, first, &no_addons, |_: &String, _: &str, _: &str| Ok(Value::Null), |_, _| None)
            .expect("a film card still opens after both Home kinds loaded");
        assert_eq!(opened.meta["name"].as_str(), Some("Title m0 0"));
        let reloaded = ExtTitles::at(&d);
        assert_eq!(reloaded.details(false, first).expect("opened film survives a restart")["title"].as_str(), Some("Title m0 0"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cinemeta_answers_are_bounded_cached_and_clean_on_failure() {
        let state_replies = Arc::new(Mutex::new(0u8));
        let replies = state_replies.clone();
        let (base, asked) = serve(move |url| {
            let phase = *replies.lock().unwrap();
            match (url, phase) {
                ("/meta/movie/tt1.json", 0) => (200, json!({ "meta": { "id": "tt1", "type": "movie", "name": "Cinemeta Film" } }).to_string()),
                ("/meta/movie/tt1.json", 1) => (500, String::new()),
                ("/meta/movie/tt1.json", _) => (200, json!({ "meta": { "id": "tt1", "type": "movie", "name": "Cinemeta Film Again" } }).to_string()),
                ("/meta/series/tt2.json", _) => (404, String::new()),
                ("/meta/movie/tt3.json", _) => (200, "not json".to_string()),
                ("/meta/movie/tt4.json", _) => (200, "{}".to_string()),
                _ => (404, String::new()),
            }
        });
        let state = CinemetaState::new();
        let wait = Duration::from_secs(2);
        let first = cinemeta_cached(&state, &base, wait, false, "tt1").unwrap();
        assert_eq!(first["name"], "Cinemeta Film");
        assert_eq!(cinemeta_cached(&state, &base, wait, false, "tt1").unwrap()["name"], "Cinemeta Film");
        let count = |url: &str| asked.lock().unwrap().iter().filter(|u| u.as_str() == url).count();
        assert_eq!(count("/meta/movie/tt1.json"), 1, "a good answer is kept");

        *state_replies.lock().unwrap() = 1;
        state.cache.lock().unwrap().get_mut("movie|tt1").unwrap().0 = Instant::now().checked_sub(Duration::from_secs(601)).unwrap();
        assert!(cinemeta_cached(&state, &base, wait, false, "tt1").is_none());
        assert_eq!(count("/meta/movie/tt1.json"), 2);
        assert!(cinemeta_cached(&state, &base, wait, false, "tt1").is_none());
        assert_eq!(count("/meta/movie/tt1.json"), 2, "a failure is kept for twenty seconds");
        state.cache.lock().unwrap().get_mut("movie|tt1").unwrap().0 = Instant::now().checked_sub(Duration::from_secs(21)).unwrap();
        *state_replies.lock().unwrap() = 2;
        assert_eq!(cinemeta_cached(&state, &base, wait, false, "tt1").unwrap()["name"], "Cinemeta Film Again");
        assert_eq!(count("/meta/movie/tt1.json"), 3);
        assert!(cinemeta_cached(&state, &base, wait, true, "tt2").is_none(), "a 404 is no metadata");
        assert!(cinemeta_cached(&state, &base, wait, false, "tt3").is_none(), "malformed JSON is no metadata");
        assert!(cinemeta_cached(&state, &base, wait, false, "tt4").is_none(), "a 200 without a meta object is no metadata");
        assert!(cinemeta_cached(&state, &base, wait, false, "tt4").is_none());
        assert_eq!(count("/meta/movie/tt4.json"), 1, "that nonsense is cached as a failure, not a good answer");
        assert!(cinemeta_cached(&state, &base, wait, false, "not-an-imdb").is_none(), "a bad id never makes a request");
        assert_eq!(count("/meta/movie/not-an-imdb.json"), 0);

        let slow = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let slow_base = format!("http://{}", slow.server_addr());
        std::thread::spawn(move || {
            for r in slow.incoming_requests() {
                std::thread::sleep(Duration::from_millis(800));
                let _ = r.respond(tiny_http::Response::from_string(json!({ "meta": { "id": "tt9", "type": "movie", "name": "Late" } }).to_string()));
            }
        });
        let started = Instant::now();
        assert!(cinemeta_cached(&CinemetaState::new(), &slow_base, Duration::from_millis(100), false, "tt9").is_none());
        assert!(started.elapsed() < Duration::from_millis(700), "gave up within the short wait: {:?}", started.elapsed());
    }

    #[test]
    fn catalog_rows_ask_every_addon_together_within_one_wait() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let d = dir("all-at-once");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let all: Vec<(String, String, String, Manifest)> = (0..10).map(|i| {
            let id = format!("a{i}");
            (id.clone(), id.clone(), format!("Addon {i}"),
                manifest(vec![catalog("movie", "top", "Top")], vec![ManifestResource::Short("catalog".into()), ManifestResource::Short("meta".into())], &["movie"], &[]))
        }).collect();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let slow = Duration::from_millis(300);
        let ask = move |who: &String, res: &str, kind: &str, id: &str, _extra: &[(&str, &str)]| -> Result<Value, String> {
            counted.fetch_add(1, Ordering::Relaxed);
            // Slow add-ons all wait out their 4 s quick-lookup deadline in real life; the first one answers at once.
            if who != "a0" {
                std::thread::sleep(slow);
            }
            if res == "catalog" {
                Ok(json!({ "metas": [meta(&format!("tt{who}"), kind, who)] }))
            } else {
                Ok(json!({ "meta": meta(id, kind, "Loaded") }))
            }
        };
        let started = Instant::now();
        let rows = addons.rows_from(all.clone(), &Value::Null, false, &titles, ask.clone());
        let took = started.elapsed();
        assert_eq!(rows.len(), 10, "every shelf is kept");
        assert_eq!(calls.load(Ordering::Relaxed), 10, "each catalog is asked once");
        assert!(took < Duration::from_millis(600), "ten slow catalogs cost one wait, not waves: {took:?}");

        let local = titles.put(false, "ttcustom", json!({ "id": "ttcustom", "type": "movie", "name": "Known" })).unwrap();
        let named: Vec<(String, Manifest)> = all.iter().map(|x| (x.0.clone(), x.3.clone())).collect();
        let started = Instant::now();
        let loaded = addons.load_title_from(&titles, false, local, &named, move |who, kind, id| ask(who, "meta", kind, id, &[]), |_, _| None).expect("title loaded from add-ons");
        let took = started.elapsed();
        assert_eq!(loaded.meta["name"].as_str(), Some("Loaded"), "the first add-on's valid answer is used");
        assert!(took < Duration::from_millis(600), "title meta waits inside one deadline, not waves: {took:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn title_meta_returns_when_a_valid_answer_arrives_despite_slow_addons() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let d = dir("early-meta");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let local = titles.put(false, "ttcustom", json!({ "id": "ttcustom", "type": "movie", "name": "Known" })).unwrap();
        let named: Vec<(String, Manifest)> = (0..10).map(|i| {
            (format!("a{i}"), manifest(vec![], vec![ManifestResource::Short("meta".into())], &["movie"], &[]))
        }).collect();
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let wait_gate = gate.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let ask = move |who: &String, kind: &str, id: &str| -> Result<Value, String> {
            counted.fetch_add(1, Ordering::Relaxed);
            if who != "a5" {
                let (open, change) = &*wait_gate;
                let guard = open.lock().unwrap();
                let _ = change.wait_timeout_while(guard, Duration::from_secs(2), |open| !*open).unwrap();
            }
            Ok(json!({ "meta": meta(id, kind, "Fast") }))
        };
        let started = Instant::now();
        let loaded = addons.load_title_from(&titles, false, local, &named, ask, |_, _| None).expect("title loaded from add-ons");
        let took = started.elapsed();
        {
            let (open, change) = &*gate;
            *open.lock().unwrap() = true;
            change.notify_all();
        }
        assert_eq!(loaded.meta["name"].as_str(), Some("Fast"));
        assert!(took < Duration::from_millis(600), "the first valid add-on answer returns without waiting for slow ones: {took:?}");
        let asked = calls.load(Ordering::Relaxed);
        assert!((1..=10).contains(&asked), "each add-on asked at most once: {asked}");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn core_at(dir: std::path::PathBuf, link: Arc<Link>) -> Arc<Core> {
        use crate::Config;
        let media_dir = dir.join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("media.json"), json!({ "folders": [], "files": [], "scanned": 0 }).to_string()).unwrap();
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("matcher.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let search = crate::search::Search::new(Config::default(), services.clone());
        Arc::new(Core {
            account_panel: String::new(),
            listen: String::new(),
            tickets: Default::default(),
            hosts: Vec::new(),
            shared,
            guides,
            status_now: Default::default(),
            search,
            link,
            provider,
            matcher,
            services,
            lan,
            tv: Default::default(),
            images: Arc::new(crate::images::Images::new(dir.join("images"), 1 << 20)),
            meta: Arc::new(crate::meta::Meta::new(dir.join("meta"))),
            anime: crate::anime::Anime::nobody(&dir.join("anime")),
            library: None,
            media: Some(Arc::new(crate::media::Media::new(&media_dir))),
            api: crate::api::Api::new(dir.join("api")),
        })
    }

    #[test]
    fn cached_catalog_rows_fan_out_without_a_thread_burst() {
        let d = dir("cached-rows");
        let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
        let mut cats: Vec<Value> = Vec::new();
        for i in 0..MOST_ROWS {
            cats.push(json!({ "type": "movie", "id": format!("c{i}"), "name": format!("Row {i}") }));
        }
        let manifest_body = json!({ "id": "a", "name": "A", "resources": ["catalog"], "types": ["movie"], "catalogs": cats }).to_string();
        let (base, asked) = serve(move |url| {
            if url.ends_with("/manifest.json") {
                return (200, manifest_body.clone());
            }
            let id = url.rsplit('/').next().unwrap_or("").trim_end_matches(".json");
            (200, json!({ "metas": [meta(&format!("tt{id}"), "movie", "A Title")] }).to_string())
        });
        link.put_record("st", "stremioAddons", json!([{ "manifestUrl": format!("{base}/a/manifest.json"), "name": "A" }])).unwrap();
        let core = core_at(d.clone(), link);
        let titles = Arc::new(ExtTitles::at(&d));
        let first = core.api.addons.rows(&core, &titles, false);
        assert_eq!(first.len(), MOST_ROWS);
        let before_asked = asked.lock().unwrap().len();
        let baseline = std::fs::read_dir("/proc/self/task").unwrap().count();
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let watching = Arc::new(AtomicBool::new(true));
        let watch_peak = peak.clone();
        let watch_on = watching.clone();
        let watcher = std::thread::spawn(move || {
            while watch_on.load(Ordering::Relaxed) {
                let now = std::fs::read_dir("/proc/self/task").map(|t| t.count()).unwrap_or(0);
                watch_peak.fetch_max(now, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let start = Arc::new(std::sync::Barrier::new(9));
        let mut callers = Vec::new();
        for _ in 0..8 {
            let (core, titles, start) = (core.clone(), titles.clone(), start.clone());
            callers.push(std::thread::spawn(move || {
                start.wait();
                for _ in 0..10 {
                    assert_eq!(core.api.addons.rows(&core, &titles, false).len(), MOST_ROWS);
                }
            }));
        }
        start.wait();
        for c in callers { c.join().unwrap(); }
        watching.store(false, Ordering::Relaxed);
        watcher.join().unwrap();
        assert_eq!(asked.lock().unwrap().len(), before_asked, "cached catalogs were not fetched again");
        let extra = peak.load(Ordering::Relaxed).saturating_sub(baseline);
        assert!(extra < 32, "cached rows spawned {} extra threads; eight callers should need only their own", extra.saturating_sub(8));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn existing_catalog_cards_do_not_copy_stored_title_metadata() {
        let d = dir("card-clones");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let all = vec![("a".to_string(), "a".to_string(), "A".to_string(),
            manifest(vec![catalog("movie", "top", "Top")], vec![ManifestResource::Short("catalog".into())], &["movie"], &[]))];
        let ask = |_: &String, _: &str, kind: &str, _: &str, _: &[(&str, &str)]| -> Result<Value, String> {
            Ok(json!({ "metas": [meta("tt1", kind, "One"), meta("tt2", kind, "Two"), meta("tt3", kind, "Three")] }))
        };
        let first = addons.rows_from(all.clone(), &Value::Null, false, &titles, ask.clone());
        assert_eq!(first.len(), 1);
        let _ = super::super::ext_titles::count_title_clones(true);
        let again = addons.rows_from(all, &Value::Null, false, &titles, ask);
        assert_eq!(again, first, "an existing title makes the same cards");
        assert_eq!(super::super::ext_titles::count_title_clones(false), 0, "existing catalog cards copied stored title metadata");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_catalogs_public_id_is_opaque_and_old_rows_stay_off() {
        let d = dir("secret-catalog");
        let titles = ExtTitles::at(&d);
        let addons = Addons::default();
        let secret = "SECRETKEY99";
        let raw = "token=SECRETKEY99-top";
        let m = manifest(vec![catalog("movie", raw, &format!("{secret} picks")), catalog("movie", "plain", "Plain")],
            vec![ManifestResource::Short("catalog".into())], &["movie"], &[]);
        let setting = json!({ "a:movie:token=SECRETKEY99-top": false });
        let cats: Vec<(String, Manifest)> = vec![("a".into(), m.clone())];
        let list = catalogs_from(&cats, &setting);
        assert_eq!(list.len(), 2);
        assert!(!list[0].id.to_lowercase().contains(&secret.to_lowercase()) && list[0].id.as_str() != raw, "catalog id was not opaque: {}", list[0].id);
        assert_eq!(list[0].id, catalog_id("a", "movie", raw));
        assert!(!list[0].on, "the old setting key no longer turns the row off");
        assert_eq!(list[1].id, catalog_id("a", "movie", "plain"));
        let all = vec![("a".to_string(), "a".to_string(), "A".to_string(), m)];
        let rows = addons.rows_from(all, &setting, false, &titles, |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| {
            Ok(json!({ "metas": [meta("tt1", "movie", "One")] }))
        });
        assert_eq!(rows.len(), 1, "the old off choice was ignored");
        let shelf = rows[0]["id"].as_str().unwrap();
        assert!(!shelf.to_lowercase().contains(&secret.to_lowercase()), "the shelf id repeats the key: {shelf}");
        assert!(shelf == format!("addon:a:movie:{}", catalog_id("a", "movie", "plain")));
        let _ = std::fs::remove_dir_all(&d);
    }
}
