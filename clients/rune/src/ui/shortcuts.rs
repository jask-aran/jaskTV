//! The keyboard on a computer: one table of shortcuts, which the keys are read from ([`press`]), the list of them is drawn
//! from (`list.rs`) and the words on the buttons take their keys from ([`hint`]).
//!
//! A phone and a TV only take what is marked [`Shortcut::everywhere`]; a TV's remote is `on_key_inner` (lib.rs), which also
//! has what isn't a shortcut here.

mod list;
mod trail;
// They play without an engine, on the machine they're built on.
#[cfg(all(test, not(engine)))]
pub(super) mod tests;

use std::sync::LazyLock;

use rune::{Chord, ChordKey, ChordMod, Keybind};
use rune::{Key, KeyEvent, TextEdit};

use super::*;
use crate::{Dest, Play, PlayerMenu, State, TvContextAction, TvFocusContext};

pub(crate) use list::sheet;
pub(crate) use trail::leaving;

/// What a shortcut does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Do {
    Page(Dest), Search, Back, Forward, Resume, Guide, Devices, Downloads, Account, List,
    Arrows, Open, Play, Watchlist, Sources, Options, Results, Close,
    Pause, Seek(i64), Tenth, Volume(i8), Mute, FullScreen, Small, Subtitles, Tracks, Timing, Letters, Speed(i8), Next, Skip, Episodes, Copies, Fill, Info,
    OnNow, Streams, GoLive, Leave, Out,
}

/// Where the keyboard is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Any page, with nothing open over it.
    Page,
    /// The search box.
    Search,
    /// A film, an episode or a past programme.
    Film,
    /// Live TV.
    Live,
    /// Another text field.
    Field,
    /// Something that has the keys to itself: a menu, a sheet, the sign-in page.
    Panel,
}

pub(crate) struct Shortcut {
    pub does: Do,
    /// What it's called: the words on its button, where it has one.
    pub name: &'static str,
    /// As `Keybind` reads them; the first is the one shown on buttons.
    keys: &'static str,
    /// What the list shows for keys that go together ("0 – 9"); else each of them.
    shown: &'static str,
    pub holds: &'static [Place],
    /// On a phone's and a TV's keyboard too.
    everywhere: bool,
    /// Does it again while the key is held.
    repeats: bool,
}

