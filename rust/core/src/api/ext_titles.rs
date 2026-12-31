//! Titles that came from an add-on or an import rather than TMDB. They get ids in a reserved range of their own
//! (`LOCAL_BASE`), made from the title's Stremio kind and id so the same title keeps the same id over restarts and
//! devices. A collision is refused, never aliased. The metadata is kept one file per title under `ext-titles/` in
//! core's cache (the older single `ext-titles.json` is still read); catalog previews nobody opened, imported or saved
//! live together in `ext-previews.json`, written in one batch per page and capped. A profile's imported progress and
//! saved state is the synced "xp" collection, merged into Library and activity, and stands in when this device has no
//! cached file.
//!
//! Nothing here asks the network: a page is built from what was stored for it. A title with no metadata still has a
//! minimal page (its id and external id), and its metadata can be stored again when an add-on answers.

use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Local ids start above TMDB's and providers' made-up ids (api.rs `MADE_UP`) and stay below 2^53, so JSON and
/// JavaScript keep them exact.
pub(crate) const LOCAL_BASE: i64 = 2 << 44;
const LOCAL_SPAN: i64 = 1 << 40;
/// The most metadata kept for one title in its file.
const META_MOST: usize = 512 * 1024;
/// The most metadata copied into a profile's imported record: an account record holds 64 KiB sealed
/// (accounts/server/account.ts `RECORD_LIMITS`).
const IMPORT_MOST: usize = 24 * 1024;
/// One file per title: storing one never rewrites or fsyncs every other title.
const FOLDER: &str = "ext-titles";
/// The single file older cores wrote every title into; read once, never written again.
const FILE: &str = "ext-titles.json";
/// Catalog previews kept together in one file, written once per page and capped so changing catalogs can't grow it
/// without limit.
const PREVIEWS: &str = "ext-previews.json";
/// The most catalog previews kept that nobody opened, imported or saved: more than two full Home pages
/// (`2 * MOST_ROWS * MOST_CARDS`), so loading Movies and Shows in turn keeps both pages' cards.
pub(crate) const MOST_PREVIEWS: usize = 2 * super::addon_catalog::MOST_ROWS * super::addon_catalog::MOST_CARDS + 1024;
/// One imported row's read-merge-write at a time across profiles and imports, so two writes can't undo each other.
pub(crate) static XP_WRITE: Mutex<()> = Mutex::new(());

/// What an imported title write changed, enough to put it back if the profile's record can't be saved.
pub(crate) struct TitleUndo {
    local: i64,
    before: Option<ExtTitle>,
    in_titles: bool,
    order: Vec<i64>,
    file: PathBuf,
}

