//! What there is to watch without a source of one's own (core's free.rs): its channels and movies, as rows on Home and Movies.
use super::*;

/// On Movies and Shows, when there is nothing in them.
pub(super) fn add_source(i: usize) -> El {
    col().w_full().pl(page_start() + content_inset()).pr(right_pad()).gap(14.0)
        .child(label(if i == 1 { "No shows yet." } else { "No movies yet." }, 15.0, 400.0, c(DIM)))
        .child(row().child(pill("Add a source", &icons::PLUS, true).key(format!("browse-add-source-{i}")).tv().on_press(|s: &mut State, tx: &mut Tx| s.set_up(setup::Step::Choose, tx))))
}

fn shelf(s: &State, line: &'static str, title: &str, keys: Vec<String>, cards: Vec<El>) -> El {
    nav_row(s, line, keys.clone(), None, line);
    let heading = row().w_full().pl(page_start() + content_inset()).pr(right_pad()).pt(8.0).child(section_title(title)).row_entry(keys.clone(), Some(line.to_string()), Some(line.to_string()));
    col().key(format!("{line}-row")).w_full().gap(8.0).child(heading).child(carousel_keys(s, line.to_string(), keys, cards))
}

/// The rows: channels and movies on Home (`only` is none), movies alone on Movies.
pub(super) fn rows(s: &State, w: f32, only: Option<bool>) -> Option<El> {
    let f = s.free.as_ref().filter(|f| f.on)?;
    let mut out = col().w_full().gap(12.0);
    let mut any = false;
    if only.is_none() && !f.channels.is_empty() {
        let keys: Vec<String> = f.channels.iter().map(|x| format!("free-{}", x.key)).collect();
        let cards = f.channels.iter().zip(&keys).map(|(x, k)| channel(s, x, k.clone())).collect();
        out = out.child(shelf(s, "free-channels", "Free channels", keys, cards));
        any = true;
    }
    if !f.films.is_empty() {
        let keys: Vec<String> = f.films.iter().map(|x| format!("free-{}", x.key)).collect();
        let ahead = lookahead(&f.films, false, if on_tv() { 4 } else { 8 });
        let rotating = rotation_carousels_on(s) && keys.len() > 1;
        let width = watchlist_width(w);
        let cards = f.films.iter().enumerate().map(|(n, x)| poster_card_in(s, x, width, keys[n].clone(), Some("free-films"), rotating, Some((&ahead, n)))).collect();
        out = out.child(shelf(s, "free-films", "Free movies", keys, cards));
        any = true;
    }
    any.then_some(out)
}

fn channel(s: &State, x: &crate::model::FreeChannel, key: String) -> El {
    let (w, h) = if on_tv() { (214.0, 106.0) } else if compact() { (232.0, 112.0) } else { (264.0, 118.0) };
    let (name, at) = (x.name.clone(), x.key.trim_start_matches("live|").to_string());
    let e = col().key(key).w(w).h(h).px(14.0).py(12.0).gap(6.0).radius(12.0).fill(c(0x1D1D1D)).cursor(Cursor::Pointer)
        .child(row().w_full().h(40.0).gap(11.0).items_center()
            .children((!x.logo.is_empty()).then(|| el().size(52.0, 36.0).center().child(live::picture(s, Some(&x.logo), 52.0, 36.0))))
            .child(label(x.name.clone(), 15.0, 600.0, c(INK)).truncate().grow(1.0).shrink()))
        .child(el().grow(1.0)).child(label(x.about.clone(), 13.0, 400.0, c(DIM)).truncate());
    let e = if on_tv() { e.tv() } else { e.focusable(true).press_on_return().hover_fill(c(0x262626)) };
    e.on_press(move |s: &mut State| s.watch_key(&name, &at))
}
