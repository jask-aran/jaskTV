//! Where the window was, for the next time it opens: `window.json` beside `rune.json`. Its size, its place and whether it filled
//! the screen, as Rune gives them. A start on a page of its own (`JASKTV_START`, a test copy) neither reads nor writes it.
use crate::{State, prefs};
use rune::{Tx, WindowPlacement};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Debug)]
struct Kept { at: (i32, i32), size: (u32, u32), scale: f64, maximized: bool }

impl Kept {
    /// None while it is out of sight or shows a film on the whole screen: it doesn't open so.
    fn of(p: &WindowPlacement) -> Option<Kept> {
        if p.minimized || p.full_screen { return None; }
        // One that fills the screen goes back to this when it no longer does.
        let (at, size) = p.restore.filter(|_| p.maximized).unwrap_or((p.position, p.content_size));
        (size.0 > 0 && size.1 > 0).then_some(Kept { at, size, scale: p.scale, maximized: p.maximized })
    }

    fn placement(self) -> WindowPlacement {
        WindowPlacement { position: self.at, content_position: self.at, content_size: self.size, scale: self.scale, maximized: self.maximized,
            restore: self.maximized.then_some((self.at, self.size)), ..Default::default() }
    }
}

fn path() -> Option<PathBuf> {
    if crate::launch_option("START").is_some() { return None; }
    Some(prefs::Prefs::path()?.with_file_name("window.json"))
}

pub fn last() -> Option<WindowPlacement> {
    let kept: Kept = serde_json::from_slice(&std::fs::read(path()?).ok()?).ok()?;
    Some(kept.placement())
}

/// The one to write, and whether something is about to: a window being dragged is heard of many times a second.
static NEXT: Mutex<(Option<Kept>, bool)> = Mutex::new((None, false));

pub fn moved(s: &mut State, p: WindowPlacement, tx: &mut Tx) -> bool {
    tx.live_only();
    // The small player's corner isn't where the app opens.
    if s.small { return false; }
    let (Some(kept), Some(path)) = (Kept::of(&p), path()) else { return false };
    let mut next = NEXT.lock().unwrap();
    if next.0 == Some(kept) { return false; }
    let waiting = std::mem::replace(&mut *next, (Some(kept), true)).1;
    if !waiting {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let mut next = NEXT.lock().unwrap();
            next.1 = false;
            if let Some(Ok(text)) = next.0.map(|k| serde_json::to_vec(&k)) { let _ = std::fs::write(path, text); }
        });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_opens_as_it_was_left() {
        let small = WindowPlacement { position: (-1500, 40), content_size: (1440, 900), scale: 1.0, ..Default::default() };
        let full = WindowPlacement { position: (0, 0), content_size: (2560, 1400), maximized: true, restore: Some((small.position, small.content_size)), ..small };
        let kept = Kept::of(&full).unwrap();
        let text = serde_json::to_string(&kept).unwrap();
        let back = serde_json::from_str::<Kept>(&text).unwrap().placement();
        assert_eq!((back.maximized, back.position, back.content_size, back.restore), (true, small.position, small.content_size, full.restore));
        assert!(!Kept::of(&small).unwrap().placement().maximized);
        assert_eq!((Kept::of(&WindowPlacement { full_screen: true, ..small }), Kept::of(&WindowPlacement { minimized: true, ..small })), (None, None));
    }
}
