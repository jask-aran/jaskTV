//! What someone asked to be told about, and how a phone tells them. The reminders are the profile's and core keeps them
//! (rust/core/src/reminders.rs), so they are the same on every device that is on it; every device shows them in the app
//! while it's open, and a phone as notifications with the app closed too (android/src/Notices.kt), as does a Windows PC (telling.rs).
//!
//! A tapped notification, or an entry of the taskbar's list (jump.rs), comes back as a link, `jasktv://open/<page>`: it opens that page, and never starts anything.
use crate::prefs::Reminder;
use crate::{net, ui, Card, Dest, State, Tx};
use serde::Deserialize;
use serde_json::json;

/// The reminders of the profile this device is on.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Asked {
    pub reminders: Vec<Reminder>,
    pub teams: Vec<String>,
    /// When core is asked again: another device may have changed them.
    #[serde(skip)]
    pub at: f64,
    /// Counts the changes made here, so that an answer from before one doesn't take it back.
    #[serde(skip)]
    pub change: u64,
}

const AGAIN: f64 = 300.0;

pub(crate) fn asked(p: &crate::prefs::Prefs) -> Asked { Asked { reminders: p.reminders.clone(), teams: p.remind_teams.clone(), ..Default::default() } }

/// Whether this device tells people things with the app closed: an Android phone, or a Windows PC (telling.rs). A phone
/// layout drawn on another platform tells nothing, though tests run both layouts on a computer.
pub(crate) fn tells() -> bool { tells_here(cfg!(target_os = "android"), cfg!(windows), phone(), ui::desktop_layout(), cfg!(test)) }

fn tells_here(android: bool, windows: bool, phone: bool, desktop_layout: bool, test: bool) -> bool {
    ((android || test) && phone) || ((windows || test) && desktop_layout)
}

/// Whether this is a PC that goes on by the clock when the app is closed.
fn computer() -> bool { cfg!(any(windows, test)) && ui::desktop_layout() }

/// Whether this is a phone.
pub(crate) fn phone() -> bool {
    #[cfg(target_os = "android")]
    return !crate::android::television();
    #[cfg(not(target_os = "android"))]
    ui::phone_layout()
}

/// Whether Android, or Windows, lets the app show any.
pub(crate) fn allowed() -> bool {
    #[cfg(target_os = "android")]
    return crate::android::may_notify();
    #[cfg(windows)]
    return crate::tray::may_notify();
    #[cfg(not(any(target_os = "android", windows)))]
    true
}

/// Whether the app is what the person is looking at. A film's little window isn't.
#[cfg(linked)]
pub(crate) fn in_front() -> bool {
    #[cfg(target_os = "android")]
    return crate::android::in_front();
    #[cfg(not(target_os = "android"))]
    true
}

/// Whether this phone may be asked to type for a TV with a notification, while its app isn't in front.
#[cfg(linked)]
pub(crate) fn typing_allowed(s: &State) -> bool { s.prefs.notify.typing && allowed() }

/// The app was opened with a TV's question up: it has a popup for it.
#[cfg(linked)]
pub(crate) fn typing_seen() { tell("typing", String::new()); }

/// Settings shows whether they're allowed: on Windows it's asked again, as someone may just have changed it there.
pub(crate) fn look_again(s: &State) {
    #[cfg(windows)]
    crate::tray::ask_whether_allowed(&s.handle);
    #[cfg(not(windows))]
    let _ = s;
}

/// What the phone's own side is to do (Notices.kt `hear`).
fn tell(what: &'static str, text: String) {
    #[cfg(target_os = "android")]
    crate::android::notice(what, text);
    #[cfg(not(target_os = "android"))]
    let _ = (what, text);
}

/// Where a reminder is told, under its bell. `programme`: one, rather than a game.
pub(crate) fn told_where(s: &State, programme: bool) -> &'static str {
    let on = if programme { s.prefs.notify.programmes } else { s.prefs.notify.games };
    if phone() { return if on && allowed() { "on this phone, even with zedTV closed" } else { "while zedTV is open" } }
    // Closed, a PC goes on by the clock unless that was turned off.
    if computer() && on && allowed() && s.prefs.stay { return if s.in_account() { "here and on your phone, even with zedTV closed" } else { "here, even with zedTV closed" } }
    if s.in_account() { "here while zedTV is open, and on your phone" } else { "while zedTV is open" }
}

impl State {
    pub(crate) fn load_reminders(&mut self) {
        self.asked.at = self.clock + AGAIN;
        let change = self.asked.change;
        // What this device kept by itself becomes the profile's, once.
        let old = json!({ "reminders": self.prefs.reminders, "teams": self.prefs.remind_teams });
        if self.prefs.reminders.is_empty() && self.prefs.remind_teams.is_empty() {
            net::get(&self.handle, "/api/reminders", move |s: &mut State, r: Result<Asked, String>, tx| if let Ok(a) = r { s.take_reminders(a, change, tx); });
        } else {
            net::post_then(&self.handle, "/api/reminders", json!({ "adopt": old }).to_string(), move |s: &mut State, r, tx| {
                let Some(a) = r.ok().filter(|v| v["teams"].is_array()).and_then(|v| serde_json::from_value(v).ok()) else { return };
                s.prefs.reminders.clear();
                s.prefs.remind_teams.clear();
                s.prefs.save();
                s.take_reminders(a, change, tx);
            });
        }
    }