#[cfg(test)]
thread_local! {
    static XP_VALUE_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TITLE_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn count_xp_clones(reset: bool) -> usize {
    XP_VALUE_CLONES.with(|c| if reset { c.replace(0) } else { c.get() })
}

#[cfg(test)]
pub(super) fn count_title_clones(reset: bool) -> usize {
    TITLE_CLONES.with(|c| if reset { c.replace(0) } else { c.get() })
}

/// Copies one synced xp value when it is the answer; unrelated rows are checked in place, not cloned.
fn xp_value(v: &Value) -> Value {
    #[cfg(test)]
    XP_VALUE_CLONES.with(|c| c.set(c.get() + 1));
    v.clone()
}

/// The stable local id for one title: base plus the first 40 bits of SHA-256(`kind\0stremio-id`).
pub(crate) fn local_id(show: bool, item: &str) -> i64 {
    let kind = kind_of(show);
    let digest = Sha256::digest(format!("{kind}\0{item}").as_bytes());
    let first = u64::from_be_bytes(digest[..8].try_into().unwrap()) >> 24;
    LOCAL_BASE + first as i64
}

fn kind_of(show: bool) -> &'static str { if show { "series" } else { "movie" } }

fn is_local(local: i64) -> bool { (LOCAL_BASE..LOCAL_BASE + LOCAL_SPAN).contains(&local) }

#[derive(Debug, PartialEq)]
pub(crate) struct ExtTitle {
    pub local: i64,
    pub show: bool,
    pub item: String,
    pub imdb: Option<String>,
    pub meta: Value,
}

impl Clone for ExtTitle {
    fn clone(&self) -> Self {
        #[cfg(test)]
        TITLE_CLONES.with(|c| c.set(c.get() + 1));
        Self { local: self.local, show: self.show, item: self.item.clone(), imdb: self.imdb.clone(), meta: self.meta.clone() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ImportedRow {
    pub show: bool,
    pub item: String,
    pub at: Option<(i64, i64)>,
    pub p: i64,
    pub d: i64,
    pub t: i64,
    pub saved: bool,
    pub watched: bool,
    pub meta: Value,
}

#[derive(Serialize, Deserialize)]
struct StoredTitle {
    show: bool,
    item: String,
    #[serde(default)]
    imdb: Option<String>,
    meta: Value,
}

#[derive(Deserialize, Default)]
struct StoredPreviews {
    #[serde(default)]
    rows: Vec<(String, StoredTitle)>,
}

/// The same file shape written from stored titles without copying their metadata.
#[derive(Serialize)]
struct StoredTitleRef<'a> {
    show: bool,
    item: &'a str,
    imdb: Option<&'a str>,
    meta: &'a Value,
}

#[derive(Serialize)]
struct StoredPreviewsRef<'a> {
    rows: Vec<(String, StoredTitleRef<'a>)>,
}

struct Store {
    titles: HashMap<i64, ExtTitle>,
    previews: HashMap<i64, ExtTitle>,
    /// Preview local ids, least recent first.
    order: Vec<i64>,
}

pub(crate) struct ExtTitles {
    folder: PathBuf,
    preview_file: PathBuf,
    store: Mutex<Store>,
}

fn stored_title(local: i64, s: StoredTitle) -> Option<(i64, ExtTitle)> {
    if !is_local(local) || check_item(&s.item).is_err() || check_meta(&s.meta).is_err() { return None; }
    let imdb = s.imdb.filter(|i| imdb_id(i).is_some()).or_else(|| imdb_of(&s.item, &s.meta));
    Some((local, ExtTitle { local, show: s.show, item: s.item, imdb, meta: s.meta }))
}

/// Local ids any profile's imported "xp" rows or saved "fv" keys refer to, so pruning keeps their previews even
/// before a page opens.
fn protected_locals() -> HashSet<i64> {
    let mut out = HashSet::new();
    for link in crate::link::alive_links() {
        link.synced(|s| {
            for ((c, key), _) in &s.shared {
                match c.as_str() {
                    "xp" => {
                        let Some((_, rest)) = key.split_once("|ext|") else { continue };
                        let mut parts = rest.splitn(3, '|');
                        let (Some(kind), Some(item)) = (parts.next(), parts.next()) else { continue };
                        let show = match kind { "movie" => Some(false), "series" | "show" => Some(true), _ => None };
                        if let Some(show) = show {
                            if check_item(item).is_ok() { out.insert(local_id(show, item)); }
                        }
                    }
                    "fv" => {
                        // fv key: [p:<profile>|]<movie|show>|tmdb|<local id>.
                        let rest = match key.strip_prefix("p:") {
                            Some(prefixed) => match prefixed.split_once('|') { Some((_, rest)) => rest, None => continue },
                            None => key.as_str(),
                        };
                        let mut parts = rest.splitn(3, '|');
                        let (Some(kind), Some("tmdb"), Some(id)) = (parts.next(), parts.next(), parts.next()) else { continue };
                        if !matches!(kind, "movie" | "show") { continue; }
                        if let Ok(local) = id.parse::<i64>() {
                            if is_local(local) { out.insert(local); }
                        }
                    }
                    _ => {}
                }
            }
        });
    }
    out
}

impl ExtTitles {
    /// Loads the per-title files under `ext-titles/`, the older single `ext-titles.json` and the batch file of catalog
    /// previews from `dir`. No network and no threads: a missing or damaged file is skipped.
    pub(crate) fn at(dir: &Path) -> Self {
        let folder = dir.join(FOLDER);
        let mut titles = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(&folder) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(local) = name.to_str().and_then(|n| n.strip_suffix(".json")).and_then(|n| n.parse::<i64>().ok()) else { continue };
                if let Some(s) = crate::link::read_kept::<StoredTitle>(&entry.path()) {
                    if let Some((local, t)) = stored_title(local, s) { titles.insert(local, t); }
                }
            }
        }
        let old: HashMap<String, StoredTitle> = crate::link::read_kept(&dir.join(FILE)).unwrap_or_default();
        for (key, s) in old {
            let Ok(local) = key.parse::<i64>() else { continue };
            if !titles.contains_key(&local) {
                if let Some((local, t)) = stored_title(local, s) { titles.insert(local, t); }
            }
        }
        let mut previews = HashMap::new();
        let mut order = Vec::new();
        let saved: StoredPreviews = crate::link::read_kept(&dir.join(PREVIEWS)).unwrap_or_default();
        for (key, s) in saved.rows {
            let Ok(local) = key.parse::<i64>() else { continue };
            if titles.contains_key(&local) || previews.contains_key(&local) { continue; }
            if let Some((local, t)) = stored_title(local, s) {
                previews.insert(local, t);
                order.push(local);
            }
        }
        ExtTitles { folder, preview_file: dir.join(PREVIEWS), store: Mutex::new(Store { titles, previews, order }) }
    }

    /// Stores a title's metadata under its stable local id; the same title again updates it, a different title on
    /// the same id is refused. Only this title's file is written, and its preview copy is dropped.
    pub(crate) fn put(&self, show: bool, item: &str, meta: Value) -> Result<i64, String> {
        check_item(item)?;
        check_meta(&meta)?;
        check_kind(&meta, show)?;
        let local = local_id(show, item);
        let imdb = imdb_of(item, &meta);
        let mut store = self.store.lock().unwrap();
        if let Some(old) = store.titles.get(&local).or_else(|| store.previews.get(&local)) {
            if old.show != show || old.item != item { return Err("Another title already has that local id.".into()); }
        }
        if let Some(old) = store.titles.get(&local) {
            if old.meta == meta && old.imdb == imdb { return Ok(local); }
        }
        let stored = StoredTitle { show, item: item.to_string(), imdb: imdb.clone(), meta: meta.clone() };
        let text = serde_json::to_string(&stored).map_err(|e| format!("The title's details can't be saved: {e}"))?;
        let file = self.folder.join(format!("{local}.json"));
        std::fs::create_dir_all(&self.folder).and_then(|_| crate::link::write_kept(&file, &text))
            .map_err(|e| format!("The title's details can't be saved: {e}"))?;
        if store.previews.remove(&local).is_some() { store.order.retain(|l| *l != local); }
        store.titles.insert(local, ExtTitle { local, show, item: item.to_string(), imdb, meta });
        Ok(local)
    }

    /// Stores metadata imported for one title beside what is already kept for it: fields the incoming copy lacks keep
    /// their stored value, and a newer copy replaces only the fields it carries. Returns the merged metadata and how
    /// to put the title back if the profile's record can't be saved.
    pub(crate) fn put_imported(&self, show: bool, item: &str, meta: &Value, base: &Value, incoming_newer: bool)
        -> Result<(Value, Option<TitleUndo>), String> {
        check_item(item)?;
        check_meta(meta)?;
        check_kind(meta, show)?;
        let local = local_id(show, item);
        let mut store = self.store.lock().unwrap();
        if let Some(old) = store.titles.get(&local).or_else(|| store.previews.get(&local)) {
            if old.show != show || old.item != item { return Err("Another title already has that local id.".into()); }
        }
        let existing = store.titles.get(&local).or_else(|| store.previews.get(&local)).cloned();
        let mut merged = json!({});
        merge_meta(&mut merged, base, false);
        if let Some(old) = &existing { merge_meta(&mut merged, &old.meta, false); }
        merge_meta(&mut merged, meta, incoming_newer);
        check_meta(&merged)?;
        check_kind(&merged, show)?;
        let imdb = imdb_of(item, &merged);
        if let Some(old) = store.titles.get(&local) {
            if old.meta == merged && old.imdb == imdb { return Ok((merged, None)); }
        }
        let in_titles = store.titles.contains_key(&local);
        let order = if existing.is_some() && !in_titles { store.order.clone() } else { Vec::new() };
        let stored = StoredTitle { show, item: item.to_string(), imdb: imdb.clone(), meta: merged.clone() };
        let text = serde_json::to_string(&stored).map_err(|e| format!("The title's details can't be saved: {e}"))?;
        let file = self.folder.join(format!("{local}.json"));
        std::fs::create_dir_all(&self.folder).and_then(|_| crate::link::write_kept(&file, &text))
            .map_err(|e| format!("The title's details can't be saved: {e}"))?;
        if store.previews.remove(&local).is_some() { store.order.retain(|l| *l != local); }
        store.titles.insert(local, ExtTitle { local, show, item: item.to_string(), imdb, meta: merged.clone() });
        Ok((merged, Some(TitleUndo { local, before: existing, in_titles, order, file })))
    }

    /// Puts a title back as [ExtTitles::put_imported] found it after its profile record couldn't be saved.
    pub(crate) fn undo_imported(&self, undo: TitleUndo) -> Result<(), String> {
        let TitleUndo { local, before, in_titles, order, file } = undo;
        let mut store = self.store.lock().unwrap();
        match before {
            Some(old) if in_titles => {
                let stored = StoredTitle { show: old.show, item: old.item.clone(), imdb: old.imdb.clone(), meta: old.meta.clone() };
                let text = serde_json::to_string(&stored).map_err(|e| format!("The title's details can't be saved: {e}"))?;
                crate::link::write_kept(&file, &text).map_err(|e| format!("The title's details can't be saved: {e}"))?;
                store.titles.insert(local, old);
            }
            Some(old) => {
                let _ = std::fs::remove_file(&file);
                store.titles.remove(&local);
                store.previews.insert(local, old);
                store.order = order;
            }
            None => {
                let _ = std::fs::remove_file(&file);
                store.titles.remove(&local);
            }
        }
        Ok(())
    }

    /// Stores a page's catalog previews in one file write when anything changed. A title already stored from a page
    /// or an import is left alone, a preview updated when its metadata changed, and older previews nobody opened,
    /// imported or saved are dropped past the cap. Returns one result per row, in order.
    pub(crate) fn put_previews(&self, rows: Vec<(bool, String, Value)>) -> Vec<Result<i64, String>> {
        let mut store = self.store.lock().unwrap();
        let mut results: Vec<Result<i64, String>> = Vec::with_capacity(rows.len());
        let mut changed: Vec<bool> = Vec::with_capacity(rows.len());
        let mut staged: HashMap<i64, ExtTitle> = HashMap::new();
        let mut touched: Vec<i64> = Vec::new();
        let mut touched_set: HashSet<i64> = HashSet::new();
        for (show, item, meta) in rows {
            let one = (|| -> Result<(i64, bool), String> {
                check_item(&item)?;
                check_meta(&meta)?;
                check_kind(&meta, show)?;
                let local = local_id(show, &item);
                if let Some(old) = store.titles.get(&local).or_else(|| store.previews.get(&local)).or_else(|| staged.get(&local)) {
                    if old.show != show || old.item != item { return Err("Another title already has that local id.".into()); }
                }
                if store.titles.contains_key(&local) { return Ok((local, false)); }
                let imdb = imdb_of(&item, &meta);
                if let Some(old) = store.previews.get(&local) {
                    if old.meta == meta && old.imdb == imdb { return Ok((local, false)); }
                }
                staged.insert(local, ExtTitle { local, show, item: item.clone(), imdb, meta });
                if touched_set.insert(local) { touched.push(local); }
                Ok((local, true))
            })();
            match one {
                Ok((local, did)) => { results.push(Ok(local)); changed.push(did); }
                Err(why) => { results.push(Err(why)); changed.push(false); }
            }
        }
        if staged.is_empty() { return results; }
        let added = staged.keys().copied().filter(|local| !store.previews.contains_key(local)).count();
        let mut order: Vec<i64> = store.order.iter().copied().filter(|local| !touched_set.contains(local)).collect();
        order.extend(touched.iter().copied());
        let mut dropped: Vec<i64> = Vec::new();
        if store.previews.len() + added > MOST_PREVIEWS {
            // Saved, imported and this page's own cards stay; the oldest other previews go.
            let mut keep = protected_locals();
            keep.extend(touched.iter().copied());
            let mut excess = store.previews.len() + added - MOST_PREVIEWS;
            let mut kept = Vec::with_capacity(order.len());
            for local in order {
                if excess > 0 && !keep.contains(&local) {
                    dropped.push(local);
                    excess -= 1;
                } else {
                    kept.push(local);
                }
            }
            order = kept;
        }
        let text = {
            let saved = StoredPreviewsRef {
                rows: order.iter().filter_map(|local| {
                    let t = staged.get(local).or_else(|| store.previews.get(local))?;
                    Some((local.to_string(), StoredTitleRef { show: t.show, item: &t.item, imdb: t.imdb.as_deref(), meta: &t.meta }))
                }).collect(),
            };
            serde_json::to_string(&saved)
        };
        let text = match text {
            Ok(text) => text,
            Err(e) => {
                let why = format!("The title's details can't be saved: {e}");
                return results.into_iter().zip(changed).map(|(r, ch)| if ch { Err(why.clone()) } else { r }).collect();
            }
        };
        let written = self.preview_file.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no folder"))
            .and_then(|dir| std::fs::create_dir_all(dir).and_then(|_| crate::link::write_kept(&self.preview_file, &text)));
        if let Err(e) = written {
            let why = format!("The title's details can't be saved: {e}");
            return results.into_iter().zip(changed).map(|(r, ch)| if ch { Err(why.clone()) } else { r }).collect();
        }
        if !dropped.is_empty() {
            let gone: HashSet<i64> = dropped.into_iter().collect();
            store.previews.retain(|local, _| !gone.contains(local));
        }
        let kept: HashSet<i64> = order.iter().copied().collect();
        for (local, t) in staged {
            if kept.contains(&local) { store.previews.insert(local, t); }
        }
        store.order = order;
        results
    }

    pub(crate) fn get(&self, show: bool, local: i64) -> Option<ExtTitle> {
        if !is_local(local) { return None; }
        let store = self.store.lock().unwrap();
        let t = store.titles.get(&local).or_else(|| store.previews.get(&local))?;
        (t.show == show).then(|| t.clone())
    }

    /// Whether this device has the title under `local`, and if it is this kind and external id; reads without copying.
    pub(crate) fn matches_title(&self, show: bool, local: i64, item: &str) -> Option<bool> {
        if !is_local(local) { return None; }
        let store = self.store.lock().unwrap();
        store.titles.get(&local).or_else(|| store.previews.get(&local)).map(|t| t.show == show && t.item == item)
    }

    /// A Library card for a stored title, made from its metadata without copying it or building the full title page.
    pub(crate) fn card(&self, show: bool, local: i64) -> Option<Value> {
        if !is_local(local) { return None; }
        {
            let store = self.store.lock().unwrap();
            if let Some(t) = store.titles.get(&local).or_else(|| store.previews.get(&local)).filter(|t| t.show == show) {
                return Some(card_of_meta(show, local, &t.item, &t.meta));
            }
        }
        let t = self.found(show, local)?;
        Some(card_of_meta(show, local, &t.item, &t.meta))
    }

    /// The registry's copy, or else the active profile's imported "xp" row: a title imported on another device (or
    /// with its metadata cache cleared) still has its page and can still play.
    fn found(&self, show: bool, local: i64) -> Option<ExtTitle> {
        self.get(show, local).or_else(|| self.from_xp(show, local))
    }

    /// Runs `f` on this device's stored title for `show` without copying its metadata; `local` must be one of ours.
    fn with_stored<R>(&self, show: bool, local: i64, f: impl FnOnce(&ExtTitle) -> R) -> Option<R> {
        if !is_local(local) { return None; }
        let store = self.store.lock().unwrap();
        store.titles.get(&local).or_else(|| store.previews.get(&local)).filter(|t| t.show == show).map(f)
    }

    /// The same for a caller that doesn't mind which kind the stored title is (episodes look up by their id alone).
    fn with_stored_any<R>(&self, local: i64, f: impl FnOnce(&ExtTitle) -> R) -> Option<R> {
        if !is_local(local) { return None; }
        let store = self.store.lock().unwrap();
        store.titles.get(&local).or_else(|| store.previews.get(&local)).map(f)
    }

    fn from_xp(&self, show: bool, local: i64) -> Option<ExtTitle> {
        self.from_xp_for(local, Some(show))
    }

    fn from_xp_for(&self, local: i64, show: Option<bool>) -> Option<ExtTitle> {
        if !is_local(local) { return None; }
        let mut best: Option<(i64, ExtTitle)> = None;
        for link in crate::link::alive_links() {
            let prefix = format!("p:{}|ext|", link.profile());
            link.synced(|s| {
                for ((c, key), v) in &s.shared {
                    if c != "xp" { continue; }
                    let Some(rest) = key.strip_prefix(prefix.as_str()) else { continue };
                    let mut parts = rest.splitn(3, '|');
                    let (Some(kind), Some(item), Some(se)) = (parts.next(), parts.next(), parts.next()) else { continue };
                    let Some(rec_show) = (match kind { "movie" => Some(false), "series" | "show" => Some(true), _ => None }) else { continue };
                    if show.is_some_and(|want| want != rec_show) || check_item(item).is_err() || local_id(rec_show, item) != local { continue; }
                    if !se.is_empty() && se.split_once(':').is_none_or(|(s, e)| s.parse::<i64>().is_err() || e.parse::<i64>().is_err()) { continue; }
                    let stored = &v["meta"];
                    if check_meta(stored).is_err() { continue; }
                    let t = v["t"].as_i64().unwrap_or(0).max(0);
                    if best.as_ref().is_some_and(|(bt, _)| *bt >= t) { continue; }
                    let meta = xp_value(stored);
                    let imdb = imdb_of(item, &meta);
                    best = Some((t, ExtTitle { local, show: rec_show, item: item.to_string(), imdb, meta }));
                }
            });
        }
        best.map(|(_, t)| t)
    }

    /// The title page's metadata in TMDB's shape, made from the stored Stremio metadata (no key or network).
    pub(crate) fn details(&self, show: bool, local: i64) -> Option<Value> {
        if let Some(page) = self.with_stored(show, local, details_of) { return Some(page); }
        self.from_xp(show, local).map(|t| details_of(&t))
    }

    /// A show's episodes from the stored metadata, each with its `season` and `episode`; empty when none are known.
    pub(crate) fn episodes(&self, local: i64) -> Vec<Value> {
        if let Some(eps) = self.with_stored_any(local, |t| episodes_of(&t.meta)) { return eps; }
        self.from_xp_for(local, None).map(|t| episodes_of(&t.meta)).unwrap_or_default()
    }

    /// What an add-on stream or subtitle request needs: the external id, and its IMDb id when known.
    pub(crate) fn stream_ref(&self, show: bool, local: i64) -> Option<(String, Option<String>)> {
        if let Some(r) = self.with_stored(show, local, |t| (t.item.clone(), t.imdb.clone())) { return Some(r); }
        let t = self.from_xp(show, local)?;
        Some((t.item, t.imdb))
    }

    /// Records an imported row for the active profile: adds a missing record, advances progress only when the incoming
    /// time is newer, and keeps a saved or watched mark once set. Writes through the synced "xp" collection.
    pub(crate) fn remember(&self, core: &Core, row: ImportedRow) -> Result<(), String> {
        self.remember_with(&core.link, row, |r| core.lan.share(r))
    }

    fn remember_with(&self, link: &crate::link::Link, row: ImportedRow, share: impl Fn(&jasktv_engine::records::WireRecord)) -> Result<(), String> {
        let _one = XP_WRITE.lock().unwrap_or_else(|e| e.into_inner());
        check_item(&row.item)?;
        check_meta(&row.meta)?;
        check_kind(&row.meta, row.show)?;
        if let Some((s, e)) = row.at {
            if s < 0 || e < 0 { return Err("That episode number can't be right.".into()); }
        }
        let meta = compact_meta(&row.meta);
        if serde_json::to_vec(&meta).map(|b| b.len()).unwrap_or(usize::MAX) > IMPORT_MOST {
            return Err("The title's details are too large to sync.".into());
        }
        let profile = link.profile();
        if profile.is_empty() || profile.contains('|') { return Err("The profile can't be named in a record.".into()); }
        let p = row.p.max(0);
        let d = row.d.max(0);
        let p = if d > 0 { p.min(d) } else { p };
        let t = row.t.max(0);
        let key = xp_key(&profile, row.show, &row.item, row.at);
        let existing = link.shared("xp", &key);
        let saved = row.saved || existing.as_ref().is_some_and(|v| v["saved"] == true);
        let watched = row.watched || existing.as_ref().is_some_and(|v| v["watched"] == true);
        let newer = existing.as_ref().and_then(|v| v["t"].as_i64()).is_none_or(|old| t > old);
        let mut merged = json!({});
        if let Some(old) = existing.as_ref() { merge_meta(&mut merged, &compact_meta(&old["meta"]), false); }
        merge_meta(&mut merged, &meta, newer);
        let (p, d, t, meta) = if newer {
            (p, d, t, merged)
        } else {
            let old = existing.as_ref().expect("only when an old record is there");
            (p_of(old), d_of(old), old["t"].as_i64().unwrap_or(0).max(0), merged)
        };
        let value = json!({ "p": p, "d": d, "t": t, "saved": saved, "watched": watched, "meta": meta });
        if existing.as_ref() == Some(&value) { return Ok(()); }
        link.put_and_share("xp", &key, value, share)
    }

    /// This profile's imported titles of one kind, newest first, with their cards: one row per title, merging its
    /// episode records (newest progress wins, saved and watched stick). Rows carry `card` for activity and the card's
    /// own fields for Library.
    pub(crate) fn imported(&self, core: &Core, show: bool) -> Vec<Value> {
        self.imported_from(&core.link, show)
    }

    fn imported_from(&self, link: &crate::link::Link, show: bool) -> Vec<Value> {
        let profile = link.profile();
        let prefix = format!("p:{profile}|ext|");
        let mut entries: Vec<(String, Value)> = link.synced(|s| {
            s.shared.iter().filter(|((c, k), _)| c == "xp" && k.starts_with(&prefix)).map(|((_, k), v)| (k.clone(), xp_value(v))).collect()
        });
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        struct Sum { meta: Value, initialized: bool, p: i64, d: i64, t: i64, progress_t: Option<i64>, saved: bool, watched: bool, completed: bool, at: Option<(i64, i64)> }
        let mut groups: HashMap<String, Sum> = HashMap::new();
        for (key, v) in entries {
            let Some(rest) = key.strip_prefix(&prefix) else { continue };
            let mut parts = rest.splitn(3, '|');
            let (Some(kind), Some(item), Some(se)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let Some(rec_show) = (match kind { "movie" => Some(false), "series" | "show" => Some(true), _ => None }) else { continue };
            if rec_show != show || check_item(item).is_err() { continue; }
            let at = if se.is_empty() { None } else {
                let Some((s, e)) = se.split_once(':') else { continue };
                let (Ok(s), Ok(e)) = (s.parse::<i64>(), e.parse::<i64>()) else { continue };
                if s < 0 || e < 0 { continue; }
                // Earlier imports wrote 0:0 for a film or a whole show: no episode, not season zero.
                (s != 0 || e != 0).then_some((s, e))
            };
            let stored = &v["meta"];
            if check_meta(stored).is_err() { continue; }
            let p = v["p"].as_i64().unwrap_or(0).max(0);
            let d = v["d"].as_i64().unwrap_or(0).max(0);
            let p = if d > 0 { p.min(d) } else { p };
            let t = v["t"].as_i64().unwrap_or(0).max(0);
            let saved = v["saved"] == true;
            let watched = v["watched"] == true;
            let completed = watched || (d > 0 && p as f64 / d as f64 > 0.95);
            let has_place = p > 0 || at.is_some() || completed;
            let sum = groups.entry(item.to_string()).or_insert_with(|| Sum {
                meta: json!({}), initialized: false, p: 0, d: 0, t: 0, progress_t: None, saved: false, watched: false, completed: false, at: None,
            });
            sum.saved |= saved;
            sum.watched |= watched;
            if !sum.initialized || t > sum.t {
                sum.meta = compact_meta(stored);
                sum.t = t;
                sum.initialized = true;
            }
            // A newer library save carries no place of its own: keep the newest episode or position the user actually has.
            if has_place && sum.progress_t.is_none_or(|old| t > old) {
                sum.p = p;
                sum.d = d;
                sum.completed = completed;
                sum.at = at;
                sum.progress_t = Some(t);
            }
        }
        let mut out: Vec<(i64, String, Value)> = groups.into_iter().map(|(item, s)| {
            let local = local_id(show, &item);
            let card = card_from_meta(show, local, &item, &s.meta);
            let title = card["title"].as_str().unwrap_or(item.as_str()).to_string();
            let progress = if s.completed { 1.0 } else if s.d > 0 { (s.p as f64 / s.d as f64).clamp(0.0, 1.0) } else { 0.0 };
            let identity = format!("{}|tmdb|{local}", if show { "show" } else { "movie" });
            let (season, episode, detail) = match s.at {
                Some((se, ep)) => (json!(se), json!(ep), json!(format!("S{se} E{ep}"))),
                None => (Value::Null, Value::Null, Value::Null),
            };
            let mut row = card.clone();
            row["card"] = card;
            row["name"] = json!(title.clone());
            let art = row["backdrop"].clone();
            row["art"] = art;
            row["identity"] = json!(identity);
            row["updated_at"] = json!(s.t);
            row["p"] = json!(s.p);
            row["progress"] = json!(progress);
            row["left"] = json!(left_text(s.p, s.d));
            row["completed"] = json!(s.completed);
            row["saved"] = json!(s.saved);
            row["watched"] = json!(s.watched);
            row["state"] = json!(if s.completed { if show { "caught_up" } else { "watched" } } else { "in_progress" });
            row["season"] = season;
            row["episode"] = episode;
            row["detail"] = detail;
            row["episode_name"] = Value::Null;
            row["up_next"] = json!(false);
            row["new_episode"] = json!(false);
            row["play"] = Value::Null;
            (s.t, title, row)
        }).collect();
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        out.into_iter().map(|(_, _, row)| row).collect()
    }
}

fn xp_key(profile: &str, show: bool, item: &str, at: Option<(i64, i64)>) -> String {
    let se = at.map(|(s, e)| format!("{s}:{e}")).unwrap_or_default();
    format!("p:{profile}|ext|{}|{item}|{se}", kind_of(show))
}

/// Shape checks on the fields people and add-ons supply.
fn check_item(item: &str) -> Result<(), String> {
    if item.is_empty() || item.len() > 200 || item.chars().any(|c| c == '|' || c.is_control()) {
        return Err("That title id can't be used.".into());
    }
    Ok(())
}

fn check_kind(meta: &Value, show: bool) -> Result<(), String> {
    if let Some(t) = meta.get("type").filter(|v| !v.is_null()).and_then(Value::as_str) {
        if t != kind_of(show) {
            return Err("The title's type doesn't match its kind.".into());
        }
    }
    Ok(())
}

fn check_meta(meta: &Value) -> Result<(), String> {
    let Some(o) = meta.as_object() else { return Err("The title's details must be a JSON object.".into()) };
    let name = o.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).ok_or("The title has no name.")?;
    if name.chars().count() > 500 { return Err("The title's name is too long.".into()); }
    let text_field = |k: &str| -> Result<(), String> {
        match o.get(k) {
            None | Some(Value::Null) | Some(Value::String(_)) => Ok(()),
            _ => Err(format!("The title's details have a bad {k}.")),
        }
    };
    for k in ["id", "poster", "background", "backdrop", "logo", "description", "overview", "releaseInfo", "released", "status", "tagline", "imdb_id", "imdbId"] {
        text_field(k)?;
    }
    if let Some(t) = o.get("type").filter(|v| !v.is_null()) {
        let t = t.as_str().ok_or("The title's details have a bad type.")?;
        if !matches!(t, "movie" | "series") { return Err("The title's details have a bad type.".into()); }
    }
    for k in ["runtime", "imdbRating", "rating", "year", "imdbVotes", "vote_average", "vote_count"] {
        if let Some(v) = o.get(k).filter(|v| !v.is_null()) {
            if !(v.is_string() || v.is_number()) { return Err(format!("The title's details have a bad {k}.")); }
        }
    }
    if let Some(g) = o.get("genres").filter(|v| !v.is_null()) {
        let arr = g.as_array().ok_or("The title's details have bad genres.")?;
        if arr.iter().any(|x| !x.is_string()) { return Err("The title's details have bad genres.".into()); }
    }
    if let Some(g) = o.get("genre").filter(|v| !v.is_null()) {
        if !(g.is_string() || g.as_array().is_some_and(|a| a.iter().all(Value::is_string))) {
            return Err("The title's details have bad genres.".into());
        }
    }
    if let Some(c) = o.get("cast").filter(|v| !v.is_null()) {
        if !c.is_array() { return Err("The title's details have a bad cast.".into()); }
    }
    if let Some(v) = o.get("videos").filter(|v| !v.is_null()) {
        let arr = v.as_array().ok_or("The title's details have bad videos.")?;
        for e in arr {
            let e = e.as_object().ok_or("The title's details have bad videos.")?;
            for k in ["season", "episode", "number"] {
                if let Some(x) = e.get(k).filter(|x| !x.is_null()) {
                    if !(x.is_i64() || x.is_u64() || x.as_str().is_some_and(|s| s.parse::<i64>().is_ok())) {
                        return Err("The title's details have bad videos.".into());
                    }
                }
            }
        }
    }
    if serde_json::to_vec(meta).map(|b| b.len()).unwrap_or(usize::MAX) > META_MOST {
        return Err("The title's details are too large.".into());
    }
    Ok(())
}

const CARD_FIELDS: [&str; 38] = [
    "id", "type", "name", "poster", "posterShape", "background", "backdrop", "logo", "description", "overview",
    "releaseInfo", "released", "year", "runtime", "imdbRating", "rating", "genres", "genre", "imdb_id", "imdbId",
    "imdbVotes", "vote_average", "vote_count", "status", "originalLanguage", "language", "nsfw", "adult", "ageRating",
    "certification", "tagline", "networks", "network", "originalTitle", "moviedb_id", "cast", "director", "writer",
];

/// Whether a metadata value says something: null, blank text and empty arrays or objects don't.
fn present_meta(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

/// Copies what `from` says into `into`, keeping `into`'s existing non-blank fields unless `overwrite`.
pub(crate) fn merge_meta(into: &mut Value, from: &Value, overwrite: bool) {
    if !into.is_object() { *into = json!({}); }
    let Some(to) = into.as_object_mut() else { return };
    for (k, v) in from.as_object().into_iter().flatten() {
        if !present_meta(v) { continue; }
        let blank = to.get(k).is_none_or(|o| !present_meta(o));
        if blank || overwrite { to.insert(k.clone(), v.clone()); }
    }
}

/// The fields a Library card and activity row need, without an add-on's full episode list or streams.
pub(crate) fn compact_meta(meta: &Value) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(o) = meta.as_object() {
        for k in CARD_FIELDS {
            if let Some(v) = o.get(k).filter(|v| !v.is_null()) { out.insert(k.to_string(), v.clone()); }
        }
    }
    Value::Object(out)
}

fn imdb_of(item: &str, meta: &Value) -> Option<String> {
    [meta.get("imdb_id"), meta.get("imdbId"), meta.get("id")].into_iter().flatten()
        .filter_map(Value::as_str).chain(std::iter::once(item)).find_map(imdb_id)
}

fn imdb_id(text: &str) -> Option<String> {
    let t = text.trim();
    let rest = t.strip_prefix("tt")?;
    (!rest.is_empty() && rest.len() <= 12 && rest.bytes().all(|b| b.is_ascii_digit())).then(|| t.to_string())
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse::<f64>().ok()).filter(|n| n.is_finite())
}

