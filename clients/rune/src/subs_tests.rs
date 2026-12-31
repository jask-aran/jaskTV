//! The events are as FFmpeg writes them (`ffmpeg -i x.srt -f ass -`), but for its order field in front.
use super::*;

const HEAD: &str = "\u{feff}[Script Info]\r\nScriptType: v4.00+\r\nPlayResX: 1280\r\nPlayResY: 720\r\n\r\n[V4+ Styles]\r\n\
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\r\n\
Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,3,1,2,64,64,36,1\r\n\
Style: Sign,Arial,60,&H0000FFFF,&H000000FF,&H00FF0000,&H00000000,-1,0,0,0,100,100,0,0,3,2,0,8,10,10,20,1\r\n";

fn up(script: Option<&str>, events: &[&str]) -> Subtitles {
    Subtitles { language: "eng".into(), script: script.map(|h| Arc::new(Script::of(h))),
        cues: events.iter().map(|e| Cue { from: 1.0, to: 3.0, event: e.to_string() }).collect(), picture: None }
}
fn near(a: f32, b: f32) -> bool { (a - b).abs() < 0.0005 }

/// A script shared by two snapshots is the same without comparing its styles; separate copies are still compared by content.
#[test]
fn a_shared_ass_script_is_not_compared_again() {
    let script = Arc::new(Script::of(HEAD));
    let one = Subtitles { script: Some(script.clone()), ..Default::default() };
    let two = Subtitles { script: Some(script), ..Default::default() };
    let _ = take_script_compares();
    assert_eq!(one, two);
    assert_eq!(take_script_compares(), 0, "a shared ASS script's styles were compared again");
    let separate = Subtitles { script: Some(Arc::new(Script::of(HEAD))), ..Default::default() };
    assert_eq!(one, separate, "two copies of the same script are equal");
    assert!(take_script_compares() > 0, "separate scripts are compared by their content");
    let other = Subtitles { script: Some(Arc::new(Script::of("[Script Info]\nPlayResX: 640\n"))), ..Default::default() };
    assert_ne!(one, other);
    assert_ne!(one, Subtitles::default(), "a script is not no script");
}

#[test]
fn plain_text_keeps_its_italics_breaks_and_places() {
    let got = lines(&up(None, &["0,0,Default,,0,0,0,,{\\i1}Who is there?{\\i0}\\NIt is {me} \\o/ & co", "1,0,Default,,0,0,0,,{\\an8}{\\c&HFFFF&}Up here{\\c} {\\b1}now{\\b0}"]), true);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].words, "Who is there?\nIt is {me} \\o/ & co");
    assert_eq!(got[0].marks, [Mark { from: 0, to: 13, italic: true, ..Default::default() }]);
    assert_eq!((got[0].row, got[0].column, got[0].look, got[0].language.as_str(), got[0].from, got[0].to), (Row::Bottom, Column::Centre, None, "eng", 1.0, 3.0));
    assert_eq!((got[1].words.as_str(), got[1].row), ("Up here now", Row::Top));
    assert_eq!(got[1].marks, [Mark { from: 0, to: 7, ink: Some(0xFFFF00), ..Default::default() }, Mark { from: 8, to: 11, bold: true, ..Default::default() }]);
    // In one's own style only the slant and the place are left of that.
    let mine = lines(&up(None, &["1,0,Default,,0,0,0,,{\\an7}{\\c&HFFFF&}Up {\\i1}here"]), false);
    assert_eq!((mine[0].row, mine[0].column), (Row::Top, Column::Centre));
    assert_eq!(mine[0].marks, [Mark { from: 3, to: 7, italic: true, ..Default::default() }]);
}

