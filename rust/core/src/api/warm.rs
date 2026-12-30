//! Build the same views as the API off the request threads. One pending notification is
//! enough: the next pass always reads the latest published index and positions.
//!
//! A completed pass is memoised by its inputs (the catalogue fingerprint, the observed
//! watching/owned digests and the owned revisions): a signal that changes none of them —
//! a rescan that found nothing new, or a rebuild of unchanged inputs (which publishes a
//! fresh index Arc but the same fingerprint) — does not rebuild the homes or re-run
//! identical jobs. On embedded
//! Android (Fire TV/phone, where this core shares the UI's process and CPU) the pass is
//! deliberately smaller: the client foreground-requests visible cards and lookaheads the
//! next shelf itself, so deep-shelf artwork, the desktop-only w500 posters and most title
//! jobs are skipped there and two workers trickle the rest. Featured, watching and owned
//! warming are unchanged everywhere, as is every desktop/standalone pass. Embedded passes
//! also build only the current home (the one most recently asked for; Movies until one is):
//! before the first home request they build none at all, so startup does not spend CPU on a
//! speculative Movies home, while watching and owned-library warming still run. Once a home
//! is requested, the other home is deferred until it becomes current instead of paying for
//! both builds before the first artwork is capped.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{mpsc, OnceLock};

/// Title (and its first-season) jobs per pass: featured first, then continue-watching, then shelves,
/// then recent owned titles fill what is left. Artwork still follows every card below.
const MAX_TITLE_JOBS: usize = 60;
/// Owned titles warmed per pass (the owned list is newest-first, so these are the recent ones).
const MAX_OWNED_WARM: usize = 40;
/// Keep-watching rows warmed per pass, matching the API's visible row limit (`visible_watching`
/// returns at most 24), so watching artwork and titles cannot grow unbounded in the plan.
const MAX_WATCHING_WARM: usize = 24;
/// Title jobs on embedded Android: featured is 6 per home and planned first, then
/// watching, so this keeps hero + continue-watching titles warm and drops most
/// shelf/owned title jobs (their artwork still warms; their pages fetch on open).
const ANDROID_MAX_TITLE_JOBS: usize = 24;
/// Warm workers on embedded Android (4 elsewhere): two trickling jobs cannot
/// burst-starve scrolling, which shares this process.
const ANDROID_WARM_WORKERS: usize = 2;

/// The inputs a pass reads, captured when it starts and held when it completes: the
/// catalogue fingerprint (`Index::fingerprint`, the stamp `rebuild` already trusts to reuse
/// or skip a catalogue — stable across rebuilds of unchanged inputs, unlike the index Arc,
/// and changed whenever a genuinely different catalogue is published), the observed
/// watching/owned digests, the owned revisions, and what homes the pass planned
/// (`HomePlan`). Keying on the fingerprint value also frees the warmer from keeping the
/// previous index alive after it is replaced. Desktop keys carry `Both` because both homes
/// are always planned; embedded keys carry `Deferred` (watching/owned only, before the
/// first home request) or `Current(shows)`, so that first request re-warms the home.
type WarmedKey = (u64, [Option<u64>; 2], OwnedRevs, HomePlan);

/// Which homes a pass builds and plans, and the home component of the memo key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HomePlan {
    Both,
    Deferred,
    Current(bool),
}

#[derive(Default)]
pub(super) struct Warmer {
    signal: OnceLock<mpsc::SyncSender<()>>,
    observed: Mutex<[Option<u64>; 2]>,
    /// Bumped by every request: a pass started for an older generation stops between jobs.
    generation: AtomicU64,
    /// Inputs of the last completed pass. A signal with identical inputs would rebuild the
    /// same homes and re-run the same jobs, so the warm thread skips it. Only that thread
    /// writes here, and only after a pass finished without going stale.
    warmed: Mutex<Option<WarmedKey>>,
    /// The home kind most recently asked for (false = Movies, true = Shows); None before the
    /// first home request this process. Set by `note_home` from the request path.
    current_home: Mutex<Option<bool>>,
}

