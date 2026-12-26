//! What the followed sports have on and which channels carry it (`GET /api/live/on`), each event with its ways to
//! watch, worked out by [`jasktv_engine::live`]. Also keeps the provider's list sorted into channels, for the rest of
//! Live TV ([`super::live_pages`]).
//!
//! An answer never waits: it is the last one made, and one over a minute old starts a pass on its own thread.
//! A pass sorts the provider's list into channels (only when the list, its guide or the marks changed), refreshes
//! the schedules that are due, and joins them. The public catalogue and schedules are asked for by sport and date
//! only: nothing about the viewer or their provider goes with them.
use super::*;
use jasktv_engine::live::{
    channels::{self, Channels},
    classify::region_label,
    events::{sport_by_key, SportEvent, DAY, LOGOS as LEAGUE_LOGOS, SPORTS},
    find::{Finder, Listing, Titles},
    identity::{self, Identities},
    schedule::{self, Feed},
};
use std::io::Read;

const CHANNELS: &str = "https://iptv-org.github.io/api/channels.json";
const LOGOS: &str = "https://iptv-org.github.io/api/logos.json";
const VIEW: &str = "live/on";
/// How long an answer stands, a schedule is read from its copy, and a failed download rests.
const FRESH: Duration = Duration::from_secs(60);
const REREAD: Duration = Duration::from_secs(5 * 60);
const REST: Duration = Duration::from_secs(10 * 60);
const CATALOGUE_DAYS: u64 = 7;

pub(super) struct WhatsOn {
    dir: PathBuf,
    /// Whether an answer is wanted: wakes [`WhatsOn::run`].
    wanted: Mutex<bool>,
    wake: Condvar,
    answer: Mutex<Option<(Instant, Choices, Arc<Value>)>>,
    /// The provider's list as real channels, from the last pass. The guide shows its rows by them.
    channels: RwLock<Channels>,
    /// Goes up when `channels` is made again.
    made: AtomicU64,
}

/// The settings an answer was made for.
#[derive(Clone, Default, PartialEq)]
struct Choices {
    regions: Vec<String>,
    sports: Vec<String>,
    /// Categories kept out of sight. A device that has unlocked them still finds them in the guide.
    hidden: Vec<String>,
}

/// What a pass keeps for the next one.
#[derive(Default)]
struct Work {
    made_from: Option<u64>,
    events: Vec<SportEvent>,
    /// For a followed sport with nothing on this week: what comes first after it.
    later: Vec<Value>,
    events_for: Option<(Instant, Vec<String>)>,
    /// The schedules with something being played: their scores are read every minute.
    playing: HashSet<String>,
    failed: HashMap<String, Instant>,
    /// Each schedule as last read, by name: a week of a league is nine files, and a pass a minute reads them all.
    read: HashMap<String, ReadFeed>,
    titles: Titles,
}

struct ReadFeed {
    /// When the copy it was read from was made, and when it was read.
    copy: SystemTime,
    at: Instant,
    events: Vec<SportEvent>,
    /// What the feed lists first after this week.
    next: Option<(Option<String>, i64)>,
}

/// How long a read schedule stands while its copy is the same. Some are read by the time of day (cricket's day of a
/// Test), so not for good.
const READ: Duration = Duration::from_secs(4 * 60);

impl WhatsOn {
    pub(super) fn new(dir: PathBuf) -> Self {
        WhatsOn {
            dir,
            wanted: Mutex::new(false),
            wake: Condvar::new(),
            answer: Mutex::default(),
            channels: RwLock::default(),
            made: AtomicU64::new(0),
        }
    }