fn int_of(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse::<i64>().ok())
}

fn image_url(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|u| u.starts_with("http://") || u.starts_with("https://")).map(String::from)
}

fn first_number(s: &str) -> Option<i64> {
    let run: String = s.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
    run.parse().ok()
}

fn minutes_of(v: &Value) -> Option<i64> {
    let clamp = |n: i64| (1..=100_000).contains(&n).then_some(n);
    if let Some(n) = v.as_i64() { return clamp(n); }
    if let Some(f) = v.as_f64() { return (f.is_finite() && f > 0.0 && f <= 100_000.0).then(|| f.round() as i64).filter(|n| *n > 0); }
    let s = v.as_str()?.trim().to_lowercase();
    if let Some((h, rest)) = s.split_once('h') {
        let h = first_number(h)?.min(1000);
        let m = first_number(rest).unwrap_or(0).min(1000);
        return clamp(h.saturating_mul(60).saturating_add(m));
    }
    first_number(&s).and_then(clamp)
}

fn year_of(meta: &Value) -> Option<i64> {
    let own = |v: &Value| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok())).filter(|y| (1880..=2100).contains(y));
    own(&meta["year"]).or_else(|| {
        let s = meta["releaseInfo"].as_str().or_else(|| meta["released"].as_str())?;
        s.split(|c: char| !c.is_ascii_digit()).find_map(|p| (p.len() == 4).then(|| p.parse::<i64>().ok()).flatten()).filter(|y| (1880..=2100).contains(y))
    })
}