#[test]
fn what_both_sides_escape_comes_out_as_it_was() {
    // FFmpeg's and Subtitles.kt's way of writing "{", "}" and "\" that are part of the words.
    let got = lines(&up(None, &["0,0,Default,,0,0,0,,\\{{}a} b\\\u{2060}N \\hc", "1,0,Default,,0,0,0,,{\\r\\i1\\c&H0000FF&}é{\\r}—ü\\N"]), true);
    assert_eq!(got[0].words, "{a} b\\N \u{a0}c");
    assert_eq!(got[1].words, "é—ü");
    assert_eq!(got[1].marks, [Mark { from: 0, to: 2, italic: true, ink: Some(0xFF0000), ..Default::default() }]);
}

#[test]
fn ass_keeps_its_look_or_takes_the_persons() {
    let events = ["0,0,Default,,0,0,0,,Hello, {\\i1}you{\\i0}", "1,1,Sign,,0,0,0,,{\\pos(320,180)}SHOP", "2,0,Nobody,,0,0,90,,Unknown style"];
    let own = lines(&up(Some(HEAD), &events), true);
    let look = own[0].look.unwrap();
    assert!(near(look.size, 48.0 / 720.0) && near(look.outline, 3.0 / 720.0) && near(look.margins[2], 0.05) && look.pos.is_none() && look.ground.is_none());
    assert_eq!((own[0].words.as_str(), own[0].marks.len()), ("Hello, you", 1));
    assert_eq!(own[1].words, "Unknown style");
    assert!(near(own[1].look.unwrap().margins[2], 90.0 / 720.0), "the line's own margin, in the style there is");
    // A sign: drawn last, on its spot, yellow in a blue box.
    let sign = own[2].look.unwrap();
    assert_eq!((own[2].words.as_str(), own[2].row, sign.ink, sign.ground), ("SHOP", Row::Top, 0xFFFF00, Some((0x0000FF, 1.0))));
    assert!(sign.pos.is_some_and(|p| near(p.0, 0.25) && near(p.1, 0.25)));
    let mine = lines(&up(Some(HEAD), &events), false);
    assert!(mine[0].look.is_none() && mine[1].look.is_none());
    assert_eq!(mine[2].look, Some(sign), "a sign says nothing anywhere else");
}

#[test]
fn drawings_glows_and_moving_dont_show_as_words() {
    let events = ["0,0,Default,,0,0,0,,{\\p1}m 0 0 l 100 0 100 100{\\p0}", "1,0,Default,,0,0,0,,{\\blur4\\bord5}Same", "2,0,Default,,0,0,0,,Same", "3,0,Default,,0,0,0,,{\\k20}Sing {\\kf30}along{\\t(0,500,\\fs90\\c&HFF&)}", "4,0,Default,,0,0,0,,{a remark}  "];
    let mine = lines(&up(Some(HEAD), &events), false);
    assert_eq!(mine.iter().map(|l| l.words.as_str()).collect::<Vec<_>>(), ["Same", "Sing along"]);
    let own = lines(&up(Some(HEAD), &events), true);
    assert_eq!(own.len(), 3, "a glow under its line is a line of its own there");
    assert!(near(own[2].look.unwrap().size, 48.0 / 720.0) && own[2].marks.is_empty(), "what it turns into isn't what it is");
}

#[test]
fn broken_files_are_read_as_far_as_they_go() {
    assert!(lines(&up(None, &["", "1,2,3", "x,y,Default,,a,b,c,,"]), true).is_empty());
    assert_eq!(lines(&up(None, &["0,0,D,,0,0,0,,Open {\\i1 brace"]), true)[0].words, "Open {\\i1 brace");
    let empty = Script::of("nothing");
    assert_eq!((empty.wide, empty.tall), (384.0, 288.0));
    // The first ASS counts its places another way, and gives its colours in plain numbers.
    let old = Script::of("[Script Info]\nPlayResY: 480\n[V4 Styles]\nFormat: Name, Fontsize, PrimaryColour, BackColour, Alignment\nStyle: *Default,30,65535,0,6\n");
    let st = old.style("Default");
    assert_eq!((old.wide, st.ink, st.row, st.column), (640.0, 0xFFFF00, Row::Top, Column::Centre));
    assert_eq!((place(1, false), place(9, false), place(10, true), place(0, false)), ((Row::Bottom, Column::Left), (Row::Top, Column::Right), (Row::Middle, Column::Centre), (Row::Bottom, Column::Centre)));
}

