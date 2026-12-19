//! Build the same views as the API off the request threads. One pending notification is
//! enough: the next pass always reads the latest published index and positions.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{OnceLock, mpsc};

#[derive(Default)]
pub(super) struct Warmer {
    signal: OnceLock<mpsc::SyncSender<()>>,
    observed: Mutex<[Option<u64>; 2]>,
}

impl Warmer {
    pub(super) fn start(&self, core: Arc<Core>) {
        let (tx, rx) = mpsc::sync_channel(1);
        if self.signal.set(tx).is_err() { return; }
        std::thread::spawn(move || while rx.recv().is_ok() {
            if let Some(ix) = core.api.index() { pass(&core, &ix); }
        });
    }

    pub(super) fn request(&self) {
        if let Some(tx) = self.signal.get() { let _ = tx.try_send(()); }
    }

    // These views are assembled on demand between index rebuilds. Ignore position ticks,
    // play URLs and episode queues. Only a change in the artwork or selection matters.
    pub(super) fn observe(&self, rows: &[Value], watching: bool) {
        let mut hash = DefaultHasher::new();
        for row in rows {
            let card = if watching { &row["card"] } else { row };
            for field in ["key", "tmdb", "poster", "backdrop", "networkLogo"] { card[field].hash(&mut hash); }
            row["detail"].hash(&mut hash);
            row["art"].hash(&mut hash);
        }
        let digest = hash.finish();
        let previous = self.observed.lock().unwrap()[watching as usize].replace(digest);
        if previous != Some(digest) { self.request(); }
    }
}

#[derive(Clone, Hash, Eq, PartialEq)]
enum Job {
    Image(String),
    Title(bool, i64),
    Season(i64, i64),
}

// Match Rune's net::image. Never send a provider URL or local media path to TMDB.
fn image(src: &str, size: &str) -> Option<String> {
    if let Some(path) = src.strip_prefix("/img/t/p/") { return Some(format!("t/p/{path}")); }
    let file = if let Some(path) = src.strip_prefix("https://image.tmdb.org/t/p/")
        .or_else(|| src.strip_prefix("http://image.tmdb.org/t/p/")) {
        path.split_once('/')?.1
    } else {
        src.strip_prefix('/')?
    };
    if file.is_empty() || file.contains('/') { return None; }
    Some(format!("t/p/{size}/{file}"))
}

#[derive(Default)]
struct Plan {
    seen: HashSet<Job>,
    jobs: Vec<Job>,
}

impl Plan {
    fn add(&mut self, job: Job) {
        if self.seen.insert(job.clone()) { self.jobs.push(job); }
    }

    fn art(&mut self, src: &Value, size: &str) {
        if let Some(path) = src.as_str().and_then(|s| image(s, size)) { self.add(Job::Image(path)); }
    }

    fn card(&mut self, card: &Value, title: bool) {
        self.art(&card["poster"], "w342");
        self.art(&card["networkLogo"], "w154");
        if title {
            if let Some(id) = card["tmdb"].as_i64().filter(|id| *id > 0) {
                let show = card["show"] == true;
                self.add(Job::Title(show, id));
                if show { self.add(Job::Season(id, 1)); }
            }
        }
    }

    fn watching(&mut self, rows: &[Value]) {
        for row in rows {
            let card = &row["card"];
            let art = &row["art"];
            self.art(if art.is_string() { art } else { &card["poster"] }, "w300");
            self.art(if art.is_string() { art } else if card["backdrop"].is_string() { &card["backdrop"] } else { &card["poster"] }, "w780");
            self.card(card, true);
            // Both owned and provider watching rows expose the episode as "S<n> E<m>".
            if card["show"] == true {
                let n = row["detail"].as_str().and_then(|s| s.strip_prefix('S'))
                    .and_then(|s| s.split_once(" E")).and_then(|(n, _)| n.parse().ok());
                if let (Some(id), Some(n)) = (card["tmdb"].as_i64(), n) { self.add(Job::Season(id, n)); }
            }
        }
    }
}

fn rows(v: &Value) -> &[Value] { v.as_array().map(Vec::as_slice).unwrap_or_default() }