fn rating_of(meta: &Value) -> Option<f64> {
    number(&meta["imdbRating"]).or_else(|| number(&meta["rating"])).filter(|n| *n > 0.0 && *n <= 10.0)
}

fn names_of(v: &Value) -> Vec<String> {
    match v {
        Value::String(_) => text(v).into_iter().collect(),
        Value::Array(a) => a.iter().filter_map(|x| text(x).or_else(|| x.as_object().and_then(|o| text(o.get("name")?)))).collect(),
        _ => Vec::new(),
    }
}

fn genres_of(meta: &Value) -> Vec<String> {
    let mut all = names_of(&meta["genres"]);
    if all.is_empty() { all = names_of(&meta["genre"]); }
    let mut out: Vec<String> = Vec::new();
    for g in all { if !out.contains(&g) { out.push(g); } if out.len() >= 32 { break; } }
    out
}

fn seasons_of(meta: &Value) -> Option<i64> {
    let videos = meta["videos"].as_array().into_iter().flatten().filter_map(|v| int_of(&v["season"])).filter(|s| *s > 0).max();
    videos
        .or_else(|| int_of(&meta["number_of_seasons"]).filter(|s| *s > 0))
        .or_else(|| match &meta["seasons"] {
            Value::Number(_) => int_of(&meta["seasons"]).filter(|s| *s > 0),
            Value::Array(a) => a.iter().filter_map(|s| int_of(s).or_else(|| int_of(&s["season_number"]))).filter(|s| *s > 0).max(),
            _ => None,
        })
}

