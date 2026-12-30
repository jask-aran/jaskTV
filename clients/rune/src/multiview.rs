//! The app's Multiview session: several streams at once, their rectangles on screen and which one has the sound.
//! The session lives in memory only; core keeps the matching in-memory claims (rust/core/src/multiview.rs), and the
//! app asks it before opening anything. Nothing here starts a backend: J8 opens accepted panes through `backend`.

use serde::Deserialize;

use crate::{backend, prefs, Playing};

/// Focus: one big chosen pane and the rest in a strip. Grid: even cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Arrangement {
    #[default]
    Focus,
    Grid,
}

/// How one pane is doing. `Failed` carries the engine's words; `Unsupported` is this device's decoder refusing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneState {
    Opening,
    Playing,
    Failed(String),
    Unsupported,
}

/// One stream in a Multiview session.
pub struct Pane {
    pub id: String,
    pub item: Playing,
    pub video: Box<dyn backend::Backend>,
    pub state: PaneState,
}

/// One Multiview session: its panes, the audible chosen one, the arrangement, and pane full screen when one is open.
pub struct Multiview {
    pub session: String,
    pub panes: Vec<Pane>,
    pub chosen: usize,
    pub layout: Arrangement,
    pub full: Option<usize>,
    pub note: Option<String>,
    /// Layout and chosen pane before full screen, restored by `back`.
    before_full: Option<(Arrangement, usize)>,
    /// The user's volume; chosen panes hear it, every other pane gets zero.
    volume: f32,
}

/// A phone holds two streams, anything else four.
pub fn max_panes(phone: bool) -> usize { if phone { 2 } else { 4 } }

/// A rectangle for each pane slot, `[x, y, w, h]` in the frame, with no overlap and covering all of it.
/// Slot 0 is the big one in Focus, the pane focused/chosen before full screen; `Multiview::placed` maps these to panes.
pub fn rects(layout: Arrangement, n: usize, phone: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
    if n == 0 { return Vec::new(); }
    let (w, h) = (w.max(0.0), h.max(0.0));
    if n == 1 { return vec![[0.0, 0.0, w, h]]; }
    // A phone is never wider than two panes: stacked upright, side by side on its side. More is only a defensive fallback.
    if phone && n <= 2 { return split(n, w >= h, w, h); }
    match layout {
        Arrangement::Focus if !phone => {
            // Wide: big on the left, strip on the right. Tall: big on top, strip along the bottom.
            if w >= h { focus_strip(n, true, w, h) } else { focus_strip(n, false, w, h) }
        }
        Arrangement::Focus => grid(n, w, h),
        Arrangement::Grid => grid(n, w, h),
    }
}

/// Even cells as the design lays them out: 2 is a row, 3 is two over one, 4 is 2×2.
fn grid(n: usize, w: f32, h: f32) -> Vec<[f32; 4]> {
    match n {
        1 => vec![[0.0, 0.0, w, h]],
        2 => split(2, true, w, h),
        3 => {
            let (half, rest) = edge(h, 0, 2);
            vec![[0.0, 0.0, w / 2.0, half], [w / 2.0, 0.0, w - w / 2.0, half], [0.0, half, w, rest]]
        }
        4 => {
            let (half, rest) = edge(w, 0, 2);
            let (top, bottom) = edge(h, 0, 2);
            vec![[0.0, 0.0, half, top], [half, 0.0, rest, top], [0.0, top, half, bottom], [half, top, rest, bottom]]
        }
        _ => split(n, true, w, h),
    }
}

/// Focus: slot 0 fills all but a quarter of the wide/tall axis, the rest share a strip in the remaining quarter.
fn focus_strip(n: usize, right: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(n);
    if right {
        let big = w * 0.75;
        let strip = w - big;
        out.push([0.0, 0.0, big, h]);
        for i in 0..n - 1 {
            let (y, yh) = edge(h, i, n - 1);
            out.push([big, y, strip, yh]);
        }
    } else {
        let big = h * 0.75;
        let strip = h - big;
        out.push([0.0, 0.0, w, big]);
        for i in 0..n - 1 {
            let (x, xw) = edge(w, i, n - 1);
            out.push([x, big, xw, strip]);
        }
    }
    out
}