const fn on(holds: &'static [Place], does: Do, name: &'static str, keys: &'static str) -> Shortcut {
    Shortcut { does, name, keys, shown: "", holds, everywhere: false, repeats: false }
}
impl Shortcut {
    const fn everywhere(self) -> Self { Self { everywhere: true, ..self } }
    const fn held(self) -> Self { Self { repeats: true, ..self } }
    const fn shown(self, shown: &'static str) -> Self { Self { shown, ..self } }
}

/// The list's words in the active language, looked up from the English text in [`GROUPS`].
pub(super) fn word(name: &'static str) -> &'static str {
    crate::i18n::text(crate::i18n::Key::named(crate::i18n::KEYS, name))
}

const PAGE: &[Place] = &[Place::Page];
const FILM: &[Place] = &[Place::Film];
const LIVE: &[Place] = &[Place::Live];
const PLAYER: &[Place] = &[Place::Film, Place::Live];
const ANYWHERE: &[Place] = &[Place::Page, Place::Film, Place::Live];

/// Every shortcut, as the list groups them.
pub(crate) static GROUPS: [(&str, &[Shortcut]); 3] = [
    ("Going places", &[
        on(PAGE, Do::Page(Dest::Home), "Home", "mod+1").everywhere(),
        on(PAGE, Do::Page(Dest::Movies), "Movies", "mod+2").everywhere(),
        on(PAGE, Do::Page(Dest::Shows), "Shows", "mod+3").everywhere(),
        on(PAGE, Do::Page(Dest::Live), "Live TV", "mod+4").everywhere(),
        on(PAGE, Do::Page(Dest::Library), "Library", "mod+5").everywhere(),
        on(PAGE, Do::Page(Dest::Settings), "Settings", "mod+,").everywhere(),
        on(PAGE, Do::Search, "Search", "mod+f").everywhere(),
        on(PAGE, Do::Search, "Search", "/"),
        on(PAGE, Do::Guide, "Live TV’s Guide", "g"),
        on(PAGE, Do::Resume, "Resume what you watched last", "mod+r"),
        // D is the More sheet's row key; Ctrl+D still opens devices everywhere.
        on(ANYWHERE, Do::Devices, "Devices", "d, mod+d"),
        on(PAGE, Do::Downloads, "Downloads", "mod+j"),
        on(PAGE, Do::Account, "Profiles and account", "mod+p"),
        on(PAGE, Do::Back, "Back", "alt+left, browserback"),
        on(PAGE, Do::Forward, "Forward", "alt+right, browserforward"),
        on(ANYWHERE, Do::List, "Keyboard shortcuts", "mod+/, ?, f1"),
    ]),
    ("On a page", &[
        on(PAGE, Do::Arrows, "Move between posters and rows", "up, down, left, right").held().shown("↑ ↓ ← →"),
        on(PAGE, Do::Open, "Open", "enter").held(),
        on(PAGE, Do::Play, "Play or resume", "p"),
        on(PAGE, Do::Watchlist, "Watchlist", "w"),
        on(PAGE, Do::Sources, "Sources", "s"),
        on(PAGE, Do::Options, "Its menu", "o, contextmenu, shift+f10"),
        on(&[Place::Search], Do::Results, "From the search box to what it found", "enter, down"),
        on(&[Place::Page, Place::Search], Do::Close, "Close, or back", "escape"),
    ]),
    ("Playing", &[
        on(PLAYER, Do::Pause, "Play or pause", "space, k"),
        on(PLAYER, Do::Seek(-10), "Back 10 s", "left, j").held(),
        on(PLAYER, Do::Seek(10), "Forward 10 s", "right, l").held(),
        on(PLAYER, Do::Seek(-60), "Back a minute", "mod+left").held(),
        on(PLAYER, Do::Seek(60), "Forward a minute", "mod+right").held(),
        on(FILM, Do::Tenth, "To the start, 10%, … 90%", "0, 1, 2, 3, 4, 5, 6, 7, 8, 9, home").shown("0 – 9"),
        on(PLAYER, Do::Volume(1), "Louder", "up").held(),
        on(PLAYER, Do::Volume(-1), "Quieter", "down").held(),
        on(PLAYER, Do::Mute, "Mute", "m"),
        on(PLAYER, Do::FullScreen, "Fullscreen", "f, f11"),
        on(PLAYER, Do::Small, "Small player, or back to full", "p"),
        on(PLAYER, Do::Fill, "Fill or Fit", "z"),
        on(FILM, Do::Subtitles, "Subtitles on or off", "c"),
        on(PLAYER, Do::Tracks, "Audio & subtitles", "a"),
        on(PLAYER, Do::Timing, "Subtitles earlier or later", "g, h").held(),
        on(PLAYER, Do::Letters, "Subtitles smaller or larger", "shift+g, shift+h"),
        on(FILM, Do::Speed(1), "Faster", "], >"),
        on(FILM, Do::Speed(-1), "Slower", "[, <"),
        on(FILM, Do::Skip, "Skip intro or credits", "enter"),
        on(FILM, Do::Next, "Next episode", "n, shift+n"),
        on(FILM, Do::Episodes, "Episodes", "e"),
        on(FILM, Do::Copies, "Sources", "s"),
        on(LIVE, Do::OnNow, "On now", "c, pageup, pagedown"),
        on(LIVE, Do::Streams, "Streams", "s"),
        on(LIVE, Do::GoLive, "Back to live", "end"),
        on(PLAYER, Do::Info, "Stream info", "i, f8"),
        on(PLAYER, Do::Out, "Back", "alt+left, browserback"),
        on(PLAYER, Do::Leave, "Leave Fullscreen, then the player", "escape"),
    ]),
];

/// Shortcuts that act on a player engine's picture.
fn engine_only(what: Do) -> bool { matches!(what, Do::Subtitles | Do::Tracks | Do::Timing | Do::Letters | Do::Speed(_) | Do::Info) }

/// Whether the engine-only shortcuts belong on this build: one with a player engine, or the tests' stand-in, and not the
/// website.
pub(crate) fn engine_shortcuts_shown(engine: bool, test: bool, website: bool) -> bool { (engine || test) && !website }

/// Whether a shortcut can do anything here: a native build without an engine and the website leave out the engine-only
/// ones.
fn usable(k: &Shortcut) -> bool { !engine_only(k.does) || engine_shortcuts_shown(cfg!(engine), cfg!(test), settings::website()) }

/// The table with its keys read, once. An app that works with no other devices has no list of them, only Windows has the
/// small player, and a native build without a player engine has no engine-only shortcuts.
static TABLE: LazyLock<Vec<(&'static Shortcut, Keybind)>> = LazyLock::new(|| {
    GROUPS.iter().flat_map(|(_, all)| all.iter())
        .filter(|k| (cfg!(linked) || k.does != Do::Devices) && (cfg!(any(windows, test)) || k.does != Do::Small) && (!engine_only(k.does) || cfg!(any(engine, test))))
        .map(|k| (k, Keybind::new(k.keys))).collect()
});

/// How keys are written here: a Mac's window has its signs, whatever it runs on.
fn written() -> rune::KeyPlatform { if mac() { rune::KeyPlatform::Mac } else { rune::KeyPlatform::Windows } }

/// The key on a button for `what`: the first of them.
pub(crate) fn key_of(what: Do) -> String {
    TABLE.iter().filter(|(k, _)| usable(k)).find(|(k, _)| k.does == what).and_then(|(_, keys)| keys.chords().first().map(label_of)).unwrap_or_default()
}

fn label_of(chord: &Chord) -> String { chord.label_on(written()) }

/// Every way to press it, as the list shows them.
fn keys_shown(k: &Shortcut) -> Vec<String> {
    if !k.shown.is_empty() { return vec![k.shown.to_string()]; }
    TABLE.iter().filter(|(x, _)| std::ptr::eq(*x, k) && usable(x)).flat_map(|(_, keys)| keys.chords()).map(label_of).collect()
}

/// A button's words with its key after them. A phone and a TV have the words alone.
pub(crate) fn hint(words: &str, what: Do) -> String {
    if desktop_layout() { format!("{words} ({})", key_of(what)) } else { words.to_string() }
}

/// What the shortcuts keep between two presses.
#[derive(Default)]
pub(crate) struct Keys {
    /// The list of them is open.
    pub list: bool,
    /// The card the pointer or the keyboard was on last, while it still is.
    pub lit: Option<std::rc::Rc<crate::Card>>,
    trail: trail::Trail,
    /// The title just opened is to play once its page is there: its card's key, and until when that's still wanted.
    play: Option<(String, f64)>,
    /// To the first thing found, once it is.
    results: bool,
    /// The subtitles last turned off, and of what.
    subtitle: Option<(String, i32)>,
    /// An arrow was sent on after the card under the pointer took the keyboard.
    sent_on: bool,
}

/// Whether it types something in a text field, or moves about in one.
fn types(chord: &Chord) -> bool {
    !matches!(chord.key(), ChordKey::Function(_) | ChordKey::ContextMenu | ChordKey::BrowserBack | ChordKey::BrowserForward)
        && !chord.has(ChordMod::Primary) && !chord.has(ChordMod::Alt)
}

fn place(s: &State, tx: &Tx) -> Place {
    if s.keys.list { return Place::Panel; }
    #[cfg(linked)]
    if s.devices.covers() { return Place::Panel; }
    if let Some(p) = &s.play {
        return if s.player_sources || s.player_episodes || p.panels_open() { Place::Panel } else if p.is_live() { Place::Live } else { Place::Film };
    }
    let over = s.show_sign_in || s.welcome_shown() || s.open.last().is_some_and(|o| o.sources.is_some()) || s.show_sources_open || s.show_season_download_open
        || s.downloads_open || s.syncing_open || s.account_open || s.files_open() || s.menu.is_some() || s.tv_context.is_some() || s.tv_typing()
        || s.pin_entry.is_some() || s.asking() || s.taken.is_some() || live::list_open(s);
    if over { Place::Panel }
        else if tx.focused() == Some("search") { Place::Search }
        else if tx.text_focused() { Place::Field }
        else { Place::Page }
}

/// What it opens is open: the same keys close it.
fn showing(s: &State, what: Do) -> bool {
    let play = s.play.as_ref();
    match what {
        Do::List => s.keys.list,
        #[cfg(linked)]
        Do::Devices => s.devices.open,
        Do::Downloads => s.downloads_open,
        Do::Account => s.account_open,
        Do::Episodes => s.player_episodes,
        Do::Copies => s.player_sources,
        Do::Tracks => play.is_some_and(|p| matches!(p.player_menu, Some(PlayerMenu::Tracks | PlayerMenu::Subtitles | PlayerMenu::FindSubtitles))),
        // They go on being set with their panel open.
        Do::Timing | Do::Letters => play.is_some_and(|p| p.player_menu == Some(PlayerMenu::Subtitles)),
        Do::Info => play.is_some_and(Play::stats_open_active),
        Do::OnNow => play.is_some_and(|p| p.streams_open) && live::on_now_open(s),
        Do::Streams => play.is_some_and(|p| p.streams_open) && !live::on_now_open(s),
        _ => false,
    }
}

/// The More sheet alone is the open panel, not the list of shortcuts or another device's screen over it.
fn more_sheet_open(s: &State) -> bool {
    #[cfg(linked)]
    if s.devices.covers() { return false; }
    !s.keys.list && s.play.as_ref().is_some_and(|p| p.player_more && p.player_menu.is_none() && !p.stats_open_active() && !p.streams_open && !s.player_sources && !s.player_episodes)
}

/// Whether `what` is a row of the open More sheet, so its key can do what the row does from there.
fn more_sheet_key(s: &State, what: Do) -> bool {
    let Some(p) = s.play.as_ref().filter(|p| p.player_more) else { return false };
    let live = p.is_live();
    match what {
        Do::OnNow => live,
        Do::Streams => live && s.can_choose_stream(),
        Do::Tracks => {
            #[cfg(engine)]
            { video(p).is_some_and(|v| !live || v.tracks().iter().any(|t| t.kind == 2 && t.readable)) }
            #[cfg(not(engine))]
            { false }
        }
        Do::Copies => !live && p.item.tmdb.is_some(),
        Do::Episodes => !live && p.item.tmdb.is_some() && p.item.show,
        Do::Next => !p.queue.is_empty(),
        Do::Devices => {
            #[cfg(linked)]
            { crate::devices::linked() }
            #[cfg(not(linked))]
            { false }
        }
        Do::FullScreen => cfg!(not(target_os = "android")),
        Do::Small => cfg!(not(target_os = "android")) && crate::small::possible(),
        Do::Mute => true,
        _ => false,
    }
}

/// A key going down, before anything else has it. None: it isn't a shortcut here, or only what comes after can do it.
pub(crate) fn press(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let desktop = desktop_layout();
    // Whatever was waited for, something else is wanted now.
    (s.keys.play, s.keys.results) = (None, false);
    let place = if desktop { place(s, tx) } else { Place::Page };
    let more = place == Place::Panel && more_sheet_open(s);
    let found = TABLE.iter().filter(|(k, _)| usable(k)).find_map(|(k, keys)| {
        let holds = |chord: &Chord| match place {
            _ if !desktop => k.everywhere,
            Place::Panel => (showing(s, k.does) || more && more_sheet_key(s, k.does)) && !(types(chord) && tx.text_focused()),
            Place::Search | Place::Field => k.holds.contains(&place) || k.holds.contains(&Place::Page) && !types(chord),
            _ => k.holds.contains(&place),
        };
        keys.chords().iter().position(|c| c.matches_tx(ev, tx) && holds(c)).map(|nth| (*k, nth))
    });
    // The list closes by Escape as Rune's modals do; what comes after would stop the film under it.
    let Some((k, nth)) = found else { return s.keys.list.then_some(false) };
    // Held down, it's done once; the rest of the presses are no one else's either.
    if tx.key_repeat() && !k.repeats { return desktop.then_some(true); }
    let done = if place == Place::Panel && !matches!(k.does, Do::Timing | Do::Letters) {
        if more && more_sheet_key(s, k.does) {
            // Do the row's work, closing the sheet as the row does (Mute leaves it open).
            if k.does != Do::Mute {
                if let Some(p) = &mut s.play { p.close_panels(); }
            }
            act(s, k.does, nth, ev, tx)
        } else { close(s, k.does, tx); Some(true) }
    } else { act(s, k.does, nth, ev, tx) };
    if done == Some(true) && desktop {
        let clock = s.clock;
        if let Some(p) = &mut s.play { p.shown_until = clock + 3.0; } else { s.title_entry_touched = true; s.stir(tx); }
    }
    done
}

fn close(s: &mut State, what: Do, tx: &mut Tx) {
    match what {
        Do::List => s.keys.list = false,
        #[cfg(linked)]
        Do::Devices => crate::devices::close(s),
        Do::Downloads => s.toggle_downloads(),
        Do::Account => { s.account_open = false; s.profile_edit = None; }
        Do::Episodes | Do::Copies => s.dismiss_sources(),
        Do::OnNow | Do::Streams => { tx.send_key(Key::Escape.into()); }
        _ => if let Some(p) = &mut s.play { p.close_panels(); }
    }
    tx.instant();
}

pub(super) fn act(s: &mut State, what: Do, nth: usize, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let clock = s.clock;
    // The small player has no room for any of these: they open in the full window.
    if s.small && matches!(what, Do::List | Do::Devices | Do::Tracks | Do::Info | Do::Episodes | Do::Copies | Do::OnNow | Do::Streams) { s.set_small(false, tx); }
    match what {
        Do::Page(d) => {
            s.select(d, tx);
            // The arrows begin on the page, not on its line in the sidebar.
            if desktop_layout() { tx.blur(); }
        }
        Do::Search => if on_tv() { s.open_tv_search(tx) } else { s.begin_search(); tx.focus_when_shown("search", true); },
        Do::Back => go_back(s, tx),
        Do::Forward => trail::forward(s, tx),
        Do::Resume => if let Some(w) = s.watching.iter().max_by_key(|w| w.updated_at).cloned() { s.resume_watching(w, tx); },
        Do::Guide => s.open_live_guide(tx),
        Do::Devices => {
            #[cfg(linked)]
            if crate::devices::linked() { crate::devices::show(s, None); s.devices.over_button = s.play.is_some(); }
        }
        Do::Downloads => s.toggle_downloads(),
        Do::Account => { s.account_open = true; s.profile_edit = None; s.load_account_devices(); s.load_profiles(); tx.instant(); }
        Do::List => { s.keys.list = true; tx.instant(); }
        Do::Arrows => return arrows(s, ev, tx),
        Do::Open => {
            if tx.focused().is_some() { return None; }
            let card = lit(s, tx).and_then(|c| c.actions.iter().find_map(|a| if let TvContextAction::OpenTitle(card) = a { Some(card.clone()) } else { None }))?;
            if !tx.key_repeat() { s.open_card((*card).clone(), tx); }
        }
        Do::Play => play(s, tx),
        Do::Watchlist => {
            let lit = lit(s, tx).and_then(|c| c.actions.iter().find_map(|a| if let TvContextAction::ToggleWatchlist(card) = a { Some((**card).clone()) } else { None }));
            if let Some(card) = lit.or_else(|| Some(title(s)?.card.clone())) { s.toggle_watchlist(card); }
        }
        Do::Sources => {
            let lit = lit(s, tx).and_then(|c| c.actions.iter().find(|a| matches!(a, TvContextAction::OpenSources { .. } | TvContextAction::TitleEpisodeSources { .. } | TvContextAction::LiveStreams(_))).cloned());
            if let Some(a) = lit { s.activate_tv_context(a, tx); } else { title_sources(s); }
        }
        Do::Options => {
            s.tv_focus_ctx = Some(lit(s, tx)?);
            if !s.open_tv_context_menu() { return None; }
            tx.instant();
        }
        Do::Results => {
            if s.query.text.trim().is_empty() { return if ev.key == Key::Down { start_on_the_page(tx); Some(true) } else { None }; }
            if !to_results(s, tx) { s.keys.results = true; }
        }
        Do::Close => return Some(trail::step_back(s, tx)),
        Do::Leave => return None,
        Do::Out => s.stop(tx),
        Do::Next => if s.play.as_ref().is_some_and(|p| !p.queue.is_empty()) { s.next(tx); },
        Do::OnNow => s.open_on_now("player-on-now", tx),
        Do::Streams => if s.can_choose_stream() { s.open_player_streams("player-streams", tx); },
        Do::GoLive => s.go_live(),
        Do::Episodes => if s.play.as_ref().is_some_and(|p| p.item.show && p.item.tmdb.is_some()) {
            s.open_player_episodes();
            tx.focus_when_shown("close-episodes", true);
        },
        Do::Copies => if s.play.as_ref().is_some_and(|p| p.item.tmdb.is_some()) {
            s.open_player_sources();
            tx.focus_when_shown("close-sources", true);
        },
        Do::FullScreen => { tx.instant(); s.set_full_screen(!s.fullscreen, tx); }
        Do::Small => { let on = !s.small; s.set_small(on, tx); }
        Do::Skip => {
            // Enter presses the button the keyboard is on. One that was clicked is no such button.
            if tx.focused().is_some() && tx.focus_visible() { return None; }
            match s.play.as_ref().and_then(|p| skip_offer(p, p.time())) {
                Some((_, Some(at))) => s.seek_to(at),
                Some((_, None)) => s.finish_credits(tx),
                None => return None,
            }
        }
        Do::Seek(by) => { let at = s.play.as_ref()?.time(); s.seek_to(at + by as f64); }
        Do::Tenth => {
            let long = s.play.as_ref()?.duration;
            // Home is the start, as 0 is.
            let tenth = if nth > 9 { 0 } else { nth };
            if tenth == 0 || long > 0.0 { s.seek_to(long * tenth as f64 / 10.0); }
        }
        Do::Subtitles => subtitles(s, tx),
        Do::Pause => { s.play.as_ref()?; s.toggle_player(); }
        Do::Volume(by) => s.play.as_mut()?.adjust_volume(Some(by as f32 * 0.05)),
        Do::Mute => s.play.as_mut()?.adjust_volume(None),
        Do::Fill => { let p = s.play.as_mut()?; let fill = !p.fill; p.set_filled(fill, &mut s.prefs); }
        Do::Tracks => {
            let p = s.play.as_mut()?;
            let v = video(p)?;
            // A live stream's list is of subtitles alone.
            if p.is_live() && !v.tracks().iter().any(|t| t.kind == 2 && t.readable) { p.note = Some((crate::t!("It has no subtitles").into(), clock + 1.5)); } else { p.player_menu = Some(PlayerMenu::Tracks); }
        }
        Do::Timing | Do::Letters => {
            let said = subtitle_shift(what, nth == 1, s, tx);
            s.play.as_mut()?.note = Some((said, clock + 1.5));
            tx.wake_after(std::time::Duration::from_millis(1600));
        }
        Do::Info => { let p = s.play.as_mut()?; if video(p).is_some() { p.stats_open = true; } }
        Do::Speed(by) => {
            let p = s.play.as_mut()?;
            let v = video(p)?;
            let rate = next_speed(v.speed(), by);
            v.set_speed(rate);
            p.note = Some((if rate == 1.0 { crate::t!("Normal speed").to_string() } else { crate::tf!("sub.speed", "rate" => rate) }, clock + 1.5));
            tx.wake_after(std::time::Duration::from_millis(1600));
        }
    }
    Some(true)
}

/// The mouse's Back and Forward buttons, and whatever a press puts an end to waiting for.
pub(crate) fn mouse(s: &mut State, button: rune::PointerButton, tx: &mut Tx) {
    (s.keys.play, s.keys.results) = (None, false);
    match button {
        rune::PointerButton::Back => go_back(s, tx),
        rune::PointerButton::Forward if place(s, tx) == Place::Page || place(s, tx) == Place::Search => trail::forward(s, tx),
        _ => {}
    }
}

/// Closes the list of shortcuts, else leaves the player or the title, else goes to the page before.
fn go_back(s: &mut State, tx: &mut Tx) {
    match place(s, tx) {
        // Rune tells no one of the mouse's buttons but what's open: of those, only the list of shortcuts asks.
        Place::Panel => s.keys.list = false,
        Place::Film | Place::Live => s.stop(tx),
        _ => trail::back(s, tx),
    }
}
pub(crate) use trail::step_back;

/// The title whose page is open.
fn title(s: &State) -> Option<&crate::Open> { s.open.last().filter(|o| o.person.is_none()) }

/// What can be done with the card or the episode the keyboard or the pointer is on, whichever got there last. On a title's
/// page only the keyboard counts: the pointer is wherever the title was opened, over something else by now.
fn lit(s: &mut State, tx: &Tx) -> Option<TvFocusContext> {
    let on = s.tv_focus_ctx.clone().filter(|c| tx.focused() == Some(c.key.as_str()));
    if title(s).is_some() { return on.filter(|_| tx.focus_visible()); }
    let Some(card) = s.keys.lit.clone() else { return on };
    if on.as_ref().is_some_and(|c| c.actions.iter().any(|a| matches!(a, TvContextAction::OpenTitle(x) if x.key == card.key))) { return on; }
    let key = s.card_grow_hover.clone().or_else(|| tx.hovered().map(str::to_string)).unwrap_or_else(|| card.key.clone());
    let watching = going_on(s, &card).cloned();
    let kept = s.tv_focus_ctx.take();
    s.set_card_context(&key, &card, watching.as_ref());
    std::mem::replace(&mut s.tv_focus_ctx, kept)
}

/// Where someone is in it, from Continue watching.
fn going_on<'a>(s: &'a State, card: &crate::Card) -> Option<&'a crate::Watching> {
    s.watching.iter().find(|w| w.card.key == card.key || card.tmdb.is_some() && w.card.tmdb == card.tmdb && w.card.show == card.show)
}