fn status_of(meta: &Value) -> Option<String> {
    text(&meta["status"]).map(|s| match s.as_str() { "Continuing" => "Returning".to_string(), _ => s })
}

fn episodes_of(meta: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = meta["videos"].as_array().into_iter().flatten().filter_map(|v| {
        let season = int_of(&v["season"]).unwrap_or(0).max(0);
        let episode = int_of(&v["episode"]).or_else(|| int_of(&v["number"]))?.max(0);
        let name = text(&v["name"]).or_else(|| text(&v["title"]));
        let overview = text(&v["overview"]).or_else(|| text(&v["description"]));
        let still = image_url(&v["thumbnail"]).or_else(|| image_url(&v["still"]));
        let air = text(&v["released"]).or_else(|| text(&v["airDate"])).map(|d| d.chars().take(10).collect::<String>()).filter(|d| !d.is_empty());
        let runtime = minutes_of(&v["runtime"]);
        Some(json!({ "season": season, "episode": episode, "name": name, "overview": overview, "still": still, "airDate": air, "runtime": runtime }))
    }).collect();
    out.sort_by_key(|e| (e["season"].as_i64().unwrap_or(0), e["episode"].as_i64().unwrap_or(0)));
    out
}

fn details_of(t: &ExtTitle) -> Value {
    let meta = &t.meta;
    let title = text(&meta["name"]).unwrap_or_else(|| t.item.clone());
    let imdb_rating = number(&meta["imdbRating"]).filter(|n| *n > 0.0 && *n <= 10.0);
    let score = imdb_rating.or_else(|| number(&meta["rating"]).filter(|n| *n > 0.0 && *n <= 10.0));
    let rated_by = if imdb_rating.is_some() { Some("IMDb".to_string()) } else { text(&meta["ratedBy"]) };
    let votes = number(&meta["imdbVotes"]).or_else(|| number(&meta["vote_count"])).filter(|n| *n >= 0.0).map(|n| n.min(i64::MAX as f64) as i64);
    let cast: Vec<Value> = names_of(&meta["cast"]).into_iter().take(40).enumerate()
        .map(|(n, name)| json!({ "id": n as i64, "name": name, "role": null, "photo": null })).collect();
    let mut crew: Vec<Value> = Vec::new();
    for (names, role) in [(&meta["director"], "Director"), (&meta["writer"], "Writer")] {
        for name in names_of(names).into_iter().take(20) {
            crew.push(json!({ "id": 0, "name": name, "role": role, "photo": null }));
        }
    }
    let mut networks = names_of(&meta["networks"]);
    if networks.is_empty() { networks = names_of(&meta["network"]); }
    let seasons = if t.show { seasons_of(meta) } else { None };
    let original_title = text(&meta["originalTitle"]).unwrap_or_else(|| title.clone());
    json!({
        "tmdb": t.local, "movie": !t.show, "title": title, "logo": image_url(&meta["logo"]),
        "backdrop": image_url(&meta["background"]).or_else(|| image_url(&meta["backdrop"])), "poster": image_url(&meta["poster"]),
        "year": year_of(meta), "tagline": text(&meta["tagline"]), "overview": text(&meta["description"]).or_else(|| text(&meta["overview"])),
        "ageRating": text(&meta["ageRating"]).or_else(|| text(&meta["certification"])), "runtime": minutes_of(&meta["runtime"]),
        "tmdbScore": score, "ratedBy": rated_by, "votes": votes, "genres": genres_of(meta), "cast": cast, "crew": crew,
        "imdb": t.imdb, "collectionName": null, "collection": [], "recommendations": [], "review": null,
        "status": status_of(meta), "nextEpisode": null, "networks": networks, "seasons": seasons, "seasonPosters": {},
        "originalLanguage": text(&meta["originalLanguage"]).or_else(|| text(&meta["language"])),
        "nsfw": meta["nsfw"] == true || meta["adult"] == true, "originalTitle": original_title,
    })
}

