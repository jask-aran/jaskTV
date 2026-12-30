//! The network's TV guide. The provider's own guide covers few channels (147 of ~670 real US channels on the test
//! account), so core adds a free public guide (epgshare01, the same files the app offers in Settings) for the regions
//! the account watches, made for the account's own channel list:
//!  - Each guide channel is matched to the account's streams: US and Canadian local stations by call sign
//!    ("NBC WSTM Syracuse" ↔ WSTM-DT), everything else by the cleaned name in the same region ("UK: SKY ATLANTIC
//!    HEVC 4K" ↔ Sky Atlantic HD). A name that fits two guide channels is left out, never guessed.
//!  - Only matched channels are kept, with three days of programmes, and each one also lists the matched streams'
//!    own names, so the app's guide matcher pairs them exactly (and its check that names agree still holds).
//!  - The core that builds the account's TMDB match table builds this too (one place does the work), serves it at
//!    `/guide/<playlist key>` and puts an encrypted copy in the account's files. Every other core copies that copy,
//!    and devices with no core answering read it from the account: the whole network shares one guide.
//! Once a day, on a timer.

use crate::link::Link;
use crate::matcher::Matcher;
use crate::provider::Provider;
use jasktv_engine::crypto;
use jasktv_engine::live::lineup;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BASE: &str = "https://epgshare01.online/epgshare01/epg_ripper_";

/// The guide files per region (the app's region codes; GB is the provider's "UK").
fn files(region: &str) -> &'static [&'static str] {
    match region {
        "US" => &["US2", "US_LOCALS1", "US_SPORTS1"],
        "GB" => &["UK1"],
        "AU" => &["AU1"],
        "CA" => &["CA2"],
        "IN" => &["IN1", "IN2", "IN4"],
        _ => &[],
    }
}