    /// The provider's list sorted into channels, or none until the first pass has (asking starts one).
    pub(super) fn channels(&self) -> Option<std::sync::RwLockReadGuard<'_, Channels>> {
        if self.made.load(Ordering::Acquire) == 0 {
            self.ask();
            return None;
        }
        Some(self.channels.read().unwrap())
    }

    /// Goes up when the channels are sorted again.
    pub(super) fn made(&self) -> u64 {
        self.made.load(Ordering::Acquire)
    }

    fn ask(&self) {
        *self.wanted.lock().unwrap() = true;
        self.wake.notify_one();
    }

    /// Makes answers as they are wanted, one at a time. Asleep while nobody looks at Live TV.
    pub(super) fn run(&self, core: &Core) {
        let mut work = Work::default();
        loop {
            {
                let mut wanted = self.wanted.lock().unwrap();
                while !*wanted {
                    wanted = self.wake.wait(wanted).unwrap();
                }
                *wanted = false;
            }
            if !self.current(&choices(core)) {
                self.pass(core, &mut work);
            }
        }
    }

    fn current(&self, choices: &Choices) -> bool {
        self.answer.lock().unwrap().as_ref().is_some_and(|(at, c, _)| at.elapsed() < FRESH && c == choices)
    }

    pub(super) fn get(&self, core: &Core) -> Value {
        let choices = choices(core);
        let current = self.current(&choices);
        if !current {
            self.ask();
        }
        let held = self.answer.lock().unwrap().clone();
        // The last launch's answer is one, until this launch has its own.
        let mut v = match held {
            Some((_, c, v)) if c == choices => (*v).clone(),
            // Other sports or countries were chosen since: what it has of them, until there's an answer for these.
            Some((_, _, v)) => still_wanted((*v).clone(), &choices.sports),
            None => core.api.views.get(VIEW).unwrap_or_else(|| json!({"listings": []})),
        };
        v["loading"] = json!(!current);
        // What the viewer chose, and what there is to choose from.
        v["chosen"] = json!({"regions": choices.regions, "sports": choices.sports, "teams": followed_teams(core)});
        v["sports"] = sports();
        v
    }

    fn pass(&self, core: &Core, work: &mut Work) {
        // A first look without the catalogue or schedules when they still have to be downloaded, then with the
        // schedules (they are small), then a full one.
        let first = !self.catalogue().is_file();
        if first {
            self.answer_with(core, work);
        }
        let sports = choices(core).sports;
        let reread = if work.playing.is_empty() { REREAD } else { FRESH };
        let due = work.events_for.as_ref().is_none_or(|(at, s)| at.elapsed() >= reread || *s != sports);
        if due {
            self.events(&sports, work);
            work.events_for = Some((Instant::now(), sports));
        }
        self.answer_with(core, work);
        if self.catalogue_old() {
            self.fetch_catalogue(&mut work.failed);
            if first {
                self.answer_with(core, work);
            }
        }
    }

    fn answer_with(&self, core: &Core, work: &mut Work) {
        let choices = choices(core);
        let (stations, guide_loading) = core.api.live.stations(core);
        let marks: HashMap<String, Value> = core.link.synced(|s| {
            let marks = s.shared.iter().filter(|((kind, _), _)| kind == "cm");
            marks.map(|((_, key), v)| (key.clone(), v.clone())).collect()
        });
        let made_from = {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            for s in &stations {
                s.versions.hash(&mut h);
            }
            let mut hidden: Vec<_> =
                marks.iter().map(|(k, v)| (k, v["h"] == true, v["n"].as_str())).filter(|m| m.1 || m.2.is_some()).collect();
            hidden.sort();
            hidden.hash(&mut h);
            choices.hidden.hash(&mut h);
            modified(&self.catalogue()).hash(&mut h);
            h.finish()
        };
        if work.made_from != Some(made_from) {
            // The catalogue is only needed here: 39,000 channels needn't stay in memory.
            let known = std::fs::read(self.catalogue()).ok().and_then(|b| serde_json::from_slice(&b).ok());
            let known = Identities::new(known.unwrap_or_default());
            let made = channels::build(&core.api.live.rows(core, &marks, &choices.hidden), &known);
            *self.channels.write().unwrap() = made;
            self.made.fetch_add(1, Ordering::Release);
            work.made_from = Some(made_from);
        }
        if stations.iter().any(|s| !s.renamed.is_empty()) {
            let mut channels = self.channels.write().unwrap();
            for s in &stations {
                channels.rename_slots(&s.renamed);
            }
        }
        let channels = self.channels.read().unwrap();

        let now = now_ms();
        let guide = |id: &str| stations.iter().find_map(|s| s.schedules.get(id)).map(Vec::as_slice);
        let finder = Finder::new(&channels, guide, &choices.regions, now, &mut work.titles);
        let mut listings = finder.sport(&work.events, &choices.sports);
        let feeds = choices.sports.iter().map(|s| (s, finder.side_feeds(s))).filter(|(_, f)| !f.is_empty());
        let side_feeds: serde_json::Map<String, Value> = feeds.map(|(s, f)| (s.clone(), json!(f))).collect();
        listings.sort_by_key(|l: &Listing| (!l.on, l.start.unwrap_or(i64::MAX)));
        let mut regions: Vec<_> = channels.regions().into_iter().collect();
        regions.sort_by_key(|(code, n)| (std::cmp::Reverse(*n), *code));
        let v = json!({
            "at": now,
            "guide_loading": guide_loading,
            "listings": listings,
            "later": work.later,
            "side_feeds": side_feeds,
            "regions": regions.iter().map(|(code, n)| json!({"code": code, "name": region_label(code), "channels": n})).collect::<Vec<_>>(),
        });
        if !listings.is_empty() {
            core.api.views.put(VIEW, &v);
        }
        // A guide still being read makes this answer a part of one: look again on the next ask.
        let at = if guide_loading { Instant::now().checked_sub(FRESH) } else { None };
        *self.answer.lock().unwrap() = Some((at.unwrap_or_else(Instant::now), choices, Arc::new(v)));
    }

    // ---- Schedules -----------------------------------------------------------------------------------------------

    fn events(&self, sports: &[String], work: &mut Work) {
        let now = now_ms();
        let mut out: Vec<SportEvent> = Vec::new();
        let mut playing = HashSet::new();
        work.later.clear();
        let mut feeds: Vec<Feed> =
            sports.iter().filter_map(|s| sport_by_key(s)).flat_map(|s| schedule::feeds(s, now)).collect();
        for feed in feeds.iter_mut().filter(|f| work.playing.contains(&f.name)) {
            feed.fresh_minutes = 1;
        }
        self.fetch(&feeds, &mut work.failed);
        for sport in sports.iter().filter_map(|s| sport_by_key(s)) {
            let mut next: Option<(Option<String>, i64)> = None;
            let from = out.len();
            let mut read = false;
            for feed in schedule::feeds(sport, now) {
                let Some(copy) = modified(&self.path(&feed)) else { continue };
                if !work.read.get(&feed.name).is_some_and(|r| r.copy == copy && r.at.elapsed() < READ) {
                    let Some(text) = self.copy(&feed) else { continue };
                    let Some(events) = schedule::parse(sport, &text, now) else {
                        eprintln!("live: the {} schedule can't be read", feed.name);
                        work.read.remove(&feed.name);
                        continue;
                    };
                    let next = schedule::next(sport, &text, now + schedule::DAYS * DAY);
                    work.read.insert(feed.name.clone(), ReadFeed { copy, at: Instant::now(), events, next });
                }
                let Some(ReadFeed { events, next: after, .. }) = work.read.get(&feed.name) else { continue };
                // Being played, or due to be: a score is only as good as its age.
                if events.iter().any(|e| !e.finished && (e.live || (now - DAY / 4..now).contains(&e.start))) {
                    playing.insert(feed.name.clone());
                }
                read = true;
                out.extend(events.iter().cloned());
                next = [next, after.clone()].into_iter().flatten().min_by_key(|(_, at)| *at);
            }
            let coming = |e: &SportEvent| !e.finished && !e.minor && (e.live || e.start >= now - DAY) && e.start <= now + schedule::DAYS * DAY;
            if read && !out[from..].iter().any(coming) {
                let (title, start) = next.unzip();
                work.later.push(json!({"sport": sport.key, "title": title.flatten(), "start": start}));
            }
        }
        work.playing = playing;
        // Days gone by, and sports no longer followed.
        work.read.retain(|_, r| r.at.elapsed() < 2 * READ);
        // A match can be in several of its sport's feeds: the first is the one that is read again soonest.
        let mut seen = HashSet::new();
        out.retain(|e| seen.insert(e.id.clone()));
        // Finished events stay a day, for their replays, and a race weekend stays whole while any of it is to come.
        let near = |e: &SportEvent| (e.live || e.start >= now - DAY) && e.start <= now + schedule::DAYS * DAY;
        let current: HashSet<String> =
            out.iter().filter(|e| near(e) && !e.finished).filter_map(|e| e.meeting.clone()).collect();
        out.retain(|e| near(e) || e.meeting.as_ref().is_some_and(|m| current.contains(m)));
        out.sort_by(|a, b| (a.start, &a.id).cmp(&(b.start, &b.id)));
        work.events = out;
    }

    fn path(&self, feed: &Feed) -> PathBuf {
        self.dir.join(format!("{}.json", feed.name))
    }

    /// The copy of a schedule, however old.
    fn copy(&self, feed: &Feed) -> Option<Vec<u8>> {
        std::fs::read(self.path(feed)).ok()
    }

    /// Downloads the schedules whose copies are out of date, a few at a time: a week of a league is nine of them.
    fn fetch(&self, feeds: &[Feed], failed: &mut HashMap<String, Instant>) {
        let fresh = |f: &Feed| {
            let age = modified(&self.path(f)).and_then(|t| t.elapsed().ok());
            age.is_some_and(|a| a < Duration::from_secs(f.fresh_minutes as u64 * 60))
        };
        let due: Vec<&Feed> = feeds.iter().filter(|f| !fresh(f) && !resting(failed, &f.name)).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let refused = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..due.len().min(4) {
                scope.spawn(|| {
                    while let Some(feed) = due.get(next.fetch_add(1, Ordering::Relaxed)) {
                        match download(&feed.url, 8 << 20) {
                            Ok(text) => save(&self.path(feed), &text),
                            Err(e) => {
                                eprintln!("live: {} schedule: {e}", feed.name);
                                refused.lock().unwrap().push(feed.name.clone());
                            }
                        }
                    }
                });
            }
        });
        failed.extend(refused.into_inner().unwrap().into_iter().map(|name| (name, Instant::now())));
    }

    /// A league's teams, or its tables: asked for by the page that shows them, and answered when they are here.
    pub(super) fn page(&self, what: &str, sport: Option<&String>) -> Option<Value> {
        let sport = sport_by_key(sport?)?;
        let feed = if what == "teams" { schedule::teams_feed(sport) } else { schedule::table_feed(sport) }?;
        self.fetch(std::slice::from_ref(&feed), &mut HashMap::new());
        let text = self.copy(&feed)?;
        if what == "teams" { schedule::teams(sport, &text).map(|t| json!(t)) } else { schedule::tables(sport, &text).map(|t| json!(t)) }
    }

    // ---- The catalogue of real channels --------------------------------------------------------------------------

    fn catalogue(&self) -> PathBuf {
        self.dir.join("catalogue.json")
    }

    fn catalogue_old(&self) -> bool {
        let age = modified(&self.catalogue()).and_then(|t| t.elapsed().ok());
        age.is_none_or(|a| a > Duration::from_secs(CATALOGUE_DAYS * 86_400))
    }

    fn fetch_catalogue(&self, failed: &mut HashMap<String, Instant>) {
        if resting(failed, "catalogue") {
            return;
        }
        let made = download(CHANNELS, 32 << 20).and_then(|channels| {
            // Logos are only a nicety: without them the provider's are shown.
            let logos = download(LOGOS, 32 << 20).unwrap_or_else(|_| b"[]".to_vec());
            identity::trim(&channels[..], &logos[..])
        });
        match made.and_then(|all| serde_json::to_vec(&all).map_err(|e| e.to_string())) {
            Ok(text) => {
                save(&self.catalogue(), &text);
                self.tidy();
            }
            Err(e) => {
                eprintln!("live: channel catalogue: {e}");
                failed.insert("catalogue".into(), Instant::now());
            }
        }
    }

    /// Drops day schedules nobody will ask for again. Everything in this folder is a copy.
    fn tidy(&self) {
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let old = modified(&f.path()).and_then(|t| t.elapsed().ok()).is_some_and(|a| a > Duration::from_secs(30 * 86_400));
            if old && f.path() != self.catalogue() {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
}

fn resting(failed: &HashMap<String, Instant>, name: &str) -> bool {
    failed.get(name).is_some_and(|at| at.elapsed() < REST)
}

fn modified(path: &std::path::Path) -> Option<SystemTime> {
    path.metadata().ok()?.modified().ok()
}

/// Written beside, then renamed: a crash never leaves half a file.
fn save(path: &std::path::Path, text: &[u8]) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let part = path.with_extension("part");
    if std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, path)).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

