//! Signing in: an emailed code, or a password where the account server still works that way, and a new recovery code.
//! Accounts are made online, on the account server's page, which lets this device in at the end. A device that's signed in can let this one in at any of these steps with the code it shows.
use super::*;
use crate::SignStep;

fn text_w(w: f32) -> f32 { (w - 48.0).clamp(200.0, 340.0) }

fn words(t: impl Into<String>, w: f32) -> El { label(t, if on_tv() { 13.5 } else { 14.0 }, 400.0, c(0xB4B4B4)).wrap().max_w(w).align(Align::Center) }
fn heading(t: &str, w: f32) -> El { label(t, if on_tv() { 21.0 } else { 26.0 }, 800.0, Color::WHITE).wrap().max_w(w).align(Align::Center) }

/// A field with a shape of its own; Return goes on to the next step.
fn field(edit: &rune::TextEdit, key: &'static str, hint: &str, w: f32, pick: fn(&mut State) -> &mut rune::TextEdit) -> El {
    if on_tv() { return row().w(w).child(text_field(edit, key, hint, pick)); }
    let mut input = text_input(edit, TextStyle::new(15.0, 400.0)).key(key).label(hint).placeholder(hint, c(0x8A8A8A)).color(c(0xF5F5F5)).grow(1.0).shrink().min_w(0.0)
        .on_edit(pick).on_submit(|s: &mut State, tx: &mut Tx| s.sign_in_next(tx));
    input = match key {
        "sign-email" => input.input_mode(rune::InputMode::Email).autofill(rune::Autofill::Username),
        "sign-password" => input.autofill(rune::Autofill::CurrentPassword),
        "sign-code" => input.input_mode(rune::InputMode::Numeric).autofill(rune::Autofill::OneTimeCode),
        _ => input,
    };
    row().w(w).h(48.0).radius(24.0).px(20.0).items_center().fill(white(0.07)).border(1.0, white(0.12)).cursor(Cursor::Text).child(input)
}

fn go(s: &State, name: &str, w: f32) -> El {
    let busy = s.signing_in;
    el().key("sign-in").w(w).h(if on_tv() { 40.0 } else { 48.0 }).radius(24.0).center().cursor(Cursor::Pointer).fill(white(if busy { 0.5 } else { 0.92 })).hover_fill(white(if busy { 0.5 } else { 1.0 }))
        .tv().on_press(|s: &mut State, tx: &mut Tx| s.sign_in_next(tx))
        .child(label(if busy { "One moment…" } else { name }, if on_tv() { 13.0 } else { 15.0 }, 600.0, c(0x111111)))
}

fn link(key: &'static str, name: &str, press: fn(&mut State, &mut Tx)) -> El {
    el().key(key).h(36.0).px(14.0).radius(18.0).center().cursor(Cursor::Pointer).hover_fill(white(0.08)).tv().on_press(press)
        .child(label(name, if on_tv() { 12.0 } else { 13.5 }, 600.0, c(0xD8D8D8)))
}

