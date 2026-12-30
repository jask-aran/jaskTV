//! The list a right-click on zedTV's taskbar icon opens (Windows' jump list): Live TV and Search, and under Continue watching
//! the last few titles of the profile this PC is on. Every entry opens a page and plays nothing.
//!
//! Windows keeps the list and shows it with zedTV closed too, so titles go from it the moment they're no longer this
//! person's to see: another profile, signing out, or the switch in Appearance.
use crate::{enc, model::Watching, State};

/// As many as fit under a pointer without looking for one.
const TITLES: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub title: String,
    /// Given to zedTV as it's started, which hands it to the one that runs (`State::open_notice`).
    pub link: String,
    pub detail: String,
}

pub(crate) const PAGES: [(&str, &str); 2] = [("Live TV", "jasktv://open/live"), ("Search", "jasktv://open/search")];

/// The same two pages in the active language, for the taskbar list Windows keeps after the app closes.
pub(crate) fn pages() -> [(&'static str, &'static str); 2] { [(crate::t!("Live TV"), PAGES[0].1), (crate::t!("Search"), PAGES[1].1)] }

/// The titles watched last. Not those marked NSFW, whoever is at the PC can see this.
pub(crate) fn titles(watching: &[Watching]) -> Vec<Entry> {
    let mut last: Vec<&Watching> = watching.iter().filter(|w| !w.card.nsfw && !w.card.title.is_empty()).collect();
    last.sort_by_key(|w| std::cmp::Reverse(w.updated_at));
    let mut out: Vec<Entry> = Vec::new();
    for w in last {
        let Some(id) = w.card.tmdb.filter(|id| *id > 0) else { continue };
        // The page finds its own name; a link has a length it must keep to.
        let short: String = w.card.title.chars().take(60).collect();
        let link = format!("jasktv://open/{}/{id}/{}", if w.card.show { "show" } else { "movie" }, enc(&short));
        if out.iter().any(|e| e.link == link) { continue; }
        out.push(Entry { title: w.card.title.clone(), link, detail: w.detail.clone().unwrap_or_default() });
        if out.len() == TITLES { break; }
    }
    out
}

impl State {
    /// The titles the list has now: none when they were turned off.
    pub(crate) fn jump_titles(&self) -> Vec<Entry> { if self.prefs.taskbar_titles { titles(&self.watching) } else { Vec::new() } }

    pub(crate) fn show_jump_list(&self) {
        #[cfg(windows)]
        crate::tray::jump_list(self.jump_titles());
    }

    /// Whoever used this PC is no longer the one who does: what is about them goes from outside the window, at once.
    pub(crate) fn someone_left(&mut self) {
        #[cfg(any(windows, test))]
        self.telling.forget();
        #[cfg(windows)]
        { crate::tray::jump_list(Vec::new()); crate::tray::take_back(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Card;

    fn w(id: i64, show: bool, at: i64) -> Watching {
        Watching { card: Card { tmdb: Some(id), show, title: format!("Title {id}"), ..Default::default() }, detail: Some("S1 E2".into()), updated_at: at, ..Default::default() }
    }

    #[test]
    fn the_jump_list_has_the_last_titles_once_each() {
        let mut all: Vec<Watching> = (1..=8).map(|n| w(n, n % 2 == 0, n * 10)).collect();
        // The same show twice, one nobody knows, and one that isn't for everyone's eyes.
        all.push(w(8, true, 95));
        all.push(Watching { card: Card { title: "A file".into(), ..Default::default() }, updated_at: 99, ..Default::default() });
        all.push(Watching { card: Card { nsfw: true, ..w(9, false, 0).card }, updated_at: 98, ..Default::default() });
        let got = titles(&all);
        assert_eq!(got.iter().map(|e| e.link.as_str()).collect::<Vec<_>>(), ["jasktv://open/show/8/Title%208", "jasktv://open/movie/7/Title%207", "jasktv://open/show/6/Title%206", "jasktv://open/movie/5/Title%205", "jasktv://open/show/4/Title%204"]);
        assert_eq!((got[0].title.as_str(), got[0].detail.as_str()), ("Title 8", "S1 E2"));
        assert!(titles(&[]).is_empty());
    }

    #[test]
    fn a_link_stays_short_and_whole() {
        let mut long = w(1, false, 1);
        long.card.title = "\"é % \\".repeat(100);
        let e = &titles(&[long])[0];
        assert!(e.link.len() < 1000 && !e.link.contains(['"', ' ', '\\']), "{}", e.link);
    }

    #[test]
    fn the_pages_in_the_taskbar_list_follow_the_active_language() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        struct English;
        impl Drop for English { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _english = English;
        crate::i18n::install(crate::i18n::LanguagePref::En);
        assert_eq!(pages(), [("Live TV", PAGES[0].1), ("Search", PAGES[1].1)]);
        crate::i18n::install(crate::i18n::LanguagePref::De);
        let got = pages();
        assert_eq!(got[0].0, "Live-TV");
        assert_eq!(got[1].0, "Suche");
        assert_eq!((got[0].1, got[1].1), (PAGES[0].1, PAGES[1].1), "the links are not translated");
    }

    #[test]
    fn titles_can_be_left_out_and_every_entry_opens_a_page_and_plays_nothing() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let mut rt = rune::Runtime::new(s, crate::ui::view, (900.0, 700.0), rune::Env::new(true, 1.0));
        rt.update(|s, tx| {
            s.watching = vec![w(1399, true, 5)];
            let titles = s.jump_titles();
            assert_eq!(titles.len(), 1);
            s.accept_open_url(&titles[0].link, tx);
            assert!(s.open.last().is_some_and(|o| o.card.tmdb == Some(1399) && o.card.show) && s.play.is_none());
            s.accept_open_url(PAGES[0].1, tx);
            assert!(s.dest == crate::Dest::Live && s.open.is_empty() && s.play.is_none());
            s.accept_open_url(PAGES[1].1, tx);
            assert!(crate::ui::searching(s) && s.play.is_none());
            s.prefs.taskbar_titles = false;
            assert!(s.jump_titles().is_empty());
        });
    }

    #[test]
    fn another_profile_or_signing_out_leaves_no_titles() {
        let app = rune::App::new(rune::AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let of = |on: &str| serde_json::json!({ "profiles": [{ "id": "main", "name": "Jask", "active": on == "main" }, { "id": "sam", "name": "Sam", "active": on == "sam" }] });
        let mut rt = rune::Runtime::new(s, crate::ui::view, (900.0, 700.0), rune::Env::new(true, 1.0));
        rt.update(|s, tx| {
            s.take_profiles(of("main"), tx);
            s.watching = vec![w(1, false, 1)];
            s.take_profiles(of("sam"), tx);
            assert!(s.jump_titles().is_empty());
            s.watching = vec![w(2, false, 1)];
            s.forget_account();
            assert!(s.jump_titles().is_empty());
        });
    }
}
