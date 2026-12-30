//! What there is to watch without a source of one's own (core's free.rs): rows of its channels and movies, for Home and
//! for Discovery with nothing added (discovery.rs).
use super::*;

/// On Movies and Shows, when there is nothing in them.
pub(super) fn add_source(s: &State, i: usize) -> El {
    let add = format!("browse-add-source-{i}");
    // There are no free shows: the way to what there is.
    let elsewhere = i == 1 && discovery::full(s);
    let stops = [add.as_str(), "browse-free"];
    discovery::stops(s, &format!("browse-add-{i}"), if elsewhere { &stops } else { &stops[..1] });
    col().w_full().pl(page_start() + content_inset()).pr(right_pad()).gap(14.0)
        .child(label(if i == 1 { "No shows yet." } else { "No movies yet." }, 15.0, 400.0, c(DIM)))
        .child(row().w_full().gap(10.0).flex_wrap().child(pill("Add a source", &icons::PLUS, true).key(add).tv().on_press(|s: &mut State, tx: &mut Tx| s.set_up(setup::Step::Choose, tx)))
            .children(elsewhere.then(|| pill("Watch what’s free", &icons::PLAY, false).key("browse-free").tv().on_press(|s: &mut State, tx: &mut Tx| s.select(Dest::Home, tx)))))
}

fn shelf(s: &State, line: &str, title: &str, keys: Vec<String>, cards: impl FnOnce(Vec<String>) -> El) -> El {
    nav_row(s, line, keys.clone(), None, line);
    let heading = row().w_full().pl(page_start() + content_inset()).pr(right_pad()).pt(8.0).child(section_title(title)).row_entry(keys.clone(), Some(line.to_string()), Some(line.to_string()));
    col().key(format!("{line}-row")).w_full().gap(8.0).child(heading).child(cards(keys))
}

/// A row of free films. Of a long one a TV and a phone build only what is near the screen, as of every other shelf.
pub(super) fn films(s: &State, line: &str, title: &str, all: &std::sync::Arc<[Card]>, w: f32) -> El {
    let keys: Vec<String> = all.iter().map(|x| format!("free-{}", x.key)).collect();
    let ahead = lookahead(all, false, if on_tv() { 4 } else { 8 });
    let rotating = rotation_carousels_on(s) && keys.len() > 1;
    let width = watchlist_width(w);
    let (items, of) = (all.clone(), line.to_string());
    let card = move |s: &State, n: usize, key: String| poster_card_in(s, &items[n], width, key, Some(&of), rotating, Some((&ahead, n)));
    shelf(s, line, title, keys, |keys| if shelf_virtual_eligible(s, keys.len()) || shelf_goes_round(s, keys.len(), width, w) {
        carousel_round(s, line.to_string(), page_start() + content_inset(), keys, width, w, card)
    } else {
        let cards = keys.iter().enumerate().map(|(n, k)| card(s, n, k.clone())).collect();
        carousel_keys(s, line.to_string(), keys, cards)
    })
}

/// Beside a source of one's own: one row on Home, until it's turned off in Settings.
pub(super) fn home_row(s: &State, w: f32) -> Option<El> {
    let f = s.free.as_ref().filter(|f| f.on && !f.full && !f.films.is_empty())?;
    Some(films(s, "free-films", "Free to watch", &f.films, w))
}

/// The free channels, each with what is on it now, or with what it is when it doesn't say.
pub(super) fn on_now(s: &State, f: &Free) -> El {
    let keys: Vec<String> = f.channels.iter().map(|x| format!("free-{}", x.key)).collect();
    shelf(s, "free-channels", "On now", keys, |keys| {
        let cards = f.channels.iter().zip(&keys).map(|(x, k)| channel(s, x, k.clone())).collect();
        carousel_keys(s, "free-channels".into(), keys, cards)
    })
}

/// A channel's card: its logo and its name, or its name alone, larger; under it what is on, or what the channel is.
fn channel(s: &State, x: &crate::model::FreeChannel, key: String) -> El {
    let (w, h) = if on_tv() { (214.0, 106.0) } else if compact() { (232.0, 112.0) } else { (264.0, 118.0) };
    let (name, at) = (x.name.clone(), x.key.trim_start_matches("live|").to_string());
    // A logo that hasn't come, or never does, leaves no hole beside the name.
    let top = if !live::pictured(s, &x.logo, 52.0, 36.0) {
        let size = if on_tv() { 17.0 } else { 19.0 };
        row().w_full().child(label(x.name.clone(), size, 700.0, c(INK)).font(TextStyle::new(size, 700.0).lh(size * 1.2)).wrap().max_lines(2).grow(1.0).shrink())
    } else {
        row().w_full().h(40.0).gap(11.0).items_center().child(el().size(52.0, 36.0).center().child(live::picture(s, Some(&x.logo), 52.0, 36.0))).child(label(x.name.clone(), 16.0, 700.0, c(INK)).wrap().max_lines(2).grow(1.0).shrink())
    };
    let e = col().key(key).w(w).h(h).px(14.0).py(13.0).gap(6.0).radius(12.0).fill(c(0x1D1D1D)).border(1.0, white(0.07)).cursor(Cursor::Pointer)
        .child(top).child(el().grow(1.0)).child(match s.free_now.now.get(&x.key) {
            Some(title) => label(title.clone(), 13.0, 500.0, c(0xD8D5D0)).truncate(),
            None => label(x.what.clone(), 13.0, 400.0, c(DIM)).truncate(),
        });
    let e = if on_tv() { e.tv() } else { e.focusable(true).press_on_return().hover_fill(c(0x262626)) };
    e.on_act(move |s: &mut State| s.watch_key(&name, &at))
}