pub struct Guides {
    link: Arc<Link>,
    matcher: Arc<Matcher>,
    provider: Arc<Provider>,
    dir: PathBuf,
    /// Live TV is open: see `want`.
    wanted: AtomicBool,
    #[cfg(test)]
    deferral_checks: std::sync::atomic::AtomicUsize,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Whether a guide file modified at `mtime_ms` is still inside its daily rebuild window.
fn guide_fresh(mtime_ms: i64, now_ms: i64) -> bool {
    mtime_ms > 0 && now_ms - mtime_ms < 24 * 3_600_000
}

/// The trimmed-guide format version, persisted with each built guide (see the sidecar in
/// `Guides::write_guide_meta`). Bump it when the emitted XMLTV shape changes, so a file
/// written by an older format is never treated as fresh.
const GUIDE_FORMAT_VERSION: u64 = 1;

fn sorted_regions(regions: &[String]) -> Vec<String> {
    let mut regions = regions.to_vec();
    regions.sort();
    regions.dedup();
    regions
}

/// Whether a persisted guide record proves the file at `built_at_ms` is the guide for
/// exactly this `source` and these `regions`, in the current format, still inside its
/// daily window. Age alone is not enough: ticking a region while the app was closed must
/// not inherit yesterday's file as fresh (the in-memory build key already refuses that).
fn guide_meta_fresh(
    meta: Option<&Value>,
    source: &str,
    regions: &[String],
    built_at_ms: i64,
    now_ms: i64,
) -> bool {
    let Some(meta) = meta else { return false };
    if meta["version"].as_u64() != Some(GUIDE_FORMAT_VERSION) {
        return false;
    }
    if meta["source"].as_str() != Some(source) {
        return false;
    }
    let Some(saved) = meta["regions"].as_array() else {
        return false;
    };
    let saved: Option<Vec<String>> = saved
        .iter()
        .map(|r| r.as_str().map(str::to_string))
        .collect();
    let Some(saved) = saved else { return false };
    sorted_regions(&saved) == sorted_regions(regions) && guide_fresh(built_at_ms, now_ms)
}

impl Guides {
    pub fn new(
        link: Arc<Link>,
        matcher: Arc<Matcher>,
        provider: Arc<Provider>,
        dir: PathBuf,
    ) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        Arc::new(Guides {
            link,
            matcher,
            provider,
            dir,
            wanted: AtomicBool::new(false),
            #[cfg(test)]
            deferral_checks: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// The guide made for a playlist, for serving (gzip XMLTV).
    pub fn file(&self, source: &str) -> Option<PathBuf> {
        let valid = source.len() == 64 && source.bytes().all(|b| b.is_ascii_hexdigit());
        let p = self.dir.join(format!("{source}.xml.gz"));
        (valid && p.is_file()).then_some(p)
    }

    /// When the built guide file for `source` was last written, if it exists.
    fn guide_built_at(&self, source: &str) -> Option<i64> {
        let modified = std::fs::metadata(self.dir.join(format!("{source}.xml.gz")))
            .ok()?
            .modified()
            .ok()?;
        Some(modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
    }

    /// The freshness record beside a built guide: source, regions, format version and build
    /// time. It is never served (only `{source}.xml.gz` is), so guide consumers do not see it.
    fn guide_meta_path(&self, source: &str) -> PathBuf {
        self.dir.join(format!("{source}.xml.gz.meta.json"))
    }

    /// Whether the built guide for `source` may be seeded as fresh for exactly `regions`:
    /// a matching persisted record (source/regions/format) and a file inside the daily window.
    fn guide_file_fresh(&self, source: &str, regions: &[String]) -> bool {
        let Some(at) = self.guide_built_at(source) else {
            return false;
        };
        let meta = std::fs::read_to_string(self.guide_meta_path(source))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        guide_meta_fresh(meta.as_ref(), source, regions, at, now_ms())
    }

    fn write_guide_meta(&self, source: &str, regions: &[String], at: i64) -> Result<(), String> {
        self.write_guide_meta_value(
            source,
            &json!({
                "version": GUIDE_FORMAT_VERSION, "source": source, "regions": regions, "at": at,
            }),
        )
    }

    fn write_guide_meta_value(&self, source: &str, meta: &Value) -> Result<(), String> {
        let path = self.guide_meta_path(source);
        let tmp = path.with_extension("tmp");
        std::fs::write(
            &tmp,
            serde_json::to_string(meta).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    /// Live TV asks: a newer guide the account's builder has made is copied now, not when the app has been open for
    /// `DeferredJob::Guides`. An app used for less than that at a time kept its old one until every programme was over.
    pub fn want(&self) {
        self.wanted.store(true, Ordering::Release);
        self.link.wake_data();
    }

    pub fn run(self: Arc<Self>) {
        // After the lists and the builder claim settle; on embedded Android, well after
        // the first frames (this core shares the UI's CPU there) — the last of the
        // staggered embedded deferrals ([crate::link::embedded_deferral]), guide
        // building being the heaviest single pass. A sign-in landing during the
        // wait ends it at once (see `Link::sign_in_epoch`): the new account's
        // playlists/guides should not wait out the startup deferral: the
        // stagger is a startup-only span, never a post-sign-in trail.
        let embedded = self.link.in_app() && cfg!(target_os = "android");
        let span = if embedded {
            crate::link::embedded_deferral(crate::link::DeferredJob::Guides)
        } else {
            Duration::from_secs(120)
        };
        let mut failed = false; // the pass after the wait tries again
        let epoch = self.link.sign_in_epoch();
        self.rest_out_deferral(epoch, span, &mut failed);
        let mut built: HashMap<String, i64> = HashMap::new();
        loop {
            let building = self.matcher.may_match.load(Ordering::SeqCst);
            let regions = self.regions();
            for source in self.provider.sources() {
                // Built per playlist and set of regions: ticking a region in the app rebuilds within ten minutes.
                let id = format!("{source}:{}", regions.join(","));
                let r = if building {
                    if now_ms() - built.get(&id).copied().unwrap_or(0) < 24 * 3_600_000 {
                        continue;
                    }
                    // An embedded core restarts with every app launch, and `built` starts
                    // empty each time: without this it rebuilt the whole guide minutes
                    // into every session (166 s of downloads, XML parsing and gzip on a
                    // Fire TV) even when yesterday's file was still fresh. Seed from the
                    // file instead — but only when its persisted record proves the same
                    // source, regions and format (a region ticked while closed rebuilds at
                    // once, instead of inheriting the old file for a day), or when another
                    // core builds a guide this one follows.
                    if embedded && self.guide_file_fresh(&source, &regions) {
                        if let Some(at) = self.guide_built_at(&source) {
                            built.insert(id.clone(), at);
                            continue;
                        }
                    }
                    let started = std::time::Instant::now();
                    self.build(&source, &regions).map(|(chans, streams, bytes)| {
                        built.insert(id.clone(), now_ms());
                        eprintln!("guides: {chans} guide channels for {streams} streams ({:.1} MB) in {:.0} s", bytes as f64 / 1e6, started.elapsed().as_secs_f64());
                    })
                } else {
                    self.follow(&source)
                };
                if let Err(e) = r {
                    eprintln!("guides: {e}");
                    built.insert(id, now_ms() - 23 * 3_600_000);
                }
            }
            std::thread::sleep(Duration::from_secs(10 * 60));
        }
    }

    /// Rests out the startup deferral, waking for a sign-in, a playlist write or Live TV asking (`want`).
    /// [epoch] is captured before any work that precedes the wait, so a sign-in landing then still ends it at once.
    fn rest_out_deferral(&self, epoch: u64, span: Duration, failed: &mut bool) {
        let started = std::time::Instant::now();
        loop {
            let seen = self.link.data_epoch();
            if crate::link::deferral_over(
                epoch,
                self.link.sign_in_epoch(),
                started.elapsed(),
                span,
            ) {
                return;
            }
            #[cfg(test)]
            self.deferral_checks.fetch_add(1, Ordering::Relaxed);
            // Building one is heavy and waits its turn; a copy is one download, and none at all when it's no newer.
            if self.wanted.swap(false, Ordering::AcqRel) && !*failed && !self.matcher.may_match.load(Ordering::SeqCst) {
                for source in self.provider.sources() {
                    if let Err(e) = self.follow(&source) {
                        eprintln!("guides: {e}");
                        *failed = true;
                    }
                }
            }
            let left = span.saturating_sub(started.elapsed());
            if left.is_zero() {
                return;
            }
            self.link.wait_data_change(seen, left);
        }
    }

    /// The account's Live TV regions (its setting); every supported one if none is set.
    fn regions(&self) -> Vec<String> {
        let set: Vec<String> = self
            .link
            .synced(|s| s.settings.get("liveRegions").cloned())
            .and_then(|v| match v {
                Value::String(t) => serde_json::from_str::<Vec<String>>(&t).ok(),
                Value::Array(a) => Some(
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        let set: Vec<String> = set.into_iter().filter(|r| !files(r).is_empty()).collect();
        if set.is_empty() {
            ["US", "GB", "AU", "CA", "IN"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        } else {
            set
        }
    }

    /// Builds the guide for one playlist and publishes it. (guide channels kept, streams matched, bytes).
    fn build(&self, source: &str, regions: &[String]) -> Result<(usize, usize, u64), String> {
        let live = self
            .provider
            .file(source, "get_live_streams")
            .ok_or("no copy of the live list yet")?;
        let cats = self
            .provider
            .file(source, "get_live_categories")
            .ok_or("no copy of the live categories yet")?;
        let streams = streams(&live, &cats)?;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout(Duration::from_secs(600))
            .user_agent("jasktv-core")
            .build();
        let tmp = self.dir.join("download");
        let _ = std::fs::create_dir_all(&tmp);
        let mut matched: HashMap<String, Vec<String>> = HashMap::new(); // guide channel id -> stream names
                                                                        // Every downloaded file's channels, kept from the download pass: the trimmed
                                                                        // guide's display names come from here instead of re-parsing each file.
        let mut names_by_id: HashMap<String, Vec<String>> = HashMap::new();
        let mut downloaded = Vec::new();
        for region in regions {
            let mine: Vec<&Stream> = streams.iter().filter(|s| &s.region == region).collect();
            if mine.is_empty() {
                continue;
            }
            let mut channels: Vec<(String, Vec<String>)> = Vec::new();
            for f in files(region) {
                let path = tmp.join(format!("{f}.xml.gz"));
                let resp = agent
                    .get(&format!("{BASE}{f}.xml.gz"))
                    .call()
                    .map_err(|e| format!("guide {f}: {}", short(e)))?;
                let mut out = std::fs::File::create(&path).map_err(|e| e.to_string())?;
                std::io::copy(&mut resp.into_reader().take(400 << 20), &mut out)
                    .map_err(|e| format!("guide {f}: {e}"))?;
                let file_channels = read_channels(&path)?;
                // Later files win on a repeated id, as collecting into the map did.
                for (id, names) in &file_channels {
                    names_by_id.insert(id.clone(), names.clone());
                }
                channels.extend(file_channels);
                downloaded.push(path);
            }
            // Name keys and call signs to guide channels; a key two guide channels share is ambiguous.
            let mut by_name: HashMap<String, HashSet<String>> = HashMap::new();
            let mut by_call: HashMap<String, Vec<String>> = HashMap::new();
            for (id, names) in &channels {
                if let Some(c) = guide_call(id) {
                    by_call.entry(c).or_default().push(id.clone());
                }
                for n in names {
                    let k = key(n);
                    if k.len() >= 3 {
                        by_name.entry(k).or_default().insert(id.clone());
                    }
                }
            }
            // Broadcasters name a city's version each their own way: both sides by the country's line-up. No guess
            // here either: a stream takes only its own city's.
            let mut by_version: HashMap<(&str, String), String> = HashMap::new();
            for (id, names) in &channels {
                for v in names.iter().filter_map(|n| lineup::version(n, region)) {
                    by_version.entry(v).or_insert_with(|| id.clone());
                }
            }
            // A station's main channel (-DT, -TV) before its subchannels (-DT2).
            for ids in by_call.values_mut() {
                ids.sort_by_key(|i| (!(i.contains("-DT.") || i.contains("-TV.")), i.len()));
            }
            for s in mine {
                let call = if region == "US" || region == "CA" {
                    call_sign(&s.name)
                } else {
                    None
                };
                let hit = call
                    .and_then(|c| by_call.get(&c).and_then(|ids| ids.first().cloned()))
                    .or_else(|| {
                        by_name
                            .get(&key(&s.name))
                            .filter(|ids| ids.len() == 1)
                            .and_then(|ids| ids.iter().next().cloned())
                    })
                    .or_else(|| by_version.get(&lineup::version(&s.name, region)?).cloned());
                if let Some(id) = hit {
                    matched.entry(id).or_default().push(s.name.clone());
                }
            }
        }
        if matched.is_empty() {
            return Err("no guide channel matched this playlist's streams".into());
        }
        // The trimmed guide: matched channels (their names plus the streams'), then their programmes for 3 days.
        let out_path = self.dir.join(format!("{source}.xml.gz.part"));
        // Fast compression on the embedded Android core (same test as `run`): if the
        // cached file ever misses there, default-level gzip is minutes of CPU on one
        // Fire TV thread; server builds keep the default level.
        let compression = if self.link.in_app() && cfg!(target_os = "android") {
            flate2::Compression::fast()
        } else {
            flate2::Compression::default()
        };
        let mut w = quick_xml::Writer::new(flate2::write::GzEncoder::new(
            std::io::BufWriter::new(std::fs::File::create(&out_path).map_err(|e| e.to_string())?),
            compression,
        ));
        let wr =
            |w: &mut quick_xml::Writer<_>, e: Event| w.write_event(e).map_err(|e| e.to_string());
        wr(
            &mut w,
            Event::Start(
                BytesStart::new("tv").with_attributes([("generator-info-name", "jasktv-core")]),
            ),
        )?;
        let mut ids: Vec<&String> = matched.keys().collect();
        ids.sort();
        for id in &ids {
            wr(
                &mut w,
                Event::Start(BytesStart::new("channel").with_attributes([("id", id.as_str())])),
            )?;
            let mut seen = HashSet::new();
            for n in names_by_id
                .get(*id)
                .into_iter()
                .flatten()
                .chain(matched[*id].iter())
            {
                if !seen.insert(n.clone()) {
                    continue;
                }
                wr(&mut w, Event::Start(BytesStart::new("display-name")))?;
                wr(&mut w, Event::Text(BytesText::new(n)))?;
                wr(&mut w, Event::End(BytesEnd::new("display-name")))?;
            }
            wr(&mut w, Event::End(BytesEnd::new("channel")))?;
        }
        let keep: HashSet<&str> = matched.keys().map(String::as_str).collect();
        let (from, to) = (now_ms() - 2 * 3_600_000, now_ms() + 3 * 86_400_000);
        // Pacing on embedded Android (same test as the compression above): copying
        // programmes is the build's long CPU stretch, so it yields to the UI and
        // pauses outright while something is playing through this core.
        let pace = self.link.in_app() && cfg!(target_os = "android");
        let mut marks = crate::guide_marks::Writer::new(&self.dir, source);
        for path in &downloaded {
            copy_programmes(path, &keep, from, to, &mut w, pace, &mut marks)?;
        }
        wr(&mut w, Event::End(BytesEnd::new("tv")))?;
        let gz = w.into_inner();
        gz.finish()
            .map_err(|e| e.to_string())?
            .flush()
            .map_err(|e| e.to_string())?;
        let final_path = self.dir.join(format!("{source}.xml.gz"));
        std::fs::rename(&out_path, &final_path).map_err(|e| e.to_string())?;
        // The guide is there and good: what it says of new episodes is worth less than it.
        if let Err(e) = marks.commit() { eprintln!("guide: its marks were not kept: {e}"); }
        // Record what this file is (source/regions/format/when) beside it, so a restarted
        // core can tell a genuinely fresh guide from a same-age file built for other regions.
        if let Err(e) = self.write_guide_meta(source, regions, now_ms()) {
            eprintln!("guides: couldn't write the guide freshness record: {e}");
        }
        for p in downloaded {
            let _ = std::fs::remove_file(p);
        }
        let bytes = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
        self.publish(source, &final_path, regions)?;
        Ok((matched.len(), matched.values().map(Vec::len).sum(), bytes))
    }

    /// An encrypted copy in the account's files, and a record saying which and when. Signed out the built
    /// guide file simply stays local (it is already on disk where devices read it).
    fn publish(
        &self,
        source: &str,
        path: &std::path::Path,
        regions: &[String],
    ) -> Result<(), String> {
        let Some((client, token, me, key)) = self.link.file_access() else {
            return Ok(());
        };
        let name = format!("guide-{}", &source[..16]);
        let plain = std::fs::read(path).map_err(|e| e.to_string())?;
        let sealed = crypto::seal_bytes(&key, "blob", &name, &plain);
        client
            .put_blob(&token, &name, &sealed)
            .map_err(|e| e.message)?;
        // The regions/format ride along so a following core can write the same freshness
        // record beside its copy (older records without them simply get none).
        self.link.put_record("snap", &format!("guide:{source}"),
            json!({ "by": me, "file": name, "at": now_ms(), "format": GUIDE_FORMAT_VERSION, "regions": regions }))
    }

    /// Not the builder: copy the builder's guide from the account when it's newer than ours.
    fn follow(&self, source: &str) -> Result<(), String> {
        let Some(snap) = self.link.shared("snap", &format!("guide:{source}")) else {
            return Ok(());
        };
        let at = snap["at"].as_i64().unwrap_or(0);
        let path = self.dir.join(format!("{source}.xml.gz"));
        let have = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        if have >= at {
            return Ok(());
        }
        let file = snap["file"].as_str().ok_or("no file in the guide record")?;
        let (client, token, _, key) = self.link.file_access().ok_or("not signed in")?;
        let sealed = client
            .get_blob(&token, file)
            .map_err(|e| e.message)?
            .ok_or("the guide copy is missing")?;
        let plain = crypto::open_bytes(&key, "blob", file, &sealed)
            .map_err(|_| "couldn't open the guide copy")?;
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &plain).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        let _ = crate::guide_marks::remove(&self.dir, source);
        // Carry the builder's region/format fingerprint into the local record, so this
        // core's embedded seeding can trust the copied file the same way. A record from
        // an older builder has neither field: write nothing, and seeding refuses the file.
        if let Some(saved) = snap["regions"].as_array() {
            let regions: Vec<String> = saved
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let version = snap["format"].as_u64().unwrap_or(GUIDE_FORMAT_VERSION);
            let meta =
                json!({ "version": version, "source": source, "regions": regions, "at": at });
            if let Err(e) = self.write_guide_meta_value(source, &meta) {
                eprintln!("guides: couldn't write the guide freshness record: {e}");
            }
        }
        eprintln!(
            "guides: copied the account's guide ({:.1} MB)",
            plain.len() as f64 / 1e6
        );
        Ok(())
    }
}

fn short(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(c, _) => format!("HTTP {c}"),
        ureq::Error::Transport(t) => t.kind().to_string(),
    }
}

struct Stream {
    name: String,
    region: String,
}

/// The playlist's live channels with the app's region (the category's prefix; Indian languages under ASIA are IN),
/// leaving out event slots, replays and 24/7 loops.
fn streams(live: &std::path::Path, cats: &std::path::Path) -> Result<Vec<Stream>, String> {
    let cats: Value = serde_json::from_reader(BufReader::new(
        std::fs::File::open(cats).map_err(|e| e.to_string())?,
    ))
    .map_err(|e| e.to_string())?;
    let id = |v: &Value| {
        v.as_str()
            .map(str::to_string)
            .or_else(|| v.as_i64().map(|i| i.to_string()))
    };
    let names: HashMap<String, String> = cats
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some((
                id(&c["category_id"])?,
                fold(c["category_name"].as_str()?).to_uppercase(),
            ))
        })
        .collect();
    let list: Value = serde_json::from_reader(BufReader::new(
        std::fs::File::open(live).map_err(|e| e.to_string())?,
    ))
    .map_err(|e| e.to_string())?;
    let india = [
        "HINDI",
        "TAMIL",
        "TELUGU",
        "PUNJABI",
        "MALAYALAM",
        "MARATHI",
        "KANNADA",
        "BENGALI",
        "GUJARATI",
        "INDIA",
    ];
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let cat = names.get(&id(&s["category_id"])?)?;
            let words: Vec<&str> = cat
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '/')
                .collect();
            if words
                .iter()
                .any(|w| matches!(*w, "PPV" | "EVENT" | "EVENTS" | "REPLAY" | "24/7"))
            {
                return None;
            }
            let prefix = cat.split('|').next()?.trim();
            let region = match prefix {
                "UK" => "GB".to_string(),
                "ASIA" if india.iter().any(|w| cat.contains(w)) => "IN".to_string(),
                p => p.to_string(),
            };
            Some(Stream {
                name: s["name"].as_str()?.to_string(),
                region,
            })
        })
        .collect())
}

/// Superscript letters and digits the provider decorates names with ("ᴿᴬᵂ") as plain ones.
fn fold(s: &str) -> String {
    const FROM: &str = "ᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻ⁰¹²³⁴⁵⁶⁷⁸⁹";
    const TO: &str = "ABDEGHIJKLMNOPRTUVWabcdefghijklmnoprstuvwxyz0123456789";
    // Once: the Guide asks for every channel no guide names, tens of thousands of them.
    static MAP: std::sync::OnceLock<HashMap<char, char>> = std::sync::OnceLock::new();
    if s.is_ascii() {
        return s.to_string();
    }
    let map = MAP.get_or_init(|| FROM.chars().zip(TO.chars()).collect());
    s.chars().map(|c| *map.get(&c).unwrap_or(&c)).collect()
}

const QUALITY: &[&str] = &[
    "UHD", "FHD", "HD", "SD", "4K", "8K", "HEVC", "RAW", "60FPS", "50FPS", "VIP", "LQ", "HQ",
    "BACKUP", "H265", "1080P", "720P", "EAST",
];

/// A name's matching key: up to two leading tags ("US:", "AT&T:") off, bracketed parts and quality words dropped,
/// letters, digits and '+' kept, lower case. "UK: SKY ATLANTIC HEVC 4K" and "Sky Atlantic HD" → "skyatlantic".
pub(crate) fn key(name: &str) -> String {
    let mut n = fold(name).to_uppercase().replace('&', " AND ");
    for _ in 0..2 {
        if let Some(i) = n.find([':', '|']) {
            let tag = n[..i].trim();
            if (2..=10).contains(&tag.len())
                && tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || " AND+-".contains(c))
            {
                n = n[i + 1..].to_string();
            }
        }
    }
    let mut out = String::new();
    let mut depth = 0;
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !QUALITY.contains(&word.as_str()) {
            out.push_str(word);
        }
        word.clear();
    };
    for c in n.chars() {
        match c {
            '(' | '[' => {
                flush(&mut word, &mut out);
                depth += 1;
            }
            ')' | ']' => {
                depth = (depth - 1).max(0);
            }
            _ if depth > 0 => {}
            c if c.is_ascii_alphanumeric() || c == '+' => word.push(c),
            _ => flush(&mut word, &mut out),
        }
    }
    flush(&mut word, &mut out);
    out.to_lowercase()
}