fn play(s: &mut State, tx: &mut Tx) {
    let Some(on) = lit(s, tx) else { play_open_title(s); return };
    let mut card = None;
    for a in &on.actions {
        match a {
            TvContextAction::ResumeWatching(_) | TvContextAction::LiveChannel(_) => { s.activate_tv_context(a.clone(), tx); return; }
            TvContextAction::TitleEpisodeSources { season, episode } => {
                let at = (*season, *episode);
                let found = title(s).and_then(|o| o.page.as_ref()?.merged().into_iter().find(|(e, _)| (e.season, e.episode) == at).map(|(e, _)| playing(&o.card, &e)));
                if let Some(item) = found { play_title(s, &item, Some(at)); }
                return;
            }
            TvContextAction::OpenTitle(c) => card = Some(c.clone()),
            _ => {}
        }
    }
    let Some(card) = card else { return };
    if let Some(w) = going_on(s, &card).filter(|w| w.play.is_some()).cloned() { return s.resume_watching(w, tx); }
    // Which copy it plays is on its page.
    s.open_card((*card).clone(), tx);
    if !play_open_title(s) { s.keys.play = Some((card.key.clone(), s.clock + 10.0)); }
}

/// As its Play button does. False: its page isn't there yet, or has nothing to play.
fn play_open_title(s: &mut State) -> bool {
    let chosen = title(s).and_then(|o| {
        // Not before it's known what can be played: it could be another copy than the one chosen.
        let page = o.page.as_ref().filter(|p| !p.waits_for("files"))?;
        let eps = if o.card.show { page.merged() } else { vec![] };
        to_play(page, &o.card, &eps).map(|c| (c.item, c.episode))
    });
    let Some((item, episode)) = chosen else { return false };
    play_title(s, &item, episode);
    true
}

