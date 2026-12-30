use super::*;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};

#[derive(Default, Clone)]
struct FastBuild;

struct FastHasher(u64);

impl Default for FastHasher {
    fn default() -> Self {
        FastHasher(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut hash = self.0;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = hash;
    }
}

impl BuildHasher for FastBuild {
    type Hasher = FastHasher;

    fn build_hasher(&self) -> FastHasher {
        FastHasher::default()
    }
}

type FMap<K, V> = HashMap<K, V, FastBuild>;
type FSet<K> = HashSet<K, FastBuild>;

#[cfg(test)]
thread_local! {
    /// Airings touched by the planner on this thread: a per-rule scan shows here, a grouped pass stays near one touch each.
    static PLAN_TOUCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn touch(n: usize) { PLAN_TOUCHES.with(|c| c.set(c.get() + n)); }

#[cfg(test)]
fn reset_touches() { PLAN_TOUCHES.with(|c| c.set(0)); }

#[cfg(test)]
fn touches() -> usize { PLAN_TOUCHES.with(|c| c.get()) }

/// The padding around a programme, and the times a clash is asked.
const MIN: i64 = 60_000;
const EARLY: i64 = 2 * MIN;
const LATE: i64 = 5 * MIN;
const SPORT_LATE: i64 = 30 * MIN;
const DAY: i64 = 24 * 60 * MIN;
const FOURTEEN: i64 = 14 * DAY;
const THREE_HOURS: i64 = 3 * 60 * MIN;
const EIGHTEEN: i64 = 18 * 60 * MIN;
const SOON: i64 = 5 * MIN;
const NOW: i64 = MIN;
/// 8 GB, as the app shows sizes (so a reading read as "8 GB" is enough).
const ROOM: u64 = 8_000_000_000;
/// How far a one-off rule follows its title when the guide moves the airing.
const MOVE: i64 = 6 * 60 * MIN;
/// How far a guide may move an airing and a done job still belongs to it.
const SLACK: i64 = 90 * MIN;
/// Two starts this close are the same showing: a missed or part one is not chosen again.
const SAME: i64 = 15 * MIN;

/// Round a start to the nearest three-hour step, so 23:55 and 00:05 fall on the same midnight.
fn round_start(at: i64) -> i64 {
    (at + THREE_HOURS / 2).div_euclid(THREE_HOURS) * THREE_HOURS
}

fn airing_until(a: &Airing) -> i64 {
    a.end.saturating_add(if a.sport { SPORT_LATE } else { LATE })
}

/// What the guide's marks say, and with none, the first airing of an episode in a 14-day window.
fn is_new(a: &Airing, last_seen: &mut Option<i64>) -> bool {
    let fresh = match (a.new, a.repeat) {
        (_, Some(true)) => false,
        (Some(true), _) => true,
        (Some(false), _) => false,
        (None, Some(false)) => true,
        (None, None) => last_seen.is_none_or(|at| a.at - at >= FOURTEEN),
    };
    *last_seen = Some(a.at);
    fresh
}

/// The teams a game's job id was made for ("team|a|b|start" gives "a|b").
fn game_teams(job: &str) -> Option<&str> {
    job.strip_prefix("team|")?.rsplit_once('|').map(|(teams, _)| teams)
}

/// What the planner has been told became of jobs, by job id, title and teams.
#[derive(Default)]
struct Index<'a> {
    job: FMap<&'a str, Vec<&'a Done>>,
    title: FMap<&'a str, Vec<&'a Done>>,
    teams: FMap<&'a str, Vec<&'a Done>>,
}

impl<'a> Index<'a> {
    fn new(done: &'a [Done]) -> Self {
        let mut ix = Index::default();
        for d in done {
            if !d.job.is_empty() {
                ix.job.entry(d.job.as_str()).or_default().push(d);
            }
            ix.title.entry(d.title.as_str()).or_default().push(d);
            if let Some(teams) = game_teams(&d.job) {
                ix.teams.entry(teams).or_default().push(d);
            }
        }
        ix
    }
}

/// What a Thing is: it decides how airings are grouped into it and how a done job finds it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    /// A numbered episode of a title.
    Episode,
    /// A cluster of unnumbered showings of a title.
    Daily,
    /// A game of two teams, its showings starting within three hours of the first.
    Game,
    /// One programme a once rule asked for.
    One,
}

/// The one thing that is recorded once: its id, all its airings (indexes, by start) and the span they cover.
struct Thing<'a> {
    sort: Sort,
    id: String,
    title: &'a str,
    episode: Option<&'a str>,
    teams: &'a str,
    airings: Vec<usize>,
    at: i64,
    last: i64,
}

/// Whether a Thing was recorded whole, and the starts that were tried (missed or part) without success.
fn fate(done: &[&Done]) -> (bool, Vec<i64>) {
    let whole = done.iter().any(|d| d.state == State::Whole);
    let tried = done.iter().filter(|d| matches!(d.state, State::Missed | State::Part)).map(|d| d.at).collect();
    (whole, tried)
}

/// The id of a done job of this kind that lies within SLACK of the airings: the guide moved the airing, the id stays.
fn adopt(airings: &[Airing], cands: Option<&Vec<&Done>>, prefix: &str, near: &[usize]) -> Option<String> {
    cands?
        .iter()
        .filter(|d| d.job.starts_with(prefix))
        .filter_map(|d| {
            let gap = near.iter().map(|&i| airings[i].at.abs_diff(d.at)).min()?;
            (gap <= SLACK as u64).then(|| (gap, d.job.as_str()))
        })
        .min()
        .map(|(_, id)| id.to_string())
}

fn push_num(out: &mut String, n: i64) {
    let negative = n < 0;
    let mut n = n.unsigned_abs();
    let mut buf = [0u8; 20];
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if negative {
        out.push('-');
    }
    out.push_str(std::str::from_utf8(&buf[at..]).unwrap_or(""));
}

fn series_id(title: &str, episode: Option<&str>, run_day: i64) -> String {
    let mut id = String::with_capacity(title.len() + episode.map_or(24, |e| e.len() + 10));
    id.push_str("series|");
    id.push_str(title);
    match episode {
        Some(episode) => {
            id.push_str("|episode:");
            id.push_str(episode);
        }
        None => {
            id.push_str("|run:");
            push_num(&mut id, run_day);
        }
    }
    id
}

fn team_key_id(key: &str, when: i64) -> String {
    let mut id = String::with_capacity(key.len() + 16);
    id.push_str("team|");
    id.push_str(key);
    id.push('|');
    push_num(&mut id, when);
    id
}

fn airing_order(a: &Airing, b: &Airing) -> Ordering {
    (a.at, &a.source, &a.stream, &a.channel, &a.title, a.end, a.episode.as_deref(), a.sport, a.archive, &a.teams, a.new, a.repeat)
        .cmp(&(b.at, &b.source, &b.stream, &b.channel, &b.title, b.end, b.episode.as_deref(), b.sport, b.archive, &b.teams, b.new, b.repeat))
}

fn job(
    rule: &Rule,
    id: String,
    title: String,
    episode: Option<String>,
    source: String,
    stream: String,
    channel: String,
    at: i64,
    end: i64,
    sport: bool,
    archive: bool,
) -> Job {
    Job {
        id,
        rule: rule.id.clone(),
        title,
        episode,
        source,
        stream,
        channel,
        at,
        end,
        from: at.saturating_sub(EARLY),
        until: end.saturating_add(if sport { SPORT_LATE } else { LATE }),
        sport,
        archive,
        to: rule.to.clone(),
        skip: false,
    }
}

