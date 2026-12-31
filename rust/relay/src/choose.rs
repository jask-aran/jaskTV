//! Which rendition a viewer gets. It looks at how fast the viewer's socket really takes data (bytes over the time spent
//! sending them) and at the buffer the viewer says it has. It goes down quickly, because a viewer short of data stalls,
//! and up slowly, because a wrong guess upward costs a stall too. Pure: time is given in.
use crate::wire::Wish;

/// A rendition must be this much cheaper than the line before a viewer is moved up to it.
const HEADROOM: f64 = 1.5;
/// ...and stay so for this long.
const UP_AFTER_MS: u64 = 15_000;
/// Fewer than this in the buffer and a viewer is about to run dry.
const DRY_MS: u32 = 1_000;
/// Fewer than this and a viewer that can't keep up should move down now.
const LOW_MS: u32 = 8_000;
/// A buffer this full is needed before moving up.
const HEALTHY_MS: u32 = 4_000;
/// No other move down this soon after a move, unless the viewer is about to run dry.
const SETTLE_MS: u64 = 2_000;
const SKIP_EVERY_MS: u64 = 5_000;
/// A send of less than this tells nothing about the line.
const FEW: u64 = 32 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Stay,
    To(u8, &'static str),
    /// Jump to the newest key frame on the same rendition rather than stall.
    Skip,
}

pub struct Chooser {
    bps: Vec<u64>,
    wish: Wish,
    cur: u8,
    rate: Option<f64>,
    pend_bytes: u64,
    pend_ms: u64,
    have: Option<u32>,
    clear_since: Option<u64>,
    last_move: u64,
    last_skip: Option<u64>,
}

impl Chooser {
    /// Starts on the lowest rendition: a start that stalls is worse than a soft picture for 15 seconds.
    pub fn new(bps: Vec<u64>) -> Chooser {
        let cur = bps.len().saturating_sub(1) as u8;
        Chooser { bps, wish: Wish::Auto, cur, rate: None, pend_bytes: 0, pend_ms: 0, have: None, clear_since: None, last_move: 0, last_skip: None }
    }

    pub fn current(&self) -> u8 {
        self.cur
    }

    pub fn rate_bps(&self) -> Option<u64> {
        self.rate.map(|r| r as u64)
    }

    pub fn set_bps(&mut self, bps: Vec<u64>) {
        self.cur = self.cur.min(bps.len().saturating_sub(1) as u8);
        self.bps = bps;
    }

    pub fn set_wish(&mut self, w: Wish) {
        self.wish = w;
    }

    pub fn have(&mut self, buffer_ms: u32) {
        self.have = Some(buffer_ms);
    }

    /// `bytes` went out in `ms` of sending. Small sends are gathered until they say something.
    pub fn record(&mut self, bytes: u64, ms: u64) {
        self.pend_bytes += bytes;
        self.pend_ms += ms;
        if self.pend_bytes >= FEW {
            let sample = (self.pend_bytes as f64 * 8000.0 / self.pend_ms.max(1) as f64).min(1e11);
            self.rate = Some(match self.rate {
                None => sample,
                Some(r) => r * 0.6 + sample * 0.4,
            });
            self.pend_bytes = 0;
            self.pend_ms = 0;
        }
    }

