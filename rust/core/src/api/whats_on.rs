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
    events::{self, sport_by_key, SportEvent, DAY, LOGOS as LEAGUE_LOGOS, SPORTS},
    find::{Finder, Listing, Titles},
    season,
    identity::{self, Identities},
    schedule::{self, Feed},
};
use std::io::Read;

const CHANNELS: &str = "https://iptv-org.github.io/api/channels.json";
const LOGOS: &str = "https://iptv-org.github.io/api/logos.json";
const VIEW: &str = "live/on";
/// How long an answer stands, a schedule is read from its copy, and a failed download rests.
const FRESH: Duration = Duration::from_secs(30);
const REREAD: Duration = Duration::from_secs(5 * 60);
const REST: Duration = Duration::from_secs(10 * 60);
const CATALOGUE_DAYS: u64 = 7;
/// An answer or a schedule older than this no longer says what is being played: longer than a page goes without asking,
/// and than a schedule goes unread while its source answers.
const OLD: Duration = Duration::from_secs(30 * 60);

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
    /// The event slots the answer was made from (`Provider::slots_version`).
    slots: AtomicU64,
    /// Games told in full, as last asked for.
    details: Mutex<HashMap<String, (Instant, bool, Arc<Value>)>>,
    /// The schedules asked for by a page that wouldn't download, and when.
    refused: Arc<Mutex<HashMap<String, Instant>>>,
    /// What is being downloaded while a page shows what there was.
    going: Arc<Mutex<HashSet<String>>>,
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
    /// The schedules with something being played: their scores are read every half minute while someone looks.
    playing: HashSet<String>,
    failed: HashMap<String, Instant>,
    /// Each schedule as last read, by name: a week of a league is nine files, and a pass a minute reads them all.
    read: HashMap<String, ReadFeed>,
    titles: Titles,
    /// Each venue's picture; none where there isn't one. Kept on disk: a venue is looked up once.
    photos: Option<HashMap<String, Photo>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Photo {
    url: Option<String>,
    at: i64,
    /// Who took it and on what terms, where that must be said.
    #[serde(default)]
    credit: Option<String>,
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
            slots: AtomicU64::new(0),
            details: Mutex::default(),
            refused: Arc::default(),
            going: Arc::default(),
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

    /// Whether a playlist's channels are still to come or to be sorted, which this then starts: none is no answer yet.
    pub(super) fn sorting(&self, core: &Core) -> bool {
        let behind = self.slots.load(Ordering::Acquire) != core.provider.slots_version();
        if behind { self.ask(); }
        behind || core.provider.live_lists_due()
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
            if !self.current(core, &choices(core)) {
                self.pass(core, &mut work);
            }
        }
    }

    fn current(&self, core: &Core, choices: &Choices) -> bool {
        self.slots.load(Ordering::Acquire) == core.provider.slots_version()
            && self.answer.lock().unwrap().as_ref().is_some_and(|(at, c, _)| at.elapsed() < FRESH && c == choices)
    }

    /// Has the answer for `choices` made again when it's due. Whether it isn't.
    fn keep(&self, core: &Core, choices: &Choices) -> bool {
        let names = choices.sports.iter().flat_map(|k| [Some(k.clone()), sport_by_key(k).map(|s| s.label.to_string())]).flatten().collect();
        core.provider.want_slots(names, choices.regions.clone());
        let current = self.current(core, choices);
        if !current {
            self.ask();
        }
        current
    }

    /// The games being played that there's a stream of, for the player: a few, those of followed teams first and then
    /// the close ones. The answer has the shape of [`WhatsOn::get`]'s, and nothing is worked out for it.
    pub(super) fn playing(&self, core: &Core) -> Value {
        let choices = choices(core);
        let current = self.keep(core, &choices);
        let held = self.held(core);
        let teams = followed_teams(core);
        let mut games: Vec<Value> = held.as_ref().and_then(|v| v["listings"].as_array()).map_or_else(Vec::new, |all| playing(all, &choices.sports, &teams));
        super::live_pages::follow(core);
        let learnt = super::live_pages::learnt(core);
        games.iter_mut().for_each(|g| learnt.order(g));
        let mut infos = sports();
        if let Some(all) = infos.as_array_mut() {
            all.retain(|s| games.iter().any(|g| g["sport"] == s["key"]));
        }
        // `loading`: these are from when someone last looked, and newer scores are on their way.
        json!({"loading": !current, "listings": games, "sports": infos, "chosen": {"sports": choices.sports, "teams": teams, "regions": choices.regions}})
    }

    pub(super) fn get(&self, core: &Core) -> Value {
        let choices = choices(core);
        let current = self.keep(core, &choices);
        let held = self.answer.lock().unwrap().clone();
        // The last launch's answer is one, until this launch has its own.
        let mut v = match held {
            Some((_, c, v)) if c == choices => (*v).clone(),
            // Other sports or countries were chosen since: what it has of them, until there's an answer for these.
            Some((_, _, v)) => still_wanted((*v).clone(), &choices.sports),
            None => core.api.views.get(VIEW).unwrap_or_else(|| json!({"listings": []})),
        };
        as_of(&mut v, now_ms());
        super::live_pages::follow(core);
        let learnt = super::live_pages::learnt(core);
        v["listings"].as_array_mut().into_iter().flatten().for_each(|g| learnt.order(g));
        // Which of them has anything on is found out while the page is looked at.
        super::live_look::tour(core, super::live_pages::on_now(&v["listings"]));
        // Its slots are being brought up to date too: the page asks again shortly.
        v["loading"] = json!(!current || core.provider.slots_due() || super::live_look::LOOKING.load(Ordering::SeqCst));
        v["streams_loading"] = json!(core.provider.live_lists_due());
        // What the viewer chose, and what there is to choose from.
        v["chosen"] = json!({"regions": choices.regions, "sports": choices.sports, "teams": followed_teams(core)});
        v["sports"] = sports();
        v
    }

    /// The games as they were last found, for search: nothing is asked for it, and no stream is looked at.
    pub(super) fn held(&self, core: &Core) -> Option<Arc<Value>> {
        let held = self.answer.lock().unwrap().as_ref().map(|a| a.2.clone());
        held.or_else(|| core.api.views.get(VIEW).map(Arc::new)).map(|mut v| {
            if is_old(&v, now_ms()) { as_of(Arc::make_mut(&mut v), now_ms()); }
            v
        })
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
            let was = work.playing.clone();
            self.events(&sports, work);
            // One found being played only now, as after a restart: its copy may be from long before.
            if work.playing.iter().any(|f| !was.contains(f)) {
                self.events(&sports, work);
            }
            work.events_for = Some((Instant::now(), sports));
            self.show_photos(work);
        }
        self.answer_with(core, work);
        if self.find_photos(work) {
            self.answer_with(core, work);
        }
        // Which real channel a playlist's is: with no playlist there is nothing to tell apart.
        if self.catalogue_old() && core.api.live.any(core) {
            self.fetch_catalogue(&mut work.failed);
            if first {
                self.answer_with(core, work);
            }
        }
    }

    fn answer_with(&self, core: &Core, work: &mut Work) {
        let choices = choices(core);
        let slots = core.provider.slots_version();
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
        // From the same playlist's guide as its programmes.
        let about = |id: &str, start: i64| stations.iter().find(|s| s.schedules.contains_key(id)).and_then(|s| super::live::said(&s.about, id, start));
        let finder = Finder::new(&channels, guide, about, &choices.regions, now, &mut work.titles);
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
        // Only now: until then the channels are still being sorted.
        self.slots.store(slots, Ordering::Release);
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
                    let Some(mut events) = schedule::parse(sport, &text, now) else {
                        eprintln!("live: the {} schedule can't be read", feed.name);
                        work.read.remove(&feed.name);
                        continue;
                    };
                    doubt_old(&mut events, copy, now);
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
        kept(&self.dir, feed)
    }

    /// The copy of a schedule, however old.
    fn copy(&self, feed: &Feed) -> Option<Vec<u8>> {
        std::fs::read(self.path(feed)).ok()
    }

    /// Its copy is as new as it need be.
    fn fresh(&self, f: &Feed) -> bool {
        let age = modified(&self.path(f)).and_then(|t| t.elapsed().ok());
        age.is_some_and(|a| a < Duration::from_secs(f.fresh_minutes as u64 * 60))
    }

    /// Downloads the schedules whose copies are out of date, a few at a time: a week of a league is nine of them.
    fn fetch(&self, feeds: &[Feed], failed: &mut HashMap<String, Instant>) {
        let due: Vec<&Feed> = feeds.iter().filter(|f| !self.fresh(f) && !resting(failed, &f.name)).collect();
        failed.extend(download_all(&self.dir, &due, &[2]).into_iter().map(|name| (name, Instant::now())));
    }

    // ---- Venues' pictures ----------------------------------------------------------------------------------------

    fn photos_file(&self) -> PathBuf {
        self.dir.with_file_name("venue-photos.json")
    }

    /// Gives each event its venue's picture, where that's known.
    fn show_photos(&self, work: &mut Work) {
        let photos = work.photos.get_or_insert_with(|| {
            std::fs::read(self.photos_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
        });
        for e in &mut work.events {
            let known = e.venue.as_ref().and_then(|v| photos.get(v)).and_then(|p| p.url.as_deref());
            e.photo = known.map(|url| crate::images::web(&sized(url)));
        }
    }

    /// Looks for the pictures of venues not looked for yet; whether any was found. Only a venue's name is asked for.
    fn find_photos(&self, work: &mut Work) -> bool {
        let now = now_ms();
        let Some(photos) = &work.photos else { return false };
        let mut todo: Vec<(String, Vec<String>)> = Vec::new();
        for e in &work.events {
            let Some(v) = &e.venue else { continue };
            // One without a picture is asked about again now and then.
            let known = photos.get(v).is_some_and(|p| p.url.is_some() || now - p.at < 30 * DAY);
            if !known && !resting(&work.failed, "photos") && !todo.iter().any(|t| t.0 == *v) {
                todo.push((v.clone(), e.photos.clone()));
            }
        }
        todo.truncate(48);
        if todo.is_empty() {
            return false;
        }
        // ESPN's first, then the rest from Wikipedia, which answers only so often. An error isn't an answer: that venue,
        // and those after it, are asked about again.
        todo.sort_by_key(|t| t.1.is_empty());
        let mut found = Vec::new();
        // A few a pass, so scores aren't kept waiting; the rest next time.
        let (mut wiki, mut refused) = (8, false);
        for (venue, tries) in &todo {
            let url = match first_there(tries) {
                Ok(None) if wiki > 0 => {
                    wiki -= 1;
                    std::thread::sleep(Duration::from_millis(700));
                    wiki_photo_of(venue)
                }
                Ok(Some(url)) => Ok(Some(url)),
                Ok(None) => break,
                Err(e) => Err(e),
            };
            match url {
                Ok(url) => found.push((venue.clone(), Photo { url, at: now, credit: None })),
                Err(e) => {
                    eprintln!("live: a venue's picture: {e}");
                    refused = true;
                    break;
                }
            }
        }
        if refused {
            work.failed.insert("photos".into(), Instant::now());
        }
        let any = found.iter().any(|f| f.1.url.is_some());
        let photos = work.photos.get_or_insert_with(HashMap::new);
        photos.extend(found);
        if let Ok(text) = serde_json::to_vec(photos) {
            save(&self.photos_file(), &text);
        }
        self.show_photos(work);
        any
    }

    /// The followed sports' events in a month ("2027-01"), without ways to watch: streams are named for a game in its
    /// last days, and those are in the main answer. Asked for by the page that shows it, and answered when it's here.
    /// Followed sports as `month` takes them.
    pub(super) fn sports(&self, core: &Core) -> String {
        choices(core).sports.join(",")
    }

    pub(super) fn month(&self, sports: &str, month: Option<&String>) -> Option<Value> {
        let first = events::utc(&format!("{}-01T00:00Z", month?))? / DAY;
        let now = now_ms();
        let sports: Vec<_> = sports.split(',').filter_map(sport_by_key).collect();
        let feeds: Vec<Vec<Feed>> = sports.iter().map(|s| schedule::month_feeds(s, first)).collect();
        // A sport asked for by the day is a month of small downloads: what there is shows without them, and the page asks
        // again for the rest.
        let (by_day, whole): (Vec<Feed>, Vec<Feed>) = feeds.concat().into_iter().partition(|f| f.name.starts_with("cricket-"));
        self.bring(&whole);
        self.behind(&by_day);
        let missing = self.coming(&whole) || self.coming(&by_day);
        let photos: HashMap<String, Photo> = std::fs::read(self.photos_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (sport, feeds) in sports.iter().zip(&feeds) {
            // Formula 1's calendars are the same races twice.
            let read: Vec<_> = if sport.key == "f1" {
                let copy = |name: &str| self.copy(&Feed { name: name.into(), url: String::new(), fresh_minutes: 0 });
                season::race_days(sport, events::date(first).0, &copy, now)
            } else {
                let read = |f: &Feed| {
                    let mut events = schedule::parse(sport, &self.copy(f)?, now)?;
                    doubt_old(&mut events, modified(&self.path(f))?, now);
                    Some(events)
                };
                feeds.iter().filter_map(read).flatten().collect()
            };
            for mut e in read.into_iter().filter(|e| !e.minor) {
                e.settle(now);
                // A day either side: the viewer's month isn't the one in Greenwich.
                let (from, to) = (e.first_day.unwrap_or(e.start) / DAY, e.start / DAY + i64::from(e.days));
                if to < first - 1 || from > first + 32 || !seen.insert(e.id.clone()) {
                    continue;
                }
                // Those known from the weeks shown so far.
                e.photo = e.venue.as_ref().and_then(|v| photos.get(v)?.url.as_deref()).map(|url| crate::images::web(&sized(url)));
                out.push(json!({"id": e.id, "title": e.title, "sport": e.sport, "start": e.start, "on": e.on(now), "finished": e.finished, "ways": [], "event": e}));
            }
        }
        Some(json!({"listings": out, "partial": missing}))
    }

    /// Downloads what isn't here of `feeds`, and what's out of date behind the answer; whether any wouldn't come or is
    /// on its way. What didn't come isn't tried again for a while.
    fn bring(&self, feeds: &[Feed]) -> bool {
        let (here, not): (Vec<Feed>, Vec<Feed>) = feeds.iter().cloned().partition(|f| modified(&self.path(f)).is_some());
        self.behind(&here);
        let mut refused = self.refused.lock().unwrap().clone();
        self.fetch(&not, &mut refused);
        self.refused.lock().unwrap().extend(refused);
        self.coming(&here) || not.iter().any(|f| modified(&self.path(f)).is_none())
    }

    /// Downloads what's out of date of `feeds` without anyone waiting for it.
    fn behind(&self, feeds: &[Feed]) {
        let refused = self.refused.lock().unwrap().clone();
        let mut going = self.going.lock().unwrap();
        let due: Vec<Feed> = feeds.iter().filter(|f| !self.fresh(f) && !resting(&refused, &f.name) && !going.contains(&f.name)).cloned().collect();
        if due.is_empty() {
            return;
        }
        going.extend(due.iter().map(|f| f.name.clone()));
        let (dir, refused, going) = (self.dir.clone(), self.refused.clone(), self.going.clone());
        std::thread::spawn(move || {
            let failed = download_all(&dir, &due.iter().collect::<Vec<_>>(), PATIENCE);
            refused.lock().unwrap().extend(failed.into_iter().map(|name| (name, Instant::now())));
            going.lock().unwrap().retain(|name| !due.iter().any(|f| f.name == *name));
        });
    }

    /// Whether any of `feeds` is being downloaded behind an answer.
    fn coming(&self, feeds: &[Feed]) -> bool {
        let going = self.going.lock().unwrap();
        feeds.iter().any(|f| going.contains(&f.name))
    }

    /// Finds the rounds' photographs, once for each place and behind the answer, and has every picture come through core.
    /// Whether any is being looked for.
    fn dress(&self, rounds: &mut [season::Round]) -> bool {
        let file = self.dir.with_file_name("race-photos.json");
        let known: HashMap<String, Photo> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let now = now_ms();
        let due: Vec<Vec<String>> = rounds.iter().map(|r| r.photos.clone()).filter(|p| p.last().is_some_and(|k| known.get(k).is_none_or(|p| p.url.is_none() && now - p.at > 30 * DAY))).collect();
        const PICTURES: &str = "race-photos";
        let looking = !due.is_empty() || self.going.lock().unwrap().contains(PICTURES);
        if !due.is_empty() && self.going.lock().unwrap().insert(PICTURES.into()) {
            let going = self.going.clone();
            std::thread::spawn(move || {
                find_race_photos(&file, &due);
                going.lock().unwrap().remove(PICTURES);
            });
        }
        for r in rounds {
            let photo = r.photo.take().or_else(|| known.get(r.photos.last()?)?.url.clone());
            r.photo = photo.map(|u| crate::images::web(&u));
            r.map = r.map.take().map(|u| crate::images::web(&u));
            r.faces = r.faces.iter().map(|u| crate::images::web(u)).collect();
        }
        looking
    }

    /// Gives rounds whose place has no photograph their winner's, and a champion theirs. Whether some are still being
    /// looked for.
    fn portraits(&self, sport: &jasktv_engine::live::events::Sport, found: &mut season::Season) -> bool {
        const PEOPLE: &str = "people-photos";
        let file = self.dir.with_file_name("people-photos.json");
        let known: HashMap<String, Photo> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let now = now_ms();
        let mut due = std::collections::BTreeSet::new();
        let mut of = |name: &String| match known.get(name) {
            Some(p) if p.url.is_some() => (p.url.as_deref().map(crate::images::web), p.credit.clone()),
            Some(p) if now - p.at < 30 * DAY => (None, None),
            _ => {
                due.insert(name.clone());
                (None, None)
            }
        };
        for r in found.rounds.iter_mut().filter(|r| r.photo.is_none()) {
            if let Some(name) = r.by.clone() {
                (r.portrait, r.credit) = of(&name);
            }
        }
        match found.champions.first_mut().filter(|_| sport.shape == events::Shape::Meeting) {
            Some(c) if c.photo.is_none() => (c.photo, c.credit) = of(&c.name.clone()),
            Some(c) => c.photo = c.photo.take().map(|u| crate::images::web(&u)),
            None => {}
        }
        let resting = resting(&self.refused.lock().unwrap(), PEOPLE);
        if due.is_empty() || resting || !self.going.lock().unwrap().insert(PEOPLE.into()) {
            return self.going.lock().unwrap().contains(PEOPLE);
        }
        let (going, refused) = (self.going.clone(), self.refused.clone());
        std::thread::spawn(move || {
            let due: Vec<String> = due.into_iter().take(50).collect();
            match patiently(&[15, 60, 180], || people_photos(&due)) {
                Ok(found) => {
                    let mut known = known;
                    known.extend(found);
                    if let Ok(text) = serde_json::to_vec(&known) {
                        save(&file, &text);
                    }
                }
                Err(e) => {
                    eprintln!("live: drivers' pictures: {e}");
                    refused.lock().unwrap().insert(PEOPLE.into(), Instant::now());
                }
            }
            going.lock().unwrap().remove(PEOPLE);
        });
        true
    }

    /// Downloads the rest of what a season is told with (more.rs), behind the answer: each turn may ask for more. Whether
    /// any of it is on its way.
    fn deepen(&self, sport: &'static jasktv_engine::live::events::Sport, year: i64, found: &season::Season) -> bool {
        let mark = format!("more-{}-{year}", sport.key);
        let (dir, now, refused) = (self.dir.clone(), now_ms(), self.refused.clone());
        let due = move |found: &season::Season| -> Vec<Feed> {
            let copy = |name: &str| std::fs::read(dir.join(format!("{name}.json"))).ok();
            let old = |f: &Feed| modified(&kept(&dir, f)).and_then(|t| t.elapsed().ok()).is_none_or(|a| a >= Duration::from_secs(f.fresh_minutes as u64 * 60));
            let refused = refused.lock().unwrap().clone();
            jasktv_engine::live::more::feeds(sport, year, found, &copy, now).into_iter().filter(|f| old(f) && !resting(&refused, &f.name)).collect()
        };
        let first = due(found);
        if first.is_empty() || !self.going.lock().unwrap().insert(mark.clone()) {
            return self.going.lock().unwrap().contains(&mark);
        }
        let (dir, refused, going, found) = (self.dir.clone(), self.refused.clone(), self.going.clone(), found.clone());
        std::thread::spawn(move || {
            let mut next = first;
            // Far more turns than any sport needs.
            for _ in 0..8 {
                if next.is_empty() {
                    break;
                }
                let failed = download_all(&dir, &next.iter().collect::<Vec<_>>(), PATIENCE);
                refused.lock().unwrap().extend(failed.into_iter().map(|name| (name, Instant::now())));
                next = due(&found);
            }
            going.lock().unwrap().remove(&mark);
        });
        true
    }

    /// A sport's season on now or next, or one `back` before it: asked for by the page that shows it.
    pub(super) fn season(&self, sport: Option<&String>, back: Option<&String>) -> Option<Value> {
        let (sport, _, mut found, mut missing) = self.read_season(sport, back)?;
        missing |= self.dress(&mut found.rounds);
        missing |= self.portraits(sport, &mut found);
        let photos = found.boards.iter_mut().flat_map(|b| &mut b.rows).map(|h| &mut h.photo).chain(found.tables.iter_mut().flat_map(|t| &mut t.about).map(|a| &mut a.photo));
        photos.for_each(|p| *p = p.take().map(|u| crate::images::web(&u)));
        let mut v = json!(found);
        v["partial"] = json!(missing);
        Some(v)
    }

    /// One round of a season, by its place in it: its sessions, how it finished, its fights, and who has won it before.
    pub(super) fn round(&self, sport: Option<&String>, back: Option<&String>, n: Option<&String>) -> Option<Value> {
        let (sport, year, found, mut missing) = self.read_season(sport, back)?;
        let r = found.rounds.get(n?.parse::<usize>().ok()?)?;
        let copy = |name: &str| self.copy(&Feed { name: name.into(), url: String::new(), fresh_minutes: 0 });
        missing |= self.bring(&jasktv_engine::live::round::feeds(sport, year, r, &copy));
        let mut d = jasktv_engine::live::round::detail(sport, year, &found, r, &copy, now_ms());
        d.bouts.iter_mut().flat_map(|b| &mut b.sides).for_each(|f| f.photo = f.photo.take().map(|u| crate::images::web(&u)));
        let mut v = json!(d);
        v["partial"] = json!(missing);
        Some(v)
    }

    /// A season as its files have it, with its year, and whether something of it is still on its way.
    fn read_season(&self, sport: Option<&String>, back: Option<&String>) -> Option<(&'static jasktv_engine::live::events::Sport, i64, season::Season, bool)> {
        let sport = sport_by_key(sport?).filter(|s| season::has_season(s))?;
        let back = back.and_then(|b| b.parse::<i64>().ok()).unwrap_or(0).clamp(0, 10);
        let now = now_ms();
        let copy = |name: &str| self.copy(&Feed { name: name.into(), url: String::new(), fresh_minutes: 0 });
        let calendars = |years: &[i64]| -> Vec<Feed> { years.iter().flat_map(|y| season::calendar_feeds(sport, *y)).collect() };
        let mut missing = false;
        let year = if season::by_rounds(sport) {
            let (y, m, _) = events::date(now / DAY);
            let year = if m >= 9 {
                missing |= self.bring(&calendars(&[y, y + 1]));
                season::round_year(sport, y, &copy, now)
            } else {
                y
            } - back;
            missing |= self.bring(&calendars(&[year]));
            year
        } else {
            let today = schedule::feeds(sport, now).into_iter().nth(1)?;
            self.bring(std::slice::from_ref(&today));
            season::league_year(&self.copy(&today)?)? - back
        };
        // Few leagues have every part: one that isn't there is no reason to ask again.
        missing |= self.bring(&season::feeds(sport, year));
        self.bring(&season::part_feeds(sport, year, &copy));
        missing |= self.bring(&season::playoff_feeds(sport, &season::parts(sport, year, &copy), now));
        let found = season::season(sport, year, &copy, now);
        missing |= self.deepen(sport, year, &found);
        Some((sport, year, found, missing))
    }

    /// One game in full: its box score, the sides' last games and who is out. Half a megabyte at the source, so only for
    /// a game someone has opened, and only what's shown of it is kept.
    pub(super) fn game(&self, id: Option<&String>) -> Option<Value> {
        let id = id?;
        let sport = sport_by_key(id.split(':').nth(1)?)?;
        let url = schedule::detail_url(sport, id)?;
        let held = self.details.lock().unwrap().get(id).cloned();
        if let Some((_, _, v)) = held.as_ref().filter(|(at, over, _)| *over || at.elapsed() < FRESH) {
            return Some((**v).clone());
        }
        let read = download(&url, 16 << 20).map_err(|e| eprintln!("live: a game: {e}")).ok().and_then(|text| schedule::detail(sport, &text));
        let Some(found) = read else { return held.map(|h| (*h.2).clone()) };
        let mut found = found;
        let known = held.map(|h| h.2);
        if found.sides.iter().any(|s| s.form.is_empty()) && !known.as_ref().is_some_and(|v| v["sides"][0]["form"].as_array().is_some_and(|f| !f.is_empty())) {
            self.add_form(sport, id, &mut found);
        }
        let mut v = json!(found);
        // Worked out once: a game being played is read again every half minute, and those don't change.
        for (i, side) in v["sides"].as_array_mut().into_iter().flatten().enumerate() {
            if let Some(old) = known.as_ref().map(|k| &k["sides"][i]).filter(|k| k["id"] == side["id"] && side["form"].as_array().is_some_and(Vec::is_empty)) {
                side["form"] = old["form"].clone();
            }
        }
        let mut details = self.details.lock().unwrap();
        if details.len() >= 60 {
            details.clear();
        }
        details.insert(id.clone(), (Instant::now(), found.over, Arc::new(v.clone())));
        Some(v)
    }

    /// The sides' last games, from this month's and last month's results.
    fn add_form(&self, sport: &events::Sport, id: &str, found: &mut schedule::Detail) {
        let now = now_ms();
        let (y, m, _) = events::date(now / DAY);
        let first = events::days(y, m, 1);
        let (y, m, _) = events::date(first - 1);
        let feeds: Vec<Feed> = [first, events::days(y, m, 1)].iter().flat_map(|f| schedule::month_feeds(sport, *f)).collect();
        self.fetch(&feeds, &mut HashMap::new());
        let all: Vec<_> = feeds.iter().filter_map(|f| schedule::parse(sport, &self.copy(f)?, now)).flatten().collect();
        let start = all.iter().find(|e| e.id == id).map_or(now, |e| e.start);
        for side in found.sides.iter_mut().filter(|s| s.form.is_empty()) {
            side.form = schedule::form(sport, &all, &side.id, start);
        }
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

/// A picture at about the size it's drawn: some of ESPN's are 2000 across.
fn sized(url: &str) -> String {
    match url.strip_prefix("https://a.espncdn.com") {
        Some(path) => format!("https://a.espncdn.com/combiner/i?img={path}&w=800&h=450"),
        None => url.to_string(),
    }
}

/// The first of `tries` that is there.
fn first_there(tries: &[String]) -> Result<Option<String>, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(12)).user_agent("jasktv-core").build();
    for url in tries {
        match agent.head(url).call() {
            Ok(_) => return Ok(Some(url.clone())),
            Err(ureq::Error::Status(404, _)) => {}
            Err(ureq::Error::Status(code, _)) => return Err(format!("answered {code}")),
            Err(e) => return Err(e.kind().to_string()),
        }
    }
    Ok(None)
}

/// What Wikipedia answers to one question.
fn wikipedia(ask: &[(&str, &str)]) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(12)).user_agent("jasktv-core").build();
    let all = [("action", "query"), ("format", "json")].into_iter().chain(ask.iter().copied());
    let reply = agent.get("https://en.wikipedia.org/w/api.php").query_pairs(all).call();
    let reply = reply.map_err(|e| match e { ureq::Error::Status(code, _) => format!("Wikipedia answered {code}"), e => e.kind().to_string() })?;
    let text = reply.into_string().map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    // Asked too often, it says so in an ordinary answer.
    if let Some(code) = v["error"]["code"].as_str() {
        return Err(format!("Wikipedia: {code}"));
    }
    Ok(v)
}

