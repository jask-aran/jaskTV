//! What a phone offers when jaskTV's icon is held (android/src/AppIcon.kt): the title watched last, Live TV, Search and Remote.
//! Android calls them app shortcuts; ui/shortcuts.rs is the keyboard's. Each is a link, `jasktv://open/<page>`, which
//! notices.rs opens as it does a tapped notification's: it never starts anything.
use serde_json::{Value, json};

use crate::State;

/// The title watched last by this profile (the one mod+R resumes on a computer), with the link to its page, and its poster.
fn last(s: &State) -> Option<(Value, Option<String>)> {
    let w = s.watching.iter().max_by_key(|w| w.updated_at)?;
    let (card, kind) = (&w.card, if w.card.show { "show" } else { "movie" });
    let name = if card.title.is_empty() { &w.name } else { &card.title };
    let open = match card.tmdb {
        Some(id) if id > 0 => format!("{kind}/{id}/{}", crate::enc(name)),
        // One no film database knows is found by its name in the library.
        _ => format!("mine-{kind}/{}/{}", crate::enc(&card.key), crate::enc(name)),
    };
    Some((json!({ "name": name, "open": open }), card.poster.clone()))
}

/// Has the icon offer what there is now. Called wherever what is being watched changes; the same again costs nothing.
pub(crate) fn tell(s: &State) { say(s, last(s)) }

/// The account was left from somewhere else: its title goes at once, whatever is still on the pages here.
pub(crate) fn forget(s: &State) { say(s, None) }

#[cfg(not(target_os = "android"))]
fn say(s: &State, last: Option<(Value, Option<String>)>) { let _ = (s, last); }

#[cfg(target_os = "android")]
fn say(s: &State, last: Option<(Value, Option<String>)>) {
    use std::sync::Mutex;
    static TOLD: Mutex<Option<Value>> = Mutex::new(None);
    // Before it is set up there is nothing on any of the pages.
    if !crate::notices::phone() || !(s.prefs.welcomed || s.in_account()) { return; }
    let (title, poster) = last.unwrap_or((Value::Null, None));
    let all = json!({ "title": title, "remote": crate::devices::linked() });
    {
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        if told.as_ref() == Some(&all) { return; }
        *told = Some(all.clone());
    }
    crate::android::notice("icon", all.to_string());
    let Some(poster) = poster else { return };
    crate::net::image_bytes(&s.handle, crate::net::image(&poster, "w342"), false, move |_, bytes| {
        if TOLD.lock().unwrap_or_else(|e| e.into_inner()).as_ref() != Some(&all) { return; }
        let (Some(bytes), Some(dir)) = (bytes, rune::android::files_dir()) else { return };
        // AppIcon.kt reads it and takes it away again.
        if std::fs::write(dir.join("icon-title"), bytes).is_err() { return; }
        let mut all = all;
        all["title"]["picture"] = json!(true);
        crate::android::notice("icon", all.to_string());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Card, Dest, Watching, model};
    use rune::{App, AppSpec};

    fn runtime() -> rune::Runtime<State> {
        let app = App::new(AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        rune::Runtime::new(s, crate::ui::view, (900.0, 700.0), rune::Env::new(true, 1.0))
    }

    fn watched(title: &str, show: bool, tmdb: Option<i64>, at: i64) -> Watching {
        Watching { name: title.into(), updated_at: at, card: Card { key: format!("k:{title}"), title: title.into(), show, tmdb, ..Default::default() }, ..Default::default() }
    }
    fn library(watching: Vec<Watching>) -> model::Library { model::Library { watching, ..Default::default() } }
    fn link(s: &State) -> Option<String> { last(s).map(|(t, _)| format!("jasktv://open/{}", t["open"].as_str().unwrap())) }

    #[test]
    fn the_title_watched_last_opens_its_page_and_plays_nothing() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            assert!(last(s).is_none());
            s.library_came(library(vec![watched("Dune: Part Two", false, Some(693_134), 5), watched("Foundation", true, Some(93740), 9)]));
            assert_eq!(last(s).unwrap().0["name"], "Foundation");
            let url = link(s).unwrap();
            s.accept_open_url(&url, tx);
            let on = s.open.last().expect("its page");
            assert_eq!((on.card.tmdb, on.card.show, on.card.title.as_str()), (Some(93740), true, "Foundation"));
            assert!(s.play.is_none());
            // Only in a playlist, with a name that has a slash in it.
            s.library_came(library(vec![watched("Home/Away", false, None, 9)]));
            let url = link(s).unwrap();
            s.accept_open_url(&url, tx);
            let on = s.open.last().expect("its page");
            assert_eq!((on.card.key.as_str(), on.card.title.as_str(), on.card.mine, on.card.show), ("k:Home/Away", "Home/Away", true, false));
            assert!(s.play.is_none());
        });
    }

    #[test]
    fn the_title_is_the_profiles_and_goes_when_signed_out() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            let of = |on: &str| json!({ "profiles": [{ "id": "main", "name": "Jask", "active": on == "main" }, { "id": "sam", "name": "Sam", "active": on == "sam" }] });
            s.take_profiles(of("main"), tx);
            s.library_came(library(vec![watched("Foundation", true, Some(93740), 9)]));
            s.take_profiles(of("sam"), tx);
            assert!(last(s).is_none(), "gone before the other profile's library is here");
            s.library_came(library(vec![watched("Dune", false, Some(438_631), 9)]));
            assert_eq!(last(s).unwrap().0["name"], "Dune");
            s.forget_account();
            assert!(last(s).is_none());
        });
    }

    #[test]
    fn live_tv_and_search_open_from_any_page_and_from_the_sign_in_page() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.show_sign_in = true;
            s.accept_open_url("jasktv://open/live", tx);
            assert!(!s.show_sign_in && s.dest == Dest::Live && s.play.is_none());
            // From the Library's own search, which looks through that alone.
            s.select(Dest::Library, tx);
            s.library_came(model::Library { owned: vec![Card::default()], ..Default::default() });
            s.show_sign_in = true;
            s.accept_open_url("jasktv://open/search", tx);
            assert!(!s.show_sign_in && s.search_open && s.search_scope == 0 && s.play.is_none());
            // Over a title it goes back to; a second time it's still the search.
            s.accept_open_url("jasktv://open/show/1399/A%20Show", tx);
            s.accept_open_url("jasktv://open/search", tx);
            assert!(s.search_open && s.open.is_empty());
            s.accept_open_url("jasktv://open/live", tx);
            assert!(!s.search_open && s.dest == Dest::Live);
        });
    }

    #[test]
    fn before_it_is_set_up_a_link_leaves_the_first_page_there() {
        let mut rt = runtime();
        rt.update(|s, tx| {
            s.prefs.welcomed = false;
            s.account = Some(crate::Account { account: "standalone".into(), ..Default::default() });
            s.playlists = Some(vec![]);
            assert!(s.welcome_shown());
            s.accept_open_url("jasktv://open/search", tx);
            assert!(!s.search_open && s.welcome_shown());
        });
    }
}