/// The step a person is on, as one column.
fn step(s: &State, w: f32) -> El {
    let mut body = col().w(w).items_center().gap(if on_tv() { 10.0 } else { 14.0 });
    let mut links = row().gap(4.0).flex_wrap().justify_center();
    match s.sign_step {
        SignStep::Email | SignStep::Scan => {
            body = body.child(heading("Sign in", w)).child(words("Enter your email and we’ll send you a code.", w))
                .child(field(&s.email, "sign-email", "Email", w, |s| &mut s.email)).child(go(s, "Continue", w));
            links = links.child(link("sign-by-password", "Use a password", |s, tx| s.sign_in_step(SignStep::Password, tx)));
            if !on_tv() { links = links.child(link("sign-up", "New here? Sign up online", |s, tx| s.sign_up(tx))); }
        }
        SignStep::Code => {
            body = body.child(heading("Check your email", w)).child(words(format!("Enter the six digits sent to {}. They work for ten minutes.", s.email.text.trim()), w))
                .child(field(&s.sign_code, "sign-code", "Six-digit code", w, |s| &mut s.sign_code)).child(go(s, "Sign in", w));
            links = links.child(link("sign-again", "Send another", |s, tx| s.ask_sign_in_code(tx))).child(link("sign-other", "Change email", |s, tx| s.sign_in_step(SignStep::Email, tx)));
            if !on_tv() { links = links.child(link("sign-up", "Sign up online", |s, tx| s.sign_up(tx))); }
        }
        SignStep::Locked => {
            body = body.child(heading("Unlock your account", w)).child(words("Your playlists and history are locked so only your devices can open them. Do one of these:", w));
            let code = s.account.as_ref().and_then(|a| a.pairing.as_ref());
            if let Some(p) = code {
                body = body.child(col().w_full().radius(18.0).px(18.0).py(14.0).gap(6.0).items_center().fill(white(0.06))
                    .child(words("On a device that’s signed in, open Settings, then Account & devices, and type", w - 36.0))
                    .child(label(pair_code_text(&p.code), if on_tv() { 23.0 } else { 26.0 }, 700.0, Color::WHITE)));
            }
            body = if s.sign_password {
                body.child(words("Or enter your account’s password", w)).child(field(&s.password, "sign-password", "Password", w, |s| &mut s.password))
            } else {
                body.child(words("Or enter your recovery code", w)).child(field(&s.sign_recovery, "sign-recovery", "XXXX-XXXX-XXXX-XXXX-XXXX", w, |s| &mut s.sign_recovery))
            };
            body = body.child(go(s, "Unlock", w));
            if s.sign_has_password {
                links = links.child(link("sign-unlock-with", if s.sign_password { "Use the recovery code" } else { "Use your password" }, |s, _| { s.sign_password = !s.sign_password; s.sign_in_note = None; }));
            }
        }
        SignStep::Password => {
            body = body.child(heading("Sign in", w)).child(field(&s.email, "sign-email", "Email", w, |s| &mut s.email))
                .child(field(&s.password, "sign-password", "Password", w, |s| &mut s.password)).child(go(s, "Sign in", w));
            if s.sign_codes == Some(true) { links = links.child(link("sign-by-code", "Email me a code instead", |s, tx| s.sign_in_step(SignStep::Email, tx))); }
        }
    }
    if s.sign_up_open {
        let check = s.account.as_ref().and_then(|a| a.pairing.as_ref()).map(|p| p.fingerprint.trim()).filter(|f| !f.is_empty());
        body = body.child(words(match check {
            Some(f) => format!("Finish in your browser. When it asks to let this device in, check it says {f}."),
            None => "Finish in your browser, then sign in here.".to_string(),
        }, w));
    }
    if let Some(n) = &s.sign_in_note { body = body.child(label(n.clone(), if on_tv() { 12.0 } else { 13.5 }, 500.0, c(0xFFB4A6)).wrap().max_w(w).align(Align::Center)); }
    body.child(links)
}

