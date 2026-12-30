//! Logging in and signing up, both on the account server's own page: in a browser here, or on a phone that scans this device's
//! code. That page lets this device in at the end, so nothing is typed in the app. A zedTV that's signed in on the same
//! network can let this one in too, by the number it shows.
use super::*;

fn text_w(w: f32) -> f32 { (w - 48.0).clamp(200.0, 340.0) }

fn words(t: impl Into<String>, w: f32) -> El { label(t, if on_tv() { 13.5 } else { 14.0 }, 400.0, c(0xB4B4B4)).wrap().max_w(w).align(Align::Center) }
fn heading(t: &str, w: f32) -> El { label(t, if on_tv() { 21.0 } else { 26.0 }, 800.0, Color::WHITE).wrap().max_w(w).align(Align::Center) }

fn pairing(s: &State) -> Option<&crate::Pairing> { s.account.as_ref()?.pairing.as_ref() }

/// Opens the account server's page here. It needs this device's code, to let it in at the end.
fn browser(s: &State, w: f32) -> El {
    let busy = pairing(s).is_none();
    let name = if busy { crate::t!("One moment…") } else if s.sign_up_open { crate::t!("Open it again") } else { crate::t!("Open in your browser") };
    let mut body = col().w(w).items_center().gap(14.0).child(heading(crate::t!("Log in or sign up"), w))
        .child(el().key("sign-in").role("button").label(name).w(w).min_h(48.0).py(10.0).px(16.0).radius(24.0).center().cursor(Cursor::Pointer).fill(white(if busy { 0.5 } else { 0.92 })).hover_fill(white(if busy { 0.5 } else { 1.0 }))
            .on_press(|s: &mut State, tx: &mut Tx| s.sign_in_online(tx)).child(label(name, 15.0, 600.0, c(0x111111)).wrap().align(Align::Center)));
    if s.sign_up_open { body = body.child(words(crate::t!("Finish in your browser."), w)); }
    if let Some(n) = &s.sign_in_note { body = body.child(label(n.clone(), 13.5, 500.0, c(0xFFB4A6)).wrap().max_w(w).align(Align::Center)); }
    body
}

/// Why there's no code yet, in place of what needs one.
fn waiting(s: &State, w: f32) -> El {
    words(s.account.as_ref().map(|a| a.account_message.trim()).filter(|m| !m.is_empty()).unwrap_or(crate::t!("manage.gettingCode")).to_string(), w)
}

/// A zedTV that's signed in and open on the same network is asking about this device: which number to pick there.
fn pick(s: &State, w: f32) -> El {
    let Some(p) = pairing(s).filter(|p| p.fingerprint.len() == 6) else { return waiting(s, w) };
    col().key("sign-pick").w(w).items_center().gap(if on_tv() { 3.0 } else { 6.0 }).child(words(crate::t!("Or open zedTV where you’re signed in, and pick"), w))
        .child(label(format!("{} {}", &p.fingerprint[..3], &p.fingerprint[3..]), if on_tv() { 18.0 } else { 30.0 }, 700.0, Color::WHITE))
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let tw = text_w(w);
    // A phone can't scan its own screen.
    let phone = !on_tv() && (cfg!(target_os = "android") || forced_phone());
    let body = if on_tv() {
        let qr = if h < 408.0 { tv_metrics::SIGNIN_QR_SMALL } else if h < tv_metrics::SHORT_PAGE_H { tv_metrics::SIGNIN_QR } else { tv_metrics::SIGNIN_QR_LARGE };
        let tw = tv_metrics::SIGNIN_TEXT_MAX_W;
        let body = col().items_center().gap(9.0).child(heading(crate::t!("Log in or sign up"), 500.0));
        match pairing(s) {
            None => body.child(waiting(s, tw)),
            Some(p) => body.child(words(crate::t!("Scan with your phone"), tw)).child(qr_block_sized(&p.qr, qr)).child(words(crate::tf!("manage.goToAndEnter", "address" => net::SET_UP_AT), tw))
                .child(label(pair_code_text(&p.code), 20.0, 700.0, Color::WHITE)).child(pick(s, tw)),
        }
    } else if phone {
        // The other device asks by itself. Where the two are on different networks, its code can be scanned here.
        col().items_center().gap(30.0).child(browser(s, tw)).child(pick(s, tw)).children((cfg!(target_os = "android") && pairing(s).is_some()).then(|| {
            el().key("sign-by-scan").role("button").label(crate::t!("Scan its code instead")).min_h(36.0).px(14.0).py(8.0).radius(18.0).center().cursor(Cursor::Pointer).hover_fill(white(0.08)).on_press(|s: &mut State, _: &mut Tx| s.start_qr_scan(false))
                .child(label(crate::t!("Scan its code instead"), 13.5, 600.0, c(0xD8D8D8)).wrap().align(Align::Center))
        }))
    } else {
        let scan = col().w(280.0).items_center().gap(14.0).child(label(crate::t!("Or use your phone"), 17.0, 700.0, Color::WHITE).wrap().align(Align::Center))
            .child(match pairing(s) { Some(p) => qr_block_sized(&p.qr, 200.0), None => waiting(s, 280.0) });
        let ways = col().items_center().gap(30.0).child(browser(s, tw)).children(pairing(s).is_some().then(|| pick(s, tw)));
        if w >= 820.0 {
            row().gap(64.0).items_center().child(ways).child(el().w(1.0).h(300.0).fill(white(0.12))).child(scan)
        } else {
            col().items_center().gap(36.0).child(ways).child(scan)
        }
    };
    screen(body, h)
}