/// Split `n` cells evenly, as columns or rows; phone orientation picks the axis.
fn split(n: usize, columns: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if columns {
            let (x, xw) = edge(w, i, n);
            out.push([x, 0.0, xw, h]);
        } else {
            let (y, yh) = edge(h, i, n);
            out.push([0.0, y, w, yh]);
        }
    }
    out
}

/// One span of `total` split into `parts`, with the last edge taken as the end so rounding leaves no gap.
fn edge(total: f32, at: usize, parts: usize) -> (f32, f32) {
    let a = if at == 0 { 0.0 } else { total * at as f32 / parts as f32 };
    let b = if at + 1 >= parts { total } else { total * (at + 1) as f32 / parts as f32 };
    (a, (b - a).max(0.0))
}

impl Multiview {
    /// A new Focus session with no panes yet.
    pub fn new(session: String) -> Multiview {
        Multiview { session, panes: Vec::new(), chosen: 0, layout: Arrangement::Focus, full: None, note: None, before_full: None, volume: 1.0 }
    }

    /// Adds a pane within the four-pane ceiling. Callers on a phone use `add_within(..., true)` or check `max_panes`.
    pub fn add(&mut self, pane: Pane) { self.add_within(pane, false); }

    /// Adds `pane` when this device has room for another; false on a phone past two or anything past four.
    pub fn add_within(&mut self, pane: Pane, phone: bool) -> bool {
        if self.panes.len() >= max_panes(phone) { return false; }
        self.panes.push(pane);
        if self.panes.len() == 1 { self.chosen = 0; }
        self.apply_sound();
        true
    }

    /// Makes pane `n` the audible one. Out-of-range is ignored.
    pub fn choose(&mut self, n: usize) {
        if n >= self.panes.len() { return; }
        self.chosen = n;
        self.apply_sound();
    }

    /// Sets the user's volume on the chosen pane (and zero on the rest).
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_finite() { volume.max(0.0) } else { 1.0 };
        self.apply_sound();
    }

    /// Swaps the focused pane `n` with the chosen/big slot. The chosen slot keeps the sound and now holds pane `n`.
    pub fn swap(&mut self, n: usize) {
        if n >= self.panes.len() || self.chosen >= self.panes.len() || n == self.chosen { return; }
        self.panes.swap(n, self.chosen);
        self.apply_sound();
    }

    pub fn set_layout(&mut self, layout: Arrangement) { self.layout = layout; }

    /// Full screen of pane `n`: it fills the window, becomes chosen, and the others stay behind muted.
    pub fn full(&mut self, n: usize) {
        if n >= self.panes.len() { return; }
        if self.full.is_none() { self.before_full = Some((self.layout, self.chosen)); }
        self.full = Some(n);
        self.chosen = n;
        self.apply_sound();
    }

    /// Leaves pane full screen at the exact previous layout and chosen pane, true when it did; false means Back leaves
    /// Multiview altogether.
    pub fn back(&mut self) -> bool {
        if self.full.take().is_none() { return false; }
        if let Some((layout, chosen)) = self.before_full.take() {
            self.layout = layout;
            if !self.panes.is_empty() { self.chosen = chosen.min(self.panes.len() - 1); }
        }
        self.apply_sound();
        true
    }

    /// Closes pane `n`; true when that was the last one, so the caller leaves Multiview for the single player.
    /// Out-of-range is ignored without a panic.
    pub fn close(&mut self, n: usize) -> bool {
        if n >= self.panes.len() { return false; }
        self.panes.remove(n);
        if self.panes.is_empty() {
            (self.chosen, self.full, self.before_full) = (0, None, None);
            return true;
        }
        if n < self.chosen {
            self.chosen -= 1;
        } else if self.chosen >= self.panes.len() {
            self.chosen = self.panes.len() - 1;
        }
        if let Some((layout, chosen)) = self.before_full {
            let chosen = if n < chosen { chosen - 1 } else if n == chosen { chosen.min(self.panes.len() - 1) } else { chosen };
            self.before_full = Some((layout, chosen));
        }
        if let Some(f) = self.full {
            if f == n {
                self.full = None;
                if let Some((layout, chosen)) = self.before_full.take() {
                    self.layout = layout;
                    self.chosen = chosen.min(self.panes.len() - 1);
                }
            } else if f > n {
                self.full = Some(f - 1);
            }
        }
        self.apply_sound();
        false
    }

    /// One rectangle per pane in pane order. Focus puts `chosen` in the big slot; full screen fills the frame for the
    /// full pane and leaves the others on their old rectangles underneath.
    pub fn placed(&self, phone: bool, w: f32, h: f32) -> Vec<[f32; 4]> {
        let n = self.panes.len();
        if n == 0 { return Vec::new(); }
        let slots = rects(self.layout, n, phone, w, h);
        let mut out = vec![[0.0; 4]; n];
        if self.layout == Arrangement::Focus && !phone && n > 1 {
            let c = self.chosen.min(n - 1);
            out[c] = slots[0];
            let mut k = 1;
            for i in 0..n {
                if i != c { out[i] = slots[k]; k += 1; }
            }
        } else {
            out.copy_from_slice(&slots[..n]);
        }
        if let Some(f) = self.full.filter(|f| *f < n) { out[f] = [0.0, 0.0, w, h]; }
        out
    }

    fn apply_sound(&self) {
        let (chosen, volume) = (self.chosen, self.volume);
        for (i, p) in self.panes.iter().enumerate() {
            if i == chosen { p.video.set_audible(true, volume); } else { p.video.set_audible(false, 0.0); }
        }
    }
}