const NETWORKS: &[&str] = &[
    "NBC",
    "CBS",
    "FOX",
    "ABC",
    "CW",
    "PBS",
    "TELEMUNDO",
    "UNIVISION",
    "UNIMAS",
    "MYNETWORK",
    "MYTV",
    "ION",
    "CTV",
    "GLOBAL",
    "CITY",
    "CBC",
    "IND",
];
const NOT_CALL: &[&str] = &[
    "WEST", "WILD", "KIDS", "WWE", "WNBA", "WIDE", "WEEK", "WAVE", "WIRE", "WINE", "WISE", "WEB",
    "KING",
];

/// A local station's call sign from a stream name that also names a network ("NBC 4 (KNBC) LOS ANGELES" → KNBC).
fn call_sign(name: &str) -> Option<String> {
    let upper = fold(name).to_uppercase();
    let words: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if !words.iter().any(|w| NETWORKS.contains(w)) {
        return None;
    }
    words
        .into_iter()
        .find(|w| {
            (3..=4).contains(&w.len())
                && (w.starts_with('K') || w.starts_with('W'))
                && w.chars().all(|c| c.is_ascii_uppercase())
                && !NOT_CALL.contains(w)
        })
        .map(str::to_string)
}

/// A guide channel id's call sign: "WPTA-DT2.us_locals1" → WPTA.
fn guide_call(id: &str) -> Option<String> {
    let (call, rest) = id.split_once('-')?;
    let ok = (3..=4).contains(&call.len())
        && (call.starts_with('K') || call.starts_with('W'))
        && call.chars().all(|c| c.is_ascii_uppercase());
    let suffix = rest.split('.').next().unwrap_or("");
    (ok && ["DT", "TV", "CD", "LD", "D"]
        .iter()
        .any(|s| suffix.starts_with(s)))
    .then(|| call.to_string())
}

