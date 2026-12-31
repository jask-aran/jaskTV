//! The list of every shortcut, over a page or a film.

use super::*;

const COLUMN: f32 = 336.0;

pub(crate) fn sheet(s: &State, w: f32) -> El {
    // Three beside each other, or as many as there's room for.
    let across = (((w - 32.0 - 52.0 + 28.0) / (COLUMN + 28.0)).floor() as usize).clamp(1, GROUPS.len());
    let wide = across as f32 * (COLUMN + 28.0) - 28.0 + 52.0;
    let head = row().w_full().items_center().justify_between().child(label(crate::t!("Keyboard shortcuts"), 20.0, 700.0, c(INK)))
        .child(el().key("shortcuts-close").size(36.0, 36.0).radius(18.0).center().cursor(Cursor::Pointer).fill(white(0.08)).hover_fill(white(0.16)).help(crate::t!("Close")).label(crate::t!("Close")).tv()
            .on_press(|s: &mut State| s.keys.list = false).child(icon(&icons::CLOSE, 14.0).color(Color::WHITE)));
    let groups = GROUPS.iter().map(|(name, all)| col().w(COLUMN).gap(1.0).child(label(super::word(*name), 12.5, 600.0, white(0.6)).pb(6.0)).children(lines(all)));
    let body = col().key("shortcuts").w(wide).px(26.0).py(22.0).gap(18.0).radius(20.0).max_h_frac(0.92).min_h(0.0).shrink().scroll(ScrollSpec::default())
        .child(head).child(row().w_full().gap(28.0).items_start().flex_wrap().children(groups));
    // A film's picture is under it as often as a page: the player's own panels are darker for that.
    let panel = crate::components::glass_sheet(body, 32.0, if s.play.is_some() { 0.9 } else { 0.62 }).role("dialog").label(crate::t!("Keyboard shortcuts")).lang(crate::i18n::tag())
        .modal(true, |s: &mut State| s.keys.list = false).on_background_press(|_: &mut State| {})
        .on_any_press(|s: &mut State, button, _, tx| mouse(s, button, tx));
    el().key("shortcuts-shade").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.55)).instant_entrances().on_press(|s: &mut State| s.keys.list = false)
        .child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().child(panel))
}

/// A group's lines: a name with every way to do it, once.
fn lines(all: &'static [Shortcut]) -> Vec<El> {
    let mut named: Vec<(&'static str, Do, Vec<String>)> = vec![];
    for k in all.iter().filter(|k| usable(k) && TABLE.iter().any(|(x, _)| std::ptr::eq(*x, *k))) {
        match named.last_mut().filter(|x| x.1 == k.does) {
            Some(x) => x.2.extend(keys_shown(k)),
            None => named.push((k.name, k.does, keys_shown(k))),
        }
    }
    named.into_iter().enumerate().map(|(i, (name, _, keys))| {
        let cap = |t: String| el().h(21.0).min_w(21.0).px(6.0).radius(5.0).center().fill(white(0.12)).border(1.0, white(0.12)).child(label(t, 11.5, 600.0, c(0xE8E8E8)));
        row().key(format!("shortcut-{i}")).w_full().min_h(24.0).gap(10.0).items_center().child(label(super::word(name), 13.5, 450.0, c(INK)).wrap().grow(1.0).shrink().min_w(0.0))
            .child(row().gap(4.0).shrink_by(0.0).children(keys.into_iter().map(cap)))
    }).collect()
}
