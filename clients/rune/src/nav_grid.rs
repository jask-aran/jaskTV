//! The TV browse page as a grid of rows, for the D-pad.
//!
//! Rune's own arrow keys pick the nearest thing on screen by where it is drawn right now. On a page of
//! lazily mounted shelves that goes wrong in two ways: mid-glide everything is drawn somewhere other than
//! where it is going, and a card that is not mounted yet cannot be picked, so the search leaves the shelf
//! and lands on another row or the top bar. Here the page lists every row and every stop as it is built,
//! mounted or not, and an arrow is a step in that list:
//!
//! - Left/Right stay in the row and stop at its ends.
//! - Up/Down go one row, to the stop last used there.
//! - Up from a shelf stops at its heading button first, when it has one.
//! - Only Up from the first row reaches the top bar.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir { Up, Down, Left, Right }

/// One row of stops, top to bottom in page order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// The shelf's row key: `State::row_focus` remembers its last stop under it.
    pub line: String,
    /// Every stop, left to right.
    pub stops: Vec<String>,
    /// The heading's button ("View all").
    pub head: Option<String>,
    /// The carousel key, for a rotating rail's active card.
    pub carousel: Option<String>,
    /// The row handles Left/Right itself (the hero, a rotating rail).
    pub own_sideways: bool,
    /// Where each stop is across the page, for rows that share columns (a week's days): Up and Down between them keep
    /// the column. Empty: the row has none, and is entered where it was left.
    pub at: Vec<f32>,
    /// How far across each of those reaches: a week's day, or the days a Test is over. Empty: only the nearest counts.
    pub reach: Vec<(f32, f32)>,
    /// Where the row is entered the first time; none: at its first stop.
    pub first: Option<String>,
    /// What is brought into view with any of its stops: the card they are in.
    pub reveal: Option<String>,
}

impl Row {
    /// The stop nearest to the column at `x`.
    pub fn nearest(&self, x: f32) -> Option<usize> {
        (0..self.at.len().min(self.stops.len())).min_by(|&a, &b| (self.at[a] - x).abs().total_cmp(&(self.at[b] - x).abs()))
    }

    /// The column a remote at stop `n` is in, having been in `x`. It keeps the one it came down while it's still in it, and
    /// takes the stop's own when it got here another way, or when its column had nothing here and it's in another day now:
    /// kept then, it would jump back to the first day further on that has something there.
    pub fn column(&self, x: Option<f32>, n: usize) -> Option<f32> {
        let Some(&own) = self.at.get(n) else { return x };
        let kept = x.filter(|&x| self.nearest(x) == Some(n) && self.reach.get(n).is_none_or(|r| x >= r.0 && x <= r.1));
        kept.or(Some(own))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Focus this stop.
    To(String),
    /// Into a row, at its remembered stop (an index into the rows).
    Enter(usize),
    /// Up out of the first row.
    TopBar,
    /// The edge of the grid: nothing moves.
    Stay,
}

/// Where `dir` leads from the stop `at`, or `None` when the grid does not decide it (`at` is not on the
/// grid, or the row handles Left/Right itself).
pub fn step(rows: &[Row], at: &str, dir: Dir) -> Option<Step> {
    let above = |r: usize| if r == 0 { Step::TopBar } else { Step::Enter(r - 1) };
    if let Some(r) = rows.iter().position(|row| row.head.as_deref() == Some(at)) {
        return Some(match dir {
            Dir::Up => above(r),
            Dir::Down => Step::Enter(r),
            Dir::Left | Dir::Right => Step::Stay,
        });
    }
    let (r, n) = rows.iter().enumerate().find_map(|(r, row)| row.stops.iter().position(|k| k == at).map(|n| (r, n)))?;
    let row = &rows[r];
    Some(match dir {
        Dir::Up => row.head.clone().map_or_else(|| above(r), Step::To),
        Dir::Down => if r + 1 < rows.len() { Step::Enter(r + 1) } else { Step::Stay },
        Dir::Left | Dir::Right if row.own_sideways => return None,
        Dir::Left => n.checked_sub(1).map_or(Step::Stay, |n| Step::To(row.stops[n].clone())),
        Dir::Right => row.stops.get(n + 1).map_or(Step::Stay, |k| Step::To(k.clone())),
    })
}

/// A stop asked for that may not have focus yet: its row is still mounting. The next arrow continues from it,
/// not from the stop focus is leaving, so quick presses each count.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub to: String,
    /// What had focus when it was asked for: focus being anywhere else means it arrived, or moved on.
    pub from: Option<String>,
    pub at: f64,
}

/// How long an ask that never lands is believed.
const PENDING_FOR: f64 = 1.0;

