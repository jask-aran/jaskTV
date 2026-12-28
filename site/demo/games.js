// What's on for the website's screens: this week's real games, one opened game and a league's table, from the same places as
// the app (rust/engine/src/live/schedule.rs, which this follows). ESPN lets any page read them, so a visitor's browser asks,
// as the app does at home: it turns away many of Cloudflare's addresses, so the site's own server can't ask for everyone.
const ESPN = "https://site.api.espn.com/apis", MIN = 60e3, HOUR = 60 * MIN, DAY = 24 * HOUR;

// `by`: asked a month at a time, a day where a month is too much, or for its week as ESPN has it.
const LEAGUES = [
  { key: "epl", label: "Premier League", path: "soccer/eng.1", logo: "i/leaguelogos/soccer/500-dark/23.png", colour: "3d195b", by: "month" },
  { key: "ucl", label: "Champions League", path: "soccer/uefa.champions", logo: "i/leaguelogos/soccer/500-dark/2.png", colour: "0a1a5c", by: "month" },
  { key: "nba", label: "NBA", path: "basketball/nba", logo: "i/teamlogos/leagues/500-dark/nba.png", colour: "1d428a", by: "day", away: true },
  { key: "nfl", label: "NFL", path: "football/nfl", logo: "i/teamlogos/leagues/500-dark/nfl.png", colour: "013369", by: "week", away: true },
  // Baseball's season, and none of the asking outside it.
  ...(new Date().getMonth() >= 2 && new Date().getMonth() <= 9 ? [{ key: "mlb", label: "MLB", path: "baseball/mlb", logo: "i/teamlogos/leagues/500-dark/mlb.png", colour: "041e42", by: "day", away: true }] : []),
];
// Those shown by their season alone. MotoGP's mark is Wikimedia's, made white.
const MEETINGS = [
  { key: "f1", label: "Formula 1", logo: "i/teamlogos/leagues/500-dark/f1.png", colour: "b0120a", group: "Motorsport" },
  { key: "motogp", label: "MotoGP", logo: "/img/motogp.webp", colour: "8e1218", group: "Motorsport" },
  { key: "indycar", label: "IndyCar", logo: "i/espn/teamlogos/500/indycar_series.png", colour: "1b3f8b", group: "Motorsport" },
  { key: "ufc", label: "UFC", logo: "i/teamlogos/leagues/500/ufc.png", colour: "7a0a0a", group: "Fighting" },
];
const SEASONS = ["nba", "f1", "motogp", "indycar", "epl", "ucl", "ufc", "nfl"];
const league = (key) => LEAGUES.find((l) => l.key === key);

const text = (v) => { const s = v == null ? "" : String(v).trim(); return s && s !== "null" ? s : null; };
const list = (v) => (Array.isArray(v) ? v : []);
const get = async (url) => { const r = await fetch(url, { signal: AbortSignal.timeout(9000) }); if (!r.ok) throw new Error(`${r.status} ${url}`); return r.json(); };

function side(sport, v) {
  const t = v.team ?? v.athlete ?? v, id = t.id ?? v.id, score = v.score;
  return {
    id: id == null ? null : `${sport}:${id}`, names: [...new Set([t.displayName, t.shortDisplayName, t.name].map(text).filter(Boolean))], short: text(t.shortDisplayName), logo: text(t.logo) ?? text(t.logos?.[0]?.href),
    colour: /^#?[0-9a-f]{6}$/i.test(t.color ?? "") ? t.color.replace("#", "").toLowerCase() : null, score: text(typeof score === "object" ? score?.displayValue : score),
    periods: list(v.linescores).map((l) => text(l.displayValue) ?? (l.value == null ? "" : String(Math.round(l.value)))),
  };
}

/** Little between the sides late on, by each sport's own measure. */
function tight(sport, status, sides) {
  const [a, b] = sides.map((s) => Number.parseInt(s.score, 10)), gap = Math.abs(a - b), period = status.period ?? 0, clock = (status.clock ?? 0) / 60;
  if (Number.isNaN(gap)) return false;
  return { nba: period >= 4 && gap <= 5 && clock <= 5, nfl: period >= 4 && gap <= 8 && clock <= 10, mlb: period >= 8 && gap <= 1 }[sport] ?? (clock >= 75 && gap <= 1);
}

