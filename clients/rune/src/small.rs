//! The small player on a computer: the app's window shrunk to a corner of the screen, over the other windows, with nothing in
//! it but the picture. `State::small` says whether it is on; the window itself is Windows' business, below.

use rune::Tx;
use crate::State;

/// The least the window is in full, in points.
pub const LEAST: (f32, f32) = (960.0, 600.0);
/// How wide the small one opens, and the least it can be made.
const WIDE: f32 = 384.0;
const NARROWEST: f32 = 240.0;
/// Between it and the edges of the screen.
#[cfg(any(windows, test))]
const MARGIN: f32 = 20.0;

pub fn possible() -> bool { cfg!(any(windows, test)) && crate::ui::desktop_layout() }

/// The size it opens at for a picture of that shape: a tall one doesn't get to be as wide.
fn size_for(aspect: f32) -> (f32, f32) {
    let aspect = if aspect.is_finite() { aspect.clamp(0.5, 2.4) } else { 16.0 / 9.0 };
    let w = if aspect < 1.2 { WIDE * 0.6 } else { WIDE };
    (w.round(), (w / aspect).round())
}

/// Where its outer corner goes, bottom right within `work` (left, top, right, bottom), all in pixels.
#[cfg(any(windows, test))]
fn corner(work: [i32; 4], size: (i32, i32), margin: i32) -> (i32, i32) {
    ((work[2] - size.0 - margin).max(work[0]), (work[3] - size.1 - margin).max(work[1]))
}

impl State {
    pub fn set_small(&mut self, on: bool, tx: &mut Tx) {
        if on == self.small || (on && (self.play.is_none() || !possible())) { return; }
        tx.instant();
        self.small = on;
        if on {
            let aspect = self.play.as_ref().and_then(crate::Play::picture_aspect).unwrap_or(16.0 / 9.0);
            let size = size_for(aspect);
            let was_full = self.fullscreen;
            if was_full { self.set_full_screen(false, tx); }
            if let Some(p) = &mut self.play { p.close_panels(); p.shown_until = self.clock + 3.0; }
            self.reset_player_popovers();
            #[cfg(linked)]
            crate::devices::close(self);
            tx.set_window_size_limits(Some((NARROWEST, (NARROWEST * size.1 / size.0).round())), None);
            tx.set_window_aspect_ratio(Some(size));
            #[cfg(windows)]
            window::shrink(size, was_full);
        } else {
            tx.set_window_aspect_ratio(None);
            tx.set_window_size_limits(Some(LEAST), None);
            if let Some(p) = &mut self.play { p.shown_until = self.clock + 3.0; }
            #[cfg(windows)]
            window::restore();
        }
    }
}

/// The window is moved from a thread of its own: Rune only lets go of its least size once the press that asked is over, and a
/// window told of a new size while the app is busy with it would call back into the app.
#[cfg(windows)]
mod window {
    use std::sync::Mutex;
    use std::time::Duration;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::*;

    struct Was(WINDOWPLACEMENT);
    /// How the window was before.
    static WAS: Mutex<Option<Was>> = Mutex::new(None);
    /// One at a time, in the order asked.
    static ONE: Mutex<()> = Mutex::new(());