    pub fn tick(&mut self, now_ms: u64) -> Decision {
        let n = self.bps.len();
        if n == 0 {
            return Decision::Stay;
        }
        let last = (n - 1) as u8;
        self.cur = self.cur.min(last);
        let cur_bps = self.bps[usize::from(self.cur)] as f64;
        let slow = self.rate.map_or(false, |r| r < cur_bps);
        let dry = self.have.map_or(false, |h| h < DRY_MS) && slow;
        let can_skip = self.last_skip.map_or(true, |t| now_ms.saturating_sub(t) >= SKIP_EVERY_MS);

        if let Wish::Fixed(q) = self.wish {
            let q = q.min(last);
            if dry && can_skip {
                self.last_skip = Some(now_ms);
                return Decision::Skip;
            }
            if self.cur != q {
                self.cur = q;
                self.last_move = now_ms;
                return Decision::To(q, "wish");
            }
            return Decision::Stay;
        }

        let settled = now_ms.saturating_sub(self.last_move) >= SETTLE_MS;
        let low = self.have.map_or(true, |h| h < LOW_MS);
        let starving = self.have.map_or(false, |h| h < DRY_MS);
        if self.cur < last && (dry || (settled && ((slow && low) || starving))) {
            let rate = self.rate.unwrap_or(0.0);
            let to = (self.cur + 1..=last).find(|&i| self.bps[usize::from(i)] as f64 * 1.2 <= rate).unwrap_or(last);
            self.cur = to;
            self.last_move = now_ms;
            self.clear_since = None;
            return Decision::To(to, "auto");
        }
        if self.cur == last && dry && can_skip {
            self.last_skip = Some(now_ms);
            return Decision::Skip;
        }
        if self.cur > 0 {
            let up = self.cur - 1;
            let clear = self.rate.map_or(false, |r| r >= self.bps[usize::from(up)] as f64 * HEADROOM) && self.have.map_or(false, |h| h >= HEALTHY_MS);
            if clear {
                let since = *self.clear_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= UP_AFTER_MS && now_ms.saturating_sub(self.last_move) >= UP_AFTER_MS {
                    self.cur = up;
                    self.last_move = now_ms;
                    self.clear_since = None;
                    return Decision::To(up, "auto");
                }
            } else {
                self.clear_since = None;
            }
        }
        Decision::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: [u64; 3] = [4_000_000, 2_000_000, 1_000_000];

    /// Several sends that together show `bps`.
    fn line(c: &mut Chooser, bps: u64) {
        for _ in 0..12 {
            c.record(100_000, 100_000 * 8 * 1000 / bps);
        }
    }

    #[test]
    fn starts_low_and_moves_up_slowly() {
        let mut c = Chooser::new(B.to_vec());
        assert_eq!(c.current(), 2);
        line(&mut c, 50_000_000);
        c.have(6000);
        let mut moves = Vec::new();
        for t in 0..60u64 {
            if let Decision::To(r, _) = c.tick(t * 1000) {
                moves.push((t, r));
            }
        }
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[0].1, 1);
        assert!(moves[0].0 >= 15);
        assert_eq!(moves[1].1, 0);
        assert!(moves[1].0 >= moves[0].0 + 15);
    }

    #[test]
    fn moves_down_quickly() {
        let mut c = Chooser::new(B.to_vec());
        line(&mut c, 50_000_000);
        c.have(6000);
        for t in 0..40u64 {
            c.tick(t * 1000);
        }
        assert_eq!(c.current(), 0);
        // The line falls to 1.5 Mbit/s and the buffer drains.
        for _ in 0..10 {
            line(&mut c, 1_500_000);
        }
        c.have(2500);
        assert_eq!(c.tick(40_000), Decision::To(2, "auto"));
    }

    #[test]
    fn does_not_flap_on_a_line_that_comes_and_goes() {
        let mut c = Chooser::new(B.to_vec());
        let mut moves = 0;
        for t in 0..120u64 {
            let good = t % 2 == 0;
            line(&mut c, if good { 50_000_000 } else { 800_000 });
            c.have(if good { 6000 } else { 3000 });
            if let Decision::To(..) = c.tick(t * 1000) {
                moves += 1;
            }
        }
        assert!(moves <= 2, "moved {moves} times");
    }

    #[test]
    fn a_fixed_wish_is_respected() {
        let mut c = Chooser::new(B.to_vec());
        c.set_wish(Wish::Fixed(0));
        c.have(6000);
        assert_eq!(c.tick(0), Decision::To(0, "wish"));
        line(&mut c, 1_000_000);
        // Slow and low, but not about to run dry: it stays.
        c.have(3000);
        assert_eq!(c.tick(10_000), Decision::Stay);
        assert_eq!(c.current(), 0);
    }

    #[test]
    fn a_fixed_wish_skips_instead_of_stalling() {
        let mut c = Chooser::new(B.to_vec());
        c.set_wish(Wish::Fixed(0));
        c.tick(0);
        for _ in 0..10 {
            line(&mut c, 1_000_000);
        }
        c.have(300);
        assert_eq!(c.tick(10_000), Decision::Skip);
        // Not again straight away.
        assert_eq!(c.tick(11_000), Decision::Stay);
        assert_eq!(c.tick(16_000), Decision::Skip);
    }

    #[test]
    fn the_lowest_rendition_skips_when_about_to_run_dry() {
        let mut c = Chooser::new(vec![1_000_000]);
        for _ in 0..10 {
            line(&mut c, 500_000);
        }
        c.have(200);
        assert_eq!(c.tick(5000), Decision::Skip);
    }
}
