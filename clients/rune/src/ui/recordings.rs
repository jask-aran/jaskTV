//! Recording's screens, shared by the computer, phone and TV layouts: the Library's Recordings list (Upcoming, Now,
//! Done), the Record buttons with their default pads, the clash card over a player, and Settings > Recordings with its
//! logins and streams view. Core owns the facts (`GET /api/recordings`, `/api/recordings/logins`); this file only draws
//! them and sends the actions core's routes take, never putting a provider address, login or local path on screen.
use super::*;
use crate::recordings::{self as rec, countdown, pad_text, Ask, DoneRow, JobRow, RuleWhat, RunRow, Tab, Who};

/// "8:14 pm", from the guide's local clock.
fn hm(ms: i64) -> String { live::when(ms).rsplit_once(", ").map_or_else(|| live::when(ms), |(_, t)| t.to_string()) }

fn profile_name(s: &State, id: &str) -> Option<String> {
    s.profiles.iter().find(|p| p.id == id).map(|p| p.name.clone()).filter(|n| !n.trim().is_empty())
}

fn state_word(state: &str) -> &'static str {
    match state {
        "planned" => "Scheduled",
        "waiting" => "Starting soon",
        "recording" => "Recording",
        "done" | "whole" => "Recorded",
        "part" => "Part recorded",
        "missed" => "Missed",
        "replay" => "Recorded from a repeat",
        _ => "Scheduled",
    }
}

fn why_word(why: &str) -> &str {
    match why {
        "disk" => "Ran out of space",
        "stream" => "Stream was taken",
        "network" => "Connection lost",
        "stopped" | "kept watching" => "Stopped",
        "removed" => "Removed",
        "missed" => "Missed the start",
        "overruled" => "Overruled",
        "refused" => "Provider refused the stream",
        "taken over" => "Taken over",
        "" => "",
        other => other,
    }
}

fn device_kind_icon(kind: &str) -> &'static rune::Icon {
    match kind { "phone" | "tablet" => &icons::PHONE, "tv" => &icons::TV, "server" | "core" => &icons::SERVER, _ => &icons::COMPUTER }
}

/// A chosen tab chip, or one to choose (`Upcoming`, `Now`, `Done`), with its count.
fn tab_chip(tab: Tab, count: usize, on: bool) -> El {
    super::chip_count(format!("rec-tab-{}", tab.key()), tab.name(), count, on)
        .focusable(true).press_on_return().tv()
        .on_press(move |s: &mut State, _: &mut Tx| { s.rec.tab = tab; s.rec.open = None; s.rec.ask = None; s.rec.note = None; })
}

// ---- Record buttons -----------------------------------------------------------------------------------------------

/// The Record control for a programme, series, team or game, with its default padding under it. Once set, it is a
/// badge rather than a second rule. `key` is the remote's name for it.
pub(super) fn record_pill(s: &State, key: &str, what: RuleWhat) -> El {
    if !rec::enabled() { return el(); }
    let set = what.is_set(&s.rec.rules);
    let sport = matches!(what, RuleWhat::Team { .. } | RuleWhat::Game { .. });
    let pill = if set {
        row().key(key.to_string()).h(if on_tv() { tv_metrics::TITLE_PILL_H } else { 40.0 }).px(if on_tv() { 12.0 } else { 14.0 }).gap(6.0)
            .radius(if on_tv() { tv_metrics::TITLE_PILL_RADIUS } else { 20.0 }).items_center().fill(white(0.10)).border(1.0, white(0.22))
            .child(icon(&icons::CHECK, if on_tv() { 14.0 } else { 16.0 }).color(c(0x7BD88F)))
            .child(label("Recording set", if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 600.0, Color::WHITE).truncate())
    } else {
        let text = what.label();
        row().key(key.to_string()).h(if on_tv() { tv_metrics::TITLE_PILL_H } else { 40.0 }).px(if on_tv() { 12.0 } else { 14.0 }).gap(6.0)
            .radius(if on_tv() { tv_metrics::TITLE_PILL_RADIUS } else { 20.0 }).items_center().cursor(Cursor::Pointer)
            .fill(white(0.12)).hover_fill(white(0.22))
            .focusable(true).press_on_return().tv().focus_fill(white(0.18))
            .help(format!("{text} · {}", pad_text(sport)))
            .on_press(move |s: &mut State, _: &mut Tx| s.record_rule(what.clone()))
            .child(icon(&icons::CALENDAR, if on_tv() { 14.0 } else { 16.0 }).color(Color::WHITE))
            .child(label(text, if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 600.0, Color::WHITE).truncate())
    };
    col().gap(3.0).items_center().child(pill).child(label(pad_text(sport), if on_tv() { 10.5 } else { 11.5 }, 400.0, white(0.55)).truncate())
}

/// A guide cell's compact Record icon: the same gate, mark and set badge as `record_pill`, with no pad label
/// beside it, so its width cannot squeeze the programme's title out of a narrow cell. The pad stays in its help.
pub(super) fn record_icon(s: &State, key: &str, what: RuleWhat) -> El {
    if !rec::enabled() { return el(); }
    let set = what.is_set(&s.rec.rules);
    let sport = matches!(what, RuleWhat::Team { .. } | RuleWhat::Game { .. });
    if set {
        el().key(key.to_string()).role("button").label("Recording set").help("Recording set").size(24.0, 24.0).radius(12.0).center()
            .child(icon(&icons::CHECK, 13.0).color(c(0x7BD88F)))
    } else {
        let help = format!("{} · {}", what.label(), pad_text(sport));
        el().key(key.to_string()).role("button").label(what.label()).help(help).size(24.0, 24.0).radius(12.0).center().cursor(Cursor::Pointer)
            .hover_fill(white(0.12)).press_fill(white(0.24)).focusable(true).press_on_return().tv().focus_fill(white(0.18))
            .on_press(move |s: &mut State, _: &mut Tx| s.record_rule(what.clone()))
            .child(icon(&icons::CALENDAR, 13.0).color(Color::WHITE))
    }
}

/// Record a show's new episodes, from its title page.
pub(super) fn series_button(s: &State, title: &str) -> El {
    record_pill(s, "rec-series", RuleWhat::Series { title: title.to_string(), source: String::new(), stream: String::new() })
}

/// The title page's own hook: a show gets `Record new episodes`; a film has no airing to record without the guide.
pub(super) fn title_control(s: &State, card: &Card) -> Option<El> {
    (card.show && rec::enabled()).then(|| {
        let pill = series_button(s, &card.title);
        match &s.rec.note {
            Some(note) => row().gap(10.0).items_center().child(pill)
                .child(label(note.clone(), if on_tv() { tv_metrics::CAPTION } else { 12.5 }, 500.0, if s.rec.failed { c(0xFF9A8A) } else { white(0.75) }).wrap().max_lines(2).max_w(if on_tv() { 240.0 } else { 280.0 }).shrink()),
            None => pill,
        }
    })
}

/// Record one guide programme (`Record`).
pub(super) fn programme_button(s: &State, key: &str, title: &str, source: &str, stream: &str, channel: &str, at: i64, end: i64) -> El {
    record_pill(s, key, RuleWhat::Programme { title: title.to_string(), source: source.to_string(), stream: stream.to_string(), channel: channel.to_string(), at, end })
}

/// Record every game of a followed team (`Record every game`).
pub(super) fn team_button(s: &State, key: &str, team_key: &str, title: &str, source: &str, stream: &str) -> El {
    record_pill(s, key, RuleWhat::Team { key: team_key.to_string(), title: title.to_string(), source: source.to_string(), stream: stream.to_string() })
}

/// Record one game (`Record`), sport's longer late pad shown.
pub(super) fn game_button(s: &State, key: &str, title: &str, source: &str, stream: &str, channel: &str, at: i64, end: i64) -> El {
    record_pill(s, key, RuleWhat::Game { title: title.to_string(), source: source.to_string(), stream: stream.to_string(), channel: channel.to_string(), at, end })
}

// ---- the warning and the actions ----------------------------------------------------------------------------------

/// The short warning under a row or in the clash card: who else sees it, that everyone sees who did it, and Cancel
/// plus the one confirm.
fn warn_box(s: &State, ask: &Ask, prefix: &str) -> El {
    let words = col().w_full().gap(6.0)
        .child(label(ask.warning.clone(), if on_tv() { tv_metrics::CAPTION } else { 12.5 }, 500.0, c(INK)).wrap());
    let mut buttons = row().w_full().gap(8.0).flex_wrap().items_center();
    buttons = buttons.child(button(format!("{prefix}-cancel"), "Cancel", |s, tx| { s.rec.ask = None; tx.instant(); }));
    let (job, action, to, confirm) = (ask.job.clone(), ask.action.clone(), ask.to.clone(), ask.confirm);
    buttons = buttons.child(main_button(format!("{prefix}-confirm"), confirm, move |s, tx| { s.record_act(&job, &action, to.as_deref()); tx.instant(); }));
    words.child(buttons)
}

/// What Stop asks before stopping: the other devices that see it and who will be named.
fn others_warning(s: &State, verb: &str, job: &str, device: &str) -> String {
    let watchers: &[Who] = s.rec.now.iter().find(|r| r.job == job).and_then(|r| r.clash.as_ref()).map_or(&[], |c| &c.watchers);
    let devices: Vec<String> = s.rec.devices.iter().filter(|d| d.id != device).map(|d| if d.name.trim().is_empty() { d.kind.clone() } else { d.name.clone() }).collect();
    rec::warning(verb, watchers, &devices)
}

/// The line a finished row carries from core: who stopped, kept watching or overruled it, and when.
fn stopped_from_row(s: &State, why: Option<&str>, by: &Who, at: i64) -> Option<String> {
    let verb = match why? { "stopped" | "kept watching" => "Stopped", "overruled" => "Overruled", _ => return None };
    let profile = profile_name(s, &by.profile);
    Some(rec::stopped_line(verb, by, profile.as_deref(), at))
}