/// One planning pass: what the rules want, as jobs not yet trimmed. `skip` holds airings an earlier pass found over.
struct Plan<'a> {
    airings: &'a [Airing],
    ix: &'a Index<'a>,
    skip: &'a FSet<usize>,
    now: i64,
    /// Airings a once rule took: the series or team that means the same thing leaves it to the once rule.
    claimed: FSet<usize>,
    emitted: FSet<String>,
    out: Vec<Job>,
    /// The airing each job came from, when another showing may take its place.
    back: Vec<Option<usize>>,
}

impl<'a> Plan<'a> {
    /// Everything done about a Thing: by job id first, else by title and episode (or teams), and time.
    fn done_for(&self, t: &Thing<'_>, taken: &[String]) -> Vec<&'a Done> {
        let airings = self.airings;
        let mut got: Vec<&'a Done> = self.ix.job.get(t.id.as_str()).map(|v| v.to_vec()).unwrap_or_default();
        let titled: &[&'a Done] = self.ix.title.get(t.title).map(Vec::as_slice).unwrap_or(&[]);
        // A job id that belongs to another game of this rule is that game's, never this one's.
        let foreign = |d: &Done| d.job != t.id && taken.iter().any(|x| *x == d.job);
        let span = |d: &Done| d.at >= t.at - SLACK && d.at <= t.last + SLACK;
        let near = |d: &Done| t.airings.iter().any(|&i| airings[i].at.abs_diff(d.at) <= SLACK as u64);
        match t.sort {
            Sort::Episode => got.extend(titled.iter().copied().filter(|&d| d.episode.as_deref() == t.episode)),
            Sort::Daily => got.extend(titled.iter().copied().filter(|&d| d.episode.is_none() && span(d) && !foreign(d))),
            Sort::Game => {
                if let Some(v) = self.ix.teams.get(t.teams) {
                    got.extend(v.iter().copied().filter(|&d| near(d) && !foreign(d)));
                }
                if t.episode.is_some() {
                    let same = |d: &Done| d.episode.as_deref() == t.episode && game_teams(&d.job).is_none_or(|x| x == t.teams);
                    got.extend(titled.iter().copied().filter(|&d| same(d) && near(d) && !foreign(d)));
                }
            }
            Sort::One => got.extend(titled.iter().copied().filter(|&d| match t.episode {
                Some(e) => d.episode.as_deref() == Some(e),
                None => span(d),
            })),
        }
        got
    }

    /// Choose the one airing of a wanted Thing and make its job: not done, not tried at that start, not over, the
    /// earliest start, a new showing before a repeat at the same start. A series wants an episode if any of its airings
    /// (past ones too) is new; the first new start is the earliest that counts, and a repeat never stands in without
    /// an episode number.
    fn run(&mut self, rule: &Rule, t: Thing<'_>, taken: &[String]) {
        if self.emitted.contains(&t.id) || (!self.claimed.is_empty() && t.airings.iter().any(|i| self.claimed.contains(i))) {
            return;
        }
        let (whole, tried) = fate(&self.done_for(&t, taken));
        if whole {
            return;
        }
        let airings = self.airings;
        let floor = if matches!(t.sort, Sort::Episode | Sort::Daily) {
            let mut seen = None;
            match t.airings.iter().find(|&&i| is_new(&airings[i], &mut seen)) {
                Some(&i) => Some(airings[i].at),
                None => return,
            }
        } else {
            None
        };
        let mut best: Option<usize> = None;
        for &i in &t.airings {
            #[cfg(test)]
            touch(1);
            let a = &airings[i];
            let repeat = a.repeat == Some(true);
            if self.skip.contains(&i) || airing_until(a) < self.now || tried.iter().any(|&m| m.abs_diff(a.at) <= SAME as u64) {
                continue;
            }
            if let Some(f) = floor {
                if a.at < f || (a.at == f && repeat) || (t.sort == Sort::Daily && repeat) {
                    continue;
                }
            }
            if best.is_none_or(|b| (a.at, repeat) < (airings[b].at, airings[b].repeat == Some(true))) {
                best = Some(i);
            }
        }
        let Some(i) = best else { return };
        let a = &airings[i];
        self.emitted.insert(t.id.clone());
        self.out.push(job(rule, t.id, a.title.clone(), a.episode.clone(), a.source.clone(), a.stream.clone(), a.channel.clone(), a.at, a.end, a.sport, a.archive));
        self.back.push(Some(i));
    }

    /// A series rule: each numbered episode is a Thing; unnumbered showings, each within 18 hours of the one before
    /// (and under a day from the first), are one Thing, with an id from the first start rounded to three hours.
    fn series(&mut self, rule: &Rule, list: &[usize]) {
        let airings = self.airings;
        let mut list = list.to_vec();
        #[cfg(test)]
        touch(list.len());
        list.sort_by(|&x, &y| {
            let (a, b) = (&airings[x], &airings[y]);
            (a.episode.is_some(), a.episode.as_deref().unwrap_or(""), a.at).cmp(&(b.episode.is_some(), b.episode.as_deref().unwrap_or(""), b.at)).then_with(|| airing_order(a, b))
        });
        let mut i = 0;
        while i < list.len() {
            let first = &airings[list[i]];
            let episode = first.episode.as_deref();
            let mut j = i + 1;
            while j < list.len() {
                let (prev, a) = (&airings[list[j - 1]], &airings[list[j]]);
                let joins = match episode {
                    Some(e) => a.episode.as_deref() == Some(e),
                    None => a.episode.is_none() && a.at - prev.at <= EIGHTEEN && a.at - first.at < DAY,
                };
                if !joins {
                    break;
                }
                j += 1;
            }
            let idx = list[i..j].to_vec();
            i = j;
            let last = airings[idx[idx.len() - 1]].at;
            let (sort, id) = match episode {
                Some(_) => (Sort::Episode, series_id(&first.title, episode, 0)),
                None => {
                    let prefix = format!("series|{}|run:", first.title);
                    let id = adopt(airings, self.ix.title.get(first.title.as_str()), &prefix, &idx).unwrap_or_else(|| series_id(&first.title, None, round_start(first.at)));
                    (Sort::Daily, id)
                }
            };
            self.run(rule, Thing { sort, id, title: &first.title, episode, teams: "", airings: idx, at: first.at, last }, &[]);
        }
    }

    /// A team rule: the airings of one pair of teams whose starts are within three hours of the first (or marked
    /// repeat) are one game, with an id from the teams and the first start rounded, or a done job's id nearby.
    fn team(&mut self, rule: &Rule, list: &[usize], keys: &[String]) {
        let airings = self.airings;
        let mut list = list.to_vec();
        #[cfg(test)]
        touch(list.len());
        list.sort_by(|&x, &y| keys[x].cmp(&keys[y]).then_with(|| airing_order(&airings[x], &airings[y])));
        let mut things: Vec<Thing<'_>> = Vec::new();
        let mut i = 0;
        while i < list.len() {
            let first = &airings[list[i]];
            let key = keys[list[i]].as_str();
            let mut j = i + 1;
            while j < list.len() && keys[list[j]].as_str() == key && (airings[list[j]].repeat == Some(true) || airings[list[j]].at - first.at <= THREE_HOURS) {
                j += 1;
            }
            let idx = list[i..j].to_vec();
            i = j;
            let last = airings[idx[idx.len() - 1]].at;
            let prefix = format!("team|{key}|");
            let id = adopt(airings, self.ix.teams.get(key), &prefix, &idx[..1]).unwrap_or_else(|| team_key_id(key, round_start(first.at)));
            things.push(Thing { sort: Sort::Game, id, title: &first.title, episode: first.episode.as_deref(), teams: key, airings: idx, at: first.at, last });
        }
        let taken: Vec<String> = things.iter().map(|t| t.id.clone()).collect();
        for t in things {
            self.run(rule, t, &taken);
        }
    }

    /// A once rule's own airing: its title near the asked start (the guide may move it), and only when no airing of
    /// its title is within six hours, whatever else starts at the asked start. Same channel, then the nearest, first.
    fn pick_once(&self, list: &[usize], rule: &Rule) -> Option<usize> {
        let airings = self.airings;
        let gap = |a: &Airing| a.at.abs_diff(rule.at);
        let same_ch = |a: &Airing| rule.channel.is_empty() || a.channel == rule.channel;
        let pick = |ok: &dyn Fn(&Airing) -> bool| {
            #[cfg(test)]
            touch(list.len());
            list.iter().copied().filter(|&i| ok(&airings[i])).min_by(|&x, &y| {
                let (a, b) = (&airings[x], &airings[y]);
                (gap(a) != 0, !same_ch(a), gap(a)).cmp(&(gap(b) != 0, !same_ch(b), gap(b))).then_with(|| airing_order(a, b))
            })
        };
        let titled = |a: &Airing| (rule.title.is_empty() || a.title == rule.title) && gap(a) <= MOVE as u64;
        pick(&titled).or_else(|| if rule.title.is_empty() { None } else { pick(&|a: &Airing| gap(a) == 0) })
    }

    /// A once rule: its programme once, unless over, done whole, or already tried; the one the rule asked for wins
    /// over a series or team that would record the same airing.
    fn once(&mut self, rule: &Rule, list: &[usize]) {
        let airings = self.airings;
        let matched = self.pick_once(list, rule);
        if matched.is_some_and(|i| self.claimed.contains(&i)) {
            return;
        }
        let (title, channel, at, end, episode, sport, archive) = match matched.map(|i| &airings[i]) {
            Some(a) => {
                let title = if rule.title.is_empty() { a.title.clone() } else { rule.title.clone() };
                let channel = if rule.channel.is_empty() { a.channel.clone() } else { rule.channel.clone() };
                (title, channel, a.at, if a.end > a.at { a.end } else { rule.end }, a.episode.clone(), a.sport, a.archive)
            }
            None => (rule.title.clone(), rule.channel.clone(), rule.at, rule.end, None, false, false),
        };
        if end.saturating_add(if sport { SPORT_LATE } else { LATE }) < self.now {
            return;
        }
        let id = if rule.id.is_empty() {
            let mut id = String::with_capacity(rule.source.len() + rule.stream.len() + 32);
            id.push_str("once|");
            id.push_str(&rule.source);
            id.push('|');
            id.push_str(&rule.stream);
            id.push('|');
            push_num(&mut id, rule.at);
            id
        } else {
            format!("once|{}", rule.id)
        };
        if self.emitted.contains(&id) {
            return;
        }
        let t = Thing { sort: Sort::One, id: id.clone(), title: &title, episode: episode.as_deref(), teams: "", airings: matched.into_iter().collect(), at, last: at };
        let blocked = self.done_for(&t, &[]).iter().any(|d| d.state == State::Whole || (matches!(d.state, State::Missed | State::Part) && (d.job == id || d.at.abs_diff(at) <= SAME as u64)));
        if blocked {
            return;
        }
        self.emitted.insert(id.clone());
        if let Some(i) = matched {
            self.claimed.insert(i);
        }
        self.out.push(job(rule, id, title, episode, rule.source.clone(), rule.stream.clone(), channel, at, end, sport, archive));
        self.back.push(None);
    }
}

/// Trim padding where back-to-back jobs on one stream overlap, never the programme itself.
fn trim_padding(jobs: &mut [Job]) {
    if jobs.len() < 2 {
        return;
    }
    let mut groups: Vec<Vec<usize>> = {
        let mut by_stream: FMap<(&str, &str), Vec<usize>> = FMap::default();
        for (i, j) in jobs.iter().enumerate() {
            by_stream.entry((j.source.as_str(), j.stream.as_str())).or_default().push(i);
        }
        by_stream.into_values().collect()
    };
    for group in &mut groups {
        if group.len() < 2 {
            continue;
        }
        group.sort_by(|&i, &j| (jobs[i].at, jobs[i].end).cmp(&(jobs[j].at, jobs[j].end)));
        for k in 0..group.len() - 1 {
            let (i, j) = (group[k], group[k + 1]);
            let (prev_end, prev_until) = (jobs[i].end, jobs[i].until);
            let (next_at, next_from) = (jobs[j].at, jobs[j].from);
            if next_at >= prev_end {
                let meet = next_from.clamp(prev_end, next_at);
                jobs[i].until = prev_until.min(meet);
                jobs[j].from = next_from.max(meet);
            } else {
                // The programmes themselves overlap: all padding goes, nothing else can.
                jobs[i].until = prev_until.min(prev_end);
                jobs[j].from = next_from.max(next_at);
            }
        }
    }
}

/// What is to be recorded now: new series episodes, team games and once rules, padded and trimmed for one stream.
/// Airings are first grouped into Things (an episode, a cluster of unnumbered showings, a game, a one-off), one job
/// each. A job whose trimmed `until` has passed is dropped, and its Thing looks for another showing.
pub fn jobs(rules: &[Rule], airings: &[Airing], done: &[Done], now: i64) -> Vec<Job> {
    let mut ordered: Vec<&Rule> = rules.iter().filter(|r| !r.off).collect();
    if ordered.is_empty() {
        return Vec::new();
    }
    ordered.sort_by(|a, b| {
        (a.id.as_str(), a.kind, a.key.as_str(), a.at, a.end, a.title.as_str(), a.source.as_str(), a.stream.as_str(), a.channel.as_str(), a.to.as_deref())
            .cmp(&(b.id.as_str(), b.kind, b.key.as_str(), b.at, b.end, b.title.as_str(), b.source.as_str(), b.stream.as_str(), b.channel.as_str(), b.to.as_deref()))
    });
    let has = |kind: Kind| ordered.iter().any(|r| r.kind == kind);
    let (has_series, has_team, has_once) = (has(Kind::Series), has(Kind::Team), has(Kind::Once));
    let team_keys: Vec<String> = if has_team {
        airings
            .iter()
            .map(|a| {
                #[cfg(test)]
                touch(1);
                let mut teams: Vec<&str> = a.teams.iter().map(String::as_str).collect();
                teams.sort_unstable();
                teams.dedup();
                teams.join("|")
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut by_title: FMap<&str, Vec<usize>> = FMap::default();
    let mut by_team: FMap<&str, Vec<usize>> = FMap::default();
    let mut by_once: FMap<(&str, &str), Vec<usize>> = FMap::default();
    for (idx, a) in airings.iter().enumerate() {
        #[cfg(test)]
        touch(1);
        if has_series {
            by_title.entry(a.title.as_str()).or_default().push(idx);
        }
        if has_team {
            for team in &a.teams {
                by_team.entry(team.as_str()).or_default().push(idx);
            }
        }
        if has_once {
            by_once.entry((a.source.as_str(), a.stream.as_str())).or_default().push(idx);
        }
    }
    let ix = Index::new(done);
    let mut skip: FSet<usize> = FSet::default();
    loop {
        let (mut out, back) = {
            let mut plan = Plan { airings, ix: &ix, skip: &skip, now, claimed: FSet::default(), emitted: FSet::default(), out: Vec::new(), back: Vec::new() };
            // Once rules first: what they asked for is not recorded again by a series or team.
            for rule in ordered.iter().filter(|r| r.kind == Kind::Once) {
                plan.once(rule, by_once.get(&(rule.source.as_str(), rule.stream.as_str())).map(Vec::as_slice).unwrap_or(&[]));
            }
            for rule in ordered.iter().filter(|r| r.kind != Kind::Once) {
                if rule.kind == Kind::Series {
                    if let Some(list) = by_title.get(rule.key.as_str()) {
                        plan.series(rule, list);
                    }
                } else if let Some(list) = by_team.get(rule.key.as_str()) {
                    plan.team(rule, list, &team_keys);
                }
            }
            (plan.out, plan.back)
        };
        trim_padding(&mut out);
        // Trimming can end a job before now (the next programme began): that showing is over, look at the next.
        let over: Vec<usize> = out.iter().zip(&back).filter(|(j, _)| j.until < now).filter_map(|(_, b)| *b).collect();
        if over.is_empty() {
            out.retain(|j| j.until >= now);
            out.sort_by(|a, b| (a.at, a.end, &a.id).cmp(&(b.at, b.end, &b.id)));
            return out;
        }
        skip.extend(over);
    }
}

/// Five minutes before the padded start a job is "soon"; one minute before it is "now".
pub fn clash(job: &Job, now: i64) -> Option<Clash> {
    if job.skip {
        return None;
    }
    if now >= job.from.saturating_sub(NOW) {
        Some(Clash::Now)
    } else if now >= job.from.saturating_sub(SOON) {
        Some(Clash::Soon)
    } else {
        None
    }
}

/// Wait while there is time and no answer; no answer by the padded start records; "keep watching" leaves it.
pub fn decide(job: &Job, answer: Option<bool>, now: i64) -> Decision {
    if job.skip {
        return Decision::Leave;
    }
    match answer {
        Some(true) => Decision::Record,
        Some(false) => Decision::Leave,
        None if now >= job.from => Decision::Record,
        None => Decision::Wait,
    }
}

/// Devices that take a job, in the same fixed order on every device.
pub fn turn(devices: &[Recorder], job: &Job) -> Vec<String> {
    let mut order: Vec<(u8, &str)> = devices
        .iter()
        .filter_map(|d| {
            if !d.able {
                return None;
            }
            if d.kind == Device::Tv && !d.folder {
                return None;
            }
            if matches!(d.kind, Device::Phone | Device::Tv) && d.free < ROOM {
                return None;
            }
            let rank = if job.to.as_deref() == Some(d.id.as_str()) {
                0
            } else if d.main {
                1
            } else if matches!(d.kind, Device::Server | Device::Desktop) {
                2
            } else {
                3
            };
            Some((rank, d.id.as_str()))
        })
        .collect();
    order.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    order.into_iter().map(|(_, id)| id.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    fn who() -> Who {
        Who { device: "dev".into(), name: "Sam".into(), profile: "main".into() }
    }

    fn rule(id: &str, kind: Kind, key: &str) -> Rule {
        Rule { id: id.into(), kind, key: key.into(), title: key.into(), source: "src".into(), stream: "one".into(), channel: "Ch".into(), at: T0, end: T0 + HOUR, by: who(), to: None, off: false }
    }

    fn airing(title: &str, episode: Option<&str>, at: i64) -> Airing {
        Airing { title: title.into(), episode: episode.map(Into::into), source: "src".into(), stream: "one".into(), channel: "Ch".into(), at, end: at + HOUR, ..Default::default() }
    }

    fn done(id: &str, title: &str, episode: Option<&str>, at: i64, state: State) -> Done {
        Done { job: id.into(), title: title.into(), episode: episode.map(Into::into), at, end: at + HOUR, state, ..Default::default() }
    }

    #[test]
    fn a_once_rule_is_padded_and_a_turned_off_rule_plans_nothing() {
        let mut r = rule("r1", Kind::Once, "src|one|0");
        r.title = "The Film".into();
        let got = jobs(&[r.clone()], &[], &[], T0);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].title.as_str(), got[0].from, got[0].until), ("The Film", T0 - 2 * MIN, T0 + HOUR + 5 * MIN));
        assert!(!got[0].skip && got[0].to.is_none());
        r.off = true;
        assert!(jobs(&[r], &[], &[], T0).is_empty());
    }

    #[test]
    fn a_sporting_event_gets_thirty_minutes_after_it() {
        let r = rule("r1", Kind::Series, "Match");
        let mut a = airing("Match", Some("1"), T0);
        a.sport = true;
        let got = jobs(&[r], &[a], &[], T0 - HOUR);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].from, got[0].until), (T0 - 2 * MIN, T0 + HOUR + 30 * MIN));
        assert!(got[0].sport);
    }