impl Warmer {
    pub(super) fn start(&self, core: Arc<Core>) {
        let (tx, rx) = mpsc::sync_channel(1);
        if self.signal.set(tx).is_err() {
            return;
        }
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                while crate::skips::playback_wanted() {
                    std::thread::sleep(Duration::from_secs(2));
                }
                // Coalesce notifications received while playback was active.
                while rx.try_recv().is_ok() {}
                let gen = core.api.warm.generation();
                // Diagnostic stages (temporary): an embedded core warms only at stage G with
                // JASKTV_WARM=1 (and stock H); F in particular must stay warm-free. The warm
                // thread itself still starts — it is part of the skeleton being measured.
                if core.link.in_app() && !crate::warm_allowed() {
                    continue;
                }
                // An app in the tray has no page to have ready.
                if core.link.in_app() && !crate::has_window() {
                    continue;
                }
                if let Some(ix) = core.api.index() {
                    let key = core.api.warm.warmed_key(&core, &ix);
                    if core.api.warm.already_warmed(&key) {
                        continue;
                    }
                    if pass(&core, &ix, gen) {
                        core.api.warm.mark_warmed(key);
                    }
                }
            }
        });
    }

    pub(super) fn request(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        if let Some(tx) = self.signal.get() {
            let _ = tx.try_send(());
        }
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    fn stale(&self, gen: u64) -> bool {
        self.generation() != gen
    }

    /// Records the home just asked for. A route change bumps the generation — cancelling any
    /// in-flight pass planned for the previous home — and requests a fresh pass for the new
    /// one (which also covers an account/catalogue change arriving as a different home).
    /// Re-asking for the same home (a background refresh) changes nothing.
    pub(super) fn note_home(&self, shows: bool) {
        {
            let mut current = self.current_home.lock().unwrap();
            if *current == Some(shows) {
                return;
            }
            *current = Some(shows);
        }
        self.request();
    }

    fn current_home_shows(&self) -> Option<bool> {
        *self.current_home.lock().unwrap()
    }

    // These views are assembled on demand between index rebuilds. Ignore position ticks,
    // play URLs and episode queues. Only a change in the artwork or selection matters.
    pub(super) fn observe(&self, rows: &[Value], watching: bool) {
        let mut hash = DefaultHasher::new();
        for row in rows {
            let card = if watching { &row["card"] } else { row };
            for field in ["key", "tmdb", "poster", "backdrop", "networkLogo"] {
                card[field].hash(&mut hash);
            }
            row["detail"].hash(&mut hash);
            row["art"].hash(&mut hash);
        }
        let digest = hash.finish();
        let previous = self.observed.lock().unwrap()[watching as usize].replace(digest);
        if previous != Some(digest) {
            self.request();
        }
    }

    fn warmed_key(&self, core: &Core, ix: &Arc<Index>) -> WarmedKey {
        let digests = *self.observed.lock().unwrap();
        (
            ix.fingerprint,
            digests,
            owned_revisions(core),
            plan_home_key(core, self.current_home_shows()),
        )
    }

    fn already_warmed(&self, key: &WarmedKey) -> bool {
        self.warmed
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(fingerprint, digests, revs, home)| {
                *fingerprint == key.0 && *digests == key.1 && *revs == key.2 && *home == key.3
            })
    }

    fn mark_warmed(&self, key: WarmedKey) {
        *self.warmed.lock().unwrap() = Some(key);
    }
}

/// Embedded Android: this core shares the client's process and CPU (see the module doc).
fn embedded_android(core: &Core) -> bool {
    cfg!(target_os = "android") && core.link.in_app()
}

/// The homes (false = Movies, true = Shows) a pass builds a plan from, in build order.
/// Embedded Android builds only the current home — the other is deferred until it becomes
/// current, and none is built before the first home request — while desktop/standalone
/// keeps warming both, Movies first.
fn homes_to_warm(embedded: bool, current_shows: Option<bool>) -> Vec<bool> {
    if embedded {
        match current_shows {
            Some(shows) => vec![shows],
            None => Vec::new(),
        }
    } else {
        vec![false, true]
    }
}

