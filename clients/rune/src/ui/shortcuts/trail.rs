//! Back and forward on a computer, as a browser's: Back closes what the page has open (a title, a list, a search), then
//! goes to the page before it, with the title it was on. Forward undoes that, until something else is gone to.

use super::*;
use crate::{Open, PersonalCollection};

/// How far back it goes.
const FAR: usize = 20;

/// A place in the app: a page, and what's open on it.
#[derive(Clone)]
struct Here { dest: Dest, open: Vec<Open>, list: Option<PersonalCollection>, query: String, search: bool }

type Sign = (Dest, Vec<String>, Option<PersonalCollection>, String, bool);

impl Here {
    fn of(s: &State) -> Self { Self { dest: s.dest, open: s.open.clone(), list: s.personal_collection, query: s.query.text.trim().to_string(), search: s.search_open } }
    fn sign(&self) -> Sign { (self.dest, self.open.iter().map(|o| o.card.key.clone()).collect(), self.list, self.query.clone(), self.search) }
    fn bare(&self) -> bool { self.open.is_empty() && self.list.is_none() && self.query.is_empty() && !self.search }
}

#[derive(Default)]
pub(super) struct Trail {
    before: Vec<Here>,
    ahead: Vec<Here>,
    /// Where Back led: anywhere else, there is nothing ahead.
    at: Option<Sign>,
    /// Back or Forward is what moves now.
    going: bool,
}

/// `State::select`, before it goes to `to`: what is left can be come back to.
pub(crate) fn leaving(s: &mut State, to: Dest) {
    s.keys.lit = None;
    if !desktop_layout() || s.keys.trail.going { return; }
    let here = Here::of(s);
    if here.dest == to && here.bare() { return; }
    s.keys.trail.ahead.clear();
    remember(&mut s.keys.trail.before, here);
}

fn remember(places: &mut Vec<Here>, here: Here) {
    if places.len() == FAR { places.remove(0); }
    places.push(here);
}

/// One step out of what's open here, as Escape: false when nothing is.
pub(crate) fn step_back(s: &mut State, tx: &mut Tx) -> bool {
    let here = Here::of(s);
    s.keys.trail.going = true;
    let done = crate::on_key_inner(s, &Key::Escape.into(), tx);
    s.keys.trail.going = false;
    let now = Here::of(s).sign();
    if done && here.sign() != now { left(s, here, now); }
    done
}

/// Back led from `here` to `now`.
fn left(s: &mut State, here: Here, now: Sign) {
    let trail = &mut s.keys.trail;
    if trail.at.as_ref() != Some(&here.sign()) { trail.ahead.clear(); }
    remember(&mut trail.ahead, here);
    trail.at = Some(now);
}

pub(super) fn back(s: &mut State, tx: &mut Tx) {
    if step_back(s, tx) { return; }
    let Some(to) = s.keys.trail.before.pop() else { return };
    let here = Here::of(s);
    go(s, to, tx);
    let now = Here::of(s).sign();
    left(s, here, now);
}

pub(super) fn forward(s: &mut State, tx: &mut Tx) {
    let here = Here::of(s);
    if s.keys.trail.at.as_ref() != Some(&here.sign()) { s.keys.trail.ahead.clear(); }
    let Some(to) = s.keys.trail.ahead.pop() else { return };
    // Deeper into the same page, Back closes it again. Another page is come back from.
    if to.dest != here.dest || to.open.len() < here.open.len() { remember(&mut s.keys.trail.before, here); }
    go(s, to, tx);
    s.keys.trail.at = Some(Here::of(s).sign());
}

fn go(s: &mut State, to: Here, tx: &mut Tx) {
    s.keys.trail.going = true;
    s.select(to.dest, tx);
    s.query = TextEdit::new("");
    if let Some(list) = to.list { s.open_personal_collection(list, tx); }
    let mut open = to.open;
    if let Some(last) = open.pop() {
        // The words that found it would close it again.
        for o in &mut open { o.sources = None; }
        s.open = open;
        match last.person {
            Some((id, _)) => s.open_person(&crate::Person { id, name: last.card.title, photo: last.card.poster, role: None }, tx),
            None => {
                s.open_card(last.card, tx);
                if let Some(o) = s.open.last_mut().filter(|o| o.page.is_some()) { o.season = last.season; }
            }
        }
    } else if to.search || !to.query.is_empty() {
        s.begin_search();
        s.query = TextEdit::new(&to.query);
    }
    s.keys.trail.going = false;
}
