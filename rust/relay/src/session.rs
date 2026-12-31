//! What one connection does once it is a host or a viewer. A host's messages are put in the room; a viewer is pulled
//! from the room at the pace its own socket takes data, so a slow one only falls behind itself.
use crate::choose::{Chooser, Decision};
use crate::limits::{unix_now, Guard};
use crate::room::{Out, Room, ViewerId};
use crate::server::{AddrGuard, App};
use crate::wire::{renditions_ok, room_id_ok, FromHost, FromViewer, HostLimits, RenditionInfo, ToHost, ToViewer, MAX_CONTROL};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{interval, sleep, timeout, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub(crate) type Ws = WebSocketStream<TcpStream>;

/// A send that takes this long means the other end has stopped reading.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
const PING_EVERY: Duration = Duration::from_secs(20);

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn bump(tx: &watch::Sender<u64>) {
    tx.send_modify(|v| *v = v.wrapping_add(1));
}

/// A room as the connections share it. `data` wakes viewers when there is something new for them, `meta` wakes the
/// host when who watches what has changed, and `host_gen` says which host connection is the current one.
pub(crate) struct Hub {
    id: String,
    pub room: Mutex<Room>,
    pub plan: usize,
    data: watch::Sender<u64>,
    meta: watch::Sender<u64>,
    host_gen: watch::Sender<u64>,
    out_bytes: AtomicU64,
    out_bps: AtomicU64,
    peak: AtomicU32,
    _seat: Guard,
}

impl App {
    /// Opens a room, or hands an existing one of the same key to the new host connection (which replaces the old).
    fn open_room(
        self: &Arc<Self>,
        plan: usize,
        id: &str,
        renditions: Vec<RenditionInfo>,
        live: bool,
        max_viewers: Option<u32>,
    ) -> Result<(Arc<Hub>, u64), &'static str> {
        let mut rooms = lock(&self.rooms);
        if let Some(h) = rooms.get(id) {
            if h.plan != plan {
                return Err("taken");
            }
            lock(&h.room).open(renditions, live, max_viewers);
            let mut turn = 0;
            h.host_gen.send_modify(|g| {
                *g += 1;
                turn = *g;
            });
            bump(&h.data);
            bump(&h.meta);
            return Ok((h.clone(), turn));
        }
        if rooms.len() >= self.cfg.max_rooms {
            return Err("busy");
        }
        let seat = self.cfg.limits.try_room(plan).ok_or("rooms")?;
        let mut room = Room::new(self.cfg.room);
        room.open(renditions, live, max_viewers);
        let hub = Arc::new(Hub {
            id: id.to_string(),
            room: Mutex::new(room),
            plan,
            data: watch::channel(0).0,
            meta: watch::channel(0).0,
            host_gen: watch::channel(1).0,
            out_bytes: AtomicU64::new(0),
            out_bps: AtomicU64::new(0),
            peak: AtomicU32::new(0),
            _seat: seat,
        });
        rooms.insert(id.to_string(), hub.clone());
        eprintln!("relay: room opened ({} open)", rooms.len());
        Ok((hub, 1))
    }

    /// The room is over, unless a newer host connection has taken it up since `turn`.
    fn finish(&self, hub: &Arc<Hub>, turn: u64) {
        {
            let mut rooms = lock(&self.rooms);
            if *hub.host_gen.borrow() != turn {
                return;
            }
            if rooms.get(&hub.id).map_or(false, |h| Arc::ptr_eq(h, hub)) {
                rooms.remove(&hub.id);
            }
            eprintln!(
                "relay: room closed ({} open, viewers at most {}, {} MB sent)",
                rooms.len(),
                hub.peak.load(Ordering::Relaxed),
                hub.out_bytes.load(Ordering::Relaxed) >> 20
            );
        }
        lock(&hub.room).end();
        bump(&hub.data);
        bump(&hub.meta);
    }
}