/// The current-home component of a memo key: `Both` on desktop (where both homes are always
/// planned, so a route switch must not re-run a whole pass), `Deferred` on embedded Android
/// before the first home request, and `Current(shows)` once a home has been requested.
fn home_plan(embedded: bool, current_shows: Option<bool>) -> HomePlan {
    if !embedded {
        HomePlan::Both
    } else {
        match current_shows {
            Some(shows) => HomePlan::Current(shows),
            None => HomePlan::Deferred,
        }
    }
}

fn plan_home_key(core: &Core, current_shows: Option<bool>) -> HomePlan {
    home_plan(embedded_android(core), current_shows)
}

#[derive(Clone, Hash, Eq, PartialEq)]
enum Job {
    Image(String),
    Title(bool, i64),
    Season(i64, i64),
}

// Match Rune's net::image. Never send a provider URL or local media path to TMDB.
fn image(src: &str, size: &str) -> Option<String> {
    if let Some(path) = src.strip_prefix("/img/t/p/") {
        return Some(format!("t/p/{path}"));
    }
    let file = if let Some(path) = src
        .strip_prefix("https://image.tmdb.org/t/p/")
        .or_else(|| src.strip_prefix("http://image.tmdb.org/t/p/"))
    {
        path.split_once('/')?.1
    } else {
        src.strip_prefix('/')?
    };
    if file.is_empty() || file.contains('/') {
        return None;
    }
    Some(format!("t/p/{size}/{file}"))
}

struct Plan {
    seen: HashSet<Job>,
    jobs: Vec<Job>,
    titles: usize,
    title_budget: usize,
}

impl Default for Plan {
    fn default() -> Self {
        Plan {
            seen: HashSet::new(),
            jobs: Vec::new(),
            titles: 0,
            title_budget: MAX_TITLE_JOBS,
        }
    }
}

impl Plan {
    fn add(&mut self, job: Job) -> bool {
        if self.seen.insert(job.clone()) {
            self.jobs.push(job);
            true
        } else {
            false
        }
    }

    fn art(&mut self, src: &Value, size: &str) {
        if let Some(path) = src.as_str().and_then(|s| image(s, size)) {
            self.add(Job::Image(path));
        }
    }

    fn card(&mut self, card: &Value, title: bool) {
        self.art(&card["poster"], "w342");
        self.art(&card["networkLogo"], "w154");
        if title && self.titles < self.title_budget {
            if let Some(id) = card["tmdb"].as_i64().filter(|id| *id > 0) {
                let show = card["show"] == true;
                if self.add(Job::Title(show, id)) {
                    self.titles += 1;
                    if show {
                        self.add(Job::Season(id, 1));
                    }
                }
            }
        }
    }

    fn watching(&mut self, rows: &[Value]) {
        for row in rows.iter().take(MAX_WATCHING_WARM) {
            let card = &row["card"];
            let art = &row["art"];
            self.art(
                if art.is_string() {
                    art
                } else {
                    &card["poster"]
                },
                "w300",
            );
            self.art(
                if art.is_string() {
                    art
                } else if card["backdrop"].is_string() {
                    &card["backdrop"]
                } else {
                    &card["poster"]
                },
                "w780",
            );
            self.card(card, true);
            // Both owned and provider watching rows expose the episode as "S<n> E<m>".
            if card["show"] == true {
                let n = row["detail"]
                    .as_str()
                    .and_then(|s| s.strip_prefix('S'))
                    .and_then(|s| s.split_once(" E"))
                    .and_then(|(n, _)| n.parse().ok());
                if let (Some(id), Some(n)) = (card["tmdb"].as_i64(), n) {
                    self.add(Job::Season(id, n));
                }
            }
        }
    }
}

fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