#[test]
fn javas_strings_keep_their_emoji() {
    assert_eq!(from_java("Été 日本 {\\i1}".as_bytes()), "Été 日本 {\\i1}");
    assert_eq!(from_java(&[0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80, b'!']), "😀!");
    assert_eq!(from_java(&[b'a', 0xE2]), "a\u{2000}", "cut short, but no panic");
}

#[test]
fn a_line_read_twice_is_there_once() {
    let e = "7,0,Default,,0,0,0,,Hello";
    assert_eq!(lines(&up(Some(HEAD), &[e, e]), true).len(), 1);
}

#[test]
fn later_is_later() {
    let _lock = crate::i18n::lock_locale();
    // Two seconds later: at 12 s the film shows what the file has at 10 s.
    assert_eq!((asked(12.0, 2000), asked(12.0, -2000), asked(12.0, 0)), (10.0, 14.0, 12.0));
    assert_eq!((timing_words(300), timing_words(-1200), timing_words(0)), ("0.3 s later".into(), "1.2 s earlier".into(), "As in the file".into()));
}

#[test]
fn a_timing_is_of_one_copy() {
    let mut all = vec![];
    set_timing(&mut all, "movie|a|1", 300);
    set_timing(&mut all, "movie|b|1", -500);
    assert_eq!((timing(&all, "movie|a|1"), timing(&all, "movie|b|1"), timing(&all, "movie|c|1")), (300, -500, 0));
    set_timing(&mut all, "movie|a|1", 0);
    assert_eq!(all.len(), 1, "nothing to keep of one that's as in its file");
    set_timing(&mut all, "movie|a|1", 9_000_000);
    assert_eq!(timing(&all, "movie|a|1"), FURTHEST);
    for i in 0..300 { set_timing(&mut all, &format!("x{i}"), 100); }
    assert_eq!((all.len(), timing(&all, "x299"), timing(&all, "movie|a|1")), (200, 100, 0), "the oldest go first");
}

#[test]
fn sizes_suit_the_screen() {
    let (couch, desk, hand) = (text_size(Screen::Couch, 1, 960.0, 540.0), text_size(Screen::Desk, 1, 1440.0, 900.0), text_size(Screen::Hand, 1, 850.0, 393.0));
    assert!((26.0..28.0).contains(&couch) && (28.0..31.0).contains(&desk) && (19.0..22.0).contains(&hand), "{couch} {desk} {hand}");
    assert!(text_size(Screen::Hand, 1, 393.0, 850.0) >= 15.0, "held upright they can still be read");
    for w in STEPS.windows(2) { assert!(w[0] < w[1]); }
    assert!(text_size(Screen::Hand, 200, 393.0, 850.0) <= 393.0 * 0.12);
}

#[test]
fn a_picture_grows_from_its_foot_and_stays_in() {
    let how = |scale, lift, clear| How { later_ms: 0, scale, lift, clear, ..Default::default() };
    let at = [0.3, 0.85, 0.4, 0.1];
    let same = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| near(*a, b));
    assert!(same(fitted(at, &how(1.0, 0.0, 0.0)), at));
    assert!(same(fitted(at, &how(1.5, 0.0, 0.0)), [0.2, 0.8, 0.6, 0.15]), "its foot is where it was");
    assert!(same(fitted(at, &how(1.0, 0.1, 0.0)), [0.3, 0.75, 0.4, 0.1]));
    assert!(same(fitted(at, &how(1.0, 0.0, 0.3)), [0.3, 0.6, 0.4, 0.1]), "over the controls");
    assert!(same(fitted([0.3, 0.05, 0.4, 0.1], &how(1.5, 0.1, 0.3)), [0.2, 0.05, 0.6, 0.15]), "one at the top stays there");
    let [x, y, w, h] = fitted([0.0, 0.8, 0.9, 0.2], &how(1.9, 0.0, 0.0));
    assert!(x >= 0.0 && y >= 0.0 && x + w <= 1.001 && y + h <= 1.001, "{x} {y} {w} {h}");
}

