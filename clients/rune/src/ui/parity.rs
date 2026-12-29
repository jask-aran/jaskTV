//! What can be done on one of the PC, the phone and the TV can be done on the others, each in its own way. The tests run in
//! whichever layout is asked for: as they are, with `JASKTV_PHONE=1`, or with `JASKTV_TV=1`.
use super::*;
use rune::{App, AppSpec, Runtime};

const FRAME: f64 = 1.0 / 60.0;

fn size() -> (f32, f32) { if on_tv() { (960.0, 540.0) } else if forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) } }

fn runtime(fill: impl FnOnce(&mut State)) -> Runtime<State> {
    let app = App::new(AppSpec::without_init("t", size(), view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    s.library = Some(Library::default());
    fill(&mut s);
    let mut rt = Runtime::new(s, view, size(), rune::Env::new(true, 1.0));
    rt.hooks.on_key_capture = Some(crate::on_key);
    rt.hooks.on_key_up_capture = Some(crate::on_key_up);
    frames(&mut rt, 30);
    rt
}

fn frames(rt: &mut Runtime<State>, n: usize) { for _ in 0..n { rt.frame(FRAME as _); } }

fn at(rt: &Runtime<State>, key: &str) -> [f32; 4] { rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0 }
fn middle(r: [f32; 4]) -> (f32, f32) { (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0) }

fn click(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 2);
}

/// Nothing a finger presses is lower than 44 points on the library's page, a menu of its and in Settings.
#[test]
fn a_finger_has_room() {
    if !forced_phone() { return; }
    let mut rt = runtime(|s| {
        let owned = (0..9).map(|n| Card { key: format!("own-{n}"), title: format!("Film {n}"), owned: true, mine: true, genres: vec!["Drama".into()], ..Default::default() }).collect();
        s.library = Some(Library { owned, ..Default::default() });
        s.dest = Dest::Library;
    });
    let tall = |rt: &Runtime<State>, keys: &[&str]| for key in keys { assert!(at(rt, key)[3] >= TOUCH, "{key}: {:?}", at(rt, key)); };
    tall(&rt, &["type-0", "type-1", "lib-anime"]);
    rt.update(|s, tx| { s.menu = Some("sort"); tx.instant(); });
    frames(&mut rt, 20);
    tall(&rt, &["opt-sort-0", "opt-sort-3"]);
    rt.update(|s, tx| { s.menu = None; s.open_settings(settings::Page::Look, tx); });
    frames(&mut rt, 20);
    tall(&rt, &["seg-glass-0", "seg-size-4"]);
}
