//! The cross-layout accessibility, overflow and redraw checks: representative screens in every language must audit
//! cleanly, fit horizontally and keep their geometry across a redraw. Run as PC, phone and TV by tools/dev/apptests.sh.

use crate::i18n::{install, lock_locale, LanguagePref};
use crate::{Dest, State};
use rune::{col, el, text, Cx, El, Env, OverflowKind, Runtime, TextStyle, Tx};

struct English;
impl English {
    fn guard() -> Self { install(LanguagePref::En); Self }
}
impl Drop for English { fn drop(&mut self) { install(LanguagePref::En); } }

/// Checks one rendered screen's structural accessibility, horizontal layout and root language. The caller checks the
/// words are the chosen locale's.
pub(crate) fn check_screen(rt: &Runtime<State>, screen: &str) {
    let audit = rt.a11y_audit();
    assert!(audit.is_empty(), "{screen}: accessibility audit failed: {audit:?}");
    let overflow = rt.overflow_warnings();
    assert!(overflow.is_empty(), "{screen}: layout overflow: {overflow:?}");
    let tag = crate::i18n::tag();
    let tree = rt.accessibility_tree();
    assert!(tree.nodes.iter().any(|(_, node)| node.language() == Some(tag)), "{screen}: no accessibility node carries the root language {tag:?}");
    let wrong: Vec<&str> = tree.nodes.iter().filter_map(|(_, node)| node.language()).filter(|lang| !lang.is_empty() && *lang != tag).collect();
    assert!(wrong.is_empty(), "{screen}: accessibility nodes carry another language: {wrong:?}");
}

fn settings_runtime(page: crate::ui::settings::Page) -> Runtime<State> {
    crate::ui::downloads::testkit::view(move |s| {
        s.library = Some(Default::default());
        s.dest = Dest::Settings;
        s.settings_page = Some(page);
    }, crate::ui::view)
}

fn geometry(rt: &Runtime<State>) -> Vec<(String, [f32; 4])> {
    let mut all: Vec<(String, [f32; 4])> = rt.elements().into_iter().map(|e| (e.path, e.rect)).collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

fn settle(rt: &mut Runtime<State>) {
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt.settle_all();
}

/// Settings > Playback and Settings > Appearance have no audit issue, no horizontal overflow and the active language
/// on the accessibility tree in every language and at this run's layout size.
#[test]
fn representative_screens_audit_cleanly_and_fit_in_every_language() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    for pref in [LanguagePref::En, LanguagePref::Es, LanguagePref::Fr, LanguagePref::De, LanguagePref::PtBr] {
        install(pref);
        for (page, screen) in [(crate::ui::settings::Page::Playback, "settings-playback"), (crate::ui::settings::Page::Look, "settings-appearance")] {
            let rt = settings_runtime(page);
            check_screen(&rt, screen);
        }
    }
}

/// A second runtime built from the same inputs lays out identically, and invalidating the first for a full redraw
/// leaves its keyed geometry unchanged.
#[test]
fn a_cloned_runtime_redraws_to_the_same_geometry() {
    let _locale = lock_locale();
    let _rune = rune::labels::test_lock();
    let _english = English::guard();
    install(LanguagePref::En);
    let mut rt = settings_runtime(crate::ui::settings::Page::Playback);
    settle(&mut rt);
    let before = geometry(&rt);
    let mut cloned = settings_runtime(crate::ui::settings::Page::Playback);
    settle(&mut cloned);
    assert_eq!(geometry(&cloned), before, "a cloned runtime laid out differently");
    rt.invalidate();
    for _ in 0..3 { rt.frame(1.0 / 60.0); }
    settle(&mut rt);
    assert_eq!(geometry(&rt), before, "the geometry changed after a redraw");
}

fn bare_control_view(_: &(), _: &mut Cx<()>) -> El {
    col().key("root").size(400.0, 120.0)
        .child(el().key("unlabelled-control").role("button").focusable(true).size(48.0, 48.0).on_press(|_: &mut (), _: &mut Tx| {}))
        .child(el().key("named-control").role("button").label("Close").focusable(true).size(48.0, 48.0).on_press(|_: &mut (), _: &mut Tx| {}))
}

/// A control with no accessible name is reported as UnnamedControl; a labelled one beside it is not.
#[test]
fn an_unlabelled_control_is_reported_by_the_audit() {
    let mut rt = Runtime::new((), bare_control_view, (400.0, 120.0), Env::new(true, 1.0));
    for _ in 0..3 { rt.frame(1.0 / 60.0); }
    let unnamed: Vec<String> = rt.a11y_audit().into_iter().filter(|i| i.rule == rune::A11yAuditRule::UnnamedControl).filter_map(|i| i.key).collect();
    assert_eq!(unnamed, vec!["unlabelled-control".to_string()], "the unlabelled button, and neither the named one nor none at all");
}

fn sixty_point_view(_: &(), _: &mut Cx<()>) -> El {
    col().key("overflow-root").size(360.0, 160.0)
        .child(text("A long unwrapped label at sixty points that cannot fit inside its box").key("sixty-point-line").font(TextStyle::new(60.0, 400.0)).w(60.0))
}

/// A 60pt line left unwrapped inside a narrow box is reported as UnwrappedText with more than 60pt past the box.
#[test]
fn a_sixty_point_line_that_does_not_wrap_is_reported_as_overflow() {
    let mut rt = Runtime::new((), sixty_point_view, (360.0, 160.0), Env::new(true, 1.0));
    rt.frame(1.0 / 60.0);
    let warnings = rt.overflow_warnings();
    let line = warnings.iter().find(|w| w.kind == OverflowKind::UnwrappedText && w.path.ends_with("sixty-point-line"))
        .unwrap_or_else(|| panic!("no UnwrappedText warning at sixty-point-line: {warnings:?}"));
    assert!(line.overflow_pt > 60.0, "expected the line to exceed its box by more than 60pt, got {}", line.overflow_pt);
}