/// Prefs for one of `panes` streams: film memory is shared between them, so four decoders don't each take the whole
/// budget. `film_memory` only accepts the listed memory choices, so the share is rounded down to one of those.
pub fn pane_prefs(prefs: &prefs::Prefs, panes: usize, mobile: bool) -> prefs::Prefs {
    if panes <= 1 { return prefs.clone(); }
    let share = (prefs.film_memory(mobile) / panes.max(1) as u32).max(1);
    let pick = |mobile: bool| {
        let (options, _) = prefs::memory_options(mobile);
        options.iter().copied().filter(|m| *m <= share).max().unwrap_or(options[0])
    };
    let mut p = prefs.clone();
    (p.memory, p.memory_mobile) = (pick(false), pick(true));
    p
}

/// The wire shapes of `/api/multiview`; the server clamps `max` to 1..4.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Capacity {
    pub panes: usize,
    pub device_max: usize,
    pub limits: Vec<Limit>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Limit {
    pub name: String,
    pub allowed: usize,
    pub used: usize,
}

/// The answer to claiming a set of panes: accepted ones may open, rejected ones never do.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Claimed {
    #[serde(rename = "accept")]
    pub accepted: Vec<Accepted>,
    #[serde(rename = "reject")]
    pub rejected: Vec<Rejected>,
    pub limits: Vec<Limit>,
    pub panes: usize,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Accepted {
    pub id: String,
    pub k: String,
    pub source: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Rejected {
    pub id: String,
    pub why: String,
    pub holder: Option<crate::in_use::Holder>,
}

impl Claimed {
    /// Whether pane `id` was accepted: only an accepted claim may open a backend.
    pub fn accepts(&self, id: &str) -> bool { self.accepted.iter().any(|a| a.id == id) }

    /// Why pane `id` was refused, when it was.
    pub fn rejection(&self, id: &str) -> Option<&Rejected> { self.rejected.iter().find(|r| r.id == id) }
}

/// Core's Multiview endpoints. Claims only reserve capacity: opening still goes through `/api/direct` as one stream.
pub mod net {
    use super::*;
    use rune::{AppHandle, Tx};

    /// GET `/api/multiview?max=N`; reads cached accounts and local rows, asking no provider.
    pub fn capacity(handle: &AppHandle<crate::State>, max: usize,
        apply: impl FnOnce(&mut crate::State, Result<Capacity, String>, &mut Tx) + Send + 'static) {
        let max = max.clamp(1, max_panes(false));
        crate::net::get(handle, &format!("/api/multiview?max={max}"), apply);
    }

    /// POST `/api/multiview`: replace this device's whole claimed set with `mv`'s panes.
    pub fn claim(handle: &AppHandle<crate::State>, max: usize, mv: &Multiview,
        apply: impl FnOnce(&mut crate::State, Result<Claimed, String>, &mut Tx) + Send + 'static) {
        crate::net::post_then(handle, "/api/multiview", claim_body(mv, max), apply);
    }

    /// POST `/api/multiview/end`: release this session's claims.
    pub fn end(session: &str) { crate::net::post("/api/multiview/end", end_body(session)); }

    /// The POST body for `mv`. `chosen` is the chosen pane's id, null when there are no panes.
    pub fn claim_body(mv: &Multiview, max: usize) -> String {
        let panes: Vec<serde_json::Value> = mv.panes.iter().map(|p| {
            let live = p.item.media_key.starts_with("live|");
            serde_json::json!({
                "id": p.id,
                "k": p.item.media_key,
                "title": p.item.title,
                "detail": p.item.subtitle.clone().unwrap_or_default(),
                "live": live,
                "kind": if live { "live" } else if p.item.show { "show" } else { "film" },
            })
        }).collect();
        let chosen = mv.panes.get(mv.chosen).map(|p| p.id.clone());
        serde_json::json!({ "session": mv.session, "max": max.clamp(1, max_panes(false)), "chosen": chosen, "panes": panes }).to_string()
    }

    /// The POST body for ending `session`.
    pub fn end_body(session: &str) -> String { serde_json::json!({ "session": session }).to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use rune::NativeSurface;

    /// Backend that records every `set_audible` call and does nothing else.
    struct Probe { surface: NativeSurface, heard: Arc<Mutex<Vec<(bool, f32)>>> }
    impl backend::Backend for Probe {
        fn surface(&self) -> &NativeSurface { &self.surface }
        fn set_audible(&self, on: bool, volume: f32) { self.heard.lock().unwrap().push((on, volume)); }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { false }
        fn time(&self) -> f64 { 0.0 }
        fn duration(&self) -> f64 { 0.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, _: bool) {}
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, _: f32) {}
        fn tracks(&self) -> Arc<[backend::Track]> { Arc::from([]) }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    fn pane(id: &str) -> (Pane, Arc<Mutex<Vec<(bool, f32)>>>) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let item = Playing { title: id.into(), media_key: format!("live|u|{id}"), ..Default::default() };
        (Pane { id: id.into(), item, video: Box::new(Probe { surface: NativeSurface::new(), heard: heard.clone() }), state: PaneState::Opening }, heard)
    }

    fn session(ids: &[&str]) -> (Multiview, Vec<Arc<Mutex<Vec<(bool, f32)>>>>) {
        let mut m = Multiview::new("s1".into());
        let mut heard = Vec::new();
        for id in ids { let (p, h) = pane(id); m.add(p); heard.push(h); }
        (m, heard)
    }

    fn near(a: f32, b: f32) -> bool { (a - b).abs() <= 1.0 }

    /// Every rectangle is inside the frame, no two overlap, and their areas add up to the whole frame.
    fn covers(rs: &[[f32; 4]], w: f32, h: f32) {
        assert!(!rs.is_empty());
        for [x, y, rw, rh] in rs {
            assert!(*x >= -1e-3 && *y >= -1e-3 && x + rw <= w + 1.0 && y + rh <= h + 1.0, "out of frame: {:?}", [x, y, rw, rh]);
            assert!(*rw > 0.0 && *rh > 0.0);
        }
        for i in 0..rs.len() {
            for j in i + 1..rs.len() {
                let ox = (rs[i][0] + rs[i][2]).min(rs[j][0] + rs[j][2]) - rs[i][0].max(rs[j][0]);
                let oy = (rs[i][1] + rs[i][3]).min(rs[j][1] + rs[j][3]) - rs[i][1].max(rs[j][1]);
                assert!(ox <= 0.05 || oy <= 0.05, "overlap between {} and {}", i, j);
            }
        }
        let area: f32 = rs.iter().map(|r| r[2] * r[3]).sum();
        assert!(near(area, w * h), "area {} != {}", area, w * h);
    }

    #[test]
    fn rects_cover_the_whole_frame_without_overlap_for_every_layout_and_screen() {
        for n in 1..=4 {
            for layout in [Arrangement::Focus, Arrangement::Grid] {
                for (phone, w, h) in [(false, 1920.0, 1080.0), (false, 1080.0, 1920.0), (true, 390.0, 844.0), (true, 844.0, 390.0)] {
                    let rs = rects(layout, n, phone, w, h);
                    assert_eq!(rs.len(), n);
                    covers(&rs, w, h);
                }
            }
        }
        // A phone's two panes are stacked upright and side by side on its side, whichever arrangement.
        for layout in [Arrangement::Focus, Arrangement::Grid] {
            let upright = rects(layout, 2, true, 390.0, 844.0);
            assert!(upright[0][2] == 390.0 && upright[1][1] > 0.0, "stacked upright");
            let sideways = rects(layout, 2, true, 844.0, 390.0);
            assert!(sideways[0][3] == 390.0 && sideways[1][0] > 0.0, "side by side on its side");
        }
    }

    #[test]
    fn choose_mutes_all_but_one_and_keeps_the_users_volume() {
        let (mut m, heard) = session(&["a", "b", "c"]);
        for h in &heard { h.lock().unwrap().clear(); }
        m.set_volume(0.6);
        for h in &heard { h.lock().unwrap().clear(); }
        m.choose(1);
        assert_eq!(m.chosen, 1);
        assert_eq!(*heard[0].lock().unwrap(), vec![(false, 0.0)]);
        assert_eq!(*heard[1].lock().unwrap(), vec![(true, 0.6)]);
        assert_eq!(*heard[2].lock().unwrap(), vec![(false, 0.0)]);
        m.choose(99);
        assert_eq!(m.chosen, 1, "out of range is ignored");
    }

    #[test]
    fn swap_exchanges_the_focused_pane_with_the_chosen_slot_and_the_sound_follows_it() {
        let (mut m, heard) = session(&["a", "b", "c"]);
        m.choose(0);
        for h in &heard { h.lock().unwrap().clear(); }
        m.swap(2);
        assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
        assert_eq!(m.chosen, 0);
        assert_eq!(*heard[2].lock().unwrap(), vec![(false, 0.0)], "a is now small and silent");
        assert_eq!(heard[0].lock().unwrap().last(), Some(&(true, 1.0)), "c took the chosen slot and the sound");
        m.swap(0);
        assert_eq!(m.panes.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"], "same slot is a no-op");
        m.swap(99);
        assert_eq!(m.panes.len(), 3, "out of range is ignored");
    }

    #[test]
    fn full_then_back_restores_the_layout_focus_and_chosen_pane() {
        let (mut m, heard) = session(&["a", "b", "c"]);
        m.set_layout(Arrangement::Grid);
        m.choose(1);
        m.full(2);
        assert_eq!((m.full, m.chosen), (Some(2), 2));
        assert_eq!(heard[2].lock().unwrap().last(), Some(&(true, 1.0)));
        assert_eq!(heard[1].lock().unwrap().last(), Some(&(false, 0.0)));
        assert!(m.back());
        assert_eq!((m.full, m.layout, m.chosen), (None, Arrangement::Grid, 1));
        assert_eq!(heard[1].lock().unwrap().last(), Some(&(true, 1.0)));
        assert_eq!(heard[2].lock().unwrap().last(), Some(&(false, 0.0)));
        assert!(!m.back(), "Back from the grid leaves Multiview");
        // Full then back also returns to the same pane in Focus layout, and placed gives it the whole frame while full.
        m.set_layout(Arrangement::Focus);
        m.full(2);
        assert_eq!(m.placed(false, 800.0, 600.0)[2], [0.0, 0.0, 800.0, 600.0]);
        assert!(m.back());
        assert_eq!((m.full, m.layout, m.chosen), (None, Arrangement::Focus, 1));
    }

    #[test]
    fn closing_the_last_pane_reports_true_and_closing_out_of_range_does_nothing() {
        let (mut m, _) = session(&["a", "b"]);
        m.choose(1);
        assert!(!m.close(99));
        assert_eq!(m.panes.len(), 2);
        assert!(!m.close(0));
        assert_eq!((m.panes.len(), m.chosen), (1, 0));
        assert!(m.close(0), "the last pane leaves the player");
        assert!(m.panes.is_empty() && m.chosen == 0);
        assert!(!m.close(0), "nothing left to close");
    }

    #[test]
    fn a_phone_refuses_a_third_pane_and_other_devices_stop_at_four() {
        assert_eq!((max_panes(true), max_panes(false)), (2, 4));
        let mut phone = Multiview::new("s1".into());
        for id in ["a", "b"] { let (p, _) = pane(id); assert!(phone.add_within(p, true)); }
        let (third, _) = pane("c");
        assert!(!phone.add_within(third, true));
        assert_eq!(phone.panes.len(), 2);
        let mut pc = Multiview::new("s1".into());
        for id in ["a", "b"] { let (p, _) = pane(id); assert!(pc.add_within(p, false)); }
        let (third, _) = pane("c");
        assert!(pc.add_within(third, false), "a third is fine off a phone");
        let (fourth, _) = pane("d");
        assert!(pc.add_within(fourth, false));
        let (fifth, _) = pane("e");
        assert!(!pc.add_within(fifth, false));
        assert_eq!(pc.panes.len(), 4);
    }

    #[test]
    fn a_rejected_claim_never_opens_a_backend_and_a_holder_is_kept() {
        let json = r#"{"accept":[{"id":"p0","k":"live|u|a","source":"login"}],
            "reject":[{"id":"p1","why":"holder","holder":{"device":"d","name":"TV","title":"Film","detail":"","paused":false,"canStop":true,"who":{},"mine":false,"art":null}}],
            "limits":[{"name":"Playlist A","allowed":1,"used":1}],"panes":1,"note":"one at a time"}"#;
        let c: Claimed = serde_json::from_str(json).unwrap();
        assert!(c.accepts("p0"));
        assert!(!c.accepts("p1"), "a rejected claim is never opened");
        let r = c.rejection("p1").unwrap();
        assert_eq!((r.why.as_str(), r.holder.as_ref().unwrap().name.as_str()), ("holder", "TV"));
        assert_eq!(c.note.as_deref(), Some("one at a time"));
        let (mut m, _) = session(&["p0"]);
        let (p1, _) = pane("p1");
        assert!(m.add_within(p1, false));
        let body: serde_json::Value = serde_json::from_str(&net::claim_body(&m, 4)).unwrap();
        assert_eq!(body["session"], "s1");
        assert_eq!(body["chosen"], "p0");
        assert_eq!(body["panes"][0]["k"], "live|u|p0");
        assert_eq!(body["panes"][0]["live"], true);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&net::end_body("s1")).unwrap()["session"], "s1");
    }

    #[test]
    fn closing_the_full_screen_pane_restores_the_previous_layout_and_chosen_pane() {
        let (mut m, _) = session(&["a", "b", "c"]);
        m.set_layout(Arrangement::Grid);
        m.choose(1);
        m.full(2);
        assert!(!m.close(2));
        assert_eq!((m.full, m.layout, m.chosen), (None, Arrangement::Grid, 1));
        assert!(!m.back(), "already back in the grid");
        m.full(1);
        assert!(m.back());
        assert_eq!((m.full, m.layout, m.chosen), (None, Arrangement::Grid, 1));
    }
}
