//! Shared background work when the account has no home server: the devices linked on one network agree on one of them,
//! the keeper, without a vote. Each says with every heartbeat what it can do for the others ([`offer`]), and each works
//! out the keeper for itself by the same rule ([`best`]). The rest ask it over the link they already have (lanpeer.rs).
//! When two take themselves for the keeper for a moment, some work is done twice; nobody's player is ever stopped.
//!
//! A home server that answers always goes first ([`get`]).

use crate::Core;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// A device not heard from for this long is no longer the keeper: two missed heartbeats.
pub const GONE: Duration = Duration::from_secs(12);
/// Longer answers are refused: the asker then does the work itself.
const MOST: usize = 1 << 20;

/// What a device does for others: 0 nothing, else the higher the better.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Offer {
    /// Reading files: their details, intros and credits. Needs ffmpeg.
    #[serde(default)]
    pub read: u8,
    /// Following the event slots of live channels.
    #[serde(default)]
    pub slots: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Work {
    Read,
    Slots,
}

impl Offer {
    fn of(&self, work: Work) -> u8 {
        match work {
            Work::Read => self.read,
            Work::Slots => self.slots,
        }
    }
}

/// What the app around this core knows of its device: whether it is a TV, on power, on mobile data.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Device {
    tv: bool,
    power: Option<bool>,
    metered: Option<bool>,
}

static DEVICE: Mutex<Option<Device>> = Mutex::new(None);
static CORE: OnceLock<Weak<Core>> = OnceLock::new();

/// The app says what it runs on, at its start and when it changes. None: it can't tell.
pub fn set_device_state(tv: bool, power: Option<bool>, metered: Option<bool>) {
    let now = Some(Device { tv, power, metered });
    let changed = std::mem::replace(&mut *DEVICE.lock().unwrap(), now) != now;
    if changed {
        crate::lanpeer::say_now();
    }
}

/// Whether this device is on mobile data, as far as the app has said.
pub(crate) fn metered() -> bool {
    DEVICE.lock().unwrap().is_some_and(|d| d.metered == Some(true))
}

/// A desktop on power first, then a TV, then a phone that charges on Wi-Fi. A phone that doesn't know offers nothing.
fn rank(desktop: bool, device: Option<Device>, mains: Option<bool>) -> u8 {
    match (desktop, device) {
        (true, _) if mains != Some(false) => 3,
        (false, Some(d)) if d.tv && d.metered != Some(true) => 2,
        (false, Some(d)) if !d.tv && d.power == Some(true) && d.metered == Some(false) => 1,
        _ => 0,
    }
}

pub fn offer() -> Offer {
    let device = *DEVICE.lock().unwrap();
    let desktop = !cfg!(target_os = "android") && device.is_none();
    let slots = rank(desktop, device, if desktop { on_mains() } else { None });
    Offer { read: if slots > 0 && crate::skips::tools().is_some() { slots } else { 0 }, slots }
}