    fn take_reminders(&mut self, a: Asked, change: u64, tx: &mut Tx) {
        if self.asked.change != change { return; }
        // A team followed on another device: its games are asked for now.
        if a.teams != self.asked.teams { self.live.reread_sport(); }
        let same = a.reminders == self.asked.reminders && a.teams == self.asked.teams;
        self.asked = Asked { at: self.clock + AGAIN, change, ..a };
        if !same { tx.instant(); }
    }

    /// Another profile: the last one's are gone from here at once.
    pub(crate) fn forget_reminders(&mut self) {
        self.asked = Asked { change: self.asked.change + 1, ..Default::default() };
        self.load_reminders();
    }

    fn send_reminder(&mut self, body: serde_json::Value, on: bool) {
        self.asked.change += 1;
        let change = self.asked.change;
        if on && phone() { tell("ask", String::new()); }
        net::post_then(&self.handle, "/api/reminders", body.to_string(), move |s: &mut State, r, tx| {
            if let Some(a) = r.ok().filter(|v| v["teams"].is_array()).and_then(|v| serde_json::from_value(v).ok()) { s.take_reminders(a, change, tx); }
        });
    }

    pub(crate) fn reminded(&self, id: &str) -> bool { self.asked.reminders.iter().any(|r| r.id == id) }

    pub(crate) fn toggle_reminder(&mut self, r: Reminder) {
        crate::haptics::switched(!self.reminded(&r.id));
        if self.reminded(&r.id) {
            self.asked.reminders.retain(|x| x.id != r.id);
            self.send_reminder(json!({ "unset": r.id }), false);
        } else {
            self.asked.reminders.push(r.clone());
            self.send_reminder(json!({ "set": r }), true);
        }
    }

    pub(crate) fn toggle_team_reminder(&mut self, team: String) {
        let on = !self.asked.teams.contains(&team);
        crate::haptics::switched(on);
        if on { self.asked.teams.push(team.clone()); self.live.reread_sport(); } else { self.asked.teams.retain(|t| *t != team); }
        self.send_reminder(json!({ "team": team, "on": on }), on);
    }

    /// Turns a kind of notification on or off on this device.
    pub(crate) fn set_notify(&mut self, change: impl FnOnce(&mut crate::prefs::Notify), tx: &mut Tx) {
        let mut n = self.prefs.notify;
        change(&mut n);
        let more = [(n.games, self.prefs.notify.games), (n.programmes, self.prefs.notify.programmes), (n.episodes, self.prefs.notify.episodes),
            (n.downloads, self.prefs.notify.downloads), (n.typing, self.prefs.notify.typing)].iter().any(|(new, old)| *new && !old);
        self.set_prefs(|p| p.notify = n, tx);
        apply(n);
        if more { tell("ask", String::new()); }
    }

    /// The page a tapped notification is about, or one of the icon's (app_icon.rs). False when the link isn't one of ours.
    pub(crate) fn open_notice(&mut self, url: &str, tx: &mut Tx) -> bool {
        let Some(page) = url.strip_prefix("jasktv://open/") else { return false };
        let parts: Vec<String> = page.split('/').map(plain).collect();
        let at = |n: usize| parts.get(n).map_or("", String::as_str);
        // These come over whatever is there.
        let over = matches!(at(0), "type" | "remote");
        // Nothing is set up yet, so its page would be empty: the first page stays.
        if !over && self.welcome_shown() { return true; }
        self.show_sign_in = false;
        if !over {
            // It would be behind the player. The film keeps its place.
            if self.play.is_some() { self.stop(tx); }
            (self.account_open, self.downloads_open, self.menu) = (false, false, None);
            #[cfg(linked)]
            crate::devices::close(self);
        }
        match at(0) {
            "game" if !at(1).is_empty() => {
                self.select(Dest::Live, tx);
                self.live_view(ui::live::View::Game(at(1).to_string()), tx);
            }
            // The channel's streams to choose from: nothing plays until one is.
            "channel" => {
                self.select(Dest::Live, tx);
                self.live_view(ui::live::View::Tv, tx);
                if !at(1).is_empty() { self.choose_stream(ui::live::Offer::of_stream(at(1), at(2)), tx); }
            }
            kind @ ("show" | "movie") => if let Some(id) = at(1).parse().ok().filter(|id| *id > 0) {
                self.open_card(Card { key: format!("{kind}:{id}"), title: at(2).to_string(), tmdb: Some(id), show: kind == "show", ..Default::default() }, tx);
            },
            kind @ ("mine-show" | "mine-movie") if !at(1).is_empty() => {
                self.open_card(Card { key: at(1).to_string(), title: at(2).to_string(), show: kind == "mine-show", mine: true, ..Default::default() }, tx);
            }
            "live" => self.select(Dest::Live, tx),
            // From outside the app it looks through everything, whichever page it is over.
            "search" => {
                self.begin_search();
                self.search_scope = 0;
                tx.focus_when_shown("search", true);
            }
            #[cfg(linked)]
            "type" => crate::devices::type_for(self, at(1), tx),
            #[cfg(linked)]
            "remote" => crate::devices::remote_for_tv(self),
            "library" => self.select(Dest::Library, tx),
            // The list as it is, over the Library.
            "downloads" => {
                self.select(Dest::Library, tx);
                if !self.downloads_open { self.toggle_downloads(); }
            }
            _ => self.select(Dest::Home, tx),
        }
        true
    }
}