// Fill the same provider cache as Api::title. Rune opens the last episode with progress
// in episode order, including completed episodes outside Keep watching. Own files win.
fn warm_series(
    core: &Core,
    ix: &Index,
    id: i64,
    mine: &[Owned],
    positions: &serde_json::Map<String, Value>,
) -> Option<i64> {
    let best = Api::recent_show(ix, id, positions);
    let local = mine.iter().find(|o| o.show && o.tmdb == Some(id));
    let mut resume = local.and_then(|o| {
        o.files.iter().rev().find_map(|f| {
            let pos = positions.get(f["mediaKey"].as_str()?)?;
            f["season"]
                .as_i64()
                .filter(|_| pos["p"].as_i64().unwrap_or(0) > 0)
        })
    });
    if let Some(c) = best {
        let prefix = format!("ep|{}|{}/", ix.logins[c.login].uid, c.series);
        if local.is_none() && positions.keys().any(|key| key.starts_with(&prefix)) {
            let episodes = core
                .api
                .provider_episodes(core, ix, c.login, &c.series, &positions);
            resume = episodes
                .iter()
                .rev()
                .find(|e| e["position"]["p"].as_i64().unwrap_or(0) > 0)
                .and_then(|e| e["season"].as_i64());
        } else {
            // Same fresh get_series_info as provider_episodes, without building playback URLs.
            core.api.series_info(core, ix, c.login, &c.series, true);
        }
    }
    resume
}

/// True only when the whole pass ran to completion unstale — the caller memoises its
/// inputs then, and a superseded pass must never be mistaken for a completed one.
fn pass(core: &Core, ix: &Index, gen: u64) -> bool {
    // Library notifications can arrive before the first populated rebuild.
    if ix.count(false) + ix.count(true) == 0 {
        return false;
    }
    // Already superseded on entry (a rebuild landed while this signal queued): do not
    // spend the two home builds planning a pass that will be thrown away.
    if core.api.warm.stale(gen) {
        return false;
    }
    let start = Instant::now();
    eprintln!(
        "api: warm start, {} films, {} shows",
        ix.count(false),
        ix.count(true)
    );
    // Embedded Android runs this core inside the client process: see the module doc. There a
    // pass builds only the current home (the other waits until it is asked for); desktop
    // still builds both, concurrently. Either way the logo lookups stay with the title jobs,
    // so the homes don't fetch details serially.
    let embedded_android = embedded_android(core);
    let (homes, watching) = if embedded_android {
        let homes: Vec<Value> = homes_to_warm(true, core.api.warm.current_home_shows())
            .into_iter()
            .map(|shows| core.api.home(core, ix, shows, false, false))
            .collect();
        (homes, core.api.watching(core, ix))
    } else {
        std::thread::scope(|scope| {
            let movies = scope.spawn(|| core.api.home(core, ix, false, false, false));
            let shows = scope.spawn(|| core.api.home(core, ix, true, false, false));
            let watching = core.api.watching(core, ix);
            (
                vec![movies.join().unwrap(), shows.join().unwrap()],
                watching,
            )
        })
    };
    if core.api.warm.stale(gen) {
        eprintln!("api: warm pass superseded before planning");
        return false;
    }
    // Playback started while the home was building: don't plan (let alone run jobs) into it.
    // Requeue; the warm thread waits playback out before its next pass.
    if crate::skips::playback_wanted() {
        core.api.warm.request();
        return false;
    }
    let mut plan = Plan::default();
    if embedded_android {
        plan.title_budget = ANDROID_MAX_TITLE_JOBS;
    }
    for home in &homes {
        for card in rows(&home["featured"]) {
            plan.art(&card["backdrop"], "w1280");
            plan.card(card, true);
        }
    }
    plan.watching(&watching);
    // The profile's own rows come last here, wherever the page has them, and their pages aren't fetched ahead: for a show
    // that asks its playlist's provider.
    let shelves: Vec<Vec<&Value>> = homes.iter().map(|h| {
        let (own, others): (Vec<&Value>, Vec<&Value>) = rows(&h["shelves"]).iter().partition(|s| personal::is(s));
        others.into_iter().chain(own).collect()
    }).collect();
    for i in 0..shelves.iter().map(Vec::len).max().unwrap_or(0) {
        // Deep shelves are not warmed on embedded Android (module doc): the client
        // requests them foreground/ahead as they scroll into view.
        if embedded_android && i >= 2 {
            continue;
        }
        for shelf in shelves.iter().filter_map(|s| s.get(i)) {
            for card in rows(&shelf["items"]) {
                if shelf["style"] == "wide" {
                    plan.art(&card["backdrop"], "w780");
                }
                plan.card(card, i < 2 && !personal::is(shelf));
            }
        }
    }
    for home in &homes {
        // Compose desktop asks for larger posters. Limit these to the small poster shelves.
        // (Embedded Android shows w342 posters, so w500 warming there is pure waste.)
        if !embedded_android {
            for shelf in rows(&home["shelves"])
                .iter()
                .filter(|s| s["style"] == "posters")
            {
                for card in rows(&shelf["items"]) {
                    plan.art(&card["poster"], "w500");
                }
            }
        }
        // Library titles open from Library and "On your server": warm their pages and first seasons too.
        for card in rows(&home["owned"]).iter().take(MAX_OWNED_WARM) {
            plan.card(card, true);
        }
    }
    let positions = core.api.positions(core);
    let mine = owned_snapshot(core);
    if homes.is_empty() {
        // Embedded Android before the first home request: no home was built, but keep
        // warming the library's own titles, which a home's `owned` row would carry.
        for owned in mine.iter().take(MAX_OWNED_WARM) {
            plan.card(&owned.card, true);
        }
    }
    // Fill title caches before the long queue of artwork and season guides.
    plan.jobs.sort_by_key(|job| !matches!(job, Job::Title(..)));
    let count = plan.jobs.len();
    let titles = plan
        .jobs
        .iter()
        .filter(|j| matches!(j, Job::Title(..)))
        .count();
    let seasons = plan
        .jobs
        .iter()
        .filter(|j| matches!(j, Job::Season(..)))
        .count();
    let guides = Mutex::new(plan.seen);
    let jobs = Mutex::new(plan.jobs.into_iter());
    let workers = if embedded_android {
        ANDROID_WARM_WORKERS
    } else {
        4
    };
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                if core.api.warm.stale(gen) {
                    break;
                }
                if crate::skips::playback_wanted() {
                    core.api.warm.request();
                    break;
                }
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
                    Some(Job::Season(id, n)) => {
                        season(core, &id.to_string(), &n.to_string());
                    }
                    None => break,
                }
                std::thread::yield_now();
                // A breath between jobs on embedded Android: image hits are quick
                // disk/cache work, and back-to-back jobs still starve scrolling.
                if embedded_android {
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
        }
    });
    if crate::skips::playback_wanted() {
        return false;
    }
    if core.api.warm.stale(gen) {
        eprintln!("api: warm pass superseded during jobs");
        return false;
    }
    let extra = guides.into_inner().unwrap().len() - count;
    eprintln!(
        "api: warm checked {} images, {titles} titles incl. logos, {} seasons in {:.1}s",
        count - titles - seasons,
        seasons + extra,
        start.elapsed().as_secs_f32()
    );
    true
}