#[test]
fn looks_from_another_version_are_kept_to_what_there_is() {
    let read: Style = serde_json::from_str(r#"{"ink":9,"back":9,"strength":9,"weight":9,"own":false,"glow":3}"#).unwrap();
    assert_eq!(read.sane(), Style { ink: 3, back: BOX, strength: 2, weight: 2, own: false });
    assert_eq!(serde_json::from_str::<Style>("{}").unwrap(), Style::default());
    for (i, p) in PRESETS.iter().enumerate() { assert_eq!((p.preset(), Style { own: false, ..*p }.preset()), (Some(i), Some(i))); }
    assert_eq!(Style { ink: 3, ..PRESETS[0] }.preset(), None);
    assert!(INKS.iter().zip(INK_NAMES).all(|(a, b)| a.0 == b));
}

#[test]
fn tracks_are_called_by_their_language_and_what_sets_them_apart() {
    let _lock = crate::i18n::lock_locale();
    let name = |code: &str, title: &str, forced| track_name(code, title, forced);
    assert_eq!(name("eng", "", false), "English");
    assert_eq!(name("eng", "SDH", false), "English · SDH");
    assert_eq!(name("spa", "Latin American Spanish", false), "Latin American Spanish");
    assert_eq!(name("eng", "", true), "English · Forced");
    assert_eq!(name("eng", "Forced (Signs)", true), "English · Forced (Signs)");
    assert_eq!(name("pt-BR", "", false), "Portuguese");
    assert_eq!((name("und", "", false), name("", "", false), name("qaa", "", false)), ("Unknown language".into(), "Unknown language".into(), "qaa".into()));
}

#[test]
fn audio_track_names_never_repeat_the_channel_word_in_another_language_or_case() {
    let _lock = crate::i18n::lock_locale();
    let _rune = rune::labels::test_lock();
    use crate::i18n::{install, LanguagePref};
    install(LanguagePref::Fr);
    let audio = |title: &str, lang: &str, codec: &str, channels: Option<i64>, default| track_label(1, 0, lang, title, codec, channels, default, false);
    assert_eq!(audio("Stereo", "eng", "aac", Some(2), false), "Stereo · AAC", "an English file label already says stereo");
    assert_eq!(audio("stereo", "eng", "aac", Some(2), false), "stereo · AAC", "whatever its case");
    assert_eq!(audio("Stéréo", "fra", "aac", Some(2), false), "Stéréo · AAC");
    assert_eq!(audio("Français", "fra", "aac", Some(2), false), "Français · Stéréo · AAC");
    assert_eq!(audio("", "eng", "ac3", Some(1), false), "English · Mono · AC3");
    assert_eq!(audio("", "eng", "eac3", Some(6), false), "English · 5.1 · EAC3");
    assert_eq!(audio("", "eng", "ac3", Some(8), false), "English · 7.1 · AC3");
    assert_eq!(audio("Commentary", "", "aac", Some(4), true), "Commentary · 4 can. · AAC · Par défaut");
    assert_eq!(audio("Silent", "", "aac", Some(0), false), "Silent · AAC");
    assert_eq!(audio("Bare", "", "", None, false), "Bare");
    assert_eq!(track_label(2, 4, "eng", "", "subrip", None, true, false), "English");
    assert_eq!(track_label(2, 4, "eng", "SDH", "subrip", None, true, true), "English · SDH · Forcé");
    install(LanguagePref::En);
}

/// Both native engines build every track label through the one shared rule, so neither can go back to its own wording.
#[test]
fn every_engine_builds_its_track_labels_through_the_shared_rule() {
    let video = include_str!("video.rs");
    assert!(video.contains("subs::track_label("), "video.rs must label tracks through the shared rule");
    assert!(video.contains("i64::from(t.channels)"), "video.rs must pass the audio track's channel count");
    assert!(!video.contains("contains(&ch)"), "video.rs must not compare the translated channel word itself");
    let mac = include_str!("mac.rs");
    assert!(mac.contains("crate::subs::track_label("), "mac.rs must label tracks through the shared rule");
    assert!(mac.contains("demux-channel-count"), "mac.rs must pass the audio track's channel count");
    assert!(!mac.contains("contains(&ch)"), "mac.rs must not compare the translated channel word itself");
}

#[test]
fn the_plain_english_ones_come_first() {
    let all = [(3, true, false, "English · SDH"), (4, true, true, "English · Forced"), (5, true, false, "English"), (6, false, false, "French")];
    assert_eq!(to_begin_with(&all, 0, false), -1);
    assert_eq!((to_begin_with(&all, 1, true), to_begin_with(&all, 2, false)), (5, 5));
    assert_eq!(to_begin_with(&all, 2, true), 4, "in an English film, only what isn't English");
    assert_eq!(to_begin_with(&all[..1], 1, false), 3, "with the noises before none");
    assert_eq!(to_begin_with(&all[..1], 2, true), -1);
    assert!(!for_the_deaf("Success") && for_the_deaf("English CC"));
}

struct English;

impl English {
    fn new() -> Self { crate::i18n::install(crate::i18n::LanguagePref::En); English }
}

impl Drop for English {
    fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); }
}

