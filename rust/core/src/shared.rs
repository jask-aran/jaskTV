//! The account-wide TMDB match table: one table for the whole account, built in one place at a time and copied
//! everywhere else.
//!
//! - **The builder.** One core holds the account's "builder" claim (record "lease"/"tmdb": {holder, rank, name,
//!   until}). Only it asks TMDB (`Matcher::may_match`). The claim lasts five minutes and is renewed every minute or
//!   so; a core that goes quiet loses it, and the most suitable core still running takes it (a full core before a
//!   helper, ties to the lower device id). A more suitable core takes it over from a less suitable one.
//! - **The account's copy.** The builder keeps an encrypted snapshot of each playlist's table in the account's files:
//!   a base (everything, rewritten daily) and a delta (what changed since the base, rewritten as it changes). Record
//!   "snap"/<playlist key> says which and up to when. Devices and cores read it when they can't reach the builder.
//! - **Everyone else copies.** A core that isn't the builder copies from it directly when it can reach it (its
//!   address and secret are in its "core" record), else from the snapshot. Copies from the builder replace rows:
//!   its table is the account's.
//!
//! Snapshot files are the bulk chunk lines a core serves (`/catalogue/<key>/tmdb`), gzipped, then sealed with the
//! account key (kind "blob", id = file name), so the account server stores what it can't read.

use crate::link::Link;
use crate::matcher::Matcher;
use crate::provider::Provider;
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use jasktv_engine::crypto;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LEASE_MS: i64 = 5 * 60_000;
const BASE_EVERY_MS: i64 = 24 * 3600_000;

#[cfg(test)]
#[derive(Debug)]
enum RestEvent {
    Entered(Duration),
    Done(Duration, bool, usize),
}

pub struct Shared {
    link: Arc<Link>,
    matcher: Arc<Matcher>,
    provider: Arc<Provider>,
    file: PathBuf,
    state: Mutex<Value>,
    /// Copying the account's matches was tried since the last sign-in, whether or not there were any.
    tried: AtomicBool,
    /// The sign-in the two above and who builds were last worked out for.
    seen: AtomicU64,
    /// Tests drive the loop's waits in turn and hear how each went.
    #[cfg(test)]
    rest_seam: Mutex<Option<(std::collections::VecDeque<Duration>, std::sync::mpsc::Sender<RestEvent>)>>,
}

fn rank(role: &str) -> i64 {
    if role == "helper" {
        1
    } else {
        2
    }
}