    #[test]
    fn a_series_records_new_episodes_only_and_not_one_done_whole() {
        let r = rule("s1", Kind::Series, "Show");
        let mut a = airing("Show", Some("S01E01"), T0);
        a.new = Some(true);
        assert_eq!(jobs(&[r.clone()], &[a.clone()], &[], T0 - HOUR).len(), 1, "marked new");
        let mut repeat = a.clone();
        repeat.new = None;
        repeat.repeat = Some(true);
        assert!(jobs(&[r.clone()], &[repeat], &[], T0 - HOUR).is_empty(), "marked repeat");
        let mut old = a.clone();
        old.new = Some(false);
        assert!(jobs(&[r.clone()], &[old], &[], T0 - HOUR).is_empty(), "marked not new");
        let id = format!("series|Show|episode:S01E01");
        let later = airing("Show", Some("S01E01"), T0 + 2 * HOUR);
        assert!(jobs(&[r.clone()], &[a.clone()], &[done(&id, "Show", Some("S01E01"), T0, State::Whole)], T0 - HOUR).is_empty(), "done whole");
        let part = jobs(&[r.clone()], &[a.clone(), later.clone()], &[done(&id, "Show", Some("S01E01"), T0, State::Part)], T0 - HOUR);
        assert_eq!(part.len(), 1, "a part is not whole");
        assert_eq!(part[0].at, T0 + 2 * HOUR, "the next airing stands in after a part");
        let miss = jobs(&[r.clone()], &[a.clone(), later], &[done(&id, "Show", Some("S01E01"), T0, State::Missed)], T0 - HOUR);
        assert_eq!(miss.len(), 1, "a miss still needs it");
        assert_eq!(miss[0].at, T0 + 2 * HOUR, "the next airing stands in after a miss");
        assert_eq!(jobs(&[r.clone(), rule("s2", Kind::Series, "Show")], &[a.clone()], &[done(&id, "Show", Some("S01E01"), T0, State::Replay)], T0 - HOUR).len(), 1, "a replay is not whole, and two rules plan one episode once");
        assert_eq!(jobs(&[r], &[a], &[done(&id, "Show", Some("S01E01"), T0, State::Replay)], T0 - HOUR).len(), 1, "a replay is not whole");
    }