fn row_actions(s: &State, job: &str, kind: Tab, device: &str, title: &str, done: Option<&DoneRow>) -> El {
    let mut acts = row().w_full().flex_wrap().gap(8.0).items_center().pt(4.0);
    let local = s.rec.here().map(|d| d.id.as_str());
    let playable = match kind {
        Tab::Now => s.rec.now.iter().find(|r| r.job == job).is_some_and(|r| {
            local == Some(r.device.as_str()) && (r.state == "recording" || r.bytes > 0 || !r.parts.is_empty())
        }),
        Tab::Done => done.is_some_and(|d| {
            d.state != "missed" && d.bytes > 0 && (d.parts.iter().any(|p| local == Some(p.device.as_str()) && p.bytes > 0)
                || (d.parts.is_empty() && local == Some(d.device.as_str())))
        }),
        Tab::Upcoming => false,
    };
    if playable {
        let (j, t, ep) = (job.to_string(), done.map(|d| d.title.clone()).unwrap_or_else(|| title.to_string()), done.and_then(|d| d.episode.clone()));
        acts = acts.child(main_button("rec-play", "Play", move |s, _| s.play_recording(&j, &t, ep.as_deref())));
    }
    let stop_action = "stop";
    if kind != Tab::Done {
        let (j, t, dev) = (job.to_string(), title.to_string(), device.to_string());
        let warn = others_warning(s, "stop recording", job, device);
        acts = acts.child(button("rec-stop", "Stop", move |s, _| s.record_ask(&j, stop_action, &t, warn.clone(), "Stop recording", None)));
    } else if let Some(d) = done {
        let last = s.rec.last.get(job);
        let local_id = local.map(str::to_string);
        let local_parts = d.parts.iter().filter(|p| local_id.as_deref().is_some_and(|l| p.device == l || p.device.is_empty())).count();
        if local_parts > 0 {
            let (j, t) = (job.to_string(), d.title.clone());
            let device = local_id.as_deref().map(|l| s.rec.device_name(l)).unwrap_or_default();
            let parts = if local_parts == 1 { "1 part".to_string() } else { format!("{local_parts} parts") };
            let gone = if local_parts == 1 { "The recorded file is deleted" } else { "The recorded parts are deleted" };
            let warn = format!("Remove {} from {} ({})? {} and cannot be brought back.", t, device, parts, gone);
            acts = acts.child(button("rec-remove", "Remove", move |s, _| s.record_ask(&j, "remove", &t, warn.clone(), "Remove recording", None)));
        }
        if let Some(line) = last { acts = acts.child(label(line.clone(), 12.0, 500.0, c(0xFF9A8A)).wrap().grow(1.0).shrink()); }
    }
    acts
}

// ---- the Library list ---------------------------------------------------------------------------------------------

fn widest(w: f32) -> f32 { (w - page_start() - content_inset() - right_pad()).clamp(240.0, 960.0) }

/// A job row (Upcoming): title, channel, padded time, device and place, state, warning and its actions when open.
fn upcoming_row(s: &State, j: &JobRow, i: usize, width: f32) -> El {
    let key = format!("rec-upcoming-{i}");
    let open = s.rec.open.as_deref() == Some(j.id.as_str());
    let place = s.rec.devices.iter().find(|d| j.to.as_deref() == Some(d.id.as_str()) || j.to.is_none() && d.main).map(|d| d.place.clone()).unwrap_or_else(|| "Recordings folder".into());
    let device = j.to.clone().unwrap_or_else(|| s.rec.fleet.main.clone());
    let device = if device.is_empty() { "a device".to_string() } else { s.rec.device_name(&device) };
    let title = match &j.episode {
        Some(e) if !e.is_empty() => format!("{} · {}", j.title, e),
        _ => j.title.clone(),
    };
    let when = format!("{} to {}", live::when(j.from), hm(j.until));
    let detail = [j.channel.clone(), when, format!("{device} · {place}")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    let words = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(row().gap(8.0).items_center().child(label(title.clone(), if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, c(INK)).truncate().shrink())
            .child(label(state_word(&j.state), 12.0, 600.0, if j.state == "missed" { c(0xFF9A8A) } else { white(0.7) })))
        .child(label(detail, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, c(DIM)).truncate())
        .children((j.state == "missed").then(|| label("Missed its start. Choose another airing from the guide.", 12.0, 400.0, c(0xFF9A8A))))
        .children(s.rec.last.get(&j.id).map(|l| label(l.clone(), 12.0, 500.0, c(0xFF9A8A))));
    let id = j.id.clone();
    let mut line = row().key(key).w_full().px(12.0).py(9.0).gap(10.0).radius(12.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.05))
        .focusable(true).press_on_return().tv().tv_inner_ring().focus_fill(white(0.08))
        .on_press(move |s: &mut State, _: &mut Tx| { s.rec.ask = None; s.rec.open = if s.rec.open.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) }; })
        .child(words);
    if open { line = line.child(label("Close", 12.0, 500.0, white(0.55))); }
    let mut out = col().key(format!("rec-upcoming-{i}-box")).w(width).radius(12.0).fill(white(if open { 0.08 } else { 0.04 })).border(1.0, white(0.07)).gap(0.0);
    out = out.child(line);
    if open {
        let body = if let Some(ask) = s.rec.ask.as_ref().filter(|a| a.job == j.id) {
            warn_box(s, ask, "rec-warn")
        } else {
            row_actions(s, &j.id, Tab::Upcoming, &device, &title, None)
        };
        out = out.child(el().w_full().px(12.0).pb(10.0).child(body));
    }
    out
}

fn now_row(s: &State, r: &RunRow, i: usize, width: f32) -> El {
    let key = format!("rec-now-{i}");
    let open = s.rec.open.as_deref() == Some(r.job.as_str());
    let job = s.rec.job_of(&r.job);
    let title = job.map_or(r.job.as_str(), |j| j.title.as_str());
    let channel = job.map_or("", |j| j.channel.as_str());
    let where_ = s.rec.device_name(&r.device);
    let parts = r.parts.len();
    let detail = [channel.to_string(), where_.clone(), if parts > 0 { format!("{parts} part{}", if parts == 1 { "" } else { "s" }) } else { String::new() },
        if r.bytes > 0 { bytes_text(r.bytes as f64) } else { String::new() }].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    let bar = download_bar(r.percent as f32 / 100.0, (width - 44.0).max(80.0), if r.why.is_some() { c(0xFF9A8A) } else { Color::WHITE });
    let words = col().grow(1.0).shrink().min_w(0.0).gap(3.0)
        .child(row().gap(8.0).items_center().child(label(format!("{} · {}%", title, r.percent), if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, c(INK)).truncate().shrink())
            .child(label(state_word(&r.state), 12.0, 600.0, white(0.7))))
        .child(label(detail, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, c(DIM)).truncate())
        .child(bar)
        .children(r.why.as_deref().map(|w| label(why_word(w), 12.0, 500.0, c(0xFF9A8A))))
        .children(s.rec.last.get(&r.job).map(|l| label(l.clone(), 12.0, 500.0, c(0xFF9A8A))));
    let id = r.job.clone();
    let mut out = col().key(format!("rec-now-{i}-box")).w(width).radius(12.0).fill(white(if open { 0.08 } else { 0.04 })).border(1.0, white(0.07)).gap(0.0);
    out = out.child(row().key(key).w_full().px(12.0).py(9.0).gap(10.0).radius(12.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.05))
        .focusable(true).press_on_return().tv().tv_inner_ring().focus_fill(white(0.08))
        .on_press(move |s: &mut State, _: &mut Tx| { s.rec.ask = None; s.rec.open = if s.rec.open.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) }; })
        .child(words));
    if open {
        let body = if let Some(ask) = s.rec.ask.as_ref().filter(|a| a.job == r.job) { warn_box(s, ask, "rec-warn") } else { row_actions(s, &r.job, Tab::Now, &r.device, title, None) };
        out = out.child(el().w_full().px(12.0).pb(10.0).child(body));
    }
    out
}

fn done_row(s: &State, d: &DoneRow, i: usize, width: f32) -> El {
    let key = format!("rec-done-{i}");
    let open = s.rec.open.as_deref() == Some(d.job.as_str()) || s.rec.open.as_deref() == Some(d.id.as_str());
    let title = match &d.episode {
        Some(e) if !e.is_empty() => format!("{} · {}", d.title, e),
        _ => d.title.clone(),
    };
    let where_ = s.rec.device_name(&d.device);
    let detail = [where_, live::when(d.at), if d.bytes > 0 { bytes_text(d.bytes as f64) } else { String::new() }].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    let line = s.rec.last.get(&d.job).cloned().or_else(|| stopped_from_row(s, d.why.as_deref(), &d.by, d.at));
    let words = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(row().gap(8.0).items_center().child(label(title.clone(), if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, c(INK)).truncate().shrink())
            .child(label(state_word(&d.state), 12.0, 600.0, if d.state == "whole" { white(0.7) } else { c(0xFF9A8A) })))
        .child(label(detail, if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, c(DIM)).truncate())
        .children(d.why.as_deref().map(|w| label(why_word(w), 12.0, 500.0, c(0xFF9A8A))))
        .children(line.map(|l| label(l, 12.0, 500.0, c(0xFF9A8A))));
    let id = d.job.clone();
    let mut out = col().key(format!("rec-done-{i}-box")).w(width).radius(12.0).fill(white(if open { 0.08 } else { 0.04 })).border(1.0, white(0.07)).gap(0.0);
    out = out.child(row().key(key).w_full().px(12.0).py(9.0).gap(10.0).radius(12.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.05))
        .focusable(true).press_on_return().tv().tv_inner_ring().focus_fill(white(0.08))
        .on_press(move |s: &mut State, _: &mut Tx| { s.rec.ask = None; s.rec.open = if s.rec.open.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) }; })
        .child(words));
    if open {
        let body = if let Some(ask) = s.rec.ask.as_ref().filter(|a| a.job == d.job) { warn_box(s, ask, "rec-warn") }
            else { row_actions(s, &d.job, Tab::Done, &d.device, &title, Some(d)) };
        out = out.child(el().w_full().px(12.0).pb(10.0).child(body));
    }
    out
}