impl Shared {
    pub fn new(
        link: Arc<Link>,
        matcher: Arc<Matcher>,
        provider: Arc<Provider>,
        dir: PathBuf,
    ) -> Arc<Self> {
        let file = dir.join("shared.json");
        let state = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| json!({}));
        Arc::new(Shared {
            link,
            matcher,
            provider,
            file,
            state: Mutex::new(state),
            tried: AtomicBool::new(false),
            seen: AtomicU64::new(0),
            #[cfg(test)]
            rest_seam: Mutex::new(None),
        })
    }

    fn save(&self) {
        let _ = std::fs::write(&self.file, self.state.lock().unwrap().to_string());
    }
    fn cursor(&self, k: &str) -> i64 {
        self.state.lock().unwrap()["cursors"][k]
            .as_i64()
            .unwrap_or(0)
    }
    fn set_cursor(&self, k: &str, v: i64) {
        self.state.lock().unwrap()["cursors"][k] = json!(v);
        self.save();
    }

    /// Whether what turns the playlists' names into titles is here: this core makes it, or has the account's, or there
    /// was none to be had.
    pub fn matched(&self) -> bool {
        // Signed out, a device builds for itself; whether it does for the account it just joined isn't known yet.
        if self.seen.load(Ordering::SeqCst) != self.link.sign_in_epoch() {
            return false;
        }
        if self.matcher.may_match.load(Ordering::SeqCst) || self.tried.load(Ordering::SeqCst) {
            return true;
        }
        let sources = self.provider.vod_sources();
        if sources.is_empty() {
            return self.link.read_once();
        }
        let state = self.state.lock().unwrap();
        let copied = |s: &String| state["cursors"].as_object().is_some_and(|c| c.keys().any(|k| k.ends_with(&format!(":{s}"))));
        sources.iter().all(copied)
    }

    /// Who builds, as last read: (holder id, holder name).
    pub fn builder(&self) -> Option<(String, String)> {
        let l = self.link.shared("lease", "tmdb")?;
        Some((
            l["holder"].as_str()?.to_string(),
            l["name"].as_str().unwrap_or("").to_string(),
        ))
    }

    /// Embedded Android (Fire TV/phone): this core shares the UI's CPU, so claiming
    /// still happens promptly but the heavy passes wait for the first minutes to settle.
    fn embedded_android(&self) -> bool {
        self.link.in_app() && cfg!(target_os = "android")
    }

    /// Rests until a sign-in moves the epoch or `wait` ends; true when it moved.
    fn rest_for_sign_in(&self, epoch: u64, wait: Duration) -> bool {
        self.link.wait_sign_in_change(epoch, wait)
    }

    pub fn run(self: Arc<Self>) {
        // An account that hasn't been read here at all is what the person is waiting for.
        if !self.link.has_account() || self.link.read_once() {
            std::thread::sleep(Duration::from_secs(5));
        }
        // Publish/follow are due every 10 minutes; seeding them 3600 s back made the
        // first pass run 5 s after launch (a full-table export, gzip and upload when
        // this core builds, or a full match-table import when it follows) — exactly
        // the first paint and first navigation on an embedded TV. On embedded Android
        // seed them 360 s back instead, so the first pass lands ~4 minutes in —
        // staggered after the media scan's first pass and the paced idle-skips start
        // rather than on top of the media scan; the claim itself (catch-up + lease)
        // is unaffected. A sign-in transition mid-session resets both to due-now
        // (see the epoch check in the loop), with no stagger: copying the builder's
        // table is part of what a fresh sign-in needs.
        let seeded = if self.embedded_android() { 360 } else { 3600 };
        let mut followed = Instant::now() - Duration::from_secs(seeded);
        let mut published = Instant::now() - Duration::from_secs(seeded);
        let mut following_done = false;
        let mut seen_epoch = self.link.sign_in_epoch();
        let mut catchup_until = Instant::now();
        loop {
            // A sign-in transition since the last pass: this account's table copy
            // (or snapshot publish) is due now, not at the seeded first-due time,
            // and the loop ticks fast until the first follow lands. An ordinary
            // relaunch never bumps the epoch, so the seeded deferral stands there.
            let epoch = self.link.sign_in_epoch();
            if epoch != seen_epoch {
                seen_epoch = epoch;
                followed = Instant::now() - Duration::from_secs(600);
                published = Instant::now() - Duration::from_secs(600);
                following_done = false;
                self.tried.store(false, Ordering::SeqCst);
                catchup_until = Instant::now() + Duration::from_secs(300);
                eprintln!("shared: signed in — publishing/following the match table now");
            }
            let building = self.claim();
            if building {
                self.matcher.followed.store(false, Ordering::Relaxed);
            }
            if building != self.matcher.may_match.swap(building, Ordering::SeqCst) {
                self.link.wake_data();
                eprintln!(
                    "shared: {}",
                    if building {
                        "this core builds the account's match table"
                    } else {
                        "another core builds the match table; copying it"
                    }
                );
            }
            self.seen.store(epoch, Ordering::SeqCst);
            if building
                && self.link.file_access().is_some()
                && published.elapsed() >= Duration::from_secs(10 * 60)
            {
                published = Instant::now();
                for source in self.provider.vod_sources() {
                    if let Err(e) = self.publish(&source) {
                        eprintln!("shared: snapshot: {e}");
                    }
                }
            }
            // Not counted as done until there are lists to follow (a client that just signed in had none).
            if !building
                && self.link.file_access().is_some()
                && followed.elapsed() >= Duration::from_secs(10 * 60)
                && !self.provider.vod_sources().is_empty()
            {
                followed = Instant::now();
                following_done = true;
                let mut all = true;
                for source in self.provider.vod_sources() {
                    all &= self.follow(&source).unwrap_or_else(|e| {
                        eprintln!("shared: copying: {e}");
                        false
                    });
                }
                self.matcher.followed.store(all, Ordering::Relaxed);
                self.tried.store(true, Ordering::SeqCst);
            }
            // Every minute; every 5 s only until the first follow pass (a fresh sign-in copies the
            // matches at once). While building, `followed` never updates, so keying off its elapsed
            // would spin claim()+catch_up_now() every 5 s forever — one account pull per iteration.
            // Embedded Android keeps the minute cadence even before the first follow: an account
            // pull every 5 s through the whole launch defer would itself be startup churn. The
            // exception is a sign-in catch-up window (see the epoch check above): bounded at
            // five minutes, and it ends as soon as the first follow lands or this core builds.
            let fast_catchup =
                Instant::now() < catchup_until && !following_done && !building;
            // A sign-in ends the wait: signed out this device builds, so it was a minute.
            let wait = Duration::from_secs(
                if fast_catchup {
                    5
                } else if following_done || building || self.embedded_android() {
                    60
                } else {
                    5
                },
            );
            // Rest on the wake condition until the wait is up or a sign-in moves the epoch.
            #[cfg(test)]
            let rest_seam = {
                let mut rest = self.rest_seam.lock().unwrap();
                rest.as_mut().and_then(|(waits, events)| {
                    let wait = waits.pop_front()?;
                    let _ = events.send(RestEvent::Entered(wait));
                    Some(wait)
                })
            };
            #[cfg(test)]
            let wait = rest_seam.unwrap_or(wait);
            #[cfg(test)]
            let at = Instant::now();
            let woke = self.rest_for_sign_in(epoch, wait);
            #[cfg(test)]
            if rest_seam.is_some() {
                let emptied = {
                    let mut rest = self.rest_seam.lock().unwrap();
                    let emptied = match rest.as_mut() {
                        Some((waits, events)) => {
                            let _ = events.send(RestEvent::Done(at.elapsed(), woke, self.link.rest_checks()));
                            waits.is_empty()
                        }
                        None => false,
                    };
                    if emptied {
                        *rest = None;
                    }
                    emptied
                };
                if emptied {
                    return;
                }
            }
            let _ = woke;
        }
    }

    /// Takes or renews the builder claim when this core should hold it. True: this core is the builder.
    /// Signed out there is no account table to guard: this core just builds locally (no lease, no snapshots).
    fn claim(&self) -> bool {
        self.link.catch_up_now();
        let Some((_, _, me, _)) = self.link.file_access() else {
            return true;
        };
        let now = self.link.server_now();
        let mine = rank(self.link.role());
        let lease = self.link.shared("lease", "tmdb");
        let holder = lease
            .as_ref()
            .and_then(|l| l["holder"].as_str().map(str::to_string));
        let until = lease
            .as_ref()
            .and_then(|l| l["until"].as_i64())
            .unwrap_or(0);
        let their = lease.as_ref().and_then(|l| l["rank"].as_i64()).unwrap_or(0);
        let held_by_me = holder.as_deref() == Some(me.as_str());
        let take = holder.is_none()
            || until < now
            || (!held_by_me
                && (mine > their
                    || (mine == their
                        && me < *holder.as_ref().unwrap()
                        && until < now + LEASE_MS / 2)));
        let renew = held_by_me && until - now < LEASE_MS - 90_000;
        if !(take || renew) {
            return held_by_me && until >= now;
        }
        let name = format!(
            "{}",
            self.link
                .shared("core", &me)
                .and_then(|c| c["name"].as_str().map(str::to_string))
                .unwrap_or_else(|| "jasktv-core".into())
        );
        let value = json!({ "holder": me, "rank": mine, "name": name, "until": now + LEASE_MS, "role": self.link.role() });
        if let Err(e) = self.link.put_record("lease", "tmdb", value) {
            eprintln!("shared: claim: {e}");
            return false;
        }
        // Two cores can claim at once: the newer write wins at the server. Read back who holds it.
        self.link.catch_up_now();
        self.link
            .shared("lease", "tmdb")
            .and_then(|l| l["holder"].as_str().map(|h| h == me))
            .unwrap_or(false)
    }

    /// The builder's side: the snapshot of [source]'s table in the account's files, when the table changed.
    fn publish(&self, source: &str) -> Result<(), String> {
        let (client, token, me, key) = self.link.file_access().ok_or("not signed in")?;
        let snap = self.link.shared("snap", source);
        let base_now = snap
            .as_ref()
            .filter(|s| s["by"].as_str() == Some(me.as_str()))
            .and_then(|s| s["base_now"].as_i64())
            .unwrap_or(0);
        let delta_now = snap
            .as_ref()
            .and_then(|s| s["delta_now"].as_i64())
            .unwrap_or(base_now);
        let base_at = snap
            .as_ref()
            .and_then(|s| s["base_at"].as_i64())
            .unwrap_or(0);
        let fresh_base = base_now == 0 || self.link.server_now() - base_at > BASE_EVERY_MS;
        let since = if fresh_base { 0 } else { base_now };
        // Anything new since the last file? (A delta with nothing in it isn't worth writing.)
        if !fresh_base {
            let mut any = false;
            self.matcher.export(source, delta_now, |c| {
                if c.get("rows")
                    .and_then(Value::as_array)
                    .is_some_and(|r| !r.is_empty())
                {
                    any = true;
                }
                !any
            });
            if !any {
                return Ok(());
            }
        }
        let started = Instant::now();
        // Level 6 on a full-table base is seconds of CPU on an embedded TV; fast
        // compression there (as the guide build does), default elsewhere.
        let level = if self.embedded_android() {
            Compression::fast()
        } else {
            Compression::new(6)
        };
        let mut gz = GzEncoder::new(Vec::new(), level);
        let mut now = 0i64;
        let mut rows = 0usize;
        self.matcher.export(source, since, |c| {
            if let Some(n) = c.get("now").and_then(Value::as_i64) {
                now = n;
            }
            rows += c
                .get("rows")
                .and_then(Value::as_array)
                .map(|r| r.len())
                .unwrap_or(0);
            gz.write_all(c.to_string().as_bytes())
                .and_then(|_| gz.write_all(b"\n"))
                .is_ok()
        });
        let plain = gz.finish().map_err(|e| e.to_string())?;
        let name = format!(
            "tmdb-{}-{}",
            &source[..16.min(source.len())],
            if fresh_base { "base" } else { "delta" }
        );
        let sealed = crypto::seal_bytes(&key, "blob", &name, &plain);
        client
            .put_blob(&token, &name, &sealed)
            .map_err(|e| e.message)?;
        let record = if fresh_base {
            json!({ "by": me, "base": name, "base_now": now, "base_at": self.link.server_now(), "delta": null, "delta_now": now })
        } else {
            let mut r = snap.unwrap_or_else(|| json!({}));
            r["delta"] = json!(name);
            r["delta_now"] = json!(now);
            r
        };
        self.link.put_record("snap", source, record)?;
        eprintln!(
            "shared: wrote the {} ({} rows, {:.1} MB) in {:.0} s",
            if fresh_base {
                "base snapshot"
            } else {
                "changes"
            },
            rows,
            sealed.len() as f64 / 1e6,
            started.elapsed().as_secs_f64()
        );
        Ok(())
    }

    /// A core that isn't the builder: copies the builder's table, directly when it answers, else from the snapshot.
    /// True: this core now has the builder's table.
    fn follow(&self, source: &str) -> Result<bool, String> {
        let Some((holder, name)) = self.builder() else {
            return Ok(false);
        };
        if let Some(core) = self.link.shared("core", &holder) {
            let secret = core["secret"].as_str().unwrap_or("");
            let port = core["port"].as_i64().unwrap_or(7000);
            let mut bases: Vec<String> = core["addresses"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|a| {
                    if a.contains(':') {
                        format!("http://[{a}]:{port}")
                    } else {
                        format!("http://{a}:{port}")
                    }
                })
                .collect();
            bases.extend(
                core["urls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|u| u.trim_end_matches('/').to_string()),
            );
            let k = format!("peer:{holder}:{source}");
            for base in bases {
                let agent = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(3))
                    .timeout(Duration::from_secs(900))
                    .build();
                let Ok(resp) = agent
                    .get(&format!(
                        "{base}/catalogue/{source}/tmdb?since={}",
                        self.cursor(&k)
                    ))
                    .set("Authorization", &format!("Bearer {secret}"))
                    .call()
                else {
                    continue;
                };
                let from = self.link.server_name(&base).unwrap_or_else(|| name.clone());
                let (rows, now) = self.import(resp.into_reader(), source, &from, self.cursor(&k) == 0)?;
                if let Some(n) = now {
                    self.set_cursor(&k, n);
                }
                if rows > 0 {
                    eprintln!("shared: copied {rows} rows from {name}");
                }
                return Ok(true);
            }
        }
        // The builder is out of reach: its snapshot in the account's files.
        let Some(snap) = self.link.shared("snap", source) else {
            return Ok(false);
        };
        let (client, token, _, key) = self.link.file_access().ok_or("not signed in")?;
        let by = snap["by"].as_str().unwrap_or("");
        let k = format!("snap:{by}:{source}");
        let mut at = self.cursor(&k);
        for (file, upto) in [
            (
                snap["base"].as_str(),
                snap["base_now"].as_i64().unwrap_or(0),
            ),
            (
                snap["delta"].as_str(),
                snap["delta_now"].as_i64().unwrap_or(0),
            ),
        ] {
            let Some(file) = file else { continue };
            // The base too, whenever it's newer than what's here: the changes start from it, so the time between what
            // this core has and a new base is in nothing else.
            if upto <= at {
                continue;
            }
            let sealed = client
                .get_blob(&token, file)
                .map_err(|e| e.message)?
                .ok_or("the snapshot is missing")?;
            let plain =
                crypto::open_bytes(&key, "blob", file, &sealed).map_err(|e| e.0.to_string())?;
            let (rows, _) = self.import(GzDecoder::new(&plain[..]), source, "your account", at == 0)?;
            at = upto;
            self.set_cursor(&k, at);
            eprintln!("shared: copied {rows} rows from the account's snapshot ({file})");
        }
        Ok(at > 0)
    }

    /// Reads bulk chunk lines into the matcher (replacing rows: they're the builder's). (rows, the copy's "now").
    /// `whole`: it's the table, not what changed in it, which takes long enough to be told of.
    fn import(&self, reader: impl Read + Send, source: &str, from: &str, whole: bool) -> Result<(usize, Option<i64>), String> {
        let mut rows = 0;
        let job = whole.then(|| crate::jobs::doing("Titles, posters and ratings", crate::jobs::known_as(from)));
        // Read and taken apart beside the writing, which it would otherwise hold up as much as the disk does.
        std::thread::scope(|scope| {
            let (tx, chunks) = std::sync::mpsc::sync_channel::<Result<Value, String>>(8);
            scope.spawn(move || {
                for line in std::io::BufReader::with_capacity(1 << 16, reader).lines() {
                    let chunk = match line {
                        Ok(l) if l.trim().is_empty() => continue,
                        Ok(l) => serde_json::from_str(&l).map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    };
                    let last = chunk.is_err();
                    if tx.send(chunk).is_err() || last {
                        return;
                    }
                }
            });
            for chunk in chunks {
                let chunk = chunk?;
                if chunk.get("done").is_some_and(|d| d.as_bool() == Some(true)) {
                    if rows > 0 {
                        self.matcher.settle();
                    }
                    return Ok((rows, chunk["now"].as_i64()));
                }
                rows += self.matcher.import_chunk(source, &chunk, true);
                if let Some(j) = &job {
                    j.say(format!("{} thousand", rows / 1000), None);
                }
            }
            if rows > 0 {
                self.matcher.settle();
            }
            Ok((rows, None))
        })
    }

    /// For status: who builds and how fresh the account's copy is.
    pub fn status(&self) -> Value {
        let snaps: HashMap<String, Value> = self
            .provider
            .vod_sources()
            .into_iter()
            .filter_map(|s| {
                self.link.shared("snap", &s).map(|v| {
                    (
                        s,
                        json!({ "base_at": v["base_at"], "delta_now": v["delta_now"] }),
                    )
                })
            })
            .collect();
        json!({ "builder": self.builder().map(|(id, name)| json!({ "id": id, "name": name })), "building": self.matcher.may_match.load(Ordering::SeqCst), "snapshots": snaps })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn the_shared_loop_rests_until_a_sign_in_moves_the_epoch() {
        let dir = std::env::temp_dir().join(format!(
            "jasktv-shared-sign-in-rest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A complete account with no server starts the loop without its first-read pause and touches no network.
        let saved = serde_json::json!({
            "access_secret": "test-access-secret",
            "server": null,
            "token": "test-token",
            "device_id": "device-1",
            "email": "tv@example.invalid",
            "account_key": jasktv_engine::crypto::key_to_text(&[7u8; 32]),
            "record_rev": 0,
            "tag": "tagtag12",
        });
        std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        let provider = Provider::new(dir.join("provider"), link.clone(), true);
        let matcher = Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let shared = Shared::new(link.clone(), matcher, provider, dir.join("cache"));
        let epoch = link.sign_in_epoch();
        link.reset_rest_checks();
        let (tx, rx) = std::sync::mpsc::channel();
        *shared.rest_seam.lock().unwrap() = Some((
            std::collections::VecDeque::from([Duration::from_millis(1200), Duration::from_secs(5)]),
            tx,
        ));
        let running = {
            let shared = shared.clone();
            std::thread::spawn(move || shared.run())
        };
        match rx.recv_timeout(Duration::from_secs(3)).expect("the shared loop entered its quiet wait") {
            RestEvent::Entered(wait) => assert_eq!(wait, Duration::from_millis(1200)),
            RestEvent::Done(..) => panic!("the shared loop finished before entering its quiet wait"),
        }
        let (quiet, woke, checks) = match rx.recv_timeout(Duration::from_secs(3)).expect("the quiet wait ended") {
            RestEvent::Done(elapsed, woke, checks) => (elapsed, woke, checks),
            RestEvent::Entered(_) => panic!("the shared loop entered another wait before the first ended"),
        };
        assert!(!woke, "nothing changed during the quiet wait");
        assert!(quiet >= Duration::from_millis(1100), "the shared loop's wait ended early after {quiet:?}");
        assert_eq!(link.sign_in_epoch(), epoch, "nothing moved the epoch during the quiet wait");
        assert!((1..=2).contains(&checks), "the shared loop's quiet wait checked {checks} times in 1.2 s");
        match rx.recv_timeout(Duration::from_secs(1)).expect("the shared loop rested again") {
            RestEvent::Entered(wait) => assert_eq!(wait, Duration::from_secs(5)),
            RestEvent::Done(..) => panic!("the shared loop stopped before its second rest"),
        }
        let other = link.clone();
        let mover = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            other.sign_in_moved_for_test();
        });
        let (elapsed, woke) = match rx.recv_timeout(Duration::from_secs(2)).expect("the sign-in wait woke") {
            RestEvent::Done(elapsed, woke, _) => (elapsed, woke),
            RestEvent::Entered(_) => panic!("the shared loop entered another wait instead of waking"),
        };
        mover.join().unwrap();
        assert!(woke, "the sign-in moved the epoch");
        assert_eq!(link.sign_in_epoch(), epoch + 1, "the epoch moved");
        assert!(elapsed < Duration::from_millis(200), "a sign-in took {elapsed:?} to wake the shared loop");
        rx.recv_timeout(Duration::from_secs(1)).expect_err("the shared loop stopped after the test's waits");
        running.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
