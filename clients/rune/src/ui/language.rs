//! Settings > Language: one row per choice, English first so it is always one press away, and Device language second.
//! Choosing a row applies at once through i18n_store, which saves this device's choice and posts the profile.
use super::*;
use crate::i18n::LanguagePref;

/// The choice shown ticked: the active profile's explicit language; otherwise this device's own saved choice, which
/// is what `apply_profile_language` installs when the profile has none or core is old or unreachable.
fn chosen(s: &State) -> LanguagePref {
    let id = s.profile().map_or(s.prefs.active_profile.as_str(), |p| p.id.as_str());
    s.prefs.profile_languages.get(id)
        .and_then(|code| LanguagePref::parse(code))
        .filter(|pref| *pref != LanguagePref::Auto)
        .unwrap_or_else(|| LanguagePref::parse(&s.prefs.language).unwrap_or_default())
}

/// The language Auto currently resolves to, shown beside the Device language row.
fn effective_label() -> &'static str {
    LanguagePref::parse(crate::i18n::tag()).unwrap_or(LanguagePref::En).label()
}

fn language_row(s: &State, pref: LanguagePref, current: LanguagePref, effective: &'static str) -> El {
    let selected = pref == current;
    let name = pref.label();
    let full = if pref == LanguagePref::Auto {
        crate::tf!("settings.deviceLanguageNamed", "name" => name, "language" => effective)
    } else if pref.beta() {
        crate::tf!("settings.betaName", "name" => name, "beta" => crate::t!("Beta"))
    } else {
        name.to_owned()
    };
    let accessible = if selected { crate::tf!("settings.languageSelected", "name" => &full) } else { full.clone() };
    let title_size = if on_tv() { tv_metrics::SETTINGS_TITLE } else { 14.0 };
    let mut words = col().grow(1.0).shrink().min_w(0.0).gap(2.0)
        .child(label(name, title_size, if selected { 600.0 } else { 500.0 }, c(INK)).wrap());
    if pref == LanguagePref::Auto {
        words = words.child(label(crate::tf!("settings.deviceLanguageNow", "language" => effective), if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 400.0, white(0.55)).wrap());
    }
    let mut line = row().key(format!("language-{}", pref.code())).role("radio").label(accessible).checked(selected)
        .w_full().min_h(if on_tv() { tv_metrics::SETTINGS_ROW_MIN_H } else { 52.0 }).px(if on_tv() { 14.0 } else { 16.0 }).py(9.0).gap(12.0).items_center()
        .fill(white(if selected { 0.14 } else { 0.0 })).hover_fill(white(0.08)).cursor(Cursor::Pointer)
        .focusable(true).press_on_return().tv()
        .on_press(move |s: &mut State, tx: &mut Tx| { s.prefs_note = None; s.set_language(pref, tx); })
        .child(words);
    if pref.beta() {
        line = line.child(label(crate::t!("Beta"), if on_tv() { tv_metrics::CAPTION } else { 11.0 }, 600.0, white(0.7)).wrap()
            .px(7.0).py(2.0).radius(9.0).fill(white(0.1)));
    }
    if selected { line = line.child(icon(&icons::CHECK, 16.0).color(c(INK))); }
    if on_tv() && pref == LanguagePref::En { line = line.autofocus(); }
    line
}

pub(super) fn page(s: &State, _w: f32) -> Vec<El> {
    let current = chosen(s);
    let effective = effective_label();
    let order = [LanguagePref::En, LanguagePref::Auto, LanguagePref::Es, LanguagePref::Fr, LanguagePref::De, LanguagePref::PtBr];
    vec![card(order.into_iter().map(|pref| language_row(s, pref, current, effective)).collect())
        .role("radiogroup").label(crate::t!("Language")).lang(crate::i18n::tag())]
}