/// Drivers' and riders' pictures from their articles, all in one question, and who took each in another. One without is
/// there too, with none.
fn people_photos(names: &[String]) -> Result<Vec<(String, Photo)>, String> {
    let v = wikipedia(&[("redirects", "1"), ("prop", "pageimages|description"), ("piprop", "thumbnail|name"), ("pithumbsize", "500"), ("pilimit", "50"), ("titles", &names.join("|"))])?;
    let found = people(&v, names);
    let files: Vec<String> = found.iter().filter_map(|f| Some(format!("File:{}", f.2.as_ref()?))).collect();
    let credits = if files.is_empty() { Value::Null } else {
        wikipedia(&[("prop", "imageinfo"), ("iiprop", "extmetadata"), ("iiextmetadatafilter", "Artist|LicenseShortName"), ("titles", &files.join("|"))])?
    };
    Ok(found.into_iter().map(|(name, url, file)| (name, Photo { credit: file.and_then(|f| credit(&credits, &f)), url, at: now_ms() })).collect())
}

/// Each name's photograph and its file, from an answer about them all.
fn people(v: &Value, names: &[String]) -> Vec<(String, Option<String>, Option<String>)> {
    let q = &v["query"];
    let moved = |list: &str, name: &str| q[list].as_array().into_iter().flatten().find(|r| r["from"] == name).and_then(|r| r["to"].as_str()).unwrap_or(name).to_string();
    let of = |name: &String| {
        let title = moved("redirects", &moved("normalized", name));
        let page = q["pages"].as_object()?.values().find(|p| p["title"] == title.as_str())?;
        // Someone else of the name isn't a racer.
        let about = page["description"].as_str().unwrap_or("").to_lowercase();
        let url = page["thumbnail"]["source"].as_str()?;
        let photo = [".jpg", ".jpeg"].iter().any(|e| url.to_lowercase().split('?').next().unwrap_or("").ends_with(e));
        (photo && ["racing", "racer", "driver", "rider"].iter().any(|w| about.contains(w))).then(|| (url.to_string(), page["pageimage"].as_str().map(str::to_string)))
    };
    names.iter().map(|n| { let found = of(n); (n.clone(), found.as_ref().map(|f| f.0.clone()), found.and_then(|f| f.1)) }).collect()
}