/// The stop an arrow starts from.
pub fn cursor<'a>(pending: Option<&'a Pending>, focused: Option<&'a str>, now: f64) -> Option<&'a str> {
    match pending {
        Some(p) if p.from.as_deref() == focused && now - p.at < PENDING_FOR => Some(&p.to),
        _ => focused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(line: &str, n: usize, head: Option<&str>) -> Row {
        Row { line: line.into(), stops: (0..n).map(|i| format!("{line}-{i}")).collect(), head: head.map(Into::into), ..Default::default() }
    }
    fn page() -> Vec<Row> {
        let hero = Row { line: "hero".into(), stops: vec!["hero-0".into(), "hero-next".into()], own_sideways: true, ..Default::default() };
        vec![row("watching", 3, Some("view-all")), hero, row("a", 20, None), row("b", 2, None)]
    }
    fn to(key: &str) -> Option<Step> { Some(Step::To(key.into())) }

    #[test]
    fn sideways_never_leaves_the_row() {
        assert_eq!(step(&page(), "a-4", Dir::Right), to("a-5"));
        assert_eq!(step(&page(), "a-4", Dir::Left), to("a-3"));
        assert_eq!(step(&page(), "a-19", Dir::Right), Some(Step::Stay));
        assert_eq!(step(&page(), "a-0", Dir::Left), Some(Step::Stay));
        assert_eq!(step(&page(), "view-all", Dir::Right), Some(Step::Stay));
        assert_eq!(step(&page(), "hero-0", Dir::Right), None, "the hero turns its own pages");
    }

    #[test]
    fn up_and_down_move_one_row() {
        assert_eq!(step(&page(), "a-9", Dir::Down), Some(Step::Enter(3)));
        assert_eq!(step(&page(), "b-1", Dir::Up), Some(Step::Enter(2)));
        assert_eq!(step(&page(), "b-1", Dir::Down), Some(Step::Stay));
        assert_eq!(step(&page(), "hero-next", Dir::Up), Some(Step::Enter(0)));
    }

    #[test]
    fn only_the_first_row_reaches_the_top_bar() {
        assert_eq!(step(&page(), "watching-1", Dir::Up), to("view-all"));
        assert_eq!(step(&page(), "view-all", Dir::Up), Some(Step::TopBar));
        assert_eq!(step(&page(), "view-all", Dir::Down), Some(Step::Enter(0)));
        for r in 1..4 {
            for stop in &page()[r].stops { assert_ne!(step(&page(), stop, Dir::Up), Some(Step::TopBar), "{stop}"); }
        }
    }

    #[test]
    fn a_row_with_columns_is_entered_at_the_nearest() {
        let week = Row { stops: vec!["sat".into(), "mon".into(), "fri".into()], at: vec![100.0, 300.0, 700.0], ..Default::default() };
        assert_eq!([90.0, 210.0, 480.0, 900.0].map(|x| week.nearest(x)), [Some(0), Some(1), Some(1), Some(2)]);
        assert_eq!(Row::default().nearest(5.0), None);
    }

    /// Up from a day whose own column had nothing on the way stays in the day it's in now.
    #[test]
    fn a_remote_stays_in_the_day_it_is_in() {
        // Two days of 100, two games across each. Today (0-100) has games on the upper line only; a Test is over both.
        let line = |stops: &[(&str, f32, usize)]| Row { stops: stops.iter().map(|s| s.0.into()).collect(), at: stops.iter().map(|s| s.1).collect(), reach: stops.iter().map(|s| (s.2 as f32 * 100.0, (s.2 + 1) as f32 * 100.0)).collect(), ..Default::default() };
        let upper = line(&[("today-0", 25.0, 0), ("today-1", 75.0, 0), ("mon-0", 125.0, 1), ("mon-1", 175.0, 1)]);
        let lower = line(&[("mon-2", 125.0, 1)]);
        let test = Row { stops: vec!["test".into()], at: vec![100.0], reach: vec![(0.0, 200.0)], ..Default::default() };
        // From today, up over the Test, to Monday's: the only game there.
        let x = test.column(Some(25.0), 0);
        assert_eq!(x, Some(25.0), "a Test over the column keeps it");
        assert_eq!(lower.nearest(x.unwrap()), Some(0));
        let x = lower.column(x, 0);
        assert_eq!(x, Some(125.0), "in Monday now");
        assert_eq!(upper.nearest(x.unwrap()), Some(2), "and still in Monday");
        // Within a day the side it was on is kept over a line with one game.
        assert_eq!(upper.nearest(lower.column(Some(175.0), 0).unwrap()), Some(3));
        // Sideways, the column is the stop's own.
        assert_eq!(upper.column(Some(125.0), 3), Some(175.0));
    }

    #[test]
    fn off_the_grid_is_left_alone() {
        assert_eq!(step(&page(), "nav-1", Dir::Down), None);
        assert_eq!(step(&[], "a-1", Dir::Down), None);
    }

    #[test]
    fn quick_presses_continue_from_the_stop_asked_for() {
        let p = Pending { to: "a-5".into(), from: Some("a-4".into()), at: 10.0 };
        assert_eq!(cursor(Some(&p), Some("a-4"), 10.1), Some("a-5"), "not landed yet");
        assert_eq!(cursor(Some(&p), Some("a-5"), 10.1), Some("a-5"), "landed");
        assert_eq!(cursor(Some(&p), Some("b-0"), 10.1), Some("b-0"), "focus went elsewhere");
        assert_eq!(cursor(Some(&p), Some("a-4"), 11.5), Some("a-4"), "never landed");
        assert_eq!(cursor(None, None, 0.0), None);
    }
}