/// The Library's Recordings area: a heading, the three tabs with counts, and their rows or an honest empty state.
pub(super) fn library_section(s: &State, w: f32) -> Option<El> {
    if !rec::enabled() { return None; }
    // One column owns the whole area's width: the tabs and the rows end at the same right edge, and the column's
    // padding is outside the rows so a row is as wide as the space the tabs have.
    let inset = page_start() + content_inset();
    let total = (inset + widest(w)).min(w);
    let width = (total - inset).max(0.0);
    let tabs = row().gap(8.0).items_center().children(Tab::ALL.into_iter().map(|t| tab_chip(t, s.rec.tab_count(t), t == s.rec.tab)));
    let mut out = col().key("library-recordings").w(total).pl(inset).gap(8.0)
        .child(row().w_full().gap(10.0).items_center().flex_wrap()
            .child(section_title("Recordings")).child(el().grow(1.0).shrink()).child(tabs));
    if let Some(note) = &s.rec.note {
        out = out.child(el().w_full().child(label(note.clone(), 12.5, 500.0, if s.rec.failed { c(0xFF9A8A) } else { white(0.7) }).wrap()));
    }
    let body = match s.rec.tab {
        Tab::Upcoming => s.rec.scheduled().enumerate().take(60).map(|(i, j)| upcoming_row(s, j, i, width)).collect::<Vec<_>>(),
        Tab::Now => s.rec.now.iter().enumerate().take(60).map(|(i, r)| now_row(s, r, i, width)).collect::<Vec<_>>(),
        Tab::Done => s.rec.done.iter().take(60).enumerate().map(|(i, d)| done_row(s, d, i, width)).collect(),
    };
    let list = if body.is_empty() {
        glass_flat(col().w_full().radius(if on_tv() { 15.0 } else { 18.0 }).child(el().w_full().px(16.0).py(18.0)
            .child(label(s.rec.tab.empty(), if on_tv() { tv_metrics::CAPTION } else { 14.0 }, 400.0, c(DIM)))))
    } else {
        col().w_full().gap(6.0).children(body)
    };
    out = out.child(list);
    Some(out)
}

// ---- the clash card -----------------------------------------------------------------------------------------------

/// What/When/Where for a clash, drawn at the top under the player's title bar on every layout and at the top of a
/// page with no player. `Let it record` is the default focus on a TV, so a remote with no input records rather than cancels.
pub(super) fn clash_card(s: &State, w: f32, h: f32) -> Option<El> {
    if !rec::enabled() { return None; }
    let clash = s.rec.clash()?;
    let now = net::wall_ms();
    let (_, left) = countdown(clash.at, now);
    let title = clash.title.to_string();
    let job = clash.job.to_string();
    let where_ = if !clash.channel.is_empty() { format!("{} on {}", clash.channel, s.rec.device_name(clash.device)) } else { s.rec.device_name(clash.device) };
    let when = format!("{} · starts in {}", hm(clash.at), left);
    let asking_keep = s.rec.ask.as_ref().filter(|a| a.job == clash.job && a.action == "keep");
    // Fill the glass row's content width so long titles wrap inside the card instead of running wide.
    let mut card = col().grow(1.0).shrink().min_w(0.0).gap(8.0);
    if let Some(ask) = asking_keep {
        card = card.child(warn_box(s, ask, "clash-warn").key("clash-warn-box"));
    } else {
        let watchers = clash.watchers.iter().map(|x| if x.name.trim().is_empty() { "a device".to_string() } else { x.name.clone() }).collect::<Vec<_>>().join(", ");
        let mut buttons = row().gap(8.0).items_center().flex_wrap().shrink().min_w(0.0);
        let (j, t) = (job.clone(), title.clone());
        let devices: Vec<String> = s.rec.devices.iter().filter(|d| d.id != clash.device).map(|d| if d.name.trim().is_empty() { d.kind.clone() } else { d.name.clone() }).collect();
        let warn = rec::warning("keep watching and stop the recording", clash.watchers, &devices);
        let keep = button("clash-keep", "Keep watching", move |s, tx| {
            s.record_ask(&j, "keep", &t, warn.clone(), "Stop recording", None);
            if on_tv() { tx.focus_when_shown("clash-warn-cancel", true); }
        });
        let j = job.clone();
        let mut record = main_button("clash-record", "Let it record", move |s, tx| { s.record_act(&j, "record", None); tx.instant(); });
        if on_tv() { record = record.autofocus(); }
        buttons = buttons.child(keep).child(record);
        card = card.child(label(format!("Recording {} · {}", title, if watchers.is_empty() { "a stream is needed" } else { watchers.as_str() }), if on_tv() { tv_metrics::BODY } else { 15.0 }, 600.0, c(INK)).wrap().max_lines(2).shrink().min_w(0.0).key("clash-title"))
            .child(label(format!("{when} · {where_}"), if on_tv() { tv_metrics::CAPTION } else { 12.5 }, 400.0, white(0.75)).wrap().shrink().min_w(0.0).key("clash-when"))
            .child(buttons.key("clash-buttons"));
    }
    let card = glass_menu(row().key("rec-clash").w((w - 32.0).min(560.0)).padding(if on_tv() { 14.0 } else { 16.0 }).radius(if on_tv() { 16.0 } else { 20.0 }).child(card), 32.0, if on_tv() { 0.92 } else { 0.78 });
    // Under the player's title bar, clear of the back button, title, clock and the seek and control row. With no player
    // it sits below the page header, back button and status area, or under the title hero on a TV title page; the small
    // player has no bar, so it stays at its top.
    let top = if s.play.is_some() {
        if s.small { 14.0 } else {
            match (on_tv(), phone_layout()) {
                (true, _) => tv_metrics::PLAYER_TOP_H + 8.0,
                (false, true) => 112.0 + 8.0,
                // Windowed, the desktop player keeps a band for its window strip above the title row (see `player`).
                (false, false) => 180.0 + if !s.fullscreen && desktop_layout() { 34.0 } else { 0.0 } + 8.0,
            }
        }
    } else if on_tv() && s.open.last().is_some_and(|o| o.person.is_none()) {
        tv_metrics::title_hero_height(w, h) + 8.0
    } else {
        super::header() + 8.0
    };
    Some(col().w_full().pin(Some(0.0), Some(top), Some(0.0), None).items_center().child(card).directional_focus())
}

// ---- Settings > Recordings ----------------------------------------------------------------------------------------

fn logins_view(s: &State) -> El {
    let mut rows: Vec<El> = Vec::new();
    if s.rec.logins.is_empty() {
        rows.push(el().px(16.0).py(14.0).child(label(if s.rec.logins_at.is_none() { "Loading streams and logins…" } else { "No provider playlists yet." }, 13.0, 400.0, c(DIM))));
    }
    for (i, l) in s.rec.logins.iter().enumerate() {
        let so_far = match (l.counted, l.fresh) {
            (Some(n), true) => format!("{n} counted now"),
            (Some(_), false) => "Count is from a while ago".into(),
            (None, _) => "Not counted yet".into(),
        };
        let head = row().w_full().gap(8.0).items_center()
            .child(icon(&icons::LAYERS, if on_tv() { 15.0 } else { 17.0 }).color(white(0.7)))
            .child(label(if l.name.trim().is_empty() { "Playlist" } else { l.name.as_str() }, if on_tv() { tv_metrics::SETTINGS_TITLE } else { 14.0 }, 600.0, c(INK)).truncate().grow(1.0).shrink())
            .child(label(format!("{} allowed · {so_far}", l.allowed), if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 400.0, white(0.6)).truncate());
        let mut body = col().w_full().gap(4.0).pl(if on_tv() { 8.0 } else { 10.0 });
        body = body.child(label("In use", if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 600.0, white(0.6)));
        if l.uses.is_empty() {
            body = body.child(label("Nothing playing or recording on this login.", 12.0, 400.0, c(DIM)));
        }
        for u in l.uses.iter().take(12) {
            let kind = match u.kind.as_str() { "play" => "Playing", "record" => "Recording", "preview" => "Preview", "save" => "Saving", "details" => "Checking details", "idle" => "Idle", other => other };
            let who = [u.name.clone().unwrap_or_default(), profile_name(s, &u.profile).unwrap_or_default()].into_iter().filter(|x| !x.trim().is_empty()).collect::<Vec<_>>().join(" · ");
            let what = if let Some(t) = u.title.as_deref().filter(|t| !t.trim().is_empty()) { t.to_string() } else { String::new() };
            body = body.child(row().w_full().gap(6.0).items_center()
                .child(icon(match u.kind.as_str() { "play" => &icons::PLAY, "record" => &icons::CALENDAR, "save" => &icons::DOWNLOAD, "details" => &icons::INFO, _ => &icons::MOVIE }, 13.0).color(white(0.55)))
                .child(label(format!("{kind} · {what}"), if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.5 }, 500.0, c(INK)).truncate().grow(1.0).shrink())
                .children((!who.is_empty()).then(|| label(who, 12.0, 400.0, white(0.55)).truncate())));
        }
        if !l.due.is_empty() {
            body = body.child(label("Due", if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 600.0, white(0.6)));
            for d in l.due.iter().take(8) {
                body = body.child(row().w_full().gap(6.0).items_center()
                    .child(icon(&icons::CALENDAR, 13.0).color(white(0.55)))
                    .child(label(format!("{} · {}", d.title, live::when(d.at)), if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.5 }, 500.0, c(INK)).truncate().grow(1.0).shrink())
                    .child(label(s.rec.device_name(&d.device), 12.0, 400.0, white(0.55)).truncate()));
            }
        }
        rows.push(el().key(format!("rec-login-{i}")).w_full().px(14.0).py(10.0).child(col().w_full().gap(6.0).child(head).child(body)));
    }
    let mut out = vec![
        row().w_full().gap(10.0).items_center()
            .child(super::glass_circle_in_page(&icons::BACK, "Recordings", if on_tv() { 36.0 } else { 40.0 })
                .key("rec-streams-back").on_press(|s: &mut State, tx: &mut Tx| { s.rec.streams_open = false; if on_tv() { tx.focus_when_shown("rec-open-streams", true); } }))
            .child(label("Streams and logins", if on_tv() { tv_metrics::SETTINGS_TITLE } else { 18.0 }, 700.0, c(INK)).grow(1.0).shrink()),
        label("One allowed stream per login can play or record at once. A due recording asks anyone watching another stream before it takes over.", 12.5, 400.0, white(0.6)).wrap(),
        super::settings::card(rows),
    ];
    if let Some(note) = &s.rec.note { out.insert(1, label(note.clone(), 12.5, 500.0, c(0xFF9A8A)).wrap()); }
    col().key("rec-streams").w_full().gap(12.0).children(out)
}