#[cfg(test)]
mod warm_tests {
    use super::*;

    #[test]
    fn request_supersedes_the_current_generation() {
        let w = Warmer::default();
        let gen = w.generation();
        assert!(!w.stale(gen));
        w.request();
        assert!(w.stale(gen));
        assert!(!w.stale(w.generation()));
    }

    #[test]
    fn title_jobs_are_bounded_by_budget() {
        let mut plan = Plan::default();
        for i in 0..200 {
            plan.card(&json!({ "poster": "https://image.tmdb.org/t/p/w342/x.jpg", "networkLogo": null, "tmdb": 1000 + i, "show": true }), true);
        }
        assert_eq!(plan.titles, MAX_TITLE_JOBS);
        assert_eq!(
            plan.jobs
                .iter()
                .filter(|j| matches!(j, Job::Title(..)))
                .count(),
            MAX_TITLE_JOBS
        );
        // Artwork is still planned for every card; title/season jobs stop at the budget.
        assert_eq!(
            plan.jobs
                .iter()
                .filter(|j| matches!(j, Job::Season(..)))
                .count(),
            MAX_TITLE_JOBS
        );
    }

    #[test]
    fn watching_jobs_are_bounded_by_visible_rows() {
        let mut plan = Plan::default();
        let rows: Vec<Value> = (0..200)
            .map(|i| {
                json!({
                    "card": {
                        "key": format!("k{i}"),
                        "tmdb": 1000 + i,
                        "show": false,
                        "poster": format!("https://image.tmdb.org/t/p/w342/p{i}.jpg"),
                        "networkLogo": null
                    },
                    "art": format!("https://image.tmdb.org/t/p/w300/a{i}.jpg"),
                    "detail": null
                })
            })
            .collect();
        plan.watching(&rows);
        assert_eq!(plan.titles, MAX_WATCHING_WARM);
        assert_eq!(
            plan.jobs
                .iter()
                .filter(|j| matches!(j, Job::Image(..)))
                .count(),
            MAX_WATCHING_WARM * 3
        );
        assert!(plan.jobs.contains(&Job::Image("t/p/w300/a0.jpg".into())));
        assert!(
            !plan
                .jobs
                .contains(&Job::Image(format!("t/p/w300/a{MAX_WATCHING_WARM}.jpg")))
        );
    }