/// As its Sources button does.
fn title_sources(s: &mut State) {
    let Some((whole, episode)) = title(s).and_then(|o| {
        let page = o.page.as_ref().filter(|p| !p.waits_for("files"))?;
        let eps = if o.card.show { page.merged() } else { vec![] };
        o.card.tmdb?;
        Some((whole_show(page, &o.card), to_play(page, &o.card, &eps).and_then(|c| c.episode)))
    }) else { return };
    if whole { s.open_show_sources(); } else { s.show_sources(episode); }
}

/// The arrows with nothing chosen yet: from the card under the pointer, else the first one in sight. A line of the sidebar
/// that was clicked is nothing chosen: what was wanted is its page.
fn arrows(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let sent_on = std::mem::take(&mut s.keys.sent_on);
    let clicked = !tx.focus_visible() && tx.focused().is_some_and(|k| k.starts_with("nav-"));
    if tx.focused().is_some() && !clicked { return None; }
    // The row under the pointer moves (`on_key_inner`).
    if matches!(ev.key, Key::Left | Key::Right) && s.hover_row.is_some() && !clicked { return None; }
    match s.card_grow_hover.clone().filter(|_| !sent_on) {
        Some(under) => { tx.focus(format!("{under}-surface"), true); s.keys.sent_on = true; tx.send_key(ev.clone()); }
        None => start_on_the_page(tx),
    }
    Some(true)
}