#[test]
fn timing_words_follow_the_active_language_even_for_long_ones() {
    let _lock = crate::i18n::lock_locale();
    let _rune = rune::labels::test_lock();
    let _en = English::new();
    use crate::i18n::{install, LanguagePref};
    for (pref, file, earlier, later) in [
        (LanguagePref::En, "As in the file", "1.2 s earlier", "0.3 s later"),
        (LanguagePref::Es, "Igual que el archivo", "1.2 s antes", "0.3 s más tarde"),
        (LanguagePref::Fr, "Comme dans le fichier", "1.2 s plus tôt", "0.3 s plus tard"),
        (LanguagePref::De, "Wie in der Datei", "1.2 s früher", "0.3 s später"),
        (LanguagePref::PtBr, "Como no arquivo", "1.2 s mais cedo", "0.3 s mais tarde"),
    ] {
        install(pref);
        assert_eq!((timing_words(0).as_str(), timing_words(-1200).as_str(), timing_words(300).as_str()), (file, earlier, later));
    }
    install(LanguagePref::Es);
    assert_eq!(track_name("", "", false), "Idioma desconocido");
    assert_eq!(track_name("xyz", "", true), "xyz · Forzados");
}

#[test]
fn the_choice_lists_speak_the_language_in_use() {
    let _lock = crate::i18n::lock_locale();
    let _rune = rune::labels::test_lock();
    let _en = English::new();
    use crate::i18n::{install, LanguagePref};
    assert_eq!(size_names(), &SIZES[..]);
    assert_eq!(ink_names(), &INK_NAMES[..]);
    assert_eq!(preset_names(), &PRESET_NAMES[..]);
    install(LanguagePref::De);
    assert_eq!(size_names(), &["Klein", "Mittel", "Groß", "Größer", "Am größten"][..]);
    assert_eq!(height_names(), &["Ganz unten", "Auf dem Bild", "Höher"][..]);
    assert_eq!(preset_names(), &["Kontur", "Kino", "Kasten"][..]);
    install(LanguagePref::Es);
    assert_eq!(back_names(), &["Ninguno", "Sombra", "Contorno", "Recuadro"][..]);
    assert_eq!(weight_names(), &["Normal", "Medio", "Seminegrita"][..]);
    install(LanguagePref::En);
    assert_eq!(size_names(), &SIZES[..], "English comes back to its own list");
}