/// "Photo: A Name, CC BY-SA 4.0".
fn credit(v: &Value, file: &str) -> Option<String> {
    let title = format!("File:{}", file.replace('_', " "));
    let about = &v["query"]["pages"].as_object()?.values().find(|p| p["title"] == title.as_str())?["imageinfo"][0]["extmetadata"];
    // Its author is a link.
    let mut inside = false;
    let who: String = about["Artist"]["value"].as_str()?.chars().filter(|c| match c { '<' => { inside = true; false } '>' => { inside = false; false } _ => !inside }).collect();
    let who = who.replace("&amp;", "&").split_whitespace().collect::<Vec<_>>().join(" ");
    let terms = about["LicenseShortName"]["value"].as_str().unwrap_or("Wikimedia Commons");
    (!who.is_empty()).then(|| format!("Photo: {who}, {terms}"))
}

/// A venue's picture from its article on Wikipedia.
fn wiki_photo_of(venue: &str) -> Result<Option<String>, String> {
    let v = wikipedia(&[("generator", "search"), ("gsrlimit", "3"), ("gsrsearch", venue), ("prop", "pageimages|description"), ("piprop", "thumbnail"), ("pithumbsize", "960")])?;
    Ok(wiki_photo(&v))
}

/// The best match that is a venue and has a photograph: a drawing (a circuit's map, a club's badge) is a PNG or SVG.
fn wiki_photo(v: &Value) -> Option<String> {
    let mut pages: Vec<&Value> = v["query"]["pages"].as_object()?.values().collect();
    pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(i64::MAX));
    pages.into_iter().find_map(|p| {
        let about = p["description"].as_str().unwrap_or("").to_lowercase();
        let place = ["stadium", "ground", "arena", "circuit", "track", "speedway", "venue", "golf", "park", "oval", "tennis"];
        let url = p["thumbnail"]["source"].as_str()?.split('?').next()?;
        let photo = [".jpg", ".jpeg"].iter().any(|e| url.to_lowercase().ends_with(e));
        (photo && place.iter().any(|w| about.contains(w))).then(|| url.to_string())
    })
}