function leaders(a, b) {
  const best = (v, name) => { const l = list(v.leaders).find((l) => l.name === name)?.leaders?.[0], who = text(l?.athlete?.shortName) ?? text(l?.athlete?.displayName); return who && text(l.displayValue) ? `${who}, ${l.displayValue}` : null; };
  return list(a.leaders).filter((l) => l.name !== "rating").map((l) => [text(l.displayName), best(a, l.name), best(b, l.name)]).filter((x) => x.every(Boolean)).slice(0, 4);
}

function listings(l, v) {
  return list(v.events).flatMap((event) => {
    const c = event.competitions?.[0], start = Date.parse(event.date);
    if (!c || Number.isNaN(start) || !text(event.name)) return [];
    const last = l.away ? "home" : "away", two = [...list(c.competitors)].sort((a, b) => (a.homeAway === last) - (b.homeAway === last));
    const status = c.status ?? event.status ?? {}, state = status.type?.state, begun = state === "in" || state === "post";
    const sides = two.map((s) => side(l.key, s)).map((s) => (begun ? s : { ...s, score: null, periods: [] }));
    const said = begun ? text(status.type?.shortDetail) : null, [clock, period] = said?.split(" - ") ?? [];
    return [{ id: `espn:${l.key}:${event.id}`, sport: l.key, title: event.name.trim(), start, on: state === "in", finished: state === "post", ways: [], elsewhere: [],
      event: { league: text(v.leagues?.[0]?.name) ?? l.label, sides, stage: period ? `${period}, ${clock}` : said, close: state === "in" && tight(l.key, status, sides), leaders: begun && two.length === 2 ? leaders(...two) : [], days: 1 } }];
  });
}

/** The week's games, from yesterday (some are still being played, by the visitor's clock) to eight days on. */
export async function games(now = Date.now()) {
  const stamp = (t) => new Date(t).toISOString().slice(0, 10).replaceAll("-", ""), from = now - 1.5 * DAY, to = now + 8 * DAY;
  // Six days of a sport with games every night fill the week as it's seen.
  const asks = LEAGUES.flatMap((l) => ({ week: () => [""], month: () => [...new Set([from, to].map((t) => `&dates=${stamp(t).slice(0, 6)}`))], day: () => Array.from({ length: 6 }, (_, i) => `&dates=${stamp(from + i * DAY)}`) })[l.by]().map((dates) => [l, dates]));
  const answers = await Promise.allSettled(asks.map(async ([l, dates]) => listings(l, await get(`${ESPN}/site/v2/sports/${l.path}/scoreboard?limit=1000${dates}`))));
  if (answers.every((a) => a.status === "rejected")) throw answers[0].reason;
  const all = [...new Map(answers.flatMap((a) => a.value ?? []).map((g) => [g.id, g])).values()].filter((g) => g.start >= from && g.start < to).sort((a, b) => a.start - b.start);
  return { at: now, listings: all,
    // In the order they're followed in: those whose seasons are here (seasons.json), and whoever else plays this week.
    sports: [...SEASONS.map((key) => MEETINGS.find((m) => m.key === key) ?? league(key)), ...LEAGUES.filter((l) => !SEASONS.includes(l.key) && all.some((g) => g.sport === l.key))].map(({ key, label, logo, colour, away, group }) => ({ key, label, colour,
      season: SEASONS.includes(key), logo: logo.startsWith("/") ? logo : `https://a.espncdn.com/${logo}`, group: group ?? { nba: "Basketball", nfl: "American football", mlb: "Baseball" }[key] ?? "Football", teams: !group, meeting: group === "Motorsport", away_first: !!away })) };
}

const COUNTED = Object.entries({ fieldGoalPct: "FG%", threePointFieldGoalPct: "3PT%", freeThrowPct: "FT%", totalRebounds: "Rebounds", assists: "Assists", steals: "Steals", blocks: "Blocks", totalTurnovers: "Turnovers", pointsInPaint: "In the paint", fastBreakPoints: "Fast break",
  totalYards: "Total yards", netPassingYards: "Passing", rushingYards: "Rushing", firstDowns: "First downs", thirdDownEff: "Third downs", possessionPct: "Possession %", totalShots: "Shots", shotsOnTarget: "On target", wonCorners: "Corners", foulsCommitted: "Fouls", yellowCards: "Yellows", saves: "Saves" });
const PARTS = { nba: [["", "", ["PTS", "REB", "AST", "FG", "3PT", "MIN"], 10]], nfl: [["passing", "Passing", ["YDS", "TD", "INT", "C/ATT"], 1], ["rushing", "Rushing", ["YDS", "TD", "CAR"], 2], ["receiving", "Receiving", ["YDS", "TD", "REC"], 4]], mlb: [["batting", "Batting", ["H", "R", "RBI", "HR", "AB"], 7]] };