fn download(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout(Duration::from_secs(60))
        .user_agent("jasktv-core")
        .build();
    let reply = agent.get(url).set("Accept", "application/json").set("Accept-Encoding", "gzip").call();
    let reply = reply.map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("answered {code}"),
        ureq::Error::Transport(t) => t.kind().to_string(),
    })?;
    let zipped = reply.header("Content-Encoding") == Some("gzip");
    let body = reply.into_reader();
    let mut out = Vec::new();
    let read = if zipped {
        flate2::read::GzDecoder::new(body).take(limit + 1).read_to_end(&mut out)
    } else {
        body.take(limit + 1).read_to_end(&mut out)
    };
    read.map_err(|e| e.to_string())?;
    if out.len() as u64 > limit {
        return Err("too large".into());
    }
    Ok(out)
}

/// A setting holding a list of codes, as the app writes it (a list, or a list as text).
fn codes(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(t)) => serde_json::from_str(t).unwrap_or_default(),
        Some(v) => serde_json::from_value(v.clone()).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// An answer made for other choices, with only the sports now followed.
fn still_wanted(mut v: Value, sports: &[String]) -> Value {
    let wanted = |x: &Value| x["sport"].as_str().is_some_and(|s| sports.iter().any(|w| w == s));
    for list in ["listings", "later"] {
        if let Some(l) = v[list].as_array_mut() {
            l.retain(wanted);
        }
    }
    if let Some(feeds) = v["side_feeds"].as_object_mut() {
        feeds.retain(|s, _| sports.contains(s));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_sport_goes_at_once_and_the_rest_stays() {
        let v = json!({"listings": [{"sport": "nba"}, {"sport": "ufc"}], "later": [{"sport": "ufc"}], "side_feeds": {"nba": [], "ufc": []}});
        let v = still_wanted(v, &["nba".to_string(), "f1".to_string()]);
        assert_eq!(v, json!({"listings": [{"sport": "nba"}], "later": [], "side_feeds": {"nba": []}}));
    }
}

/// The sports there are to follow, as a picker shows them.
fn sports() -> Value {
    let one = |s: &jasktv_engine::live::events::Sport| {
        json!({
            "key": s.key, "label": s.label, "colour": s.colour, "teams": s.has_teams(), "away_first": s.away_first(),
            "meeting": s.shape == jasktv_engine::live::events::Shape::Meeting,
            "logo": s.logo.map(|l| format!("{LEAGUE_LOGOS}{l}")),
        })
    };
    SPORTS.iter().map(one).collect()
}

/// The teams whose games come first (`sport:number`, as the schedules give them).
fn followed_teams(core: &Core) -> Vec<String> {
    core.link.synced(|s| codes(s.settings.get("followedTeams")))
}

/// The regions the viewer picked, their main one first.
pub(super) fn regions(core: &Core) -> Vec<String> {
    core.link.synced(|s| codes(s.settings.get("liveRegions")))
}

fn choices(core: &Core) -> Choices {
    core.link.synced(|s| Choices {
        regions: codes(s.settings.get("liveRegions")),
        sports: codes(s.settings.get("followedSports")),
        hidden: codes(s.settings.get("hiddenCategories")),
    })
}