fn gz_reader(
    path: &std::path::Path,
) -> Result<quick_xml::Reader<BufReader<flate2::read::GzDecoder<std::fs::File>>>, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut r = quick_xml::Reader::from_reader(BufReader::with_capacity(
        1 << 16,
        flate2::read::GzDecoder::new(f),
    ));
    r.config_mut().trim_text(true);
    Ok(r)
}

/// A guide file's channels: id, then its display names and the id itself as words ("ESPN2.HD.us2" → "ESPN2 HD").
fn read_channels(path: &std::path::Path) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut r = gz_reader(path)?;
    let mut buf = Vec::new();
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut in_name = false;
    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if e.name().as_ref() == b"channel" => {
                let id = attr(&e, b"id").unwrap_or_default();
                let words = id
                    .rsplit_once('.')
                    .map(|(a, _)| a)
                    .unwrap_or(&id)
                    .replace('.', " ");
                out.push((id, vec![words]));
            }
            Ok(Event::Start(e)) if e.name().as_ref() == b"display-name" => in_name = true,
            Ok(Event::Text(t)) if in_name => {
                if let (Some(last), Ok(text)) = (out.last_mut(), t.unescape()) {
                    last.1.push(text.into_owned());
                }
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"display-name" => in_name = false,
            Ok(Event::Start(e)) if e.name().as_ref() == b"programme" => break, // channels come first
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("guide file unreadable: {e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

pub(crate) fn attr(e: &BytesStart, name: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == name)
        .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned()))
}