    fn rect(w: HWND) -> RECT {
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(w, &mut r) };
        r
    }
    fn wait() { std::thread::sleep(Duration::from_millis(40)); }

    pub fn shrink((w, h): (f32, f32), was_full: bool) {
        let Some(hwnd) = crate::smtc::find_window() else { return };
        let (id, before) = (hwnd.0 as isize, rect(hwnd));
        std::thread::spawn(move || {
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let hwnd = HWND(id as *mut _);
            // Out of full screen first: how it was before that is what it goes back to.
            if was_full { for _ in 0..25 { if rect(hwnd) != before { break; } wait(); } wait(); }
            // SAFETY: plain Win32 calls on a window handle, which fail when the window is gone; every struct outlives its call.
            unsafe {
                let mut was = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
                if GetWindowPlacement(hwnd, &mut was).is_err() { return; }
                *WAS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Was(was));
                if IsZoomed(hwnd).as_bool() { let _ = ShowWindow(hwnd, SW_RESTORE); }
                let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                let (mut outer, mut inner) = (rect(hwnd), RECT::default());
                let _ = GetClientRect(hwnd, &mut inner);
                let edges = ((outer.right - outer.left - inner.right).max(0), (outer.bottom - outer.top - inner.bottom).max(0));
                let size = ((w * scale) as i32 + edges.0, (h * scale) as i32 + edges.1);
                let mut on = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut on).as_bool() { return; }
                let work = [on.rcWork.left, on.rcWork.top, on.rcWork.right, on.rcWork.bottom];
                let at = super::corner(work, size, (super::MARGIN * scale) as i32);
                // Refused down to the old least size until Rune has passed on the new one.
                for _ in 0..25 {
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), at.0, at.1, size.0, size.1, SWP_NOACTIVATE);
                    outer = rect(hwnd);
                    if (outer.right - outer.left - size.0).abs() <= 2 { break; }
                    wait();
                }
            }
        });
    }

    pub fn restore() {
        let Some(hwnd) = crate::smtc::find_window() else { return };
        let id = hwnd.0 as isize;
        std::thread::spawn(move || {
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let hwnd = HWND(id as *mut _);
            // SAFETY: as above.
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                if let Some(Was(was)) = WAS.lock().unwrap_or_else(|e| e.into_inner()).take() { let _ = SetWindowPlacement(hwnd, &was); }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window changes size with it only on Windows: here it is what the app shows and does.
    #[test]
    fn it_goes_back_to_full_and_closes_the_film() {
        if !crate::ui::on_computer() { return; }
        let app = rune::App::new(rune::AppSpec::without_init("t", (1280.0, 800.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let mut rt = rune::Runtime::new(s, crate::ui::view, (1280.0, 800.0), rune::Env::new(true, 1.0));
        let press = |rt: &mut rune::Runtime<State>, key: &str| {
            // The pointer moving is what shows the controls.
            rt.pointer_move(200.0, 100.0);
            rt.update(|s, _| { let now = s.clock; if let Some(p) = &mut s.play { p.shown_until = now + 3.0; } });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            let at = rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0;
            let (x, y) = (at[0] + at[2] / 2.0, at[1] + at[3] / 2.0);
            rt.pointer_down(x, y);
            rt.frame(1.0 / 60.0);
            rt.pointer_up(x, y);
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
        };
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| s.set_small(true, tx));
        assert!(!rt.state.small, "nothing plays");
        rt.update(|s, _| s.play(crate::Playing { media_key: "movie|none|1".into(), title: "A film".into(), ..Default::default() }, vec![]));
        press(&mut rt, "player-small");
        assert!(rt.state.small);
        for full in ["player-back", "seek", "player-small"] { assert!(rt.presented(full).is_none(), "{full} is only in the full player"); }
        press(&mut rt, "small-full");
        assert!(!rt.state.small && rt.state.play.is_some());
        rt.update(|s, tx| s.set_small(true, tx));
        press(&mut rt, "small-close");
        assert!(rt.state.play.is_none());
        rt.update(|s, tx| { let now = s.clock; crate::poll(s, now, tx); });
        assert!(!rt.state.small, "with nothing left to show, the window is whole again");
    }

    #[test]
    fn it_keeps_the_pictures_shape_and_sits_in_the_corner() {
        assert_eq!(size_for(16.0 / 9.0), (384.0, 216.0));
        assert_eq!(size_for(2.4), (384.0, 160.0));
        let (w, h) = size_for(9.0 / 16.0);
        assert!(w < h && h <= 420.0, "{w} by {h}");
        assert_eq!(size_for(f32::NAN), (384.0, 216.0));
        // A second screen to the left, with a taskbar along its foot.
        assert_eq!(corner([-1920, 0, 0, 1032], (384, 216), 20), (-404, 796));
        // One too small for it: its top left still shows.
        assert_eq!(corner([0, 0, 300, 200], (384, 216), 20), (0, 0));
    }
}
