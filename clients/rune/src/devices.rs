//! The Devices sheet, Play on and Watch here use Android's LanLink commands.
use crate::icons;
use crate::ui::{black, c, clock_text, label, white};
use crate::{net, Playing, State};
use jasktv_core::CastItem;
use rune::{col, el, icon, row, Color, Cursor, El, Key, KeyEvent, ScrollSpec, Tx, WakeKey};
use serde_json::{json, Value};

#[derive(Default)]
pub(crate) struct Devices {
    pub open: bool,
    pub focused: bool,
    rows: Option<Vec<Value>>,
    refresh: f64,
    fetching: bool,
    remote: Option<String>,
    // A title-page choice, or None to take the current player's position at send time.
    choice: Option<CastItem>,
    note: Option<String>,
    pending: bool,
    generation: u64,
    play_attempt: u64,
    presence_at: f64,
    playing: Option<bool>,
    reported_focus: Option<bool>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

pub fn start(s: &State) {
    let handle = s.handle.clone();
    jasktv_core::on_remote_command(move |command| {
        handle.update(move |s, tx| receive(s, tx, command));
    });
}

fn current(s: &State) -> Option<CastItem> {
    let p = s.play.as_ref()?;
    CastItem::from_key(&p.item.media_key, &p.item.title, (p.time() * 1000.0) as i64, (p.duration * 1000.0) as i64)
}

pub fn poll(s: &mut State, tx: &mut Tx) {
    if s.devices.open {
        if !s.signed_in() { close(s); return; }
        let d = &mut s.devices;
        if !d.fetching && s.clock >= d.refresh {
            d.fetching = true;
            net::get(&s.handle, "/api/devices", |s, result: Result<Vec<Value>, String>, _| {
                s.devices.fetching = false;
                s.devices.refresh = s.clock + 2.0;
                if !s.devices.open { return; }
                match result {
                    Ok(rows) => s.devices.rows = Some(rows),
                    Err(_) => s.devices.note = Some("Couldn’t read devices. Trying again…".into()),
                }
            });
        }
        if !d.fetching { tx.wake_at_key(WakeKey::new(71), d.refresh); }
    }
    let playing = s.play.as_ref().map(|p| p.playing());
    if s.devices.reported_focus != Some(s.devices.focused) || s.devices.playing != playing || (playing.is_some() && s.clock >= s.devices.presence_at) {
        s.devices.reported_focus = Some(s.devices.focused);
        s.devices.playing = playing;
        s.devices.presence_at = s.clock + 1.0;
        let mut presence = s.play.as_ref().map(|p| {
            let item = current(s);
            json!({"title":p.item.title, "detail":p.item.subtitle, "kind":item.as_ref().map(|i| &i.kind),
                "item":item, "positionMs":(p.time()*1000.0) as i64, "durationMs":(p.duration*1000.0) as i64,
                "playing":playing, "at":now()})
        }).unwrap_or_else(|| json!({}));
        presence["remote"] = json!(s.devices.focused);
        jasktv_core::set_presence(presence);
    }
}

pub fn playback_changed(s: &mut State) {
    s.devices.play_attempt += 1;
    s.devices.presence_at = 0.0;
    close(s);
}

pub fn close(s: &mut State) {
    let d = &mut s.devices;
    d.open = false;
    d.choice = None;
    d.remote = None;
    d.rows = None;
    d.pending = false;
    d.note = None;
    d.generation += 1;
}

pub fn show(s: &mut State, choice: Option<CastItem>) {
    close(s);
    s.menu = None;
    s.devices.open = true;
    s.devices.choice = choice;
    s.devices.refresh = 0.0;
}

fn send(s: &State, id: &str, command: Value, done: impl FnOnce(&mut State, &mut Tx, bool) + Send + 'static) {
    let path = format!("/api/devices/{}/command", crate::enc(id));
    net::post_then(&s.handle, &path, command.to_string(), move |s, result, tx| {
        let sent = result.is_ok_and(|v| v["sent"] == true);
        done(s, tx, sent);
    });
}

fn lost(s: &mut State) {
    s.devices.pending = false;
    s.devices.note = Some("Connection lost. Check both devices are on the same Wi-Fi.".into());
}

fn cast(s: &mut State, id: &str) {
    if s.devices.pending { return; }
    let Some(item) = s.devices.choice.clone().or_else(|| current(s)) else { return };
    let playing_here = s.devices.choice.is_none();
    let attempt = s.devices.play_attempt;
    let generation = s.devices.generation;
    s.devices.pending = true;
    send(s, id, json!({"type":"cast","cast":item}), move |s, tx, sent| {
        // Dismissing the sheet cannot unsend a cast. Only release the exact play that sent it.
        if sent && playing_here && s.devices.play_attempt == attempt { s.stop(tx); return; }
        if s.devices.generation != generation { return; }
        if sent { close(s); } else { lost(s); }
    });
}

fn category_allowed(s: &State, category: Option<&str>) -> bool {
    s.prefs.hidden_unlocked || s.prefs.hidden.is_empty() ||
        category.is_some_and(|category| !s.prefs.hidden.iter().any(|hidden| hidden == category))
}

// Watch here checks the local playlist before asking the other device to release the stream.
fn take_over(s: &mut State, item: CastItem, from: Option<(String, i64)>) {
    if s.devices.pending { return; }
    let Some(media_key) = item.media_key() else { return };
    let generation = s.devices.generation;
    s.devices.pending = true;
    let live = item.kind == "live";
    let resolve = if live { "/api/devices/resolve?category=1" } else { "/api/devices/resolve" };
    net::post_then(&s.handle, resolve, json!(item).to_string(), move |s, result, tx| {
        if generation != s.devices.generation { return; }
        if !result.as_ref().is_ok_and(|v| v["ready"] == true) {
            show(s, None);
            s.devices.note = Some("This title isn’t available in your playlists here.".into());
            return;
        }
        let category = result.ok().and_then(|v| v["category"].as_str().map(str::to_owned));
        if live && !category_allowed(s, category.as_deref()) {
            show(s, None);
            s.devices.note = Some("This channel is hidden or its category is unavailable.".into());
            return;
        }
        let start = move |s: &mut State, tx: &mut Tx, elapsed: i64| {
            if generation != s.devices.generation { return; }
            if live && !category_allowed(s, category.as_deref()) { return; }
            let pos = if item.kind == "live" { 0 } else { item.position_ms.saturating_add(elapsed).max(0) };
            if s.play.is_some() { s.stop(tx); }
            close(s);
            s.dismiss_sources();
            s.play(Playing { media_key, title:item.title, start:Some(pos), ..Default::default() }, vec![]);
        };
        if let Some((id, at)) = from {
            send(s, &id, json!({"type":"release"}), move |s, tx, sent| {
                if generation != s.devices.generation { return; }
                if sent { start(s, tx, if at > 0 { now().saturating_sub(at).clamp(0, 180_000) } else { 0 }); }
                else { lost(s); }
            });
        } else { start(s, tx, 0); }
    });
}

fn receive(s: &mut State, tx: &mut Tx, cmd: Value) {
    if !s.signed_in() { return; }
    let ms = cmd["ms"].as_i64().unwrap_or(0);
    let kind = cmd["type"].as_str().unwrap_or("");
    match kind {
        "cast" => if let Ok(item) = serde_json::from_value(cmd["cast"].clone()) {
            close(s);
            take_over(s, item, None);
        },
        "stop" | "release" => {
            close(s);
            if s.play.is_some() { s.stop(tx); }
        }
        "key" if s.devices.focused => {
            let key = match cmd["key"].as_i64() {
                Some(19) => Key::Up, Some(20) => Key::Down, Some(21) => Key::Left, Some(22) => Key::Right,
                Some(23) if s.play.is_none() => Key::Enter, Some(4) => Key::Escape,
                Some(23 | 85) => { if let Some(p) = &mut s.play { p.toggle(); } return; }
                Some(82) => { show(s, None); return; }
                Some(165) => { if let Some(p) = &mut s.play { p.stats_open = !p.stats_open; } return; }
                Some(172) => { if s.play.is_none() { s.select(crate::Dest::Live, tx); } return; }
                Some(166) => Key::PageUp, Some(167) => Key::PageDown,
                _ => return,
            };
            tx.send_key(KeyEvent { key, mods: Default::default() });
        }
        _ => if let Some(p) = &mut s.play {
            match kind {
                "playPause" => p.toggle(),
                "pause" if p.playing() => p.toggle(),
                "volume" => p.adjust_volume(Some(if ms < 0 { -0.05 } else { 0.05 })),
                "seek" | "seekTo" => {
                    let base = if kind == "seek" { p.time() } else { 0.0 };
                    s.seek_to(base + ms as f64 / 1000.0);
                }
                _ => {}
            }
        },
    }
}

fn chip(text: &str, press: impl Fn(&mut State) + 'static) -> El {
    el().h(34.0).px(14.0).radius(17.0).center().fill(white(0.10)).hover_fill(white(0.22))
        .cursor(Cursor::Pointer).focusable(true).press_on_return().focus_ring(2.0, 1.0, Color::WHITE)
        .on_press(move |s: &mut State| press(s)).child(label(text, 13.0, 600.0, Color::WHITE))
}

fn remote_key(id: &str, text: &str, command: Value) -> El {
    let id = id.to_string();
    chip(text, move |s| {
        let generation = s.devices.generation;
        send(s, &id, command.clone(), move |s, _, sent| {
            if generation == s.devices.generation {
                if sent { s.devices.note = None; } else { lost(s); }
            }
        });
    })
}

fn pad(id: &str) -> El {
    let key = |t: &str, k: i32| remote_key(id, t, json!({"type":"key","key":k}));
    let action = |t: &str, kind: &str, ms: i64| remote_key(id, t, json!({"type":kind,"ms":ms}));
    let line = || row().gap(8.0).items_center();
    col().w_full().items_center().gap(8.0)
        .child(key("↑",19))
        .child(line().child(key("←",21)).child(key("OK",23)).child(key("→",22)))
        .child(key("↓",20))
        .child(line().child(key("Back",4)).child(key("Menu",82)).child(key("Info",165)).child(key("Guide",172)))
        .child(line().child(action("−10 s","seek",-10000)).child(action("Play / pause","playPause",0))
            .child(action("+10 s","seek",10000)).child(action("Stop","stop",0)))
        .child(line().child(action("Vol −","volume",-1)).child(action("Vol +","volume",1))
            .child(key("Ch −",167)).child(key("Ch +",166)))
}

fn known_kind(kind: &str) -> bool {
    matches!(kind, "tv" | "tablet" | "desktop" | "phone" | "core" | "web")
}

/// One row per physical device, as core's /api/devices already dedups: a reinstall leaves an old
/// record with the same name, and an account name frozen at sign-in goes stale. The freshest
/// name is the one live presence carries now; the kind is the account record's when recognised,
/// else presence's `deviceKind`, else an "unknown" bucket (never guessed as a phone). The linked
/// or latest-seen record of each (kind, name) wins; unnamed records dedup by id, never together.
fn dedup_rows(rows: Vec<Value>) -> Vec<Value> {
    use std::collections::HashMap;
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    let mut out: Vec<Value> = Vec::new();
    for mut device in rows {
        let Some(id) = device["id"].as_str().map(str::to_string) else {
            continue;
        };
        let p = device["presence"].clone();
        let kind = device["kind"]
            .as_str()
            .filter(|k| known_kind(k))
            .or_else(|| p["deviceKind"].as_str().filter(|k| known_kind(k)))
            .unwrap_or("unknown")
            .to_string();
        let name = p["name"]
            .as_str()
            .filter(|n| !n.trim().is_empty())
            .or_else(|| device["name"].as_str())
            .map(|n| n.trim().to_string())
            .unwrap_or_default();
        device["kind"] = json!(kind);
        if !name.is_empty() {
            device["name"] = json!(name);
        }
        let key = (kind, if name.is_empty() { id.clone() } else { name });
        let score = |d: &Value| {
            (d["near"] == true) as i64 * (1 << 62) + d["lastSeen"].as_i64().unwrap_or(0)
        };
        match seen.get(&key) {
            Some(&i) => {
                if score(&device) > score(&out[i]) {
                    out[i] = device;
                }
            }
            None => {
                seen.insert(key, out.len());
                out.push(device);
            }
        }
    }
    out
}

pub fn sheet(s: &State, h: f32, w: f32) -> El {
    let d = &s.devices;
    let panel_w = (w - 32.0).clamp(280.0, 500.0);
    let bar_w = (panel_w - 76.0).max(120.0);
    let can_cast = d.choice.is_some() || current(s).is_some();
    let title = if d.remote.is_some() {
        "Remote"
    } else if can_cast {
        "Play on"
    } else {
        "Devices"
    };
    let mut head = row().w_full().items_center().gap(12.0);
    if d.remote.is_some() {
        head = head.child(chip("Back", |s| s.devices.remote = None));
    }
    head = head
        .child(label(title, 21.0, 600.0, Color::WHITE).grow(1.0))
        .child(chip("Close", close));
    let mut list = col().w_full().gap(12.0);
    let mut count = 0;
    let rows = dedup_rows(d.rows.clone().unwrap_or_default());
    for device in &rows {
        let Some(id) = device["id"].as_str() else {
            continue;
        };
        if d.remote.as_deref().is_some_and(|r| r != id) {
            continue;
        }
        count += 1;
        let near = device["near"] == true;
        let p = &device["presence"];
        let name = device["name"].as_str().unwrap_or("Device");
        let kind = device["kind"].as_str().unwrap_or("");
        let (glyph, kind_label) = match kind {
            "tv" => (&icons::TV, "TV"),
            "tablet" => (&icons::TABLET, "Tablet"),
            "desktop" => (&icons::SERVER, "Desktop"),
            "core" => (&icons::SERVER, "Server"),
            "phone" => (&icons::PHONE, "Phone"),
            _ => (&icons::PHONE, "Device"),
        };
        let platform = device["platform"]
            .as_str()
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .or_else(|| {
                p["platform"]
                    .as_str()
                    .filter(|x| !x.is_empty())
                    .map(str::to_string)
            });
        let subtitle = match &platform {
            Some(pl) => format!("{pl} · {kind_label}"),
            None => kind_label.to_string(),
        };
        let mut status = if near {
            "On this Wi-Fi".to_string()
        } else {
            "Away".to_string()
        };
        if let Some(ms) = device["rtt"].as_i64() {
            status.push_str(&format!(" · {ms} ms"));
        }
        let seen = match device["lastSeen"].as_i64() {
            Some(t) if t > 0 => {
                let ago = now().saturating_sub(t);
                if ago < 60_000 {
                    " just now".to_string()
                } else if ago < 3_600_000 {
                    format!(" · {}m ago", ago / 60_000)
                } else if ago < 86_400_000 {
                    format!(" · {}h ago", ago / 3_600_000)
                } else {
                    format!(" · {}d ago", ago / 86_400_000)
                }
            }
            _ => String::new(),
        };
        let dot = if near { c(0x66BB6A) } else { white(0.35) };
        let mut card = col()
            .w_full()
            .px(16.0)
            .py(14.0)
            .gap(9.0)
            .radius(16.0)
            .fill(white(0.06))
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .items_center()
                    .child(
                        el().size(42.0, 42.0)
                            .radius(12.0)
                            .center()
                            .fill(white(0.09))
                            .border(1.0, white(0.12))
                            .child(icon(glyph, 22.0).color(Color::WHITE)),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .gap(2.0)
                            .min_w(0.0)
                            .child(label(name, 15.0, 600.0, Color::WHITE).truncate())
                            .child(label(subtitle, 12.0, 500.0, white(0.6)).truncate()),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .items_center()
                            .shrink()
                            .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
                            .child(
                                label(format!("{status}{seen}"), 12.0, 500.0, white(0.65))
                                    .truncate(),
                            ),
                    ),
            );
        if let Some(t) = p["title"].as_str() {
            let state = if p["playing"] == true {
                "Playing"
            } else {
                "Paused"
            };
            let elapsed = if p["playing"] == true {
                now()
                    .saturating_sub(p["at"].as_i64().unwrap_or_else(now))
                    .clamp(0, 180_000)
            } else {
                0
            };
            let pos = p["positionMs"]
                .as_i64()
                .unwrap_or(0)
                .saturating_add(elapsed);
            let dur = p["durationMs"].as_i64().unwrap_or(0);
            let time = if dur > 0 {
                format!(
                    " · {} / {}",
                    clock_text(pos as f64 / 1000.0),
                    clock_text(dur as f64 / 1000.0)
                )
            } else {
                String::new()
            };
            card = card
                .child(label(format!("{state} · {t}{time}"), 13.0, 400.0, white(0.8)).truncate());
        }
        if near && d.remote.is_some() {
            if p["remote"] != true {
                card = card.child(label(
                    "Bring jaskTV to the front to use the arrows.",
                    12.0,
                    400.0,
                    white(0.65),
                ));
            }
            if let Some(dur) = p["durationMs"].as_i64().filter(|n| *n > 0) {
                let target = id.to_string();
                let fraction =
                    (p["positionMs"].as_i64().unwrap_or(0) as f32 / dur as f32).clamp(0.0, 1.0);
                card = card.child(
                    el().w(bar_w)
                        .h(20.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .help("Seek")
                        .on_drag(move |s: &mut State, drag: &mut rune::Drag, _: &mut Tx| {
                            if drag.phase == rune::Phase::Up && !drag.cancelled && drag.w > 0.0 {
                                let ms =
                                    ((drag.x / drag.w).clamp(0.0, 1.0) as f64 * dur as f64) as i64;
                                send(
                                    s,
                                    &target,
                                    json!({"type":"seekTo","ms":ms}),
                                    |s, _, sent| {
                                        if !sent {
                                            lost(s);
                                        }
                                    },
                                );
                            }
                        })
                        .child(
                            el().w_full().h(4.0).radius(2.0).fill(white(0.2)).child(
                                el().h_full()
                                    .w(bar_w * fraction)
                                    .radius(2.0)
                                    .fill(Color::WHITE),
                            ),
                        ),
                );
            }
            card = card.child(pad(id));
        } else if near && !d.pending {
            let target = id.to_string();
            let mut actions = row().gap(8.0).child(chip("Remote", move |s| {
                s.devices.remote = Some(target.clone())
            }));
            if can_cast {
                let target = id.to_string();
                actions = actions.child(chip("Play on", move |s| cast(s, &target)));
            }
            if let Ok(mut item) = serde_json::from_value::<CastItem>(p["item"].clone()) {
                let target = id.to_string();
                let at = if p["playing"] == true {
                    p["at"].as_i64().unwrap_or(0)
                } else {
                    0
                };
                item.position_ms = p["positionMs"].as_i64().unwrap_or(item.position_ms);
                actions = actions.child(chip("Watch here", move |s| {
                    take_over(s, item.clone(), Some((target.clone(), at)))
                }));
            }
            card = card.child(actions);
        }
        list = list.child(card);
    }
    if count == 0 {
        let msg = if d.rows.is_none() {
            "Looking for devices…"
        } else {
            "Open jaskTV on another device on this Wi-Fi."
        };
        list = list.child(label(msg, 14.0, 400.0, white(0.7)));
    }
    let mut panel = col()
        .key("devices")
        .w(panel_w)
        .gap(14.0)
        .px(22.0)
        .py(20.0)
        .radius(22.0)
        .fill(c(0x242426).alpha(0.97))
        .border(1.0, white(0.18))
        .role("dialog")
        .label(title)
        .modal(true, close)
        .directional_focus()
        .child(head);
    if d.pending {
        panel = panel.child(label("Connecting…", 13.0, 500.0, white(0.7)));
    }
    if let Some(note) = &d.note {
        panel = panel.child(label(note.clone(), 13.0, 500.0, white(0.8)).wrap());
    }
    col()
        .key("devices-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(black(0.52))
        .child(
            panel.child(
                col()
                    .w_full()
                    .max_h((h - 210.0).max(150.0))
                    .scroll(ScrollSpec::default())
                    .child(list),
            ),
        )
}