/// Settings > Recordings: the main device, the fallback order, where files go and the space warning, and the way
/// into logins and streams. On a TV it is the same page, reached by remote.
pub(super) fn settings(s: &State, w: f32) -> Vec<El> {
    if !rec::enabled() { return Vec::new(); }
    if s.rec.streams_open { return vec![logins_view(s)]; }
    let devices = &s.rec.devices;
    let mut device_rows = Vec::new();
    if devices.is_empty() { device_rows.push(setting("No device can record yet", Some("Open Recordings on this device to report it"), el())); }
    for d in devices {
        let room = if d.free > 0 { format!("{} free", bytes_text(d.free as f64)) } else { String::new() };
        let kind = match d.kind.as_str() { "phone" | "tablet" => "Phone", "tv" => "TV", "server" | "core" => "Server", _ => "Computer" };
        let talk = if d.can_record { "Can record" } else { "Can’t record" };
        let detail = [talk.to_string(), d.place.clone(), room].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        let mut line = row().w_full().min_h(if on_tv() { tv_metrics::SETTINGS_ROW_MIN_H } else { 50.0 }).px(if on_tv() { 14.0 } else { 16.0 }).py(7.0).gap(12.0).items_center()
            .child(icon(device_kind_icon(&d.kind), if on_tv() { 16.0 } else { 19.0 }).color(white(0.7)))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                .child(label(if d.name.trim().is_empty() { kind } else { d.name.as_str() }, if on_tv() { tv_metrics::SETTINGS_TITLE } else { 14.0 }, 600.0, c(INK)).truncate())
                .child(label(format!("{kind} · {detail}"), if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 400.0, white(0.55)).wrap()));
        if d.main || d.id == s.rec.fleet.main && !d.id.is_empty() {
            line = line.child(row().h(20.0).px(8.0).radius(10.0).fill(Color::WHITE).items_center().child(label("Main", 11.0, 700.0, Color::BLACK)));
        }
        device_rows.push(line);
    }
    let mut order_rows: Vec<El> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    if !s.rec.fleet.main.is_empty() { order.push(s.rec.fleet.main.clone()); }
    for id in &s.rec.fleet.order { if !order.iter().any(|x| x == id) { order.push(id.clone()); } }
    for d in devices { if !order.iter().any(|x| x == &d.id) { order.push(d.id.clone()); } }
    for (n, id) in order.iter().enumerate() {
        order_rows.push(setting(&format!("{}. {}", n + 1, s.rec.device_name(id)), Some(if n == 0 { "Tried first" } else { "Next if earlier devices can’t" }), el()));
    }
    if order_rows.is_empty() { order_rows.push(setting("This device first", None, el())); }
    let place = devices.first().map(|d| d.place.as_str()).filter(|p| !p.is_empty()).unwrap_or("Recordings folder");
    let room = devices.first().map(|d| d.free).unwrap_or(0);
    let folder_rows = vec![
        setting(place, Some(&if room > 0 { format!("{} free", bytes_text(room as f64)) } else { "Its room is reported when this device records".into() }),
            button("rec-folder-change", "Change folder", |s, _| s.toggle_downloads())),
        setting("Space warning", Some(&format!("Warn once when less than {} is left. Recording stops cleanly when the disk is full.", bytes_text(s.rec.fleet.low() as f64))), el()),
    ];
    let streams_sub = format!("{} provider playlist{} · what uses each stream now, and what is due", s.rec.logins.len(), if s.rec.logins.len() == 1 { "" } else { "s" });
    let mut out = Vec::new();
    if let Some(note) = &s.rec.note {
        out.push(label(note.clone(), 13.0, 500.0, if s.rec.failed { c(0xFF9A8A) } else { white(0.7) }).wrap());
    }
    out.push(section("Main device and fallback", device_rows));
    out.push(section("Fallback order", order_rows));
    out.push(section("Folder and space", folder_rows));
    out.push(section("Streams and logins", vec![
        setting("Streams and logins", Some(&streams_sub), button("rec-open-streams", "Open", |s, _| s.rec.streams_open = true)),
    ]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec};

    fn size() -> (f32, f32) {
        if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1440.0, 900.0) }
    }

    fn runtime_at(size: (f32, f32), which: &str, fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.prefs.size = 100;
        s.library = Some(crate::Library::default());
        s.dest = Dest::Library;
        if !which.is_empty() { rec::sample(&mut s, which); }
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn runtime(which: &str, fill: impl FnOnce(&mut State)) -> rune::Runtime<State> { runtime_at(size(), which, fill) }

    /// The three layout test sizes: computer, phone, TV.
    fn layout_size() -> (f32, f32) { if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 892.0) } else { (1440.0, 900.0) } }

    fn inside(r: [f32; 4], w: f32, h: f32) -> bool { r[0] >= -0.5 && r[1] >= -0.5 && r[0] + r[2] <= w + 0.5 && r[1] + r[3] <= h + 0.5 }

    fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] - 0.5 && a[0] + a[2] > b[0] + 0.5 && a[1] < b[1] + b[3] - 0.5 && a[1] + a[3] > b[1] + 0.5
    }

    fn frames(rt: &mut rune::Runtime<State>, n: usize) { for _ in 0..n { rt.frame(1.0 / 60.0); } }
    fn text(rt: &rune::Runtime<State>, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }
    fn press(rt: &mut rune::Runtime<State>, key: &str) {
        rt.update(|_, tx| tx.focus(key, true));
        frames(rt, 4);
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        rt.key_up(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        frames(rt, 4);
    }

    #[test]
    fn every_state_and_reason_has_plain_words() {
        for (s, w) in [("planned", "Scheduled"), ("waiting", "Starting soon"), ("recording", "Recording"), ("done", "Recorded"), ("whole", "Recorded"), ("part", "Part recorded"), ("missed", "Missed"), ("replay", "Recorded from a repeat")] {
            assert_eq!(state_word(s), w);
        }
        for (s, w) in [("disk", "Ran out of space"), ("stream", "Stream was taken"), ("network", "Connection lost"), ("refused", "Provider refused the stream")] {
            assert_eq!(why_word(s), w);
        }
    }

    #[test]
    fn the_library_shows_upcoming_now_and_done_with_counts_and_empty_states() {
        let mut rt = runtime("", |s| {
            let snap: crate::recordings::Snapshot = serde_json::from_value(serde_json::json!({
                "fleet": { "main": "desk", "order": [], "lowBytes": 0 },
                "upcoming": [], "now": [], "done": [], "devices": [], "server": false })).unwrap();
            s.rec.came(snap, 1.0);
            s.rec.made_up = true;
        });
        for k in ["rec-tab-upcoming", "rec-tab-now", "rec-tab-done"] { assert!(rt.presented(k).is_some(), "{k}"); }
        assert!(text(&rt, "Nothing scheduled"));
        press(&mut rt, "rec-tab-now");
        frames(&mut rt, 6);
        assert_eq!(rt.state.rec.tab, Tab::Now);
        assert!(text(&rt, "Nothing recording"));
        press(&mut rt, "rec-tab-done");
        frames(&mut rt, 6);
        assert_eq!(rt.state.rec.tab, Tab::Done);
        assert!(text(&rt, "Nothing recorded"));
    }

    #[test]
    fn a_job_recording_now_is_listed_and_counted_under_now_alone() {
        let mut rt = runtime("", |s| rec::sample(s, ""));
        assert_eq!(rt.state.rec.tab_count(Tab::Upcoming), 2, "the sample's active job is not counted under Upcoming");
        assert!(rt.presented("rec-upcoming-0").is_some() && rt.presented("rec-upcoming-1").is_some());
        assert!(rt.presented("rec-upcoming-2").is_none(), "the active job has no Upcoming row");
        assert!(!text(&rt, "The Repair Shop"), "the recording in progress is not also listed under Upcoming");
        press(&mut rt, "rec-tab-now");
        frames(&mut rt, 6);
        assert!(text(&rt, "The Repair Shop"), "it is still named in Now");
    }

    #[test]
    fn the_library_rows_show_every_state_and_open_their_actions_by_remote() {
        let mut rt = runtime("", |s| rec::sample(s, ""));
        // Upcoming, now and done each have their first row and count.
        for k in ["library-recordings", "rec-tab-upcoming", "rec-tab-now", "rec-tab-done", "rec-upcoming-0", "rec-upcoming-1"] {
            assert!(rt.presented(&k).is_some(), "{k}");
        }
        assert!(text(&rt, "Blue Planet II") && text(&rt, "BBC One") && text(&rt, "Jask’s PC"));
        // Opening an upcoming row by Enter shows Stop, and Stop opens the warning, not the action.
        press(&mut rt, "rec-upcoming-0");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-stop").is_some(), "the open row's Stop");
        press(&mut rt, "rec-stop");
        frames(&mut rt, 6);
        let ask = rt.state.rec.ask.clone().expect("a warning before stopping");
        assert!(ask.warning.contains("Everyone will see who did it"), "{}", ask.warning);
        assert!(text(&rt, "Everyone will see who did it"));
        assert!(rt.presented("rec-warn-cancel").is_some() && rt.presented("rec-warn-confirm").is_some());
        // Cancel leafs the job scheduled and closes the warning.
        press(&mut rt, "rec-warn-cancel");
        frames(&mut rt, 6);
        assert!(rt.state.rec.ask.is_none() && rt.state.rec.upcoming.len() == 3);
        // Now: progress and Stop.
        press(&mut rt, "rec-tab-now");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-now-0").is_some() && text(&rt, "The Repair Shop"));
        press(&mut rt, "rec-now-0");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-stop").is_some());
        // Done: partial state with its reason, who stopped it and the actions.
        press(&mut rt, "rec-tab-done");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-done-0").is_some() && rt.presented("rec-done-1").is_some());
        assert!(text(&rt, "Part recorded") && text(&rt, "Ran out of space") && text(&rt, "Stopped by Alice"));
        press(&mut rt, "rec-done-1");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-remove").is_none(), "another device's recording is that device's to remove");
        press(&mut rt, "rec-done-0");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-remove").is_some(), "rec-remove");
        assert!(rt.presented("rec-replay").is_none(), "Try replay is hidden until core supports the action");
        assert!(rt.presented("rec-send").is_none(), "sending is not offered while core refuses it");
        // Remove asks its warning first, then confirming marks the line and clears the ask.
        press(&mut rt, "rec-remove");
        frames(&mut rt, 6);
        let ask = rt.state.rec.ask.clone().expect("warning before remove");
        assert!(ask.warning.contains("cannot be brought back"), "{}", ask.warning);
        press(&mut rt, "rec-warn-confirm");
        frames(&mut rt, 6);
        assert!(rt.state.rec.ask.is_none());
        assert!(text(&rt, "Removed by Alice on Living room TV"), "the confirmed removal is shown: {:?}", rt.state.rec.last);
    }

    #[test]
    fn the_remove_warning_counts_only_local_parts_and_names_their_device() {
        let mut rt = runtime("", |s| {
            rec::sample(s, "");
            let d = s.rec.done.iter_mut().find(|d| d.job == "done-1").unwrap();
            d.device = "phone".into();
            d.parts = vec![
                crate::recordings::PartRow { device: "desk".into(), ..Default::default() },
                crate::recordings::PartRow { device: "desk".into(), ..Default::default() },
                crate::recordings::PartRow { device: "phone".into(), ..Default::default() },
            ];
            s.rec.tab = Tab::Done;
        });
        press(&mut rt, "rec-done-0");
        frames(&mut rt, 6);
        press(&mut rt, "rec-remove");
        frames(&mut rt, 6);
        let ask = rt.state.rec.ask.clone().expect("warning before remove");
        assert!(ask.warning.contains("Jask’s PC") && ask.warning.contains("2 parts"), "{}", ask.warning);
        assert!(!ask.warning.contains("Alice’s phone"), "the finished job's device was named: {}", ask.warning);
    }

    fn focused(rt: &mut rune::Runtime<State>) -> Option<String> {
        let mut out = None;
        rt.update(|_, tx| out = tx.focused().map(str::to_string));
        out
    }

    /// The core snapshot's two devices carry their own recorder state (presence in core's `/api/recordings`):
    /// Settings lists both in the fallback order with that place and room, and with send unsupported neither
    /// preference nor action is offered.
    #[test]
    fn the_core_snapshot_lists_the_other_devices_and_send_is_not_offered() {
        let mut rt = runtime("", |s| {
            let snap: crate::recordings::Snapshot = serde_json::from_value(serde_json::json!({
                "fleet": { "main": "desk", "order": ["desk", "phone"], "lowBytes": 0 },
                "upcoming": [], "now": [], "done": [],
                "devices": [
                    { "id": "desk", "name": "Jask’s PC", "kind": "desktop", "canRecord": true, "place": "Library folder", "free": 84_000_000_000u64, "main": true },
                    { "id": "phone", "name": "Alice’s phone", "kind": "phone", "canRecord": true, "place": "Recordings folder", "free": 12_000_000_000u64, "main": false }
                ],
                "server": false
            })).unwrap();
            s.rec.came(snap, 1.0);
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Recordings);
        });
        assert!(text(&rt, "Jask’s PC") && text(&rt, "Alice’s phone"));
        assert!(text(&rt, "1. Jask’s PC") && text(&rt, "2. Alice’s phone"));
        assert!(text(&rt, "84.0 GB free") && text(&rt, "12.0 GB free"), "each device shows its own reported room");
        assert!(!text(&rt, "Send finished recordings to") && rt.presented("rec-send-pref-0").is_none());
        rt.update(|s, _| { s.dest = Dest::Library; s.library = Some(crate::Library::default()); });
        frames(&mut rt, 6);
        assert!(rt.presented("library-recordings").is_some());
    }

    #[test]
    fn the_clash_card_focuses_let_it_record_on_a_tv_and_warns_before_keep() {
        let mut rt = runtime("clash", |_| {});
        assert!(rt.presented("rec-clash").is_some());
        assert!(text(&rt, "Blue Planet II") && text(&rt, "Let it record") && text(&rt, "Keep watching"));
        assert!(text(&rt, "Living room TV") && text(&rt, "Alice’s phone"));
        // The test runtime has no app poll: run the one that sees the clash and puts a TV's remote on the recording answer.
        rt.update(|s, tx| { let now = s.clock; s.poll_recordings(now, tx); });
        frames(&mut rt, 4);
        if on_tv() {
            // A remote's first focus lands on the answer that records; the app's timed poll reaches recordings through poll_inner.
            rt.update(|s, tx| { let now = s.clock + 0.05; crate::poll(s, now, tx); });
            frames(&mut rt, 6);
            assert_eq!(focused(&mut rt).as_deref(), Some("clash-record"), "focus defaults to Let it record on a TV");
        }
        // Keep watching opens the warning naming who else sees it, and does not record over them yet.
        press(&mut rt, "clash-keep");
        frames(&mut rt, 6);
        assert!(rt.presented("clash-warn-confirm").is_some());
        assert!(text(&rt, "Everyone will see who did it"));
        press(&mut rt, "clash-warn-cancel");
        frames(&mut rt, 6);
        assert!(rt.state.rec.ask.is_none() && rt.presented("clash-keep").is_some());
        // Let it record sends the answer and clears the card.
        press(&mut rt, "clash-record");
        frames(&mut rt, 6);
        assert!(rt.state.rec.ask.is_none() && rt.presented("rec-clash").is_none(), "the card clears");
        assert!(rt.state.rec.note.is_some(), "the answer is acknowledged");
    }

    #[test]
    fn settings_recordings_shows_the_device_order_folder_and_space_warning_and_opens_logins() {
        let mut rt = runtime("", |s| {
            rec::sample(s, "");
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Recordings);
        });
        for k in ["rec-open-streams", "rec-folder-change"] {
            assert!(rt.presented(k).is_some(), "{k}");
            rt.update(|_, tx| tx.focus(k, true));
            frames(&mut rt, 2);
            assert_eq!(focused(&mut rt).as_deref(), Some(k), "{k} is a remote focus stop");
        }
        assert!(text(&rt, "Main device and fallback") && text(&rt, "Fallback order") && text(&rt, "Folder and space"));
        assert!(text(&rt, "Jask’s PC") && text(&rt, "Alice’s phone") && text(&rt, "Living room TV"));
        assert!(text(&rt, "1. Jask’s PC") && text(&rt, "3. Living room TV"));
        assert!(text(&rt, "Warn once when less than 2.0 GB is left"));
        assert!(text(&rt, "Library folder"));
        // Streams and logins opens its own view, and Back returns to Recordings (settings_back handles the key).
        press(&mut rt, "rec-open-streams");
        frames(&mut rt, 6);
        assert!(rt.state.rec.streams_open && rt.presented("rec-streams-back").is_some());
        assert!(text(&rt, "Home Xtream") && text(&rt, "1 allowed") && text(&rt, "Nothing playing"));
        assert!(text(&rt, "Dune: Part Two") && text(&rt, "Blue Planet II"));
        // The row says how many streams are counted and whether the figure is fresh.
        assert!(text(&rt, "Not counted yet") || text(&rt, "1 counted now"));
        press(&mut rt, "rec-streams-back");
        frames(&mut rt, 6);
        assert!(!rt.state.rec.streams_open && rt.presented("rec-open-streams").is_some());
        assert!(rt.presented("rec-send-pref-0").is_none() && !text(&rt, "Send finished recordings to"));
    }

    fn record_buttons_view(s: &State, _: &mut rune::Cx<State>) -> El {
        col().gap(10.0)
            .child(programme_button(s, "rec-prog", "News", "p", "s", "BBC One", 100, 200))
            .child(team_button(s, "rec-team", "arsenal", "Arsenal", "", ""))
            .child(game_button(s, "rec-game", "Arsenal v Chelsea", "p", "s", "Sky", 100, 200))
            .child(record_icon(s, "rec-icon", RuleWhat::Programme { title: "Late Show".into(), source: "p".into(), stream: "s".into(), channel: "BBC One".into(), at: 300, end: 400 }))
    }

    /// Drawing record buttons moves their rule into the press callback without copying its words every frame.
    #[test]
    fn record_buttons_do_not_clone_their_rule_on_every_frame() {
        let app = App::new(AppSpec::without_init("t", (600.0, 400.0), record_buttons_view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.made_up = true;
        crate::recordings::clear_rule_clones();
        let mut rt = rune::Runtime::new(s, record_buttons_view, (600.0, 400.0), rune::Env::new(true, 1.0));
        frames(&mut rt, 10);
        assert_eq!(crate::recordings::rule_clones(), 0, "drawing unset record buttons copied their rules");
        press(&mut rt, "rec-game");
        frames(&mut rt, 6);
        assert!(rt.state.rec.rules.contains("game|p|s|100"));
        assert!(text(&mut rt, "Recording set"), "the pressed button becomes its set badge");
        crate::recordings::clear_rule_clones();
        frames(&mut rt, 6);
        assert_eq!(crate::recordings::rule_clones(), 0, "drawing a set record button or an unset guide icon copied its rule");
        press(&mut rt, "rec-icon");
        frames(&mut rt, 6);
        assert!(rt.state.rec.rules.contains("programme|p|s|300"));
        crate::recordings::clear_rule_clones();
        frames(&mut rt, 6);
        assert_eq!(crate::recordings::rule_clones(), 0, "drawing a set guide icon copied its rule");
    }

    /// Drawing a record button checks its rule against the rules set without formatting a mark on every frame.
    #[test]
    fn record_buttons_check_their_rule_without_formatting_a_mark_per_frame() {
        let app = App::new(AppSpec::without_init("t", (600.0, 400.0), record_buttons_view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.made_up = true;
        crate::recordings::clear_mark_calls();
        let mut rt = rune::Runtime::new(s, record_buttons_view, (600.0, 400.0), rune::Env::new(true, 1.0));
        frames(&mut rt, 10);
        assert_eq!(crate::recordings::mark_calls(), 0, "drawing unset record buttons formatted their marks");
        press(&mut rt, "rec-game");
        frames(&mut rt, 6);
        assert!(rt.state.rec.rules.contains("game|p|s|100"));
        assert!(text(&rt, "Recording set"), "the pressed button becomes its set badge");
        assert!(text(&rt, "Record every game"), "the team button is still unset");
        crate::recordings::clear_mark_calls();
        // Set another button so the counted frames must rebuild the view and redraw the set badges.
        rt.update(|s, _| { s.rec.rules.insert("team|arsenal".into()); });
        frames(&mut rt, 6);
        assert!(!text(&rt, "Record every game") && text(&rt, "Recording set"), "the set buttons were redrawn");
        assert_eq!(crate::recordings::mark_calls(), 0, "drawing a set record button formatted its mark");
    }

    #[test]
    fn record_buttons_carry_their_pads_and_become_a_badge_once_set() {
        // The series button on a show's page: a badge once set, the button and its pad before.
        let app = App::new(AppSpec::without_init("t", size(), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.prefs.size = 100;
        s.rec.made_up = true;
        s.rec.rules.insert("series|Blue Planet II".into());
        let card = crate::Card { key: "show:1".into(), tmdb: Some(1), show: true, title: "Blue Planet II".into(), ..Default::default() };
        let page = crate::model::TitlePage { own: vec![crate::model::Episode { season: 1, episode: 1, media_key: "own:1".into(), ..Default::default() }], ..Default::default() };
        s.open = vec![crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }];
        let mut rt = rune::Runtime::new(s, crate::ui::view, size(), rune::Env::new(true, 1.0));
        frames(&mut rt, 20);
        assert!(rt.presented("rec-series").is_some());
        assert!(text(&rt, "Recording set"), "an already-set series shows its badge");
        assert!(!text(&rt, "Record new episodes"));
        rt.update(|s, _| s.rec.rules.clear());
        frames(&mut rt, 6);
        assert!(text(&rt, "Record new episodes") && text(&rt, "Starts 2 min early · Ends 5 min late"));
        // Pressing it with a remote marks the rule set, and the badge replaces the button.
        press(&mut rt, "rec-series");
        frames(&mut rt, 6);
        assert!(rt.state.rec.rules.contains("series|Blue Planet II") && text(&rt, "Recording set"));
        // The programme, team and game buttons, with their pads, in a small view of their own.
        let app = App::new(AppSpec::without_init("t", (600.0, 400.0), record_buttons_view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.rec.made_up = true;
        let mut rt = rune::Runtime::new(s, record_buttons_view, (600.0, 400.0), rune::Env::new(true, 1.0));
        frames(&mut rt, 10);
        for k in ["rec-prog", "rec-team", "rec-game"] { assert!(rt.presented(k).is_some(), "{k}"); }
        assert!(text(&rt, "Record every game") && text(&rt, "Ends 30 min late") && text(&rt, "Ends 5 min late"));
        press(&mut rt, "rec-game");
        frames(&mut rt, 6);
        assert!(rt.state.rec.rules.contains("game|p|s|100"));
    }

    #[test]
    fn done_rows_are_newest_first_before_the_sixty_shown() {
        let mut rt = runtime("", |s| {
            let mut done = Vec::new();
            for i in 0..70 {
                let title = if i == 69 { "Newest" } else if i == 68 { "Second newest" } else { "Old recording" };
                let at = if i == 69 { 10_000_000 } else if i == 68 { 9_000_000 } else { i as i64 * 1000 };
                done.push(serde_json::json!({ "id": format!("d{i:02}"), "job": format!("d{i:02}"), "title": format!("{title} {i}"), "episode": null, "at": at, "end": at + 1000, "device": "desk", "state": "whole", "why": null, "bytes": 10, "by": { "device": "desk", "name": "PC", "profile": "main" }, "parts": [] }));
            }
            let snap: crate::recordings::Snapshot = serde_json::from_value(serde_json::json!({
                "fleet": { "main": "desk", "order": [], "lowBytes": 0 }, "upcoming": [], "now": [], "done": done, "devices": [], "server": false })).unwrap();
            s.rec.came(snap, 1.0);
            s.rec.made_up = true;
            s.rec.tab = Tab::Done;
        });
        assert!(text(&rt, "Newest 69"), "the newest recording is among the sixty shown");
        assert!(text(&rt, "Second newest 68"));
        assert!(!text(&rt, "Old recording 0"), "the oldest falls past the sixty");
        let top = |words: &str| rt.elements().into_iter().find(|e| e.text.as_deref() == Some(words)).map(|e| e.rect[1]).unwrap_or(f32::MAX);
        assert!(top("Newest 69") < top("Second newest 68"), "newer recordings stand above older ones");
        assert!(rt.presented("rec-done-0").is_some());
    }

    #[test]
    fn finished_rows_say_who_stopped_kept_or_overruled_them_from_core() {
        let mut rt = runtime("", |s| {
            let done = vec![
                serde_json::json!({ "id": "d1", "job": "d1", "title": "Stopped Show", "episode": null, "at": 5_000, "end": 9_000, "device": "phone", "state": "part", "why": "stopped", "bytes": 5, "by": { "device": "phone", "name": "Alice’s phone", "profile": "pr:Alice" }, "parts": [] }),
                serde_json::json!({ "id": "d2", "job": "d2", "title": "Kept Show", "episode": null, "at": 4_000, "end": 8_000, "device": "tv", "state": "part", "why": "kept watching", "bytes": 5, "by": { "device": "tv", "name": "Living room TV", "profile": "pr:Bob" }, "parts": [] }),
                serde_json::json!({ "id": "d3", "job": "d3", "title": "Overruled Show", "episode": null, "at": 3_000, "end": 7_000, "device": "tv", "state": "whole", "why": "overruled", "bytes": 5, "by": { "device": "tv", "name": "Living room TV", "profile": "pr:Bob" }, "parts": [] }),
            ];
            let snap: crate::recordings::Snapshot = serde_json::from_value(serde_json::json!({
                "fleet": { "main": "desk", "order": [], "lowBytes": 0 }, "upcoming": [], "now": [], "done": done, "devices": [], "server": false })).unwrap();
            s.rec.came(snap, 1.0);
            s.rec.made_up = true;
            s.rec.tab = Tab::Done;
        });
        assert!(rt.state.rec.last.is_empty(), "nothing came from an action in this session");
        assert!(text(&rt, "Stopped by Alice on Alice’s phone"), "a stop on another device is named");
        assert!(text(&rt, "Stopped by Bob on Living room TV"), "kept watching is a stop too");
        assert!(text(&rt, "Overruled by Bob on Living room TV"));
    }

    #[test]
    fn a_title_page_shows_the_record_rule_note_beside_its_pill() {
        let app = App::new(AppSpec::without_init("t", size(), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.prefs.size = 100;
        s.rec.made_up = true;
        let card = crate::Card { key: "show:1".into(), tmdb: Some(1), show: true, title: "Blue Planet II".into(), ..Default::default() };
        let page = crate::model::TitlePage { own: vec![crate::model::Episode { season: 1, episode: 1, media_key: "own:1".into(), ..Default::default() }], ..Default::default() };
        s.open = vec![crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }];
        s.rec.note = Some("Nothing in the guide matches that yet".into());
        let mut rt = rune::Runtime::new(s, crate::ui::view, size(), rune::Env::new(true, 1.0));
        frames(&mut rt, 20);
        assert!(rt.presented("rec-series").is_some());
        assert!(text(&rt, "Nothing in the guide matches that yet"), "a rule that matched nothing says so by the pill");
        rt.update(|s, _| s.rec.note = Some("Couldn’t set the recording (offline)".into()));
        frames(&mut rt, 6);
        assert!(text(&rt, "Couldn’t set the recording (offline)"), "a failed rule says so by the pill");
    }

    /// Settings > Recordings: Back closes its streams view first, then leaves the page (phone) or puts the remote
    /// back on its line in the settings list (TV).
    #[test]
    fn back_leads_out_of_streams_and_from_the_recordings_page() {
        let mut rt = runtime("", |s| {
            rec::sample(s, "");
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Recordings);
        });
        press(&mut rt, "rec-open-streams");
        frames(&mut rt, 6);
        assert!(rt.state.rec.streams_open);
        rt.update(|_, tx| tx.focus("rec-streams-back", true));
        frames(&mut rt, 4);
        rt.update(|s, tx| assert!(s.settings_back(tx), "the first Back closes Streams and logins"));
        frames(&mut rt, 6);
        assert!(!rt.state.rec.streams_open && rt.state.settings_page == Some(crate::ui::settings::Page::Recordings));
        assert!(rt.presented("rec-open-streams").is_some());
        rt.update(|_, tx| tx.focus("rec-open-streams", true));
        frames(&mut rt, 4);
        if crate::ui::settings::beside() {
            if on_tv() {
                rt.update(|s, tx| assert!(s.settings_back(tx), "Back returns the remote to the page's line in the list"));
                frames(&mut rt, 6);
                assert_eq!(focused(&mut rt).as_deref(), Some("settings-to-3"));
            }
        } else {
            rt.update(|s, tx| assert!(s.settings_back(tx), "Back leaves the page for the settings list"));
            frames(&mut rt, 6);
            assert_eq!(rt.state.settings_page, None);
            rt.update(|s, tx| assert!(!s.settings_back(tx), "Back from the list leaves Settings"));
        }
    }

    /// An app runtime whose AppHandle updates land in the same state, as the real window's do.
    fn headless_runtime(fill: impl FnOnce(&mut State)) -> rune::Runtime<State> {
        let size = size();
        let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.prefs.size = 100;
        s.library = Some(crate::Library::default());
        fill(&mut s);
        let mut rt = app.with_state(s).headless_runtime(size, rune::Env::new(true, 1.0));
        frames(&mut rt, 4);
        rt
    }

    /// A clash is polled and drawn over a player opened from any page, not only the Library.
    #[test]
    fn a_clash_over_another_page_is_polled_and_drawn_while_playing() {
        let now = crate::net::wall_ms();
        let snap = serde_json::json!({
            "fleet": { "main": "desk", "order": ["desk"], "lowBytes": 0 },
            "upcoming": [{ "id": "job-clash", "title": "Blue Planet II", "channel": "BBC One", "at": now + 6 * 60_000, "from": now + 4 * 60_000, "until": now + 60 * 60_000 }],
            "now": [{ "job": "job-clash", "state": "recording", "device": "desk", "clash": { "at": now + 4 * 60_000, "watchers": [{ "device": "tv", "name": "Living room TV", "profile": "main" }] } }],
            "done": [],
            "devices": [{ "id": "desk", "name": "Jask’s PC", "kind": "desktop", "canRecord": true, "place": "Library folder", "free": 0, "main": true }],
            "server": false
        });
        crate::net::test_get("/api/recordings", Ok(snap.to_string()));
        let mut rt = headless_runtime(|s| {
            s.dest = Dest::Home;
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|none|1".into(), ..Default::default() }, vec![]);
        });
        rt.update(|s, tx| { let _ = s.poll_recordings(0.0, tx); });
        frames(&mut rt, 4);
        assert!(rt.state.rec.clash().is_some(), "poll_recordings asked core while playing on Home");
        assert!(rt.presented("rec-clash").is_some(), "the clash card is drawn over the player");
        assert!(text(&rt, "Blue Planet II"));
        assert!(rt.presented("clash-keep").is_some() && rt.presented("clash-record").is_some());
    }

    /// The website's preview has no core to record, so the Library's list and the polling are absent.
    #[test]
    fn the_website_preview_hides_the_library_recordings_section_and_polling() {
        let app = App::new(AppSpec::without_init("t", size(), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = Dest::Library;
        s.play(crate::Playing { title: "A film".into(), media_key: "movie|p|1".into(), ..Default::default() }, vec![]);
        assert!(crate::recordings::recordings_wanted(&s));
        crate::ui::settings::as_website(|| {
            assert!(!crate::recordings::recordings_wanted(&s));
            assert!(crate::ui::settings::Page::all().all(|p| p != crate::ui::settings::Page::Recordings));
            let mut rt = runtime("", |s| rec::sample(s, ""));
            assert!(rt.presented("library-recordings").is_none(), "the preview hides the Library recordings section");
            assert!(rt.presented("rec-tab-upcoming").is_none());
        });
    }

    /// The Windows small player keeps the clash card and its answers over the picture.
    #[test]
    fn the_small_player_shows_and_answers_the_clash_card() {
        if !crate::small::possible() { return; }
        let mut rt = runtime("clash", |s| s.small = true);
        assert!(rt.presented("rec-clash").is_some(), "the clash card is over the small player");
        assert!(rt.presented("clash-keep").is_some() && rt.presented("clash-record").is_some());
        press(&mut rt, "clash-record");
        frames(&mut rt, 4);
        assert!(rt.state.rec.ask.is_none() && rt.presented("rec-clash").is_none(), "the answer clears the card");
        assert!(rt.state.rec.note.is_some(), "the answer is acknowledged");
    }

    /// The Recordings list plays a finished recording and one that is still being written, through the file route core streams.
    #[test]
    fn the_recordings_list_plays_finished_and_growing_recordings() {
        let mut rt = runtime("", |s| rec::sample(s, ""));
        press(&mut rt, "rec-tab-done");
        frames(&mut rt, 6);
        press(&mut rt, "rec-done-0");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-play").is_some(), "a finished recording on this device has Play");
        press(&mut rt, "rec-play");
        frames(&mut rt, 6);
        let play = rt.state.play.as_ref().expect("the finished recording plays");
        assert_eq!(play.item.media_key, "rec|done-1");

        // A finished recording held only by another device has no Play: core's file route serves only this device's files.
        let mut rt = runtime("", |s| rec::sample(s, ""));
        press(&mut rt, "rec-tab-done");
        frames(&mut rt, 6);
        press(&mut rt, "rec-done-1");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-remove").is_none(), "a recording held only by another device has nothing local to remove");
        assert!(rt.presented("rec-play").is_none(), "no Play for a recording held by another device");

        let mut rt = runtime("", |s| { rec::sample(s, ""); s.rec.tab = Tab::Now; });
        press(&mut rt, "rec-now-0");
        frames(&mut rt, 6);
        assert!(rt.presented("rec-play").is_some(), "a recording being written here has Play");
        press(&mut rt, "rec-play");
        frames(&mut rt, 6);
        let play = rt.state.play.as_ref().expect("the growing recording plays");
        assert_eq!(play.item.media_key, "rec|job-now");
    }

    /// Back closes a warning over the player before the player stops, closes an open Library row first, and leaving Settings
    /// drops its streams view.
    #[test]
    fn back_closes_a_warning_and_a_row_before_leaving() {
        let mut rt = runtime("clash", |_| {});
        press(&mut rt, "clash-keep");
        frames(&mut rt, 6);
        assert!(rt.state.rec.ask.is_some());
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        let esc = rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() };
        rt.key(esc.clone());
        rt.key_up(esc.clone());
        frames(&mut rt, 6);
        assert!(rt.state.rec.ask.is_none(), "Back closes the clash warning");
        assert!(rt.state.play.is_some(), "and does not stop the recording answer's player");
        assert!(rt.presented("rec-clash").is_some(), "the clash card stays");

        let mut rt = runtime("", |s| rec::sample(s, ""));
        press(&mut rt, "rec-upcoming-0");
        frames(&mut rt, 6);
        assert!(rt.state.rec.open.is_some());
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        rt.key(esc.clone());
        rt.key_up(esc);
        frames(&mut rt, 6);
        assert!(rt.state.rec.open.is_none(), "Back closes the open row");

        let mut rt = runtime("", |s| {
            rec::sample(s, "");
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Recordings);
            s.rec.streams_open = true;
            s.live.refresh = f64::MAX; s.live.sport_at = f64::MAX; s.live.tv_at = f64::MAX; s.live.browse_at = f64::MAX; s.live.now_at = f64::MAX;
            s.asked.at = f64::MAX; s.server_due = f64::MAX;
        });
        rt.update(|s, tx| s.select(Dest::Live, tx));
        frames(&mut rt, 6);
        assert!(!rt.state.rec.streams_open, "leaving Settings closes its streams view");
    }

    /// Play closes the open row, and Back takes a player or a title page over the Library before an open row.
    #[test]
    fn back_leaves_the_player_and_a_title_page_before_an_open_recordings_row() {
        let mut rt = runtime("", |s| { rec::sample(s, ""); s.rec.tab = Tab::Now; });
        press(&mut rt, "rec-now-0");
        frames(&mut rt, 6);
        assert_eq!(rt.state.rec.open.as_deref(), Some("job-now"));
        press(&mut rt, "rec-play");
        frames(&mut rt, 6);
        assert!(rt.state.play.is_some());
        assert!(rt.state.rec.open.is_none(), "Play closes the row under the player");
        // A TV's first Back hides shown controls; with them hidden it leaves the player.
        rt.update(|s, _| if let Some(p) = s.play.as_mut() { p.tv_controls_hidden = true; });
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        let esc = rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() };
        rt.key(esc.clone());
        rt.key_up(esc.clone());
        frames(&mut rt, 6);
        assert!(rt.state.play.is_none(), "the first Back leaves the player");

        let mut rt = runtime("", |s| {
            rec::sample(s, "");
            s.rec.open = Some("job-2".into());
            let card = crate::Card { key: "show:1".into(), tmdb: Some(1), show: true, title: "Blue Planet II".into(), ..Default::default() };
            let page = crate::model::TitlePage { own: vec![crate::model::Episode { season: 1, episode: 1, media_key: "own:1".into(), ..Default::default() }], ..Default::default() };
            s.open = vec![crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }];
        });
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        rt.key(esc.clone());
        rt.key_up(esc);
        frames(&mut rt, 6);
        assert!(rt.state.open.is_empty(), "Back closes the title page over the Library before the row");
        assert_eq!(rt.state.rec.open.as_deref(), Some("job-2"), "the open row underneath keeps its place");
    }

    /// The clash card sits whole under the player's title bar and clear of the back button, title, clock, seek bar
    /// and controls on every layout; a long title wraps to two lines at most and ends with an ellipsis. With no player
    /// on a title page it sits below the header/back area (under the hero on TV), clear of the title and its back button.
    #[test]
    fn the_clash_card_stays_whole_below_the_title_and_clear_of_the_controls_on_every_layout() {
        let sz = layout_size();
        let (w, h) = sz;
        let long = "Blue Planet II: The Longest Episode Title That Keeps Going and Going Across Several Lines Until It Is Cut Short by the Card's Two Line Limit at the End and Still Has More Words After That";
        let mut rt = runtime_at(sz, "clash", |s| {
            if let Some(j) = s.rec.upcoming.iter_mut().find(|j| j.id == "job-clash") { j.title = long.into(); }
        });
        let (card, _) = rt.presented("rec-clash").expect("the clash card is drawn");
        assert!(inside(card, w, h), "the clash card is whole inside the window: {card:?} in {w}x{h}");
        for k in ["player-back", "player-top", "seek"] {
            let (r, _) = rt.presented(k).unwrap_or_else(|| panic!("no {k}"));
            assert!(!overlaps(card, r), "the clash card must not cover {k}: {card:?} vs {r:?}");
        }
        let title = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("clash-title")).expect("the clash title");
        assert!(title.wrap && title.truncate && title.text_cut, "a long clash title clamps to two lines with an ellipsis: truncate={} cut={}", title.truncate, title.text_cut);
        let lh = title.text_style.as_ref().map_or(20.0, |t| t.line_height);
        assert!(title.rect[3] <= 2.0 * lh + 2.5, "the title takes at most two lines: {:?} line {:?}", title.rect, lh);
        assert!(inside(title.rect, w, h) && title.rect[0] >= card[0] - 0.5 && title.rect[0] + title.rect[2] <= card[0] + card[2] + 0.5,
            "the title stays inside the card: {:?} in {card:?}", title.rect);

        // No player, on a title page: still a usable back button and a readable title, with the card whole.
        let mut rt = runtime_at(sz, "clash", |s| {
            if let Some(j) = s.rec.upcoming.iter_mut().find(|j| j.id == "job-clash") { j.title = long.into(); }
            s.play = None;
            let card = crate::Card { key: "movie:1".into(), tmdb: Some(1), title: "Solaris".into(), ..Default::default() };
            s.open = vec![crate::Open { card, page: Some(crate::model::TitlePage::default()), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }];
        });
        let (card, _) = rt.presented("rec-clash").expect("the clash card is drawn over the title page");
        assert!(inside(card, w, h), "the clash card is whole inside the window over a title page: {card:?} in {w}x{h}");
        let back_key = if on_tv() { "title-back" } else if phone_layout() { "back" } else { "header-back" };
        for k in [back_key, "desktop-header"] {
            if let Some((r, _)) = rt.presented(k) { assert!(!overlaps(card, r), "the clash card must not cover {k}: {card:?} vs {r:?}"); }
        }
        for e in rt.elements().into_iter().filter(|e| e.text.as_deref() == Some("Solaris")) {
            assert!(!overlaps(card, e.rect), "the clash card must not cover the title: {card:?} vs {:?}", e.rect);
        }
        let title = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("clash-title")).expect("the clash title over the page");
        assert!(title.wrap && title.truncate && title.text_cut, "the long clash title clamps on a title page too: truncate={} cut={}", title.truncate, title.text_cut);
        assert!(title.rect[0] >= card[0] - 0.5 && title.rect[0] + title.rect[2] <= card[0] + card[2] + 0.5,
            "the title stays inside the card over a title page: {:?} in {card:?}", title.rect);
    }

    /// On a computer the tabs and the recording rows end at the same right edge, not the tabs at the page's edge.
    #[test]
    fn the_recordings_tabs_and_rows_share_their_right_edge_on_every_layout() {
        let sz = layout_size();
        let (w, h) = sz;
        let rt = runtime_at(sz, "", |s| rec::sample(s, ""));
        let (tabs, _) = rt.presented("rec-tab-done").expect("the Done tab");
        let (row, _) = rt.presented("rec-upcoming-0-box").expect("the first recording row");
        assert!(inside(tabs, w, h) && inside(row, w, h), "tabs {tabs:?} and row {row:?} inside {w}x{h}");
        assert!((tabs[0] + tabs[2] - (row[0] + row[2])).abs() <= 1.0, "the choice and the rows share a right edge: tabs end {} rows end {}", tabs[0] + tabs[2], row[0] + row[2]);
    }

    /// A rule reply on the real POST callback path redraws its badge and note, and a failed reply redraws its error,
    /// without `made_up` doing the work synchronously on the press.
    #[test]
    fn a_rule_reply_on_the_callback_path_redraws_its_badge_and_note() {
        let _ = crate::recordings::take_record_posts();
        let card = crate::Card { key: "show:1".into(), tmdb: Some(1), show: true, title: "Blue Planet II".into(), ..Default::default() };
        let page = crate::model::TitlePage { own: vec![crate::model::Episode { season: 1, episode: 1, media_key: "own:1".into(), ..Default::default() }], ..Default::default() };
        let mut rt = headless_runtime(|s| {
            s.dest = Dest::Library;
            s.rec.made_up = false;
            s.open = vec![crate::Open { card, page: Some(page), season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }];
        });
        assert!(text(&rt, "Record new episodes"));
        assert!(!text(&rt, "Recording set") && !text(&rt, "Nothing in the guide matches that yet"));
        press(&mut rt, "rec-series");
        frames(&mut rt, 4);
        let post = crate::recordings::take_record_posts().into_iter().next().expect("the rule POST");
        assert_eq!(post.path, "/api/recordings/rule");
        let body: serde_json::Value = serde_json::from_str(&post.body).expect("a JSON rule body");
        assert_eq!((body["kind"].as_str(), body["key"].as_str()), (Some("series"), Some("Blue Planet II")));
        crate::net::test_get("/api/recordings", Ok("{}".into()));
        rt.update(|s, tx| post.answer(s, tx, Ok(serde_json::json!({ "rule": {}, "jobs": [] }))));
        frames(&mut rt, 6);
        assert!(text(&rt, "Recording set"), "the rule reply redraws the set badge");
        assert!(text(&rt, "Nothing in the guide matches that yet"), "the rule reply redraws its note");
        rt.update(|s, _| { s.rec.rules.remove("series|Blue Planet II"); s.rec.note = None; });
        frames(&mut rt, 6);
        assert!(text(&rt, "Record new episodes"));
        press(&mut rt, "rec-series");
        frames(&mut rt, 4);
        let post = crate::recordings::take_record_posts().into_iter().next().expect("the second rule POST");
        rt.update(|s, tx| post.answer(s, tx, Err("offline".into())));
        frames(&mut rt, 6);
        assert!(text(&rt, "Couldn’t set the recording (offline)"), "a failed rule reply redraws its error");
    }

    /// A stop reply on the real POST callback path redraws the stopped line, and a refusal redraws its error note.
    #[test]
    fn a_stop_reply_on_the_callback_path_redraws_its_line_and_error() {
        let _ = crate::recordings::take_record_posts();
        let snap = serde_json::json!({
            "fleet": { "main": "desk", "order": ["desk"], "lowBytes": 0 },
            "upcoming": [{ "id": "j1", "rule": "r1", "title": "Blue Planet II", "episode": null, "kind": "series", "source": "p1", "channel": "BBC One", "at": 100, "end": 200, "from": 100, "until": 300, "by": { "device": "desk", "name": "Jask’s PC", "profile": "main" }, "state": "planned", "main": true, "to": null, "sport": false, "archive": true }],
            "now": [], "done": [],
            "devices": [{ "id": "desk", "name": "Jask’s PC", "kind": "desktop", "canRecord": true, "place": "Library folder", "free": 0, "main": true }],
            "server": false
        });
        let mut rt = headless_runtime(|s| {
            s.dest = Dest::Library;
            s.rec.made_up = false;
            let snap: crate::recordings::Snapshot = serde_json::from_value(snap.clone()).unwrap();
            s.rec.came(snap, 1.0);
        });
        press(&mut rt, "rec-upcoming-0");
        frames(&mut rt, 6);
        press(&mut rt, "rec-stop");
        frames(&mut rt, 6);
        press(&mut rt, "rec-warn-confirm");
        frames(&mut rt, 4);
        let post = crate::recordings::take_record_posts().into_iter().next().expect("the stop POST");
        assert_eq!(post.path, "/api/recordings/j1/stop");
        crate::net::test_get("/api/recordings", Ok(snap.to_string()));
        let answer = serde_json::json!({ "by": { "device": "desk", "name": "Jask’s PC", "profile": "pr:Alice" } });
        rt.update(|s, tx| post.answer(s, tx, Ok(answer)));
        frames(&mut rt, 6);
        assert!(text(&rt, "Stopped by Alice on Jask’s PC"), "the stop reply redraws its line");
        press(&mut rt, "rec-stop");
        frames(&mut rt, 6);
        press(&mut rt, "rec-warn-confirm");
        frames(&mut rt, 4);
        let post = crate::recordings::take_record_posts().into_iter().next().expect("the refused stop POST");
        rt.update(|s, tx| post.answer(s, tx, Ok(serde_json::json!({ "error": "the stream is gone" }))));
        frames(&mut rt, 6);
        assert!(text(&rt, "the stream is gone"), "a refused action redraws its error note");
    }

    /// A snapshot reply on the real GET callback path redraws the Library's list.
    #[test]
    fn a_snapshot_reply_on_the_callback_path_redraws_the_library_list() {
        let snap = serde_json::json!({
            "fleet": { "main": "desk", "order": ["desk"], "lowBytes": 0 },
            "upcoming": [{ "id": "j1", "rule": "r1", "title": "Blue Planet II", "episode": null, "kind": "series", "source": "p1", "channel": "BBC One", "at": 100, "end": 200, "from": 100, "until": 300, "by": { "device": "desk", "name": "Jask’s PC", "profile": "main" }, "state": "planned", "main": true, "to": null, "sport": false, "archive": true }],
            "now": [], "done": [],
            "devices": [{ "id": "desk", "name": "Jask’s PC", "kind": "desktop", "canRecord": true, "place": "Library folder", "free": 0, "main": true }],
            "server": false
        });
        crate::net::test_get("/api/recordings", Ok(snap.to_string()));
        let mut rt = headless_runtime(|s| {
            s.dest = Dest::Library;
            s.rec.made_up = false;
        });
        assert!(text(&rt, "Nothing scheduled"));
        rt.update(|s, _| s.load_recordings());
        frames(&mut rt, 6);
        assert!(rt.presented("rec-upcoming-0").is_some(), "the snapshot reply redraws the Library's list");
        assert!(text(&rt, "Blue Planet II"));
    }

    /// A logins reply on the real GET callback path redraws the streams view instead of leaving it loading.
    #[test]
    fn a_logins_reply_on_the_callback_path_redraws_the_streams_view() {
        let logins = serde_json::json!({ "logins": [{ "playlist": "p1", "name": "Home Xtream", "allowed": 1, "counted": 0, "fresh": true, "uses": [], "due": [] }] });
        crate::net::test_get("/api/recordings/logins", Ok(logins.to_string()));
        let mut rt = headless_runtime(|s| {
            s.dest = Dest::Settings;
            s.settings_page = Some(crate::ui::settings::Page::Recordings);
            s.rec.streams_open = true;
        });
        assert!(text(&rt, "Loading streams and logins…"));
        rt.update(|s, _| s.load_logins());
        frames(&mut rt, 6);
        assert!(text(&rt, "Home Xtream") && text(&rt, "1 allowed"), "the logins reply redraws the streams view");
        assert!(!text(&rt, "Loading streams and logins…"));
    }

}