/// Where a schedule's copy is.
pub(crate) fn kept(dir: &std::path::Path, feed: &Feed) -> PathBuf {
    dir.join(format!("{}.json", feed.name))
}

/// Held by whoever is asking a site that takes few requests at a time.
static SLOWLY: Mutex<()> = Mutex::new(());

/// The seconds between tries where nobody is waiting for the answer.
const PATIENCE: &[u64] = &[3, 10, 30];

/// Asks again, after so many seconds each time, where the answer is that we've asked too often.
fn patiently<T>(waits: &[u64], ask: impl Fn() -> Result<T, String>) -> Result<T, String> {
    for wait in waits {
        match ask() {
            Err(e) if e.ends_with("answered 429") || e.contains("ratelimited") || e.contains("too-busy") => std::thread::sleep(Duration::from_secs(*wait)),
            done => return done,
        }
    }
    ask()
}

/// Downloads schedules, four at a time; the names of those that wouldn't come.
pub(crate) fn download_all(dir: &std::path::Path, feeds: &[&Feed], waits: &[u64]) -> Vec<String> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let refused = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..feeds.len().min(4) {
            scope.spawn(|| {
                while let Some(feed) = feeds.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match patiently(waits, || {
                        // It takes four requests a second and no more, whoever asks.
                        let _turn = feed.url.contains("//api.jolpi.ca/").then(|| {
                            let turn = SLOWLY.lock().unwrap_or_else(|e| e.into_inner());
                            std::thread::sleep(Duration::from_millis(300));
                            turn
                        });
                        download(&feed.url, 8 << 20)
                    }) {
                        Ok(text) => save(&kept(dir, feed), &text),
                        Err(e) => {
                            eprintln!("live: {} schedule: {e}", feed.name);
                            refused.lock().unwrap().push(feed.name.clone());
                        }
                    }
                }
            });
        }
    });
    refused.into_inner().unwrap()
}