/// The keyboard to the first poster in sight, from the top; to the page's first button where there's none.
fn start_on_the_page(tx: &mut Tx) {
    let found = std::rc::Rc::new(std::cell::Cell::new(false));
    let x = page_start() + content_inset() + 24.0;
    let mut y = header() + 8.0;
    while y < 1600.0 {
        let found = found.clone();
        tx.element_at(x, y, move |_: &mut State, at, tx| {
            let card = at.filter(|_| !found.get()).and_then(|at| at.path().split('/').find_map(|k| k.ends_with("-surface").then(|| k.to_string())));
            // The first thing in it that takes the keyboard: a Continue watching card is two.
            if let Some(card) = card { found.set(true); tx.focus(card, true); }
        });
        y += 40.0;
    }
    tx.element_at(x, y, move |_: &mut State, _, tx| if !found.get() { tx.focus_next_in("page", true); });
}

/// To the first thing found, once everything is that has the words typed: a game or a channel may go before the films.
fn to_results(s: &mut State, tx: &mut Tx) -> bool {
    if !s.search_whole || s.searched != s.query.text.trim() { return false; }
    if let Some(key) = first_found(s) { tx.focus_when_shown(key, true); }
    true
}

/// What was asked for and is there by now. After `poll_search`.
pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if s.keys.results && to_results(s, tx) { s.keys.results = false; }
    let Some((key, until)) = s.keys.play.take() else { return false };
    if now > until || s.play.is_some() || title(s).is_none_or(|o| o.card.key != key) { return false; }
    if play_open_title(s) { return true; }
    s.keys.play = Some((key, until));
    false
}