/// This device's own code, for a device that's signed in to scan or type.
fn own_code(s: &State, w: f32, qr: f32) -> El {
    let mut body = col().w(w).items_center().gap(if on_tv() { 9.0 } else { 12.0 });
    let Some(p) = s.account.as_ref().and_then(|a| a.pairing.as_ref()) else {
        let why = s.account.as_ref().map(|a| a.account_message.trim()).filter(|m| !m.is_empty()).unwrap_or("Getting a code…").to_string();
        return body.child(words(why, w));
    };
    // Where codes are emailed, the same QR code opens a page that makes an account in a browser and signs this device in.
    let online = s.sign_codes == Some(true);
    body = body.child(words(if online { "Scan this with your phone’s camera to sign up or sign in. You don’t need an app." }
            else { "On a device that’s signed in, open Settings, then Account & devices. Scan this, or type the code." }, w))
        .child(qr_block_sized(&p.qr, qr)).child(label(pair_code_text(&p.code), if on_tv() { 26.0 } else { 24.0 }, 700.0, Color::WHITE));
    if online { body = body.child(words(format!("Or go to {} and type the code", net::SET_UP_AT), w)); }
    if !p.fingerprint.trim().is_empty() { body = body.child(words(format!("Before you let it in there, check it says {}", p.fingerprint.trim()), w)); }
    body
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let tw = text_w(w);
    let wide = !on_tv() && !cfg!(target_os = "android") && !forced_phone() && w >= 820.0;
    let body = if on_tv() && s.sign_step == SignStep::Scan {
        let qr = if h < 408.0 { tv_metrics::SIGNIN_QR_SMALL } else if h < tv_metrics::SHORT_PAGE_H { tv_metrics::SIGNIN_QR } else { tv_metrics::SIGNIN_QR_LARGE };
        col().items_center().gap(9.0).child(heading(if s.sign_codes == Some(true) { "Sign up or sign in" } else { "Sign in to jaskTV" }, 500.0)).child(own_code(s, tv_metrics::SIGNIN_TEXT_MAX_W, qr))
            .child(link("sign-by-email", "Use your email instead", |s, tx| s.sign_in_step(if s.sign_codes == Some(false) { SignStep::Password } else { SignStep::Email }, tx)))
    } else if wide && s.sign_step != SignStep::Locked {
        row().gap(64.0).items_center().child(step(s, tw)).child(el().w(1.0).h(300.0).fill(white(0.12)))
            .child(col().items_center().gap(14.0).child(label("Or use your phone", 17.0, 700.0, Color::WHITE)).child(own_code(s, 280.0, 180.0)))
    } else {
        let mut one = col().items_center().gap(6.0).child(step(s, tw));
        if !on_tv() && s.sign_step != SignStep::Locked {
            one = one.child(link("sign-by-device", "Use a device that’s signed in", |s, tx| { s.show_sign_in = false; s.open_settings(settings::Page::Account, tx); }));
        }
        one
    };
    screen(body, h)
}

/// A new recovery code, shown until someone says they've saved it.
pub(super) fn recovery(s: &State, code: &str, w: f32, h: f32) -> El {
    let (tw, copy) = (text_w(w).min(420.0), code.to_string());
    let mut buttons = col().items_center().gap(8.0).child(el().key("recovery-saved").w(tw).h(if on_tv() { 40.0 } else { 48.0 }).radius(24.0).center().cursor(Cursor::Pointer).fill(white(0.92)).hover_fill(Color::WHITE)
        .tv_first().on_press(|s: &mut State, _: &mut Tx| s.recovery_saved()).child(label("I’ve saved it", if on_tv() { 13.0 } else { 15.0 }, 600.0, c(0x111111))));
    if !on_tv() {
        buttons = buttons.child(el().key("recovery-copy").h(36.0).px(14.0).radius(18.0).center().cursor(Cursor::Pointer).hover_fill(white(0.08)).tv()
            .on_press(move |s: &mut State, tx: &mut Tx| { tx.copy(copy.clone()); s.recovery_copied = true; }).child(label(if s.recovery_copied { "Copied" } else { "Copy" }, 13.5, 600.0, c(0xD8D8D8))));
    }
    // Two lines on a phone, so it never runs off the side or breaks inside a group.
    let groups: Vec<&str> = code.split('-').collect();
    let lines = if w < 480.0 && groups.len() == 5 { vec![groups[..3].join("-"), groups[3..].join("-")] } else { vec![code.to_string()] };
    screen(col().items_center().gap(if on_tv() { 12.0 } else { 16.0 })
        .child(heading("Save your recovery code", tw))
        .child(words("It opens your account if you lose all your devices. Nobody else has it, us included, so keep it somewhere safe.", tw))
        .child(col().items_center().radius(18.0).px(24.0).py(18.0).gap(4.0).fill(white(0.07)).border(1.0, white(0.12))
            .children(lines.into_iter().map(|l| label(l, if on_tv() { 21.0 } else { 23.0 }, 700.0, Color::WHITE)).collect::<Vec<_>>()))
        .child(buttons), h)
}

fn screen(body: El, h: f32) -> El {
    el().w_full().h_full().fill(c(CANVAS))
        .child(el().key("drag").pin(Some(0.0), Some(0.0), Some(140.0), None).h(header()).window_drag())
        .child(col().key("sign-scroll").w_full().h_full().scroll(ScrollSpec { stick_bottom: false })
            .child(col().w_full().min_h(h).items_center().justify_center().py(if on_tv() { 14.0 } else { 40.0 }).px(24.0).child(body)))
}