// Fill the same provider cache as Api::title. Rune opens the last episode with progress
// in episode order, including completed episodes outside Keep watching. Own files win.
fn warm_series(core: &Core, ix: &Index, id: i64, mine: &[Owned], positions: &serde_json::Map<String, Value>) -> Option<i64> {
    let best = Api::recent_show(ix, id, positions);
    let local = mine.iter().find(|o| o.show && o.tmdb == Some(id));
    let mut resume = local.and_then(|o| o.files.iter().rev().find_map(|f| {
        let pos = positions.get(f["mediaKey"].as_str()?)?;
        f["season"].as_i64().filter(|_| pos["p"].as_i64().unwrap_or(0) > 0)
    }));
    if let Some(c) = best {
        let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
        if local.is_none() && positions.keys().any(|key| key.starts_with(&prefix)) {
            let episodes = core.api.provider_episodes(core, ix, c.login, &c.series, &positions);
            resume = episodes.iter().rev().find(|e| e["position"]["p"].as_i64().unwrap_or(0) > 0)
                .and_then(|e| e["season"].as_i64());
        } else {
            // Same fresh get_series_info as provider_episodes, without building playback URLs.
            core.api.series_info(core, ix, c.login, &c.series, true);
        }
    }
    resume
}

fn pass(core: &Core, ix: &Index) {
    // Library notifications can arrive before the first populated rebuild.
    if ix.movie_order.is_empty() && ix.show_order.is_empty() { return; }
    let start = Instant::now();
    eprintln!("api: warm start, {} films, {} shows", ix.movie_order.len(), ix.show_order.len());
    // Leave the logo lookups to the title jobs so the homes don't fetch details serially.
    let (homes, watching) = std::thread::scope(|scope| {
        let movies = scope.spawn(|| core.api.home(core, ix, false, false));
        let shows = scope.spawn(|| core.api.home(core, ix, true, false));
        let watching = core.api.watching(core, ix);
        ([movies.join().unwrap(), shows.join().unwrap()], watching)
    });
    let mut plan = Plan::default();
    for home in &homes {
        for card in rows(&home["featured"]) {
            plan.art(&card["backdrop"], "w1280");
            plan.card(card, true);
        }
    }
    plan.watching(&watching);
    for i in 0..homes.iter().map(|h| rows(&h["shelves"]).len()).max().unwrap_or(0) {
        for home in &homes {
            let shelf = &home["shelves"][i];
            for card in rows(&shelf["items"]) {
                if shelf["style"] == "wide" { plan.art(&card["backdrop"], "w780"); }
                plan.card(card, i < 2);
            }
        }
    }
    for home in &homes {
        // Compose desktop asks for larger posters. Limit these to the small poster shelves.
        for shelf in rows(&home["shelves"]).iter().filter(|s| s["style"] == "posters") {
            for card in rows(&shelf["items"]) { plan.art(&card["poster"], "w500"); }
        }
        // Library titles open from Library and "On your server": warm their pages and first seasons too.
        for card in rows(&home["owned"]) { plan.card(card, true); }
        for card in rows(&home["all"]) { plan.card(card, false); }
    }
    let positions = core.api.positions(core);
    let mine = owned(core);
    // Fill title caches before the long queue of artwork and season guides.
    plan.jobs.sort_by_key(|job| !matches!(job, Job::Title(..)));
    let count = plan.jobs.len();
    let titles = plan.jobs.iter().filter(|j| matches!(j, Job::Title(..))).count();
    let seasons = plan.jobs.iter().filter(|j| matches!(j, Job::Season(..))).count();
    let guides = Mutex::new(plan.seen);
    let jobs = Mutex::new(plan.jobs.into_iter());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| loop {
                let job = jobs.lock().unwrap().next();
                match job {
                    Some(Job::Image(path)) => core.images.warm(&path),
                    Some(Job::Title(show, id)) => {
                        let detail = details(core, show, id);
                        if show {
                            if let Some(n) = warm_series(core, ix, id, &mine, &positions) {
                                if guides.lock().unwrap().insert(Job::Season(id, n)) {
                                    season(core, &id.to_string(), &n.to_string());
                                }
                            }
                        }
                        if let Some(d) = detail {
                            if let Some(path) = d["logo"].as_str().and_then(|s| image(s, "w500")) {
                                core.images.warm(&path);
                            }
                        }
                    }
                    Some(Job::Season(id, n)) => { season(core, &id.to_string(), &n.to_string()); }
                    None => break,
                }
                std::thread::yield_now();
            });
        }
    });
    let extra = guides.into_inner().unwrap().len() - count;
    eprintln!("api: warm checked {} images, {titles} titles incl. logos, {} seasons in {:.1}s",
        count - titles - seasons, seasons + extra, start.elapsed().as_secs_f32());
}
