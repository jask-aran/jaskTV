//! What the small player (`crate::small`) shows: the picture, and over it while the pointer moves or it is paused, back to
//! full, close and play or pause.

use super::*;

const TARGET: f32 = 36.0;

fn button(key: &'static str, glyph: &'static rune::Icon, help: &str, size: f32) -> El {
    el().key(key).size(size, size).radius(size / 2.0).center().fill(black(0.55)).hover_fill(black(0.8)).cursor(Cursor::Pointer).help(help).label(help.split(" (").next().unwrap_or(help)).tv()
        .child(icon(glyph, size * 0.5).color(Color::WHITE))
}

pub(super) fn player(s: &State, p: &Play, w: f32, h: f32) -> El {
    let shown = p.controls_shown(s.clock, p.playing());
    let stir = |s: &mut State| { let now = s.clock; if let Some(p) = &mut s.play { p.shown_until = now + 3.0; } };
    // Anywhere on it moves the window: there is no title bar to take hold of.
    let grip = || el().key("video").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_drag(|_: &mut State, d: &mut rune::Drag, tx: &mut Tx| if d.phase == Phase::Down { tx.drag_window(); });
    let mut root = el().key("player").w_full().h_full().fill(Color::BLACK).on_pointer_move(move |s: &mut State, _| stir(s));
    #[cfg(engine)]
    if let Some(v) = p.video.as_ref().filter(|v| !v.overlay()) {
        let (pw, ph) = v.shown_aspect().map_or((w, h), |a| aspect_box(w, h, a, false));
        let fit = if v.shown_aspect().is_some() { SurfaceFit::Stretch } else { SurfaceFit::Fit };
        root = root.child(el().pin(Some((w - pw) / 2.0), Some((h - ph) / 2.0), None, None).size(pw, ph).inert().native_surface(v.surface(), fit));
    }
    if let Some(pl) = &p.player { root = root.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert().video(pl, SurfaceFit::Fit)); }
    root = root.child(grip());
    // Why there is no picture, in a line or two: the whole of it is a press away.
    let why = p.in_use.holder.as_ref().map(|h| h.words()).or_else(|| p.waits.as_ref().map(|wait| wait.words(s.clock).0)).or_else(|| p.error.as_deref().map(|e| crate::plain_why(e)));
    let nothing = why.is_some();
    if let Some(why) = why {
        root = root.child(col().pin(Some(16.0), None, Some(16.0), Some(14.0)).items_center().inert()
            .child(label(why, 12.5, 600.0, white(0.85)).wrap().align(Align::Center).max_lines(2)));
    } else if p.loading() || p.stalled() || p.finding {
        root = root.child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().inert().child(turning_ring(s, 52.0)));
    }
    if !nothing && !shown { root = root.children(subs::overlay(s, p, p.time(), w, h, 0.0, 0.0, false)); }
    if !shown { return root; }
    let going = p.playing();
    if !nothing {
        root = root.child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center()
            .child(button("pause", if going { &icons::PAUSE } else { &icons::PLAY }, &shortcuts::hint(if going { crate::t!("Pause") } else { crate::t!("Play") }, shortcuts::Do::Pause), 52.0)
                .on_press(move |s: &mut State| { s.toggle_player(); stir(s); })));
    }
    let part = if p.is_live() || p.duration <= 0.0 { 0.0 } else { (p.time() / p.duration).clamp(0.0, 1.0) as f32 };
    root.child(el().pin(Some(10.0), Some(10.0), None, None).child(button("small-full", &icons::FULLSCREEN, &shortcuts::hint(crate::t!("Back to the full player"), shortcuts::Do::Small), TARGET)
            .on_press(|s: &mut State, tx: &mut Tx| s.set_small(false, tx))))
        .child(el().pin(None, Some(10.0), Some(10.0), None).child(button("small-close", &icons::CLOSE, crate::t!("Close"), TARGET)
            .on_press(|s: &mut State, tx: &mut Tx| s.stop(tx))))
        .children((part > 0.0).then(|| el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(3.0).fill(white(0.25)).inert().child(el().size(w * part, 3.0).fill(Color::WHITE))))
}