/// Looks for each race's photograph among the addresses it may be at, and adds what it finds to `file`.
fn find_race_photos(file: &std::path::Path, due: &[Vec<String>]) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..due.len().min(6) {
            scope.spawn(|| {
                while let Some(tries) = due.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match first_there(tries) {
                        Ok(url) => found.lock().unwrap().push((tries[tries.len() - 1].clone(), Photo { url, at: now_ms(), credit: None })),
                        Err(e) => eprintln!("live: a race's picture: {e}"),
                    }
                }
            });
        }
    });
    let found = found.into_inner().unwrap();
    if found.is_empty() {
        return;
    }
    let mut known: HashMap<String, Photo> = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    known.extend(found);
    if let Ok(text) = serde_json::to_vec(&known) {
        save(file, &text);
    }
}

fn resting(failed: &HashMap<String, Instant>, name: &str) -> bool {
    failed.get(name).is_some_and(|at| at.elapsed() < REST)
}

pub(crate) fn modified(path: &std::path::Path) -> Option<SystemTime> {
    path.metadata().ok()?.modified().ok()
}

/// Written beside, then renamed: a crash never leaves half a file.
pub(crate) fn save(path: &std::path::Path, text: &[u8]) {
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

/// Events read from a copy made at `copy`: from an old one, as when their source has stopped answering, none is taken to
/// be still going.
fn doubt_old(events: &mut [SportEvent], copy: SystemTime, now: i64) {
    if copy.elapsed().is_ok_and(|age| age > OLD) {
        events.iter_mut().for_each(|e| e.doubt(now));
    }
}

fn is_old(v: &Value, now: i64) -> bool {
    v["at"].as_i64().is_some_and(|at| now - at > OLD.as_millis() as i64)
}

/// An old answer as it stands now. It's shown until there's a new one, and its games on then would be on still: those of
/// the day before yesterday, when that is when someone last looked.
fn as_of(v: &mut Value, now: i64) {
    if !is_old(v, now) {
        return;
    }
    for l in v["listings"].as_array_mut().into_iter().flatten() {
        // One that only a stream is named for says nothing of when it ends.
        let Ok(mut e) = serde_json::from_value::<SportEvent>(l["event"].clone()) else {
            l["on"] = json!(false);
            continue;
        };
        e.doubt(now);
        (l["on"], l["finished"]) = (json!(e.on(now)), json!(e.finished));
        (l["start"], l["end"]) = (json!(e.start), json!(e.end));
        if let Some(ways) = l["ways"].as_array_mut().filter(|_| e.finished) {
            ways.retain(|w| w["when"] == "replay");
        }
        l["event"] = json!(e);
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

    /// A winner's picture is theirs, whatever the article is now called, and says who took it.
    #[test]
    fn a_winners_picture_is_theirs() {
        let v = json!({"query": {"redirects": [{"from": "Kimi A", "to": "Andrea Kimi A"}], "pages": {
            "1": {"title": "Andrea Kimi A", "description": "Italian racing driver", "pageimage": "Kimi_A.jpg", "thumbnail": {"source": "https://x/Kimi_A.jpg"}},
            "2": {"title": "Scott M", "description": "Botanist", "pageimage": "S.jpg", "thumbnail": {"source": "https://x/S.jpg"}}}}});
        let found = people(&v, &["Kimi A".into(), "Scott M".into(), "Nobody".into()]);
        assert_eq!(found.iter().map(|f| f.1.as_deref()).collect::<Vec<_>>(), [Some("https://x/Kimi_A.jpg"), None, None]);
        let v = json!({"query": {"pages": {"9": {"title": "File:Kimi A.jpg", "imageinfo": [{"extmetadata": {"Artist": {"value": "<a href=\"x\">A &amp; B</a>"}, "LicenseShortName": {"value": "CC BY 2.0"}}}]}}}});
        assert_eq!(credit(&v, "Kimi_A.jpg").as_deref(), Some("Photo: A & B, CC BY 2.0"));
    }

    #[test]
    fn the_player_is_offered_the_viewers_own_games_first() {
        let game = |id: &str, sport: &str, side: &str, on: bool, close: bool, when: &str| {
            json!({"id": id, "sport": sport, "on": on, "finished": false, "start": 1, "ways": [{"when": when}], "event": {"close": close, "sides": [{"id": side}]}})
        };
        let all = [
            game("other", "nba", "nba:1", true, false, "live"),
            game("close", "nba", "nba:2", true, true, "live"),
            game("mine", "nba", "nba:3", true, false, "live"),
            game("later", "nba", "nba:3", false, false, "live"),
            game("replay", "nba", "nba:3", true, false, "replay"),
            game("unfollowed", "nfl", "nfl:3", true, true, "live"),
        ];
        let out = playing(&all, &["nba".into()], &["nba:3".into()]);
        assert_eq!(out.iter().map(|g| g["id"].as_str().unwrap()).collect::<Vec<_>>(), ["mine", "close", "other"]);
    }

    #[test]
    fn a_venues_picture_is_a_photograph_of_a_venue() {
        let page = |index: i64, about: &str, url: &str| json!({"index": index, "description": about, "thumbnail": {"source": url}});
        let v = json!({"query": {"pages": {
            "1": page(3, "Stadium in Example", "https://x/c.jpg"), "2": page(1, "English footballer", "https://x/a.jpg"),
            "3": page(2, "Motorsport race track", "https://x/map.svg.png"), "4": page(4, "Cricket ground", "https://x/d.jpg"),
        }}});
        assert_eq!(wiki_photo(&v).as_deref(), Some("https://x/c.jpg"));
        assert_eq!(wiki_photo(&json!({"batchcomplete": ""})), None);
        assert!(crate::images::web("https://x/a.jpg?w=1").starts_with("/img/web/"));
    }

    /// A page shows an old copy at once: the new one comes behind it, and until it's in the page knows to ask again.
    #[test]
    fn an_old_copy_is_not_waited_for() {
        let dir = std::env::temp_dir().join(format!("jasktv-behind-{}", std::process::id()));
        // Takes the call and never answers.
        let slow = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed = |name: &str, fresh_minutes| Feed { name: name.into(), url: format!("http://{}/", slow.local_addr().unwrap()), fresh_minutes };
        let it = WhatsOn::new(dir.clone());
        for name in ["old", "new"] {
            save(&it.path(&feed(name, 0)), b"{}");
        }
        let began = Instant::now();
        assert!(it.bring(&[feed("old", 0), feed("new", 60)]), "more is coming");
        assert!(began.elapsed() < Duration::from_secs(2), "waited");
        assert!(it.coming(&[feed("old", 0)]) && !it.coming(&[feed("new", 60)]));
        assert!(!it.bring(&[feed("new", 60)]), "all here");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_drawn_mark_is_there() {
        for l in SPORTS.iter().filter_map(|s| s.logo?.strip_prefix("drawn/")) {
            assert!(jasktv_engine::live::events::drawn(l).is_some_and(|b| b.starts_with(b"\x89PNG")), "{l}");
        }
    }

    /// The app opened a day and a half after someone last looked: that day's games aren't live, and today's is.
    #[test]
    fn an_old_answer_has_no_games_still_on() {
        const HOUR: i64 = 3_600_000;
        let now = 1_800_000_000_000;
        let game = |id: &str, start: i64, live: bool| {
            let e = SportEvent { id: id.into(), sport: "nba".into(), start, live, days: 1, stage: live.then(|| "3rd, 5:20".into()), ..Default::default() };
            json!({"id": id, "sport": "nba", "start": start, "end": null, "on": live, "finished": false, "ways": [{"when": "now"}, {"when": "replay"}], "event": e})
        };
        let answer = |at: i64| json!({"at": at, "listings": [game("then", now - 35 * HOUR, true), game("today", now - HOUR, false), game("next", now + 9 * HOUR, false),
            {"id": "slot", "sport": "nba", "start": null, "on": true, "finished": false, "event": null, "ways": []}]});
        let shown = |at: i64| {
            let mut v = answer(at);
            as_of(&mut v, now);
            v["listings"].as_array().unwrap().iter().map(|l| (l["on"] == true, l["finished"] == true, l["ways"].as_array().unwrap().len())).collect::<Vec<_>>()
        };
        assert_eq!(shown(now - 34 * HOUR), [(false, true, 1), (true, false, 2), (false, false, 2), (false, false, 0)]);
        assert_eq!(shown(now - 60_000), [(true, false, 2), (false, false, 2), (false, false, 2), (true, false, 0)], "a new one is as it was made");
    }

    /// Its source stopped answering while a game was on: the last copy says "live" for ever.
    #[test]
    fn a_schedule_that_isnt_renewed_ends_its_games() {
        let now = now_ms();
        let read = |age: u64| {
            let mut all = [SportEvent { start: now - 8 * 3_600_000, live: true, days: 1, ..Default::default() }];
            doubt_old(&mut all, SystemTime::now() - Duration::from_secs(age), now);
            all[0].on(now)
        };
        assert!(read(60) && !read(7 * 3600));
    }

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
            "key": s.key, "label": s.label, "colour": s.colour, "teams": s.has_teams(), "season": season::has_season(s), "away_first": s.away_first(),
            "meeting": s.shape == jasktv_engine::live::events::Shape::Meeting,
            "logo": s.logo.map(|l| if l.starts_with("https:") { crate::images::web(l) } else if l.starts_with("drawn/") { format!("/img/{l}") } else { format!("{LEAGUE_LOGOS}{l}") }),
            "group": s.group(),
        })
    };
    SPORTS.iter().map(one).collect()
}

/// The most games the player offers to go to.
const PLAYING: usize = 12;

/// Of `all`, those on now that can be watched, the viewer's teams' first.
fn playing(all: &[Value], sports: &[String], teams: &[String]) -> Vec<Value> {
    let on = |l: &&Value| {
        l["on"] == true && l["finished"] != true
            && l["sport"].as_str().is_some_and(|s| sports.iter().any(|w| w == s))
            && l["ways"].as_array().is_some_and(|w| w.iter().any(|w| w["when"] != "replay"))
    };
    let mine = |l: &Value| {
        let sides = l["event"]["sides"].as_array();
        sides.is_some_and(|all| all.iter().any(|x| x["id"].as_str().is_some_and(|id| teams.iter().any(|t| t == id))))
    };
    let mut out: Vec<&Value> = all.iter().filter(on).collect();
    out.sort_by_key(|l| (!mine(l), l["event"]["close"] != true, l["start"].as_i64().unwrap_or(i64::MAX)));
    out.into_iter().take(PLAYING).cloned().collect()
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