/** One game in full, by its id in a listing: each side's last games, who's out, its counts and its best players. */
function detailOf(sport, v) {
  const c = v.header?.competitions?.[0], begun = ["in", "post"].includes(c?.status?.type?.state);
  const sides = list(c?.competitors).map((x) => {
    const own = String(x.team?.id ?? x.id), of = (all) => list(all).find((y) => String(y.team?.id) === own) ?? {};
    const form = list(of(v.lastFiveGames).events).map((g) => [Date.parse(g.gameDate) || 0, { result: text(g.gameResult), score: text(g.score), away: g.atVs === "@", opponent: text(g.opponent?.abbreviation) ?? text(g.opponent?.displayName), logo: text(g.opponentLogo) }])
      .filter(([, g]) => g.result && g.score && g.opponent).sort((a, b) => b[0] - a[0]).slice(0, 5).map((g) => g[1]);
    const out = list(of(v.injuries).injuries).map((i) => [text(i.athlete?.shortName) ?? text(i.athlete?.displayName), text(i.status)]).filter((i) => i[0] && i[1]);
    const counts = list(of(v.boxscore?.teams).statistics), stats = begun ? COUNTED.flatMap(([name, label]) => { const s = text(counts.find((s) => s.name === name)?.displayValue); return s ? [[label, s]] : []; }).slice(0, 10) : [];
    const players = begun ? (PARTS[sport] ?? []).flatMap(([name, title, columns, most]) => {
      const rows = list(of(v.boxscore?.players).statistics).filter((g) => (text(g.name) ?? text(g.type) ?? "") === name).flatMap((g) => list(g.athletes).filter((p) => list(p.stats).length).map((p) => [text(p.athlete?.shortName) ?? text(p.athlete?.displayName) ?? "", columns.map((k) => text(p.stats[list(g.labels).indexOf(k)]) ?? "")]));
      rows.sort((a, b) => (Number.parseFloat(b[1][0]) || 0) - (Number.parseFloat(a[1][0]) || 0));
      return rows.length ? [{ name: title, columns, rows: rows.slice(0, most) }] : [];
    }) : [];
    const goals = list(v.keyEvents).filter((e) => e.scoringPlay && !e.shootout && String(e.team?.id) === own).map((e) => [text(e.participants?.[0]?.athlete?.displayName), [text(e.clock?.displayValue) ?? ""]]).filter((g) => g[0]);
    if (begun && goals.length) players.push({ name: "Goals", columns: [""], rows: goals });
    return { id: `${sport}:${own}`, form, out, stats, players };
  });
  return { sides, meetings: 0, met: [] };
}

const COLUMNS = [["gamesPlayed", "P"], ["wins", "W"], ["ties", "D"], ["losses", "L"], ["winPercent", "PCT"], ["gamesBehind", "GB"], ["pointDifferential", "+/-"], ["points", "PTS"]];
const SHOWN = { nba: ["wins", "losses", "winPercent", "gamesBehind"], mlb: ["wins", "losses", "winPercent", "gamesBehind"], nfl: ["wins", "losses", "ties", "winPercent"] };
function tableOf(l, v) {
  const found = [], shown = SHOWN[l.key] ?? ["gamesPlayed", "wins", "ties", "losses", "pointDifferential", "points"];
  (function groups(v, name) { if (v.standings?.entries?.length) found.push([name, v.standings.entries]); for (const c of list(v.children)) groups(c, c.name ?? ""); })(v, l.label);
  return found.map(([name, entries]) => {
    const stat = (e, k) => list(e.stats).find((s) => s.name === k), place = (e) => (stat(e, "playoffSeed") ?? stat(e, "rank"))?.value || 99, columns = COLUMNS.filter(([k]) => shown.includes(k) && entries.some((e) => stat(e, k)));
    return { name, columns: columns.map((c) => c[1]), rows: [...entries].sort((a, b) => place(a) - place(b)).map((e) => [side(l.key, e), columns.map(([k]) => text(stat(e, k)?.displayValue) ?? "")]), about: [] };
  });
}

export async function game(id) { const [, sport, n] = id.split(":"), l = league(sport); return l ? detailOf(sport, await get(`${ESPN}/site/v2/sports/${l.path}/summary?event=${n}`)) : {}; }
export async function table(sport) { const l = league(sport); return l ? tableOf(l, await get(`${ESPN}/v2/sports/${l.path}/standings`)) : []; }