/// None: unknown, or no battery to be on.
#[cfg(windows)]
fn on_mains() -> Option<bool> {
    #[repr(C)]
    #[derive(Default)]
    struct Status {
        line: u8,
        flag: u8,
        percent: u8,
        saver: u8,
        left: u32,
        full: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(status: *mut Status) -> i32;
    }
    let mut s = Status::default();
    // SAFETY: `Status` is laid out as SYSTEM_POWER_STATUS, and lives for the call.
    let asked = unsafe { GetSystemPowerStatus(&mut s) } != 0;
    match s.line {
        0 if asked => Some(false),
        1 if asked => Some(true),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn on_mains() -> Option<bool> {
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).ok();
    let mains: Vec<bool> = std::fs::read_dir("/sys/class/power_supply")
        .ok()?
        .flatten()
        .filter(|d| read(d.path().join("type")).is_some_and(|t| t.trim() == "Mains"))
        .filter_map(|d| Some(read(d.path().join("online"))?.trim() == "1"))
        .collect();
    (!mains.is_empty()).then(|| mains.contains(&true))
}

/// Asked at most once a minute: it takes a program of the system's.
#[cfg(target_os = "macos")]
fn on_mains() -> Option<bool> {
    static LAST: Mutex<Option<(Instant, Option<bool>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if let Some((at, is)) = *last { if at.elapsed() < Duration::from_secs(60) { return is; } }
    let out = std::process::Command::new("/usr/bin/pmset").args(["-g", "ps"]).output().ok();
    let is = out.filter(|o| o.status.success()).map(|o| !String::from_utf8_lossy(&o.stdout).contains("Battery Power"));
    *last = Some((Instant::now(), is));
    is
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn on_mains() -> Option<bool> {
    None
}

/// The keeper among `all`: the best offer, then the lowest id. The same answer on every device that hears the same ones.
fn best(all: impl IntoIterator<Item = (String, Offer)>, work: Work) -> Option<String> {
    all.into_iter()
        .filter(|(_, o)| o.of(work) > 0)
        .min_by(|(a, x), (b, y)| y.of(work).cmp(&x.of(work)).then_with(|| a.cmp(b)))
        .map(|(id, _)| id)
}

/// The linked device that does `work` for this one. None: this one does, or nobody.
fn keeper(core: &Core, work: Work) -> Option<String> {
    let (me, _) = core.link.identity().filter(|_| core.link.in_app())?;
    // One device reads for all of them wherever they are; what the channels show is a long list, and stays in the house.
    let mut all = if work == Work::Read { core.lan.offers_anywhere() } else { core.lan.offers() };
    if all.is_empty() {
        return None;
    }
    all.push((me.clone(), offer()));
    best(all, work).filter(|id| *id != me)
}

/// Whether another linked device looks for intros and credits, for all of them. What it finds comes with the records.
pub fn another_reads(core: &Core) -> bool {
    keeper(core, Work::Read).is_some()
}

pub fn start(core: &Arc<Core>) {
    crate::away::begin(core);
    let _ = CORE.set(Arc::downgrade(core));
    let weak = Arc::downgrade(core);
    core.lan.on_ask(move |path, body| answer(&*weak.upgrade()?, path, body));
}

/// An answer from the home server or the keeper.
#[derive(Debug, Default, PartialEq)]
pub struct Got {
    pub body: Vec<u8>,
    /// X-Core-Delta: only what changed since the time asked for.
    pub delta: bool,
    /// X-Core-Now: the time to ask from next.
    pub now: Option<i64>,
}

/// Asks the account's home server for `path`, and with none to be reached the keeper. None: neither has it.
/// The keeper knows `/xtream/<source>/get_live_streams?since=<ms>` and `/api/probe?k=<key>`.
pub fn get(path: &str, within: Duration) -> Option<Got> {
    let core = CORE.get()?.upgrade()?;
    let got = crate::logins::fetch(&core, path, within);
    if got.is_some() || crate::logins::reachable(&core) {
        return got;
    }
    from_keeper(&core, path, within)
}

pub fn from_keeper(core: &Core, path: &str, within: Duration) -> Option<Got> {
    let work = match asked(path)? {
        Asked::Details(_) => Work::Read,
        Asked::Slots(..) => Work::Slots,
        Asked::Page(_) | Asked::Downloads => return None,
    };
    core.lan.ask(&keeper(core, work)?, path, within)
}

/// Home or the library as another device of the account has it, for one that was just signed in: any that has it will do,
/// so the ones that offer most are asked first.
pub fn page_of_another(core: &Core, page: &str, within: Duration) -> Option<Got> {
    let path = format!("/api/first?page={page}");
    asked(&path)?;
    let mut all = core.lan.offers();
    all.sort_by(|(a, x), (b, y)| (y.slots, a).cmp(&(x.slots, b)));
    all.into_iter().take(3).find_map(|(id, _)| core.lan.ask(&id, &path, within))
}

/// Where a playlist's list is on this device, for another of the account's that has none: new enough to be of use.
pub(crate) fn list_file(source: &str, action: &str) -> Option<std::path::PathBuf> {
    if action == crate::provider::GUIDE { return None; }
    CORE.get()?.upgrade()?.provider.file(source, action)
}

/// A playlist's list from another of the account's devices, packed, and whose it is, for a device that has none: over the
/// home network that takes seconds, and the provider's one connection stays free. Just after signing in, the others get a
/// moment to be found.
pub(crate) fn list_of_another(source: &str, action: &str) -> Option<(Vec<u8>, String)> {
    static SINCE: Mutex<Option<(u64, Instant)>> = Mutex::new(None);
    if action == crate::provider::GUIDE { return None; }
    // The first list is asked for while this core is still starting.
    let asked = Instant::now();
    while CORE.get().is_none() && asked.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(50)); }
    let core = CORE.get()?.upgrade()?;
    let epoch = core.link.sign_in_epoch();
    let since = {
        let mut s = SINCE.lock().unwrap();
        match *s { Some((e, at)) if e == epoch => at, _ => { let now = Instant::now(); *s = Some((epoch, now)); now } }
    };
    while !core.lan.has_lender() {
        if since.elapsed() > Duration::from_secs(8) || !core.lan.others() || core.link.sign_in_epoch() != epoch { return None; }
        std::thread::sleep(Duration::from_millis(200));
    }
    core.lan.list(source, action)
}

/// The only things a linked device may ask for.
#[derive(Debug, PartialEq)]
enum Asked {
    Details(String),
    Slots(String, i64),
    /// Home or the library.
    Page(String),
    /// What is downloaded there.
    Downloads,
}

fn asked(path: &str) -> Option<Asked> {
    let (path, query) = path.split_once('?')?;
    let (name, value) = query.split_once('=').filter(|(_, v)| !v.contains(['&', '=']))?;
    if path == "/api/probe" && name == "k" {
        let key = crate::decode(value);
        // A playlist's own files only: never what is in this device's folders, or a torrent.
        return ["movie|", "ep|", "past|"].iter().any(|k| key.starts_with(k)).then_some(Asked::Details(key));
    }
    if path == "/api/downloads" { return (query == "own=1").then_some(Asked::Downloads); }
    if path == "/api/first" && name == "page" {
        return ["home/movies", "home/shows", "library"].contains(&value).then(|| Asked::Page(value.into()));
    }
    let source = path.strip_prefix("/xtream/")?.strip_suffix("/get_live_streams")?;
    let hash = !source.is_empty() && source.len() <= 64 && source.bytes().all(|b| b.is_ascii_hexdigit());
    if !hash || name != "since" {
        return None;
    }
    Some(Asked::Slots(source.into(), value.parse().ok().filter(|t| *t > 0)?))
}

/// This device's answer to a linked one that takes it for the keeper.
fn answer(core: &Core, path: &str, body: Option<&Value>) -> Option<Got> {
    if path == "/away" { return Some(Got { body: crate::away::asked(body)?.to_string().into_bytes(), ..Got::default() }); }
    if path.starts_with("/api/logins") {
        return Some(Got { body: crate::logins::answer_link(core, path, body)?.to_string().into_bytes(), ..Got::default() });
    }
    let offer = offer();
    let got = match asked(path)? {
        Asked::Details(key) if offer.read > 0 => Got { body: core.api.details_here(core, &key)?.to_string().into_bytes(), ..Got::default() },
        Asked::Slots(source, since) if offer.slots > 0 => {
            let (rows, now) = core.provider.slots_since(&source, since)?;
            Got { body: plain_rows(&rows)?.into_bytes(), delta: true, now: Some(now) }
        }
        // Whoever is asked: it's at hand, and no work.
        Asked::Page(page) => Got { body: core.api.page_here(core, &page)?.to_string().into_bytes(), ..Got::default() },
        Asked::Downloads => Got { body: crate::api::downloads::here(core).to_string().into_bytes(), ..Got::default() },
        _ => return None,
    };
    let text = std::str::from_utf8(&got.body).ok()?;
    // Neither holds a login; should a provider ever put one in a list, it stays here.
    (text.len() <= MOST && !core.provider.names_a_login(text)).then_some(got)
}

/// A list's rows without the addresses some providers put in them.
fn plain_rows(rows: &str) -> Option<String> {
    if rows.len() > 2 * MOST {
        return None;
    }
    let mut rows: Vec<serde_json::Map<String, Value>> = serde_json::from_str(rows).ok()?;
    rows.iter_mut().for_each(|r| {
        r.remove("direct_source");
    });
    serde_json::to_string(&rows).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_device_names_the_same_keeper() {
        let o = |n| Offer { read: if n == 3 { 3 } else { 0 }, slots: n };
        let all = [("tv", o(2)), ("pc-b", o(3)), ("phone", o(1)), ("pc-a", o(3)), ("old", o(0))];
        let list = |skip: &[&str]| all.iter().filter(|(id, _)| !skip.contains(id)).map(|(id, o)| (id.to_string(), *o)).collect::<Vec<_>>();
        assert_eq!(best(list(&[]), Work::Slots).as_deref(), Some("pc-a"));
        let mut turned = list(&[]);
        turned.reverse();
        assert_eq!(best(turned, Work::Slots).as_deref(), Some("pc-a"), "in whatever order they are heard");
        assert_eq!(best(list(&["pc-a"]), Work::Slots).as_deref(), Some("pc-b"), "the next one takes over");
        assert_eq!(best(list(&["pc-a", "pc-b"]), Work::Slots).as_deref(), Some("tv"));
        assert_eq!(best(list(&["pc-a", "pc-b"]), Work::Read), None, "a TV and a phone can't read files");
        assert_eq!(best(list(&["pc-a", "pc-b", "tv", "phone"]), Work::Slots), None);
    }

    #[test]
    fn a_phone_works_for_others_only_on_power_and_wifi() {
        let phone = |power, metered| rank(false, Some(Device { tv: false, power, metered }), None);
        assert_eq!(phone(Some(true), Some(false)), 1);
        for (power, metered) in [(Some(false), Some(false)), (Some(true), Some(true)), (None, Some(false)), (Some(true), None), (None, None)] {
            assert_eq!(phone(power, metered), 0, "{power:?} {metered:?}");
        }
        assert_eq!(rank(false, None, None), 0, "an Android device that hasn't said what it is");
        assert_eq!(rank(false, Some(Device { tv: true, power: None, metered: None }), None), 2);
        assert_eq!(rank(true, None, Some(true)), 3);
        assert_eq!(rank(true, None, None), 3, "no battery");
        assert_eq!(rank(true, None, Some(false)), 0, "a laptop on its battery");
    }

    #[test]
    fn a_linked_device_can_ask_for_nothing_else() {
        assert_eq!(asked("/api/probe?k=movie%7Cp%7C21"), Some(Asked::Details("movie|p|21".into())));
        assert_eq!(asked("/api/first?page=home/shows"), Some(Asked::Page("home/shows".into())));
        assert_eq!(asked("/xtream/0aF9/get_live_streams?since=5"), Some(Asked::Slots("0aF9".into(), 5)));
        assert_eq!(asked("/api/downloads?own=1"), Some(Asked::Downloads));
        for path in [
            "/api/downloads", "/api/downloads?own=2", "/api/downloads/set?own=1", "/api/downloads?at=server", "/api/first?page=playlists", "/api/first?page=settings/keys", "/api/first?page=library/../logins", "/api/first?k=library", "/api/library?page=library",
            "/api/probe", "/api/probe?k=own:1", "/api/probe?k=tor%3Aabc", "/api/probe?k=movie|p|1&play=1", "/api/probe/?k=movie|p|1", "//api/probe?k=movie|p|1",
            "/api/probe?key=movie|p|1", "/api/playlists?k=movie|p|1", "/api/logins?k=1", "/api/direct?k=movie|p|1", "/api/../api/probe?k=movie|p|1",
            "/xtream/0a/get_live_streams", "/xtream/0a/get_live_streams?since=0", "/xtream/0a/get_live_streams?since=-1", "/xtream/0a/get_live_streams?since=x",
            "/xtream/0a/get_live_streams?since=1&x=2", "/xtream/0a/get_vod_streams?since=1", "/xtream/0a/../0b/get_live_streams?since=1",
            "/xtream/0a%2F0b/get_live_streams?since=1", "/xtream//get_live_streams?since=1", "/xtream/0a/get_live_streams/removed?since=1",
            "http://x/api/probe?k=movie|p|1", "",
        ] {
            assert_eq!(asked(path), None, "{path}");
        }
    }

    #[test]
    fn rows_go_out_without_addresses() {
        let rows = r#"[{"stream_id":1,"name":"PPV 1: A v B","direct_source":"http://x/live/u/p/1.ts","category_id":"9"},{"stream_id":2,"name":"Zwei"}]"#;
        let out = plain_rows(rows).unwrap();
        assert!(!out.contains("http") && !out.contains("direct_source"));
        let back: Value = serde_json::from_str(&out).unwrap();
        assert_eq!((&back[0]["name"], &back[0]["category_id"], &back[1]["stream_id"]), (&"PPV 1: A v B".into(), &"9".into(), &2.into()));
        assert_eq!(plain_rows("{}"), None);
    }
}