/// A part of a link as it was before `enc`.
fn plain(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten() {
            Some(c) => { out.push(c); i += 3; }
            None => { out.push(b[i]); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Tells core and the phone's own side which kinds are on. Only a phone and a Windows PC have any.
pub(crate) fn apply(n: crate::prefs::Notify) {
    #[cfg(target_os = "android")]
    if phone() {
        want(n);
        for (is, on) in [(&TYPING, n.typing), (&DOWNLOADS, n.downloads)] { is.store(on, std::sync::atomic::Ordering::Relaxed); }
        if !n.typing { tell("typing", String::new()); }
        if !n.downloads { tell("saving", String::new()); }
    }
    #[cfg(windows)]
    want(n);
    #[cfg(not(any(target_os = "android", windows)))]
    let _ = n;
}

#[cfg(any(target_os = "android", windows))]
fn want(n: crate::prefs::Notify) {
    jasktv_core::notices::want(jasktv_core::notices::Wants { games: n.games, programmes: n.programmes, episodes: n.episodes });
}

/// Before core starts, on a phone: has core say what there is to tell. A Fire TV never asks, so none of it runs there.
#[cfg(target_os = "android")]
pub(crate) fn listen(n: crate::prefs::Notify) {
    if !phone() { return; }
    use std::sync::atomic::Ordering::Relaxed;
    jasktv_core::notices::on_plan(|| tell("plan", String::new()));
    jasktv_core::typing::on_typing(|tv| {
        // With the app in front its popup asks, and answers (devices/typing.rs `asked`).
        let Some(t) = tv.filter(|_| !in_front()) else { return tell("typing", String::new()) };
        if !TYPING.load(Relaxed) || !allowed() { return crate::devices::answer_from(&t.device, &t.ask, "cant"); }
        // What is in the box already may be private: the notification has only what it's for.
        tell("typing", json!({ "name": t.name, "label": t.label, "device": t.device, "field": t.field, "secure": t.secure, "open": format!("type/{}", crate::enc(&t.device)) }).to_string());
        crate::devices::answer_from(&t.device, &t.ask, "asked");
    });
    jasktv_core::on_saving(|now, ended| {
        if !DOWNLOADS.load(Relaxed) { return; }
        if let Some(e) = ended { tell("saved", ended_words(&e).to_string()); }
        use jasktv_core::Saving;
        tell("saving", match now {
            Saving::Running { title, percent, more } => json!({ "title": title, "percent": percent, "more": more }).to_string(),
            Saving::Waiting { title, more } => json!({ "title": title, "waits": true, "more": more }).to_string(),
            Saving::Nothing => String::new(),
        });
    });
    apply(n);
}

#[cfg(target_os = "android")]
static TYPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "android")]
static DOWNLOADS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A download that ended, as its notification says it: tapped, its title's page.
#[cfg(target_os = "android")]
fn ended_words(e: &jasktv_core::Saved) -> serde_json::Value {
    let open = e.tmdb.map_or("library".to_string(), |id| format!("{}/{id}/{}", if e.show { "show" } else { "movie" }, crate::enc(&e.name)));
    json!({ "id": e.id, "title": e.title, "done": e.done, "open": open })
}

/// For the buttons of the Notifications page: Android's question again, or its own page when it won't ask any more.
pub(crate) fn allow() {
    #[cfg(windows)]
    crate::tray::notification_settings();
    #[cfg(not(windows))]
    tell("allow", String::new())
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;

#[cfg(test)]
mod tells_tests {
    use super::tells_here;

    #[test]
    fn only_an_android_phone_or_a_windows_pc_tells_people_things() {
        assert!(tells_here(true, false, true, false, false), "an Android phone");
        assert!(!tells_here(true, false, false, false, false), "an Android TV");
        assert!(tells_here(false, true, false, true, false), "a Windows PC");
        assert!(!tells_here(false, true, true, false, false), "a phone preview on a Windows PC");
        assert!(!tells_here(false, false, true, false, false), "a phone preview on the website or a Mac or Linux computer");
        assert!(tells_here(false, false, true, false, true), "tests run the phone layout on a computer");
        assert!(tells_here(false, false, false, true, true), "tests run the computer layout on a computer");
    }
}