fn card_from_meta(show: bool, local: i64, item: &str, meta: &Value) -> Value {
    let title = text(&meta["name"]).unwrap_or_else(|| item.to_string());
    let original = text(&meta["originalTitle"]).unwrap_or_else(|| title.clone());
    json!({
        "key": format!("{}:{local}", if show { "show" } else { "movie" }), "title": title,
        "poster": image_url(&meta["poster"]), "backdrop": image_url(&meta["background"]).or_else(|| image_url(&meta["backdrop"])),
        "year": year_of(meta), "rating": rating_of(meta), "overview": text(&meta["description"]).or_else(|| text(&meta["overview"])),
        "tmdb": local, "show": show, "genres": genres_of(meta),
        "originalLanguage": text(&meta["originalLanguage"]).or_else(|| text(&meta["language"])),
        "nsfw": meta["nsfw"] == true || meta["adult"] == true, "quality": 0, "originalTitle": original,
    })
}

/// The same card fields as the title page's card_of, with the page's rating order (IMDb first, each in range).
fn card_of_meta(show: bool, local: i64, item: &str, meta: &Value) -> Value {
    let mut card = card_from_meta(show, local, item, meta);
    let score = number(&meta["imdbRating"]).filter(|n| *n > 0.0 && *n <= 10.0)
        .or_else(|| number(&meta["rating"]).filter(|n| *n > 0.0 && *n <= 10.0));
    card["rating"] = json!(score);
    card
}

fn p_of(v: &Value) -> i64 { v["p"].as_i64().unwrap_or(0).max(0) }
fn d_of(v: &Value) -> i64 { v["d"].as_i64().unwrap_or(0).max(0) }

fn left_text(p: i64, d: i64) -> Option<String> {
    if d <= p { return None; }
    let m = (d.saturating_sub(p) / 60_000).max(1);
    Some(if m >= 60 { format!("{}h {}m left", m / 60, m % 60) } else { format!("{m}m left") })
}

#[cfg(test)]
#[path = "ext_titles_tests.rs"]
mod tests;