// ---- the picture ------------------------------------------------------------------------------------------------

#[cfg(engine)]
use crate::backend::{Backend, Track};

#[cfg(engine)]
pub(super) fn video(p: &Play) -> Option<&dyn Backend> { p.video.as_deref() }

/// The parts of `backend::Backend` used here, for a computer without an engine: nothing plays there but the tests' own.
#[cfg(not(engine))]
#[allow(dead_code)]
mod stand_in {
    pub struct Track { pub index: i32, pub kind: i32, pub label: String, pub english: bool, pub forced: bool, pub picture: bool, pub readable: bool }
    pub trait Backend {
        fn speed(&self) -> f64;
        fn set_speed(&self, speed: f64);
        fn tracks(&self) -> std::sync::Arc<[Track]>;
        fn subtitle_track(&self) -> i32;
        fn select_subtitle(&self, index: i32);
        fn subtitles(&self, at: f64) -> crate::subs::Subtitles;
        fn set_subtitles(&self, how: crate::subs::How);
        fn frame_aspect(&self) -> Option<f32>;
    }
    thread_local! { pub static VIDEO: std::cell::Cell<Option<&'static dyn Backend>> = const { std::cell::Cell::new(None) }; }
}
#[cfg(not(engine))]
use stand_in::{Backend, Track};
#[cfg(not(engine))]
pub(super) fn video(_: &Play) -> Option<&dyn Backend> { stand_in::VIDEO.get().map(|v| v as &dyn Backend) }

/// The speeds its menu has.
pub(crate) const SPEEDS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

fn next_speed(now: f64, by: i8) -> f64 {
    if by > 0 { SPEEDS.into_iter().find(|x| *x > now + 0.01).unwrap_or(SPEEDS[SPEEDS.len() - 1]) }
        else { SPEEDS.into_iter().rev().find(|x| *x < now - 0.01).unwrap_or(SPEEDS[0]) }
}

/// Which subtitles to turn on: the ones turned off last, else English, else the first. Forced ones only say what is foreign.
fn subtitle_to_show(tracks: &[Track], last: Option<i32>) -> Option<&Track> {
    let all = || tracks.iter().filter(|t| t.kind == 2 && t.readable);
    all().find(|t| Some(t.index) == last).or_else(|| all().find(|t| t.english && !t.forced)).or_else(|| all().find(|t| !t.forced)).or_else(|| all().next())
}

/// Subtitles earlier or later, or smaller or larger, by the shortcut's amount. Says what happened, for the note and
/// for a reader.
fn subtitle_shift(what: Do, up: bool, s: &mut State, tx: &mut Tx) -> String {
    let on = s.play.as_ref().and_then(video).is_some_and(|v| v.subtitle_track() >= 0) || s.play.as_ref().is_some_and(|p| p.found.on.is_some());
    let said = if !on {
        crate::t!("Subtitles are off").to_string()
    } else if what == Do::Timing {
        s.time_subtitles(Some(if up { 100 } else { -100 }), tx);
        let ms = s.play.as_ref().map(|p| s.subtitle_timing(p)).unwrap_or(0);
        crate::tf!("sub.said.with", "what" => crate::subs::timing_words(ms).to_lowercase())
    } else {
        s.size_subtitles(if up { 1 } else { -1 }, tx);
        let sizes = crate::subs::size_names();
        let size = sizes[(s.prefs.subtitle_size as usize).min(sizes.len() - 1)].to_lowercase();
        crate::tf!("sub.said.with", "what" => size)
    };
    tx.announce(said.clone(), rune::LiveRegion::Polite);
    said
}

fn subtitles(s: &mut State, tx: &mut Tx) {
    let clock = s.clock;
    if let Some(note) = s.flip_found_subtitles() {
        tx.announce(note.clone(), rune::LiveRegion::Polite);
        if let Some(p) = &mut s.play { p.note = Some((note, clock + 1.5)); }
        return;
    }
    let Some(p) = &mut s.play else { return };
    let Some(v) = video(p) else { return };
    let (now, of) = (v.subtitle_track(), p.item.media_key.clone());
    let mut on = false;
    let note = if now >= 0 {
        v.select_subtitle(-1);
        s.keys.subtitle = Some((of, now));
        crate::t!("Subtitles off").to_string()
    } else {
        let last = s.keys.subtitle.as_ref().filter(|(x, _)| *x == of).map(|x| x.1);
        match subtitle_to_show(&v.tracks(), last) {
            Some(t) => {
                v.select_subtitle(t.index);
                on = true;
                if t.label.is_empty() { crate::t!("Subtitles on").to_string() } else { crate::tf!("sub.said.with", "what" => t.label.clone()) }
            }
            None => crate::t!("It has no subtitles").to_string(),
        }
    };
    tx.announce(note.clone(), rune::LiveRegion::Polite);
    p.note = Some((note, clock + 1.5));
    // The engine may not report the new track as chosen yet (Exo caches its snapshot), so hand it the look directly.
    if on { s.prime_subtitles(); }
}