    #[test]
    fn a_series_records_each_episode_once_on_whatever_channel() {
        let r = rule("s1", Kind::Series, "Show");
        let mut a = airing("Show", Some("S01E01"), T0);
        a.channel = "Other".into();
        a.source = "src2".into();
        a.stream = "two".into();
        let mut b = airing("Show", Some("S01E01"), T0 + HOUR);
        b.channel = "Later".into();
        let got = jobs(&[r], &[b, a], &[], T0 - HOUR);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, T0, "the earliest airing wins");
        assert_eq!(got[0].channel, "Other");
    }

    #[test]
    fn an_airing_moved_by_ten_minutes_is_the_same_job_at_new_times() {
        let r = rule("s1", Kind::Series, "Show");
        let before = jobs(&[r.clone()], &[airing("Show", Some("S01E01"), T0)], &[], T0 - HOUR);
        let moved = jobs(&[r], &[airing("Show", Some("S01E01"), T0 + 10 * MIN)], &[], T0 - HOUR);
        assert_eq!(before.len(), 1);
        assert_eq!(moved.len(), 1);
        assert_eq!(before[0].id, moved[0].id, "the same job");
        assert_eq!((moved[0].at, moved[0].from, moved[0].until), (T0 + 10 * MIN, T0 + 8 * MIN, T0 + HOUR + 10 * MIN + 5 * MIN));
        assert_ne!(before[0].at, moved[0].at);
    }

    #[test]
    fn without_marks_the_first_airing_is_new_and_without_an_episode_one_a_day_at_the_earliest() {
        let r = rule("s1", Kind::Series, "Show");
        let a1 = airing("Show", Some("S01E01"), T0);
        let a2 = airing("Show", Some("S01E01"), T0 + DAY);
        let got = jobs(&[r.clone()], &[a2, a1], &[], T0 - HOUR);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, T0, "first airing in 14 days");
        let p1 = airing("Show", None, T0);
        let mut p2 = airing("Show", None, T0 + 2 * HOUR);
        p2.channel = "Later".into();
        let p3 = airing("Show", None, T0 + DAY);
        let got = jobs(&[r], &[p3, p2, p1], &[], T0 - HOUR);
        assert_eq!(got.len(), 2, "one each day");
        assert_eq!((got[0].at, got[1].at), (T0, T0 + DAY));
    }

    #[test]
    fn a_later_airing_stands_in_when_the_earlier_was_over_and_missed() {
        let r = rule("s1", Kind::Series, "Show");
        let first = airing("Show", Some("S01E01"), T0);
        let mut second = airing("Show", Some("S01E01"), T0 + 6 * HOUR);
        second.channel = "Second".into();
        let live = jobs(&[r.clone()], &[second.clone(), first.clone()], &[], T0 - HOUR);
        assert_eq!(live[0].at, T0, "the earliest is still to come");
        let id = live[0].id.clone();
        let missed = jobs(&[r.clone()], &[second.clone(), first.clone()], &[done(&id, "Show", Some("S01E01"), T0, State::Missed)], T0 + 2 * HOUR);
        assert_eq!(missed.len(), 1);
        assert_eq!(missed[0].at, T0 + 6 * HOUR, "the later stands in");
        assert_eq!(missed[0].channel, "Second");
        assert_eq!(missed[0].id, id, "still the same episode job");
        assert!(jobs(&[r.clone()], &[second.clone()], &[], T0 + 8 * HOUR).is_empty(), "all over");
        assert!(jobs(&[r], &[second, first], &[done(&id, "Show", Some("S01E01"), T0, State::Whole)], T0 + 2 * HOUR).is_empty(), "done whole needs no stand-in");
    }

    #[test]
    fn a_team_records_every_game_once_though_several_channels_show_it() {
        let r = rule("t1", Kind::Team, "team-a");
        let mut a = airing("A vs B", None, T0);
        a.teams = vec!["team-a".into(), "team-b".into()];
        let mut b = a.clone();
        let mut r2 = r.clone();
        r2.id = "t2".into();
        r2.key = "team-b".into();
        b.channel = "Other".into();
        b.source = "src2".into();
        b.stream = "two".into();
        let mut c = airing("A vs C", None, T0 + DAY);
        c.teams = vec!["team-c".into(), "team-a".into()];
        let mut d = airing("X vs Y", None, T0 + 2 * DAY);
        d.teams = vec!["team-x".into(), "team-y".into()];
        let got = jobs(&[r.clone(), r2.clone()], &[d, c.clone(), b, a.clone()], &[], T0 - HOUR);
        assert_eq!(got.len(), 2, "two games, each once even for both teams' rules");
        assert_eq!(got[0].title, "A vs B");
        assert_eq!(got[1].title, "A vs C");
        assert_eq!(jobs(&[r.clone()], &[c.clone(), a], &[done(&got[1].id, "A vs C", None, T0 + DAY, State::Whole)], T0 - HOUR).len(), 1, "only the other game remains");
    }

    #[test]
    fn jobs_are_the_same_a_day_later_and_whatever_order_their_inputs_arrive_in() {
        let r1 = rule("s1", Kind::Series, "Show");
        let r2 = rule("t1", Kind::Team, "team-a");
        let a1 = airing("Show", Some("E1"), T0 + 3 * DAY);
        let mut a2 = airing("A vs B", None, T0 + 2 * DAY);
        a2.teams = vec!["team-a".into(), "team-b".into()];
        let now = T0;
        let first = jobs(&[r1.clone(), r2.clone()], &[a1.clone(), a2.clone()], &[], now);
        let again = jobs(&[r2.clone(), r1.clone()], &[a2, a1.clone()], &[], now + DAY);
        assert_eq!(first, again, "stable ids and order a day apart");
        let no_team = airing("A vs B", None, T0 + 2 * DAY);
        let other = jobs(&[r1, r2], &[a1, no_team], &[], now);
        assert_eq!(other.len(), 1, "a team rule only takes games with its team");
    }

    #[test]
    fn back_to_back_jobs_on_one_stream_trim_padding_but_never_the_programme() {
        let r = rule("s1", Kind::Series, "Show");
        let a = airing("Show", Some("E1"), T0);
        let b = airing("Show", Some("E2"), T0 + HOUR);
        let got = jobs(&[r], &[a, b], &[], T0 - HOUR);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].at, got[0].end, got[0].from, got[0].until), (T0, T0 + HOUR, T0 - 2 * MIN, T0 + HOUR), "padding trimmed to the next start");
        assert_eq!((got[1].at, got[1].end, got[1].from, got[1].until), (T0 + HOUR, T0 + 2 * HOUR, T0 + HOUR, T0 + 2 * HOUR + 5 * MIN), "padding trimmed to the previous end");
        let gap = jobs(&[rule("s1", Kind::Series, "Show")], &[airing("Show", Some("E1"), T0), airing("Show", Some("E2"), T0 + HOUR + 2 * HOUR)], &[], T0 - HOUR);
        assert_eq!((gap[0].until, gap[1].from), (T0 + HOUR + 5 * MIN, T0 + 3 * HOUR - 2 * MIN), "a gap leaves padding alone");
        let near = jobs(&[rule("s1", Kind::Series, "Show")], &[airing("Show", Some("E1"), T0), airing("Show", Some("E2"), T0 + HOUR + 4 * MIN)], &[], T0 - HOUR);
        assert_eq!((near[0].until, near[1].from), (T0 + HOUR + 2 * MIN, T0 + HOUR + 2 * MIN), "padding meets in a short gap");
        let mut overlap = airing("Show", Some("E2"), T0 + 30 * MIN);
        overlap.end = T0 + 2 * HOUR;
        let got = jobs(&[rule("s1", Kind::Series, "Show")], &[airing("Show", Some("E1"), T0), overlap], &[], T0 - HOUR);
        assert_eq!((got[0].at, got[0].end, got[0].until), (T0, T0 + HOUR, T0 + HOUR), "the programme end stays");
        assert_eq!((got[1].at, got[1].from), (T0 + 30 * MIN, T0 + 30 * MIN), "the programme start stays");
    }

    #[test]
    fn a_clash_is_asked_five_minutes_before_and_again_a_minute_before() {
        let mut j = job(&rule("s1", Kind::Series, "Show"), "id".into(), "Show".into(), None, "src".into(), "one".into(), "Ch".into(), T0, T0 + HOUR, false, false);
        let from = j.from;
        assert_eq!(clash(&j, from - 5 * MIN - 1), None);
        assert_eq!(clash(&j, from - 5 * MIN), Some(Clash::Soon));
        assert_eq!(clash(&j, from - 2 * MIN), Some(Clash::Soon));
        assert_eq!(clash(&j, from - MIN), Some(Clash::Now));
        assert_eq!(clash(&j, from), Some(Clash::Now));
        j.skip = true;
        assert_eq!(clash(&j, from), None, "a skipped job asks nothing");
    }

    #[test]
    fn no_answer_by_the_start_records_and_keep_watching_leaves_it() {
        let mut j = job(&rule("s1", Kind::Series, "Show"), "id".into(), "Show".into(), None, "src".into(), "one".into(), "Ch".into(), T0, T0 + HOUR, false, false);
        let from = j.from;
        assert_eq!(decide(&j, None, from - MIN), Decision::Wait);
        assert_eq!(decide(&j, None, from - 1), Decision::Wait, "not before the start");
        assert_eq!(decide(&j, None, from), Decision::Record, "no answer by the start");
        assert_eq!(decide(&j, Some(true), from - HOUR), Decision::Record);
        assert_eq!(decide(&j, Some(false), from - HOUR), Decision::Leave);
        assert_eq!(decide(&j, Some(false), from), Decision::Leave, "keep watching still leaves it");
        j.skip = true;
        assert_eq!(decide(&j, None, from), Decision::Leave, "a skipped job is left alone");
    }

    #[test]
    fn devices_take_a_job_in_a_fixed_order_and_tvs_need_a_folder_and_room() {
        let mut j = job(&rule("s1", Kind::Series, "Show"), "id".into(), "Show".into(), None, "src".into(), "one".into(), "Ch".into(), T0, T0 + HOUR, false, false);
        let rec = |id: &str, kind: Device, main: bool, free: u64, folder: bool| Recorder { id: id.into(), kind, able: true, main, free, folder };
        let devices = vec![
            rec("phone-ok", Device::Phone, false, ROOM, false),
            rec("phone-low", Device::Phone, false, ROOM - 1, false),
            rec("tv-none", Device::Tv, true, ROOM * 2, false),
            rec("tv-ok", Device::Tv, false, ROOM, true),
            rec("server", Device::Server, false, 0, false),
            rec("desktop", Device::Desktop, false, 0, false),
            rec("main", Device::Desktop, true, 0, false),
            Recorder { able: false, ..rec("dead-server", Device::Server, false, 0, false) },
        ];
        j.to = Some("phone-ok".into());
        assert_eq!(turn(&devices, &j), vec!["phone-ok", "main", "desktop", "server", "tv-ok"]);
        let mut reversed = devices.clone();
        reversed.reverse();
        assert_eq!(turn(&reversed, &j), turn(&devices, &j), "the same order on every device");
        j.to = Some("tv-none".into());
        assert_eq!(turn(&devices, &j)[0], "main", "a TV without a folder never takes it, even if named");
        j.to = Some("phone-low".into());
        assert!(!turn(&devices, &j).iter().any(|id| id == "phone-low"), "a phone without room is not offered");
    }

    #[test]
    fn three_hundred_rules_find_jobs_among_twenty_thousand_airings_quickly() {
        // 150 series and 150 team rules over 20,000 airings spread across all of them.
        let mut rules = Vec::with_capacity(300);
        for i in 0..150 {
            let mut r = rule(&format!("s{i}"), Kind::Series, &format!("Show {i}"));
            r.source = format!("s{i}");
            r.stream = format!("st{i}");
            rules.push(r);
        }
        for i in 0..150 {
            let mut r = rule(&format!("t{i}"), Kind::Team, &format!("team {i}"));
            r.source = format!("t{i}");
            r.stream = format!("tt{i}");
            rules.push(r);
        }
        let mut airings = Vec::with_capacity(20_000);
        for n in 0..20_000u64 {
            let k = (n % 150) as usize;
            let at = T0 + (n as i64 / 300) * HOUR;
            if n % 2 == 0 {
                let mut a = airing(&format!("Show {k}"), Some(&format!("E{}", n % 8)), at);
                a.source = format!("s{k}");
                a.stream = format!("st{k}");
                a.channel = format!("Ch {}", n % 7);
                airings.push(a);
            } else {
                let mut a = airing(&format!("Game {k}"), None, at);
                a.source = format!("t{k}");
                a.stream = format!("tt{k}");
                a.channel = format!("Ch {}", n % 7);
                a.teams = vec![format!("team {k}"), format!("team {}", (k + 1) % 150)];
                airings.push(a);
            }
        }
        reset_touches();
        let started = std::time::Instant::now();
        let got = jobs(&rules, &airings, &[], T0 - HOUR);
        let took = started.elapsed();
        let touched = touches();
        assert!(!got.is_empty());
        // Rules look their airings up in the grouped lists, so the work stays near the number of airings, not the product.
        assert!((50_000..=300_000).contains(&touched), "planning touched {touched} airings, not one grouped pass");
        assert!(took < std::time::Duration::from_secs(5), "jobs took {took:?}");
    }

    #[test]
    fn a_repeat_showing_stands_in_for_a_missed_new_episode_but_not_for_a_daily_one() {
        let r = rule("s1", Kind::Series, "Show");
        let mut first = airing("Show", Some("S01E01"), T0);
        first.new = Some(true);
        let mut repeat = airing("Show", Some("S01E01"), T0 + DAY);
        repeat.repeat = Some(true);
        repeat.channel = "Other".into();
        let got = jobs(&[r.clone()], &[repeat.clone(), first.clone()], &[], T0 + 10 * MIN);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, T0, "the new showing wins while it is current");
        let id = got[0].id.clone();
        let by_time = jobs(&[r.clone()], &[repeat.clone(), first.clone()], &[], T0 + 2 * HOUR);
        assert_eq!(by_time.len(), 1, "a past new showing still makes the episode wanted");
        assert_eq!(by_time[0].at, T0 + DAY, "the later repeat stands in after the first passed");
        let missed = jobs(&[r.clone()], &[repeat.clone(), first.clone()], &[done(&id, "Show", Some("S01E01"), T0, State::Missed)], T0 + 10 * MIN);
        assert_eq!(missed.len(), 1, "the repeat stands in when the first was missed");
        assert_eq!(missed[0].at, T0 + DAY);
        assert_eq!(missed[0].channel, "Other");
        assert!(jobs(&[r.clone()], &[repeat], &[], T0 - HOUR).is_empty(), "repeats alone are not wanted");
        let daily = rule("d1", Kind::Series, "News");
        let new_daily = airing("News", None, T0);
        let mut repeat_daily = airing("News", None, T0 + 2 * HOUR);
        repeat_daily.repeat = Some(true);
        let got = jobs(&[daily], &[new_daily, repeat_daily], &[done("x", "News", None, T0, State::Missed)], T0 + 10 * MIN);
        assert!(got.is_empty(), "a repeat never stands in for a programme without an episode number");
    }

    #[test]
    fn a_job_stays_until_its_own_until() {
        let r = rule("s1", Kind::Series, "Show");
        let first = airing("Show", Some("E1"), T0);
        let mut second = airing("Show", Some("E1"), T0 + 2 * HOUR);
        second.new = Some(true);
        let got = jobs(&[r.clone()], &[second.clone(), first.clone()], &[], T0 + HOUR + 4 * MIN);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, T0, "still the same programme after its end, in the padding");
        let sport_rule = rule("s2", Kind::Series, "Sport");
        let mut sport = airing("Sport", Some("1"), T0);
        sport.sport = true;
        let mut sport_next = airing("Sport", Some("1"), T0 + 2 * HOUR);
        sport_next.sport = true;
        sport_next.new = Some(true);
        let got = jobs(&[sport_rule], &[sport_next, sport], &[], T0 + HOUR + 29 * MIN);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, T0, "sport keeps its thirty minutes");
        assert_eq!(got[0].until, T0 + HOUR + 30 * MIN);
    }

    #[test]
    fn an_airing_missed_or_partly_recorded_is_not_chosen_again_at_the_same_time() {
        let r = rule("s1", Kind::Series, "Show");
        let mut first = airing("Show", Some("E1"), T0);
        first.new = Some(true);
        let mut second = airing("Show", Some("E1"), T0 + 2 * HOUR);
        second.new = Some(true);
        let id = jobs(&[r.clone()], &[first.clone()], &[], T0 - HOUR)[0].id.clone();
        for state in [State::Missed, State::Part] {
            let got = jobs(&[r.clone()], &[second.clone(), first.clone()], &[done(&id, "Show", Some("E1"), T0, state)], T0 - HOUR);
            assert_eq!(got.len(), 1, "the next airing is chosen after {state:?}");
            assert_eq!(got[0].at, T0 + 2 * HOUR, "not the same time again after {state:?}");
            let old = jobs(&[r.clone()], &[first.clone()], &[done(&id, "Show", Some("E1"), T0 - HOUR, state)], T0 - HOUR);
            assert_eq!(old.len(), 1, "a done at another time does not stop this airing after {state:?}");
            assert_eq!(old[0].at, T0);
        }
    }

    #[test]
    fn games_of_the_same_teams_split_when_their_starts_are_over_three_hours_apart() {
        let r = rule("t1", Kind::Team, "team-a");
        let mut g1 = airing("A vs B", None, T0);
        g1.teams = vec!["team-a".into(), "team-b".into()];
        let mut other_channel = g1.clone();
        other_channel.channel = "Other".into();
        other_channel.at = T0 + HOUR;
        other_channel.end = T0 + 2 * HOUR;
        let mut g2 = airing("A vs B", None, T0 + 4 * HOUR);
        g2.teams = vec!["team-a".into(), "team-b".into()];
        g2.end = T0 + 5 * HOUR;
        let got = jobs(&[r.clone()], &[g2.clone(), other_channel, g1.clone()], &[], T0 - HOUR);
        assert_eq!(got.len(), 2, "a doubleheader is two games");
        assert_eq!(got[0].at, T0);
        assert_eq!(got[1].at, T0 + 4 * HOUR);
        let mut repeat = g2.clone();
        repeat.repeat = Some(true);
        repeat.at = T0 + 5 * HOUR;
        repeat.end = T0 + 6 * HOUR;
        let got = jobs(&[r], &[repeat, g1], &[], T0 - HOUR);
        assert_eq!(got.len(), 1, "a repeat airing beyond three hours belongs to the game before it");
    }

    #[test]
    fn a_game_id_crosses_midnight_and_keeps_a_done_id_nearby() {
        let r = rule("t1", Kind::Team, "team-a");
        let midnight = T0.div_euclid(DAY) * DAY + DAY;
        let at = midnight - 5 * MIN;
        let mut g = airing("A vs B", None, at);
        g.teams = vec!["team-a".into(), "team-b".into()];
        let before = jobs(&[r.clone()], &[g.clone()], &[], at - HOUR);
        assert_eq!(before.len(), 1);
        let mut moved = g.clone();
        moved.at = at + 10 * MIN;
        moved.end = moved.at + HOUR;
        let after = jobs(&[r.clone()], &[moved.clone()], &[], at - HOUR);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, before[0].id, "ten minutes across midnight is the same game id");
        assert_eq!(after[0].at, at + 10 * MIN);
        let old_at = midnight - 2 * HOUR - 10 * MIN;
        let mut old = airing("A vs B", None, old_at);
        old.teams = vec!["team-a".into(), "team-b".into()];
        let old_id = jobs(&[r.clone()], &[old.clone()], &[], old_at - HOUR)[0].id.clone();
        let done_entry = Done { job: old_id.clone(), title: "A vs B".into(), at: old_at, state: State::Missed, ..Default::default() };
        let mut far = old.clone();
        far.at = old_at + 80 * MIN;
        far.end = far.at + HOUR;
        let kept = jobs(&[r], &[far.clone()], &[done_entry], old_at - HOUR);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, old_id, "a done job's id is kept within ninety minutes");
        assert_eq!(kept[0].at, far.at);
    }

    #[test]
    fn a_daily_programme_keeps_evening_showings_across_midnight_together() {
        let r = rule("d1", Kind::Series, "News");
        let midnight = T0.div_euclid(DAY) * DAY + DAY;
        let before_midnight = airing("News", None, midnight - HOUR);
        let after_midnight = airing("News", None, midnight + 30 * MIN);
        let got = jobs(&[r.clone()], &[after_midnight.clone(), before_midnight.clone()], &[], midnight - 2 * HOUR);
        assert_eq!(got.len(), 1, "both showings are one evening");
        assert_eq!(got[0].at, midnight - HOUR);
        let id = got[0].id.clone();
        assert!(
            jobs(&[r.clone()], &[after_midnight.clone()], &[done(&id, "News", None, midnight - HOUR, State::Whole)], midnight - 2 * HOUR).is_empty(),
            "done whole covers the same evening"
        );
        let next_evening = airing("News", None, midnight + DAY - HOUR);
        let got = jobs(&[r], &[before_midnight, after_midnight, next_evening], &[], midnight - 2 * HOUR);
        assert_eq!(got.len(), 2, "the next evening is another day");
    }

    fn game(at: i64, teams: [&str; 2]) -> Airing {
        let mut a = airing("A vs B", None, at);
        a.teams = teams.iter().map(|t| t.to_string()).collect();
        a
    }

    #[test]
    fn a_showing_the_next_job_trims_away_is_over_and_the_stand_in_is_chosen() {
        let r = rule("s1", Kind::Series, "Show");
        let mut e1 = airing("Show", Some("E1"), T0);
        e1.new = Some(true);
        let e2 = airing("Show", Some("E2"), T0 + HOUR);
        let mut again = airing("Show", Some("E1"), T0 + 8 * HOUR);
        again.repeat = Some(true);
        again.channel = "Late".into();
        let now = T0 + HOUR + MIN;
        let got = jobs(&[r], &[again, e2, e1], &[], now);
        assert!(got.iter().all(|j| j.until >= now), "nothing already over");
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].episode.as_deref(), got[0].at), (Some("E2"), T0 + HOUR));
        assert_eq!((got[1].episode.as_deref(), got[1].at), (Some("E1"), T0 + 8 * HOUR), "the repeat stands in");
    }

    #[test]
    fn a_once_rule_over_is_never_a_job_with_or_without_the_guide() {
        let mut r = rule("o1", Kind::Once, "k");
        r.title = "The Film".into();
        assert!(jobs(&[r.clone()], &[], &[], T0 + 2 * HOUR).is_empty(), "no guide, long over");
        let a = airing("The Film", None, T0);
        assert!(jobs(&[r.clone()], &[a.clone()], &[], T0 + 2 * HOUR).is_empty(), "guide match, long over");
        assert_eq!(jobs(&[r], &[a], &[], T0 + HOUR + 4 * MIN).len(), 1, "its padding still counts");
    }

    #[test]
    fn a_once_rule_follows_its_title_and_takes_another_title_only_when_it_has_none_near() {
        let mut r = rule("o1", Kind::Once, "k");
        r.title = "Film".into();
        let mut news = airing("News", None, T0);
        news.end = T0 + 10 * MIN;
        let mut film = airing("Film", None, T0 + 10 * MIN);
        film.end = T0 + 10 * MIN + 2 * HOUR;
        let got = jobs(&[r.clone()], &[news.clone(), film], &[], T0 - HOUR);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].title.as_str(), got[0].at, got[0].end), ("Film", T0 + 10 * MIN, T0 + 10 * MIN + 2 * HOUR), "the film, not the news in its old slot");
        let mut far = airing("Film", None, T0 + 7 * HOUR);
        far.end = T0 + 9 * HOUR;
        let got = jobs(&[r], &[news, far], &[], T0 - HOUR);
        assert_eq!((got[0].title.as_str(), got[0].at, got[0].end), ("Film", T0, T0 + 10 * MIN), "no Film within six hours: what starts then");
    }

    #[test]
    fn two_series_rules_keep_showings_over_eighteen_hours_apart_as_two_days_and_a_once_rule_and_a_series_give_one_job() {
        let midnight = T0.div_euclid(DAY) * DAY;
        let early = airing("News", None, midnight + 30 * MIN);
        let late = airing("News", None, midnight + 23 * HOUR);
        let got = jobs(&[rule("s1", Kind::Series, "News"), rule("s2", Kind::Series, "News")], &[late, early], &[], midnight - HOUR);
        assert_eq!(got.len(), 2, "00:30 and 23:00 are two days, though one UTC day");
        let series = rule("s1", Kind::Series, "Show");
        let mut once = rule("z1", Kind::Once, "k");
        once.title = "Show".into();
        once.to = Some("tv".into());
        let a = airing("Show", Some("E1"), T0);
        for rules in [vec![series.clone(), once.clone()], vec![once, series]] {
            let got = jobs(&rules, &[a.clone()], &[], T0 - HOUR);
            assert_eq!(got.len(), 1, "one job for the one airing, whatever the rule ids");
            assert_eq!((got[0].id.as_str(), got[0].to.as_deref()), ("once|z1", Some("tv")), "the explicit rule wins, with its device");
        }
    }

    #[test]
    fn a_whole_recording_covers_the_whole_daily_group_and_does_not_hide_another_bulletin_from_a_once_rule() {
        let r = rule("d1", Kind::Series, "News");
        let airings = [airing("News", None, T0), airing("News", None, T0 + 12 * HOUR), airing("News", None, T0 + 23 * HOUR)];
        let whole = done("other", "News", None, T0 + 23 * HOUR, State::Whole);
        assert!(jobs(&[r], &airings, &[whole], T0 - HOUR).is_empty(), "the 23:00 showing was recorded: the group is done");
        let mut once = rule("o1", Kind::Once, "k");
        once.title = "News".into();
        once.at = T0 + 10 * HOUR;
        once.end = once.at + HOUR;
        let early = done("old", "News", None, T0, State::Whole);
        assert_eq!(jobs(&[once], &[airing("News", None, T0 + 10 * HOUR)], &[early], T0 - HOUR).len(), 1, "another bulletin hours away is not this one");
    }

    #[test]
    fn a_done_game_never_lends_its_id_to_other_teams_with_the_same_title() {
        let r = rule("t1", Kind::Team, "team-c");
        let mut ab = airing("Baseball", None, T0);
        ab.teams = vec!["team-a".into(), "team-b".into()];
        let mut cd = airing("Baseball", None, T0 + 30 * MIN);
        cd.teams = vec!["team-c".into(), "team-d".into()];
        let whole = Done { job: "team|team-a|team-b|1".into(), title: "Baseball".into(), at: T0, end: T0 + HOUR, state: State::Whole, ..Default::default() };
        let got = jobs(&[r], &[ab, cd], &[whole], T0 - HOUR);
        assert_eq!(got.len(), 1, "C v D is another game");
        assert_eq!(got[0].at, T0 + 30 * MIN);
        assert!(got[0].id.starts_with("team|team-c|team-d|"), "{}", got[0].id);
    }

    #[test]
    fn a_whole_recording_from_the_first_games_second_channel_leaves_the_doubleheader_second_game() {
        let r = rule("t1", Kind::Team, "team-a");
        let teams = ["team-a", "team-b"];
        let mut other = game(T0 + 2 * HOUR, teams);
        other.channel = "Other".into();
        let airings = [game(T0, teams), other, game(T0 + 4 * HOUR, teams)];
        let first = jobs(&[r.clone()], &airings, &[], T0 - HOUR);
        assert_eq!(first.len(), 2);
        assert_ne!(first[0].id, first[1].id);
        let whole = Done { job: first[0].id.clone(), title: "A vs B".into(), at: T0 + 2 * HOUR, end: T0 + 3 * HOUR, state: State::Whole, ..Default::default() };
        let got = jobs(&[r], &airings, &[whole], T0 - HOUR);
        assert_eq!(got.len(), 1, "the first game is done, the second is not");
        assert_eq!((got[0].at, got[0].id.as_str()), (T0 + 4 * HOUR, first[1].id.as_str()));
    }

    #[test]
    fn a_new_showing_beats_a_repeat_listed_at_the_same_start() {
        let r = rule("s1", Kind::Series, "Show");
        let mut rep = airing("Show", Some("E1"), T0);
        rep.repeat = Some(true);
        rep.source = "a".into();
        rep.channel = "Rep".into();
        let mut new = airing("Show", Some("E1"), T0);
        new.new = Some(true);
        new.source = "b".into();
        new.channel = "New".into();
        for list in [vec![rep.clone(), new.clone()], vec![new, rep]] {
            let got = jobs(&[r.clone()], &list, &[], T0 - HOUR);
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].channel, "New", "the repeat only stands in at a later start");
        }
    }
}