async fn send_json<T: Serialize>(ws: &mut Ws, m: &T) -> Result<(), ()> {
    let s = serde_json::to_string(m).map_err(|_| ())?;
    match timeout(SEND_TIMEOUT, ws.send(Message::text(s))).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

async fn refuse(ws: &mut Ws, why: &str) {
    let _ = send_json(ws, &ToHost::Refused { why: why.to_string() }).await;
    let _ = timeout(Duration::from_secs(2), ws.close(None)).await;
}

struct Opened {
    room: String,
    renditions: Vec<RenditionInfo>,
    max_viewers: Option<u32>,
    live: bool,
}

async fn read_open(ws: &mut Ws) -> Option<Opened> {
    loop {
        match ws.next().await? {
            Ok(Message::Text(t)) if t.len() <= MAX_CONTROL => {
                return match serde_json::from_str::<FromHost>(t.as_str()).ok()? {
                    FromHost::Open { room, renditions, max_viewers, live } => Some(Opened { room, renditions, max_viewers, live }),
                    _ => None,
                };
            }
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
            _ => return None,
        }
    }
}

enum End {
    Replaced,
    Shutdown,
    Closed,
    Dropped,
}

pub(crate) async fn host(app: Arc<App>, mut ws: Ws, plan: usize, _addr: AddrGuard) {
    let p = app.cfg.limits.plan(plan).clone();
    let hello = ToHost::Hello { limits: HostLimits { max_rooms: p.max_rooms, max_viewers: p.max_viewers, max_bps_in: p.max_bps_in, max_bps_out: p.max_bps_out } };
    if send_json(&mut ws, &hello).await.is_err() {
        return;
    }
    let Ok(Some(open)) = timeout(app.cfg.handshake, read_open(&mut ws)).await else {
        return refuse(&mut ws, "open").await;
    };
    if !room_id_ok(&open.room) || !renditions_ok(&open.renditions) {
        return refuse(&mut ws, "open").await;
    }
    let (hub, turn) = match app.open_room(plan, &open.room, open.renditions, open.live, open.max_viewers) {
        Ok(x) => x,
        Err(why) => return refuse(&mut ws, why).await,
    };
    let mut turn_rx = hub.host_gen.subscribe();
    let mut meta_rx = hub.meta.subscribe();
    let mut sd = app.shutdown.clone();
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut ping = interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_seen = Instant::now();
    let mut last_wanted: Option<Vec<u8>> = None;
    let mut last_view: Option<(u32, Vec<u32>)> = None;
    let (mut ticks, mut in_bytes, mut over, mut last_out) = (0u32, 0u64, 0u32, 0u64);

    let end = loop {
        if *turn_rx.borrow() != turn {
            break End::Replaced;
        }
        // The renditions wanted are told to the host whenever the set changes, and rendition 0 is not assumed.
        let wanted = lock(&hub.room).wanted();
        if last_wanted.as_ref() != Some(&wanted) {
            if send_json(&mut ws, &ToHost::Wanted { renditions: wanted.clone() }).await.is_err() {
                break End::Dropped;
            }
            last_wanted = Some(wanted);
        }
        tokio::select! {
            m = ws.next() => match m {
                None | Some(Err(_)) => break End::Dropped,
                Some(Ok(Message::Binary(b))) => {
                    last_seen = Instant::now();
                    in_bytes += b.len() as u64;
                    let now = app.now_ms();
                    let r = lock(&hub.room).ingest(now, b);
                    if r.is_err() {
                        break End::Dropped;
                    }
                    bump(&hub.data);
                }
                Some(Ok(Message::Text(t))) => {
                    last_seen = Instant::now();
                    match serde_json::from_str::<FromHost>(t.as_str()) {
                        Ok(FromHost::Close) => break End::Closed,
                        Ok(FromHost::Renditions { renditions }) if renditions_ok(&renditions) => {
                            lock(&hub.room).set_renditions(renditions);
                            bump(&hub.data);
                            bump(&hub.meta);
                        }
                        _ => break End::Dropped,
                    }
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => last_seen = Instant::now(),
                Some(Ok(Message::Close(_))) => break End::Dropped,
                Some(Ok(_)) => {}
            },
            _ = meta_rx.changed() => {}
            _ = turn_rx.changed() => {}
            _ = ping.tick() => {
                if timeout(SEND_TIMEOUT, ws.send(Message::Ping(Bytes::new()))).await.map_or(true, |r| r.is_err()) {
                    break End::Dropped;
                }
            }
            _ = tick.tick() => {
                if last_seen.elapsed() > app.cfg.idle {
                    break End::Dropped;
                }
                ticks = ticks.wrapping_add(1);
                let now = app.now_ms();
                let (n, by) = {
                    let mut r = lock(&hub.room);
                    r.tick(now);
                    (r.viewer_count(), r.counts())
                };
                let out = hub.out_bytes.load(Ordering::Relaxed);
                let out_bps = out.saturating_sub(last_out) * 8;
                last_out = out;
                hub.out_bps.store(out_bps, Ordering::Relaxed);
                // At most once a second, and only when something changed (or every few seconds to show it is alive).
                let view = (n, by);
                if last_view.as_ref() != Some(&view) || ticks % 5 == 0 {
                    let msg = ToHost::Viewers { n: view.0, by: view.1.clone(), out_bps };
                    last_view = Some(view);
                    if send_json(&mut ws, &msg).await.is_err() {
                        break End::Dropped;
                    }
                }
                // A host sending far more than its plan allows, for three seconds running, is let go.
                if p.max_bps_in != 0 && in_bytes * 8 > p.max_bps_in.saturating_mul(2) {
                    over += 1;
                } else {
                    over = 0;
                }
                in_bytes = 0;
                if over >= 3 {
                    refuse(&mut ws, "rate").await;
                    break End::Dropped;
                }
            }
            _ = sd.changed() => break End::Shutdown,
        }
    };
    match end {
        End::Replaced | End::Shutdown => {}
        End::Closed => app.finish(&hub, turn),
        End::Dropped => {
            // The line dropped: keep the room a while so the host can come back and the viewers stay.
            let (app, hub, grace) = (app.clone(), hub.clone(), app.cfg.grace);
            tokio::spawn(async move {
                sleep(grace).await;
                app.finish(&hub, turn);
            });
        }
    }
}

fn apply(hub: &Hub, id: ViewerId, d: Decision) {
    match d {
        Decision::Stay => {}
        Decision::To(r, why) => {
            if lock(&hub.room).set_target(id, r, why) {
                bump(&hub.meta);
                bump(&hub.data);
            }
        }
        Decision::Skip => {
            lock(&hub.room).skip(id);
            bump(&hub.data);
        }
    }
}

pub(crate) async fn viewer(app: Arc<App>, mut ws: Ws, room_id: String, _addr: AddrGuard) {
    let hub = lock(&app.rooms).get(&room_id).cloned();
    let Some(hub) = hub else {
        let _ = send_json(&mut ws, &ToViewer::Gone { why: "unknown" }).await;
        let _ = timeout(Duration::from_secs(2), ws.close(None)).await;
        return;
    };
    let limits = &app.cfg.limits;
    let seat = limits.try_viewer(hub.plan);
    let out_cap = limits.plan(hub.plan).max_bps_out;
    let joined = {
        let mut r = lock(&hub.room);
        let busy = out_cap != 0 && hub.out_bps.load(Ordering::Relaxed) > out_cap;
        if seat.is_none() || r.is_full() || busy || limits.over_month(hub.plan, unix_now()) {
            None
        } else {
            let chooser = Chooser::new(r.bps());
            let id = r.add_viewer(chooser.current());
            hub.peak.fetch_max(r.viewer_count(), Ordering::Relaxed);
            Some((id, chooser))
        }
    };
    let Some((id, mut chooser)) = joined else {
        let _ = send_json(&mut ws, &ToViewer::Gone { why: "full" }).await;
        let _ = timeout(Duration::from_secs(2), ws.close(None)).await;
        return;
    };
    bump(&hub.meta);

    let mut data_rx = hub.data.subscribe();
    let mut sd = app.shutdown.clone();
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_seen = Instant::now();
    let (mut ticks, mut bad) = (0u32, 0u32);

    'run: loop {
        // Everything the room has for this viewer, as fast as its socket takes it.
        loop {
            let out = lock(&hub.room).next(id);
            let Some(out) = out else { break };
            let (msg, n, done) = match out {
                Out::Bin(b) => {
                    let n = b.len() as u64;
                    (Message::Binary(b), n, false)
                }
                Out::Json(j) => {
                    let done = matches!(j, ToViewer::Gone { .. });
                    match serde_json::to_string(&j) {
                        Ok(s) => (Message::text(s), 0, done),
                        Err(_) => break 'run,
                    }
                }
            };
            let t0 = Instant::now();
            match timeout(SEND_TIMEOUT, ws.send(msg)).await {
                Ok(Ok(())) => {}
                _ => break 'run,
            }
            if n > 0 {
                chooser.record(n, t0.elapsed().as_millis() as u64);
                hub.out_bytes.fetch_add(n, Ordering::Relaxed);
                limits.add_out(hub.plan, n, unix_now());
            }
            if done {
                break 'run;
            }
        }
        tokio::select! {
            r = data_rx.changed() => {
                if r.is_err() {
                    break 'run;
                }
            }
            m = ws.next() => match m {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break 'run,
                Some(Ok(Message::Text(t))) => {
                    last_seen = Instant::now();
                    match FromViewer::parse(t.as_str()) {
                        Some(FromViewer::Want(w)) => {
                            chooser.set_wish(w);
                            apply(&hub, id, chooser.tick(app.now_ms()));
                        }
                        Some(FromViewer::Have(ms)) => chooser.have(ms),
                        None => {
                            bad += 1;
                            if bad > 5 {
                                break 'run;
                            }
                        }
                    }
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => last_seen = Instant::now(),
                Some(Ok(_)) => {
                    bad += 1;
                    if bad > 5 {
                        break 'run;
                    }
                }
            },
            _ = tick.tick() => {
                if last_seen.elapsed() > app.cfg.idle {
                    break 'run;
                }
                ticks = ticks.wrapping_add(1);
                if ticks % 20 == 0 && timeout(SEND_TIMEOUT, ws.send(Message::Ping(Bytes::new()))).await.map_or(true, |r| r.is_err()) {
                    break 'run;
                }
                if limits.over_month(hub.plan, unix_now()) {
                    let _ = send_json(&mut ws, &ToViewer::Gone { why: "full" }).await;
                    break 'run;
                }
                let bps = lock(&hub.room).bps();
                chooser.set_bps(bps);
                apply(&hub, id, chooser.tick(app.now_ms()));
            }
            _ = sd.changed() => break 'run,
        }
    }
    lock(&hub.room).remove_viewer(id);
    bump(&hub.meta);
    let _ = timeout(Duration::from_secs(2), ws.close(None)).await;
    drop(seat);
}