fn screen(body: El, h: f32) -> El {
    el().w_full().h_full().fill(c(CANVAS))
        .child(col().key("sign-scroll").w_full().h_full().scroll(ScrollSpec { stick_bottom: false })
            .child(col().w_full().min_h(h).items_center().justify_center().py(if on_tv() { 14.0 } else { 40.0 }).px(24.0).child(body)))
        .children(desktop_layout().then(|| drag_strip(0.0)))
}

#[cfg(test)]
mod i18n_tests {
    use super::*;
    use crate::ui::downloads::testkit;

    fn sign_view(s: &State, _: &mut rune::Cx<State>) -> El {
        let (w, h) = testkit::sized();
        super::page(s, w, h)
    }

    /// The sign-in page speaks each language, including the pairing hint and the browser button, without overflow.
    #[test]
    fn the_sign_in_page_follows_each_language_and_fits() {
        let again = ["Open it again", "Abrirla de nuevo", "Rouvrir la page", "Erneut öffnen", "Abrir novamente"];
        let pick = ["Or open zedTV where you’re signed in, and pick", "O abre zedTV donde tengas la sesión iniciada y elige",
            "Ou ouvrez zedTV là où vous êtes connecté, puis choisissez", "Oder öffne zedTV dort, wo du angemeldet bist, und wähle",
            "Ou abra o zedTV onde você está conectado e escolha"];
        let scan = ["Scan with your phone", "Escanea con tu teléfono", "Scannez avec votre téléphone", "Mit dem Handy scannen", "Escaneie com o celular"];
        testkit::each_locale(|pref| {
            let rt = testkit::view(|s| {
                s.sign_up_open = true;
                s.sign_in_note = Some(crate::t!("That took too long to answer. It may still be done in a moment.").to_owned());
                s.account = Some(crate::Account { account: "signing_in".into(), pairing: Some(crate::Pairing {
                    code: "ABCD2345".into(), fingerprint: "123456".into(), qr: vec!["101010101010101010101".into(); 21], link: String::new(),
                }), ..Default::default() });
            }, sign_view);
            assert_eq!(testkit::unnamed(&rt), Vec::<String>::new(), "{pref:?}: unnamed controls");
            assert_eq!(testkit::overflow(&rt), Vec::<String>::new(), "{pref:?}: overflow");
            let pick_word = testkit::in_language(pref, &pick);
            assert!(testkit::says(&rt, pick_word), "{pref:?}: no {pick_word:?}");
            let again_word = testkit::in_language(pref, &again);
            if on_tv() {
                assert!(testkit::says(&rt, testkit::in_language(pref, &scan)), "{pref:?}: no scan hint");
                assert!(!testkit::says(&rt, again_word), "{pref:?}: a TV has no browser button: {again_word:?}");
            } else {
                assert!(testkit::says(&rt, again_word), "{pref:?}: no {again_word:?}");
            }
        });
    }
}
