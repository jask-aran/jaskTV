//! What is on live TV and which channels carry it (`GET /api/live/on`): the followed sports' events and the guide's
//! programmes, each with its ways to watch, worked out by [`jasktv_engine::live`].
//!
//! An answer never waits: it is the last one made, and one over a minute old starts a pass on its own thread.
//! A pass sorts the provider's list into channels (only when the list, its guide or the marks changed), refreshes
//! the schedules that are due, and joins them. The public catalogue and schedules are asked for by sport and date
//! only: nothing about the viewer or their provider goes with them.
use super::*;
use jasktv_engine::live::{
    channels::{self, Channels},
    classify::region_label,
    events::{sport_by_key, SportEvent, DAY},
    find::{Finder, Listing},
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
    channels: Channels,
    made_from: Option<u64>,
    events: Vec<SportEvent>,
    events_for: Option<(Instant, Vec<String>)>,
    failed: HashMap<String, Instant>,
}

impl WhatsOn {
    pub(super) fn new(dir: PathBuf) -> Self {
        WhatsOn { dir, wanted: Mutex::new(false), wake: Condvar::new(), answer: Mutex::default() }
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
            *self.wanted.lock().unwrap() = true;
            self.wake.notify_one();
        }
        let held = self.answer.lock().unwrap().clone();
        // Other regions' or sports' answer isn't one; the last launch's is, until this launch has its own.
        let mut v = match held {
            Some((_, c, v)) if c == choices => (*v).clone(),
            Some(_) => json!({"listings": []}),
            None => core.api.views.get(VIEW).unwrap_or_else(|| json!({"listings": []})),
        };
        v["loading"] = json!(!current);
        v
    }

    fn pass(&self, core: &Core, work: &mut Work) {
        // A first look without the catalogue or schedules when they still have to be downloaded, then a full one.
        if !self.catalogue().is_file() {
            self.answer_with(core, work);
            self.fetch_catalogue(&mut work.failed);
        }
        let sports = choices(core).sports;
        let due = work.events_for.as_ref().is_none_or(|(at, s)| at.elapsed() > REREAD || *s != sports);
        if due {
            work.events = self.events(&sports, &mut work.failed);
            work.events_for = Some((Instant::now(), sports));
        }
        self.answer_with(core, work);
        if self.catalogue_old() {
            self.fetch_catalogue(&mut work.failed);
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
            work.channels = channels::build(&core.api.live.rows(core, &marks, &choices.hidden), &known);
            work.made_from = Some(made_from);
        }
        for s in &stations {
            work.channels.rename_slots(&s.renamed);
        }

        let now = now_ms();
        let guide = |id: &str| stations.iter().find_map(|s| s.schedules.get(id)).map(Vec::as_slice);
        let mut listings = Finder::new(&work.channels, guide, &choices.regions, now).listings(&work.events, &choices.sports);
        listings.sort_by_key(|l: &Listing| (!l.on, l.start.unwrap_or(i64::MAX)));
        let mut regions: Vec<_> = work.channels.regions().into_iter().collect();
        regions.sort_by_key(|(code, n)| (std::cmp::Reverse(*n), *code));
        let v = json!({
            "at": now,
            "guide_loading": guide_loading,
            "listings": listings,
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

    fn events(&self, sports: &[String], failed: &mut HashMap<String, Instant>) -> Vec<SportEvent> {
        let now = now_ms();
        let mut out: Vec<SportEvent> = Vec::new();
        for sport in sports.iter().filter_map(|s| sport_by_key(s)) {
            for feed in schedule::feeds(sport, now) {
                let Some(text) = self.feed(&feed, failed) else { continue };
                match schedule::parse(sport, &text, now) {
                    Some(events) => out.extend(events),
                    None => eprintln!("live: the {} schedule can't be read", feed.name),
                }
            }
        }
        // Finished events stay a day, for their replays.
        out.retain(|e| (e.live || e.start >= now - DAY) && e.start <= now + 7 * DAY);
        out.sort_by(|a, b| (a.start, &a.id).cmp(&(b.start, &b.id)));
        let mut seen = HashSet::new();
        out.retain(|e| seen.insert(e.id.clone()));
        out
    }

    /// A schedule from its copy while that is fresh, else from the network, else from the old copy.
    fn feed(&self, feed: &Feed, failed: &mut HashMap<String, Instant>) -> Option<Vec<u8>> {
        let path = self.dir.join(format!("{}.json", feed.name));
        let age = modified(&path).and_then(|t| t.elapsed().ok());
        let fresh = age.is_some_and(|a| a < Duration::from_secs(feed.fresh_minutes as u64 * 60));
        if !fresh && !resting(failed, &feed.name) {
            match download(&feed.url, 4 << 20) {
                Ok(text) => {
                    save(&path, &text);
                    return Some(text);
                }
                Err(e) => {
                    eprintln!("live: {} schedule: {e}", feed.name);
                    failed.insert(feed.name.clone(), Instant::now());
                }
            }
        }
        std::fs::read(&path).ok()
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

fn choices(core: &Core) -> Choices {
    core.link.synced(|s| Choices {
        regions: codes(s.settings.get("liveRegions")),
        sports: codes(s.settings.get("followedSports")),
        hidden: codes(s.settings.get("hiddenCategories")),
    })
}