    #[test]
    fn warmed_memo_keys_on_inputs_not_index_identity() {
        // The memo is what stops a rebuild of unchanged inputs (a fresh index Arc carrying the
        // same fingerprint) or a rescan that found nothing new from re-running a whole pass:
        // identical inputs must hit it, and any changed input must miss it.
        let w = Warmer::default();
        let revs = OwnedRevs {
            local: 1,
            jellyfin: 2,
            remote: 3,
            probes: 4,
        };
        let key: WarmedKey = (7, [Some(11), None], revs, HomePlan::Current(false));
        assert!(!w.already_warmed(&key), "nothing warmed yet");
        w.mark_warmed(key);
        assert!(
            w.already_warmed(&key),
            "same fingerprint, digests, revisions and home: memoised"
        );
        assert!(
            !w.already_warmed(&(8, key.1, revs, HomePlan::Current(false))),
            "a genuinely changed catalogue re-warms"
        );
        assert!(
            !w.already_warmed(&(7, [Some(12), None], revs, HomePlan::Current(false))),
            "a changed watching digest re-warms"
        );
        assert!(
            !w.already_warmed(&(7, key.1, OwnedRevs { local: 9, ..revs }, HomePlan::Current(false))),
            "changed owned revisions re-warm"
        );
        assert!(
            !w.already_warmed(&(7, key.1, revs, HomePlan::Current(true))),
            "switching the current home re-warms that home"
        );
        assert!(
            !w.already_warmed(&(7, key.1, revs, HomePlan::Deferred)),
            "the pre-request deferred pass is distinct from warming Movies"
        );
    }

    #[test]
    fn embedded_warm_builds_only_the_current_home_after_it_is_requested() {
        assert_eq!(homes_to_warm(true, Some(false)), vec![false]);
        assert_eq!(homes_to_warm(true, Some(true)), vec![true]);
        assert_eq!(
            homes_to_warm(true, None),
            Vec::<bool>::new(),
            "before any home request embedded Android defers home building"
        );
        assert_eq!(
            homes_to_warm(false, Some(true)),
            vec![false, true],
            "desktop warms both homes"
        );
        assert_eq!(homes_to_warm(false, None), vec![false, true]);
        assert_eq!(home_plan(false, None), HomePlan::Both);
        assert_eq!(home_plan(false, Some(true)), HomePlan::Both);
        assert_eq!(home_plan(true, None), HomePlan::Deferred);
        assert_eq!(home_plan(true, Some(false)), HomePlan::Current(false));
        assert_eq!(home_plan(true, Some(true)), HomePlan::Current(true));
    }

    #[test]
    fn note_home_changes_route_once_and_cancels_in_flight_work() {
        let w = Warmer::default();
        w.note_home(false);
        assert_eq!(w.current_home_shows(), Some(false));
        let gen = w.generation();
        assert!(!w.stale(gen));
        w.note_home(false); // a background refresh of the same home
        assert!(
            !w.stale(gen),
            "re-asking for the same home must not cancel a pass"
        );
        w.note_home(true); // the route changed under it
        assert!(
            w.stale(gen),
            "a route change supersedes the previous home's pass"
        );
        assert_eq!(w.current_home_shows(), Some(true));
    }

    #[test]
    fn duplicate_titles_do_not_spend_budget() {
        let mut plan = Plan::default();
        let card = json!({ "poster": null, "networkLogo": null, "tmdb": 42, "show": false });
        for _ in 0..150 {
            plan.card(&card, true);
        }
        assert_eq!(plan.titles, 1);
    }
}