/// XMLTV time ("20261119180000 +0000") as epoch ms.
pub(crate) fn xmltv_ms(t: &str) -> Option<i64> {
    let d = t.get(..14)?;
    let n = |a: usize, b: usize| d.get(a..b)?.parse::<i64>().ok();
    let (y, mo, da, h, mi, s) = (
        n(0, 4)?,
        n(4, 6)?,
        n(6, 8)?,
        n(8, 10)?,
        n(10, 12)?,
        n(12, 14)?,
    );
    // Days from the civil date (Howard Hinnant's algorithm).
    let (y2, m2) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut ms = ((days * 24 + h) * 60 + mi) * 60_000 + s * 1000;
    if let Some(off) = t.get(14..).map(str::trim).filter(|o| o.len() == 5) {
        let sign = if off.starts_with('-') { -1 } else { 1 };
        let oh: i64 = off.get(1..3)?.parse().ok()?;
        let om: i64 = off.get(3..5)?.parse().ok()?;
        ms -= sign * (oh * 60 + om) * 60_000;
    }
    Some(ms)
}

/// Copies the programmes of [keep]'s channels in [from, to) into [w], as written.
/// [pace] (embedded Android): briefly pause every few thousand events and wait out
/// playback, so a multi-minute rebuild never pins a UI core.
/// While copying, each kept programme's episode/new/repeat marks go to [marks], streamed straight to the side file.
fn copy_programmes<W: Write>(
    path: &std::path::Path,
    keep: &HashSet<&str>,
    from: i64,
    to: i64,
    w: &mut quick_xml::Writer<W>,
    pace: bool,
    marks: &mut crate::guide_marks::Writer,
) -> Result<(), String> {
    let mut r = gz_reader(path)?;
    let mut buf = Vec::new();
    let mut depth = 0usize; // > 0 while copying a programme
    let mut events = 0usize;
    let mut programme: Option<(String, i64)> = None;
    let mut mark = crate::guide_marks::Mark::default();
    let mut episode: Option<(String, String)> = None; // system attr and text of the <episode-num> being read
    loop {
        let ev = r
            .read_event_into(&mut buf)
            .map_err(|e| format!("guide file unreadable: {e}"))?;
        match &ev {
            Event::Eof => break,
            Event::Start(e) if depth == 0 && e.name().as_ref() == b"programme" => {
                let ch = attr(e, b"channel").unwrap_or_default();
                let start = attr(e, b"start").and_then(|t| xmltv_ms(&t)).unwrap_or(0);
                let stop = attr(e, b"stop").and_then(|t| xmltv_ms(&t)).unwrap_or(start);
                if keep.contains(ch.as_str()) && stop > from && start < to {
                    depth = 1;
                    programme = Some((ch, start));
                    mark = crate::guide_marks::Mark::default();
                    episode = None;
                    w.write_event(ev.borrow()).map_err(|e| e.to_string())?;
                } else {
                    r.read_to_end_into(e.name().to_owned(), &mut Vec::new())
                        .map_err(|e| e.to_string())?;
                }
            }
            _ if depth > 0 => {
                match &ev {
                    Event::Start(e) => {
                        match e.name().as_ref() {
                            b"episode-num" => episode = Some((attr(e, b"system").unwrap_or_default(), String::new())),
                            b"new" | b"premiere" => mark.new = Some(true),
                            b"previously-shown" => mark.repeat = Some(true),
                            _ => {}
                        }
                        depth += 1;
                    }
                    Event::Empty(e) => match e.name().as_ref() {
                        b"new" | b"premiere" => mark.new = Some(true),
                        b"previously-shown" => mark.repeat = Some(true),
                        _ => {}
                    },
                    Event::Text(t) => {
                        if let Some((_, text)) = episode.as_mut() {
                            text.push_str(&t.unescape().unwrap_or_else(|_| String::from_utf8_lossy(&t)));
                        }
                    }
                    Event::CData(t) => {
                        if let Some((_, text)) = episode.as_mut() {
                            text.push_str(&String::from_utf8_lossy(&t));
                        }
                    }
                    Event::End(e) => {
                        if e.name().as_ref() == b"episode-num" {
                            if let Some((system, text)) = episode.take() {
                                if mark.episode.is_none() {
                                    mark.episode = crate::guide_marks::episode_num(&system, &text);
                                }
                            }
                        }
                        depth -= 1;
                        if depth == 0 {
                            if let Some((ch, start)) = programme.take() {
                                marks.add(&ch, start, &mark)?;
                            }
                            mark = crate::guide_marks::Mark::default();
                        }
                    }
                    _ => {}
                }
                w.write_event(ev.borrow()).map_err(|e| e.to_string())?;
            }
            _ => {}
        }
        buf.clear();
        if pace {
            events += 1;
            if events % 2048 == 0 {
                while crate::skips::playback_wanted() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{copy_programmes, guide_fresh, guide_meta_fresh, xmltv_ms, GUIDE_FORMAT_VERSION};
    use crate::guide_marks::{self, Mark};
    use serde_json::json;
    use std::collections::HashSet;
    use std::io::Write;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    fn marks_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-guide-marks-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Trims [xml] through `copy_programmes`, returning the kept XML and its uncommitted marks.
    fn copy_marks(dir: &std::path::Path, source: &str, xml: &str, keep: &[&str]) -> (String, guide_marks::Writer) {
        let path = dir.join("raw.xml.gz");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(xml.as_bytes()).unwrap();
        std::fs::write(&path, gz.finish().unwrap()).unwrap();
        let keep: HashSet<&str> = keep.iter().copied().collect();
        let mut out = quick_xml::Writer::new(Vec::new());
        let mut marks = guide_marks::Writer::new(dir, source);
        copy_programmes(&path, &keep, 0, i64::MAX, &mut out, false, &mut marks).unwrap();
        (String::from_utf8(out.into_inner()).unwrap(), marks)
    }

    #[test]
    fn the_guide_deferral_rests_until_a_sign_in_moves_the_epoch() {
        let dir = marks_dir("deferral");
        let link = crate::link::Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        link.set_in_app("launch".into());
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), true);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let g = super::Guides::new(link.clone(), matcher, provider, dir.join("guides"));
        let mut failed = false;
        let at = std::time::Instant::now();
        g.rest_out_deferral(link.sign_in_epoch(), Duration::from_millis(900), &mut failed);
        assert!(at.elapsed() >= Duration::from_millis(850), "the guide deferral ended early");
        assert_eq!(g.deferral_checks.load(Ordering::Relaxed), 1, "a quiet guide deferral checked again");
        let epoch = link.sign_in_epoch();
        let watched = g.clone();
        let other = link.clone();
        let mover = std::thread::spawn(move || {
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while watched.deferral_checks.load(Ordering::Relaxed) < 2 && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            other.sign_in_moved_for_test();
        });
        let at = std::time::Instant::now();
        g.rest_out_deferral(epoch, Duration::from_secs(5), &mut failed);
        let took = at.elapsed();
        mover.join().unwrap();
        assert!(took < Duration::from_secs(2), "a sign-in took {took:?} to wake the guide deferral");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_guide_deferral_wakes_when_live_tv_wants_it() {
        let dir = marks_dir("deferral-want");
        let link = crate::link::Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        link.set_in_app("launch".into());
        link.put_record("st", crate::free::SETTING, json!(false)).unwrap();
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), true);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let g = super::Guides::new(link.clone(), matcher, provider, dir.join("guides"));
        let epoch = link.sign_in_epoch();
        let first = g.deferral_checks.load(Ordering::Relaxed);
        let runner = g.clone();
        let rest = std::thread::spawn(move || {
            let mut failed = false;
            runner.rest_out_deferral(epoch, Duration::from_secs(15 * 60), &mut failed);
        });
        let wait_for = |want: usize| {
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while g.deferral_checks.load(Ordering::Relaxed) < want {
                if std::time::Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            true
        };
        assert!(wait_for(first + 1), "the guide deferral never started waiting");
        let at = std::time::Instant::now();
        g.want();
        let woke = wait_for(first + 2);
        let took = at.elapsed();
        link.sign_in_moved_for_test();
        rest.join().unwrap();
        assert!(woke && took < Duration::from_secs(2), "Live TV asking took {took:?} to wake the guide deferral");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guide_fresh_within_a_day() {
        let now = 100 * 24 * 3_600_000;
        assert!(guide_fresh(now - 3_600_000, now));
        assert!(guide_fresh(now - 24 * 3_600_000 + 1, now));
        assert!(!guide_fresh(now - 24 * 3_600_000, now));
        assert!(!guide_fresh(now - 48 * 3_600_000, now));
        assert!(!guide_fresh(0, now));
    }

    #[test]
    fn guide_freshness_requires_matching_source_regions_and_format() {
        let now = 100 * 24 * 3_600_000;
        let built = now - 3_600_000; // an hour old: inside the daily window
        let regions = vec!["US".to_string(), "GB".to_string()];
        let meta = |version: u64, source: &str, regions: &[&str]| json!({ "version": version, "source": source, "regions": regions, "at": built });
        // Same source, regions and format, still fresh — order of regions does not matter.
        assert!(guide_meta_fresh(
            Some(&meta(GUIDE_FORMAT_VERSION, "abc", &["US", "GB"])),
            "abc",
            &regions,
            built,
            now
        ));
        assert!(guide_meta_fresh(
            Some(&meta(GUIDE_FORMAT_VERSION, "abc", &["GB", "US"])),
            "abc",
            &regions,
            built,
            now
        ));
        // A region ticked while closed: the file is young but was built for other regions.
        assert!(!guide_meta_fresh(
            Some(&meta(GUIDE_FORMAT_VERSION, "abc", &["US"])),
            "abc",
            &regions,
            built,
            now
        ));
        assert!(!guide_meta_fresh(
            Some(&meta(GUIDE_FORMAT_VERSION, "abc", &["US", "GB", "AU"])),
            "abc",
            &regions,
            built,
            now
        ));
        // A different playlist's guide, an older format and a missing record are never fresh.
        assert!(!guide_meta_fresh(
            Some(&meta(GUIDE_FORMAT_VERSION, "xyz", &["US", "GB"])),
            "abc",
            &regions,
            built,
            now
        ));
        assert!(!guide_meta_fresh(
            Some(&meta(GUIDE_FORMAT_VERSION + 1, "abc", &["US", "GB"])),
            "abc",
            &regions,
            built,
            now
        ));
        assert!(!guide_meta_fresh(None, "abc", &regions, built, now));
        // Even a perfect record expires with the daily window.
        assert!(!guide_meta_fresh(
            Some(&meta(GUIDE_FORMAT_VERSION, "abc", &["US", "GB"])),
            "abc",
            &regions,
            now - 48 * 3_600_000,
            now
        ));
    }

    #[test]
    fn trimming_a_guide_keeps_episode_new_and_repeat_marks_beside_it() {
        let dir = marks_dir("trim");
        let xml = r#"<tv>
            <programme channel="a.uk" start="20261119180000 +0000" stop="20261119190000 +0000"><title>Show</title><episode-num system="xmltv_ns">1.4.</episode-num><new/></programme>
            <programme channel="a.uk" start="20261119200000 +0000" stop="20261119210000 +0000"><title>Old</title>
                <episode-num system="onscreen">S02E05</episode-num><previously-shown start="20200101000000 +0000"/></programme>
            <programme channel="a.uk" start="20261119210000 +0000" stop="20261119220000 +0000"><title>Plain</title></programme>
            <programme channel="b.uk" start="20261119200000 +0000" stop="20261119210000 +0000"><title>Film</title><premiere/></programme>
        </tv>"#;
        let (trimmed, writer) = copy_marks(&dir, "s", xml, &["a.uk", "b.uk"]);
        assert!(trimmed.contains(r#"<episode-num system="xmltv_ns">1.4.</episode-num>"#), "the guide is copied as written");
        writer.commit().unwrap();
        let marks = guide_marks::read(&dir, "s");
        let at = |h: &str| xmltv_ms(&format!("20261119{h}0000 +0000")).unwrap();
        let ep = || Some("S2 E5".to_string());
        assert_eq!(marks.of("a.uk", at("18")), Some(Mark { episode: ep(), new: Some(true), repeat: None }));
        assert_eq!(marks.of("a.uk", at("20")), Some(Mark { episode: ep(), new: None, repeat: Some(true) }));
        assert_eq!(marks.of("a.uk", at("21")), None, "a programme with no marks is not listed");
        assert_eq!(marks.of("b.uk", at("20")), Some(Mark { episode: None, new: Some(true), repeat: None }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_guide_with_no_marks_writes_no_side_file() {
        let dir = marks_dir("none");
        let xml = r#"<tv><programme channel="a.uk" start="20261119180000 +0000" stop="20261119190000 +0000"><title>Plain</title></programme></tv>"#;
        let (_, writer) = copy_marks(&dir, "s", xml, &["a.uk"]);
        writer.commit().unwrap();
        assert!(!dir.join("s.marks").exists() && !dir.join("s.marks.part").exists());
        assert_eq!(guide_marks::read(&dir, "s").of("a.uk", xmltv_ms("20261119180000 +0000").unwrap()), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_guide_trimmed_again_replaces_its_marks() {
        let dir = marks_dir("again");
        let first = r#"<tv><programme channel="a.uk" start="20261119180000 +0000" stop="20261119190000 +0000"><new/></programme></tv>"#;
        let (_, writer) = copy_marks(&dir, "s", first, &["a.uk"]);
        writer.commit().unwrap();
        let at = |h: &str| xmltv_ms(&format!("20261119{h}0000 +0000")).unwrap();
        assert_eq!(guide_marks::read(&dir, "s").of("a.uk", at("18")).and_then(|m| m.new), Some(true));
        let second = r#"<tv><programme channel="b.uk" start="20261119200000 +0000" stop="20261119210000 +0000"><previously-shown/></programme></tv>"#;
        let (_, writer) = copy_marks(&dir, "s", second, &["b.uk"]);
        writer.commit().unwrap();
        let marks = guide_marks::read(&dir, "s");
        assert_eq!(marks.of("a.uk", at("18")), None, "the old guide's marks are gone");
        assert_eq!(marks.of("b.uk", at("20")).and_then(|m| m.repeat), Some(true));
        let (_, writer) = copy_marks(&dir, "s", "<tv></tv>", &[]);
        writer.commit().unwrap();
        assert!(!dir.join("s.marks").exists(), "a rebuild with no marks leaves no side file");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn guide_marks_use_programme_starts_with_their_time_zone() {
        let dir = marks_dir("zones");
        let xml = r#"<tv>
            <programme channel="plus" start="20261119180000 +0200" stop="20261119190000 +0200"><episode-num system="onscreen">S1 E2</episode-num><new/></programme>
            <programme channel="minus" start="20261119110000 -0500" stop="20261119120000 -0500"><episode-num system="xmltv_ns">0.1.</episode-num><previously-shown/></programme>
        </tv>"#;
        let (_, writer) = copy_marks(&dir, "s", xml, &["plus", "minus"]);
        writer.commit().unwrap();
        let marks = guide_marks::read(&dir, "s");
        let utc = xmltv_ms("20261119160000 +0000").unwrap();
        assert_ne!(utc, xmltv_ms("20261119180000 +0000").unwrap());
        assert_eq!(marks.of("plus", utc), Some(Mark { episode: Some("S1 E2".into()), new: Some(true), repeat: None }));
        assert_eq!(marks.of("minus", utc), Some(Mark { episode: Some("S1 E2".into()), new: None, repeat: Some(true) }));
        assert_eq!(marks.of("plus", xmltv_ms("20261119180000 +0000").unwrap()), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
