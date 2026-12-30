// What the preview's app is told. It is the real app (clients/rune, built by `tools/rune.sh demo`): it asks a server for
// everything, and here this file answers: a few well-known titles (titles.js), Blender's open films, this week's real
// games, and made-up channels and programmes. Times are counted from now, so something is always on.
const MIN = 60_000, HOUR = 60 * MIN, now = Date.now();
const art = (slug, kind) => `/img/${slug}-${kind}.webp`;

const FILMS = [
  ["sprite", 891761, "Sprite Fright", 2021, 10, 7.6, ["Comedy", "Horror"], "A group of rowdy teenagers trek into an isolated forest, and find that the peaceful mushroom creatures living there are not to be littered on."],
  ["sintel", 45745, "Sintel", 2010, 15, 7.4, ["Fantasy", "Adventure"], "A lonely young woman crosses the world to find the baby dragon she raised, and learns how long she has been looking."],
  ["charge", 1062079, "Charge", 2022, 4, 7.1, ["Science Fiction", "Action"], "In an energy-scarce future, an old man breaks into a battery factory and meets the security droid guarding it."],
  ["cosmos", 358332, "Cosmos Laundromat", 2015, 12, 7.2, ["Drama", "Fantasy"], "On a desolate island, a suicidal sheep named Franck meets a salesman who offers him the gift of a lifetime."],
  ["spring", 593048, "Spring", 2019, 8, 7.3, ["Fantasy"], "A shepherd girl and her dog face ancient spirits in order to continue the cycle of life."],
  ["agent", 457784, "Agent 327: Operation Barbershop", 2017, 4, 7.5, ["Action", "Comedy"], "Agent 327 investigates a clue that leads him to a shady barbershop in Amsterdam."],
  ["tears", 133701, "Tears of Steel", 2012, 12, 6.3, ["Science Fiction"], "A group of warriors and scientists gather at the Oude Kerk in Amsterdam to stage an event from the past, to save the world from robots."],
  ["bunny", 10378, "Big Buck Bunny", 2008, 10, 6.6, ["Comedy", "Family"], "A giant rabbit with a heart bigger than himself takes on three bullying rodents."],
  ["coffee", 717986, "Coffee Run", 2020, 3, 6.8, ["Romance"], "Fuelled by caffeine, a young woman runs through the bittersweet memories of her past relationship."],
  ["dweebs", 498482, "The Daily Dweebs", 2017, 1, 6.4, ["Comedy"], "The dweebs next door are not the brightest of pets. Dinner is served, and it goes about as well as it ever does."],
  ["wingit", 1177628, "Wing It!", 2023, 4, 6.9, ["Comedy", "Family"], "A cat with a checklist and a dog with none take a home-made spaceship up."],
  ["elephants", 9761, "Elephants Dream", 2006, 11, 5.9, ["Science Fiction"], "Two men explore a strange and endless machine, and do not agree on what it is."],
  ["glasshalf", 420577, "Glass Half", 2015, 3, 5.8, ["Comedy"], "Two amateur art critics meet in a gallery and argue, passionately, about the pieces on display."],
].map(([slug, tmdb, title, year, runtime, rating, genres, overview]) => ({ slug, tmdb, title, year, runtime, rating, genres, overview, show: false }));

const SHOWS = [
  ["caminandes", 900003, "Caminandes", 2013, 7.4, ["Comedy", "Family"], "Koro the llama wants what is on the other side. The other side has opinions.", ["Llama Drama", "Gran Dillama", "Llamigos"]],
].map(([slug, tmdb, title, year, rating, genres, overview, episodes]) => ({ slug, tmdb, title, year, rating, genres, overview, episodes, show: true }));

const WIDE = { 157336: "https://image.tmdb.org/t/p/w780/8sNiAPPYU14PUepFNeSNGUTiHW.jpg" };
const mine = TITLES.map((t) => ({ ...t, slug: `t${t.tmdb}` }));
const LOGOS = new Set(["sprite", "sintel", "charge", "cosmos", "spring", "agent", "tears", "bunny", "coffee", "dweebs", "elephants"]);
const ALL = [...mine, ...FILMS, ...SHOWS], by = Object.fromEntries(ALL.flatMap((t) => [[t.slug, t], [t.title, t]]));
const kindOf = (t) => (t.show ? "show" : "movie");
const posterOf = (t) => t.poster ?? art(t.slug, "p"), backdropOf = (t) => (t.poster ? WIDE[t.tmdb] ?? null : art(t.slug, "b")); // a well-known title is only ever its poster, but for one being watched
const nameOf = (t, e) => { const x = t.episodes[e - 1]; return Array.isArray(x) ? x[0] : x; };
const card = (t, i = 0) => ({
  key: `${kindOf(t)}:${t.tmdb}`, title: t.title, poster: posterOf(t), backdrop: backdropOf(t), logo: t.logo ?? (LOGOS.has(t.slug) ? art(t.slug, "l") : null),
  network: t.network ?? null, year: t.year, rating: t.rating, overview: t.overview, tmdb: t.tmdb, show: t.show, quality: t.year > 2013 ? 400 : 300, genres: t.genres, playlists: true, owned: i % 3 === 0,
  mine: false, added: now - i * 24 * HOUR, originalLanguage: "en",
});
const cards = (slugs) => slugs.map((s, i) => card(by[s], i));
const shelf = (id, title, slugs, style = "") => ({ id, title, style, items: cards(slugs) });
const pick = (id, name, titles, style = "posters") => shelf(id, name, titles, style);

const OPEN = ["Sprite Fright", "Sintel", "Charge", "Spring", "Cosmos Laundromat", "Agent 327: Operation Barbershop", "Big Buck Bunny", "Tears of Steel", "Coffee Run", "The Daily Dweebs", "Wing It!"];
const FILM_LIST = ["Interstellar", "Sprite Fright", "The Godfather", "Spring", "Oppenheimer", "Charge", "Big Buck Bunny", "Dune: Part Two", "Coffee Run", "Pulp Fiction", "Cosmos Laundromat", "Wing It!", "The Dark Knight", "Sintel", "Agent 327: Operation Barbershop", "Tears of Steel", "The Daily Dweebs", "Elephants Dream", "Glass Half"];
const SHOW_LIST = ["Violet Evergarden", "SPY x FAMILY", "Caminandes", "House", "Vinland Saga", "Attack on Titan", "Mob Psycho 100"];
const TREND = ["Sprite Fright", "Oppenheimer", "Charge", "Dune: Part Two", "Wing It!", "Interstellar", "Agent 327: Operation Barbershop", "Pulp Fiction", "Coffee Run", "The Dark Knight"];
const ranked = (id, name, titles) => { const s = pick(id, name, titles); s.items.forEach((c, i) => { c.rank = i + 1; }); return s; };
const HOMES = {
  movies: { featured: cards(["Sprite Fright", "Sintel", "Charge", "Spring", "Agent 327: Operation Barbershop"]), catalogueReady: true, allTitle: "All movies", all: cards(FILM_LIST), owned: cards(["Sintel", "Pulp Fiction", "Tears of Steel"]),
    shelves: [pick("for-you-because-45745", "Because you watched Sintel", ["Spring", "Dune: Part Two", "Cosmos Laundromat", "Tears of Steel", "Interstellar", "Elephants Dream", "Charge", "Glass Half"]), ranked("trending", "Trending this week", TREND), pick("new", "New releases", ["Wing It!", "Charge", "Sprite Fright", "Coffee Run", "Spring", "Agent 327: Operation Barbershop"], "wide"),
      pick("for-you-short", "Short enough for tonight", ["Big Buck Bunny", "Coffee Run", "The Daily Dweebs", "Wing It!", "Spring", "Agent 327: Operation Barbershop", "Glass Half", "Sprite Fright"]), pick("popular", "Popular", FILM_LIST), pick("server-recent", "Recently added to your server", ["Sintel", "Pulp Fiction", "Coffee Run", "Tears of Steel", "The Dark Knight", "Elephants Dream", "Cosmos Laundromat"])] },
  shows: { featured: cards(["Caminandes"]), catalogueReady: true, allTitle: "All shows", all: cards(SHOW_LIST), owned: cards(["Vinland Saga", "Caminandes"]),
    shelves: [pick("popular", "Popular", SHOW_LIST), pick("anime", "Anime", ["Vinland Saga", "Mob Psycho 100", "Violet Evergarden", "Attack on Titan", "SPY x FAMILY"])] },
};

const episodeKey = (t, e) => `series|home|${t.slug}-${e}`;
// Charge's length, and where in it someone stopped. A piece of the film from 1:02 is here (demo.rs, `into_clip`).
const CHARGE = 263e3, CHARGE_AT = 66e3;
const watching = (t, progress, left, e) => ({
  key: `${kindOf(t)}:${t.tmdb}`, card: card(t), name: t.title, identity: t.slug, art: (e && stillOf(t, e)) || backdropOf(t), progress, left, state: "watching", updated_at: now - HOUR,
  detail: e ? `S1 E${e}` : `${t.year}`, season: e ? 1 : null, episode: e ?? null, episode_name: e ? nameOf(t, e) : null, up_next: progress === 0, new_episode: progress === 0,
  play: { url: "", title: t.title, subtitle: e ? `S1 E${e} · ${nameOf(t, e)}` : null, mediaKey: e ? episodeKey(t, e) : `movie|home|${t.slug}`, tmdb: t.tmdb, show: t.show, season: e ? 1 : null, episode: e ?? null, start: t.slug === "charge" ? CHARGE_AT : null },
});
const stillOf = (t, e) => (t.slug === "caminandes" ? [art("cam1", "b"), art("caminandes", "b"), art("cam3", "b")][e - 1] : backdropOf(t));
const LIBRARY = {
  // Not Charge: the story at the top (script.js) looks for it, and it plays from its start.
  watching: [watching(by.Interstellar, 0.45, "1 h 32 min left"), watching(by["Sprite Fright"], 0.3, "7 min left"), watching(by.Sintel, 0.4, "9 min left"), watching(by.Caminandes, 0, null, 2), watching(by["Cosmos Laundromat"], 0.2, "10 min left")],
  watchlist: cards(["The Dark Knight", "Violet Evergarden", "Spring", "The Godfather", "Agent 327: Operation Barbershop", "SPY x FAMILY", "Wing It!", "Oppenheimer", "Mob Psycho 100", "Big Buck Bunny", "Vinland Saga"]),
  owned: cards(["Vinland Saga", "Charge", "Coffee Run", "Tears of Steel", "Pulp Fiction", "Elephants Dream", "Attack on Titan", "Cosmos Laundromat", "House", "The Daily Dweebs", "Glass Half"]),
};

const ref = (t) => ({ tmdb: t.tmdb, movie: !t.show, title: t.title, year: t.year, poster: posterOf(t), rating: t.rating });
const title = (t) => {
  const episodes = (t.episodes ?? []).map((x, i) => ({ season: 1, episode: i + 1, label: `S1 E${i + 1}`, name: nameOf(t, i + 1), overview: Array.isArray(x) ? x[1] : null, still: stillOf(t, i + 1), url: "", mediaKey: episodeKey(t, i + 1),
    position: i < 2 ? { p: 45 * MIN, d: 46 * MIN, t: now - 48 * HOUR } : null }));
  const mates = ALL.filter((x) => x !== t && x.show === t.show);
  const wide = backdropOf(t) ?? posterOf(t);
  return { card: { ...card(t), backdrop: wide }, own: [], addons: true, episodes, continuation: LIBRARY.watching.find((w) => w.identity === t.slug) ?? null, recommended: null,
    copies: t.show ? [] : [{ label: "4K", url: "", mediaKey: `movie|home|${t.slug}`, quality: 400, position: null, name: `${t.title} (${t.year})`, provider: "Living room", ext: "mkv", added: now, version: "4K · HDR" }],
    details: { tmdb: t.tmdb, movie: !t.show, title: t.title, logo: card(t).logo, backdrop: wide, poster: posterOf(t), year: t.year, tagline: t.tagline ?? null, overview: t.overview, ageRating: "PG", runtime: t.runtime ?? 46,
      tmdbScore: t.rating, votes: 1200, genres: t.genres, cast: [], crew: [], recommendations: mates.slice(0, 8).map(ref), status: t.show ? "Returning" : "Released",
      seasons: t.show ? 1 : null, networks: t.network ? [t.network] : [], collection: [], seasonPosters: { 1: posterOf(t) } } };
};
const sources = (t) => ({ torrents: "off", addons: "done", saving: [], sources: [
  ["jellyfin", "Jellyfin", "4K HDR", 4, 14.2e9, "mkv", { video: "hevc", hdr: "HDR10", audio: "eac3", channels: 6, width: 3840, height: 2160 }, true],
  ["server", "Your server", "1080p", 3, 4.6e9, "mkv", { video: "h264", audio: "aac", channels: 2, width: 1920, height: 1080 }],
  ["playlist", "Living room", "4K", 4, 6.1e9, "mkv", { video: "hevc", audio: "eac3", channels: 6, width: 3840, height: 2160 }],
  ["playlist", "Living room", "1080p", 3, 2.2e9, "mp4", { video: "h264", audio: "aac", channels: 2, width: 1920, height: 1080 }],
  ["addon", "Your add-on", "4K HDR", 4, 8.4e9, "mkv", { video: "hevc", hdr: "HDR10", audio: "eac3", channels: 6, width: 3840, height: 2160 }],
].map(([origin, from, version, res, size, ext, probe, best], i) => ({ key: `${origin}|${i}|${t.slug}`, origin, from, version, res, resolution: probe.height, verified: true, recommended: !!best, preferred: false, size, file: `${t.title} (${t.year}).${ext}`,
  container: ext.toUpperCase(), stream: true, server: true, probe: { ...probe, duration: (t.runtime ?? 46) * 60, languages: ["en"], size } })) });

// Live TV
// The games are this week's real ones (games.js). Which channels show them is made up, as the channels are.
let source; const games = () => (source ??= import("/site/demo/games.js"));
const once = new Map(), kept = (key, ask) => { if (!once.has(key)) once.set(key, games().then(ask).catch((e) => { console.warn(e); once.delete(key); return null; })); return once.get(key); };
const CHANNELS = [["sport", "KITE Sport", "sports"], ["sport2", "KITE Sport 2", "sports"], ["one", "Harbour One", "entertainment"], ["film", "Reel", "movies"], ["news", "Meridian News", "news"], ["nature", "Fieldnotes", "documentary"], ["arena", "Arena+", "sports"], ["kids", "Pip!", "kids"], ["music", "Lowband", "music"], ["food", "Table Four", "lifestyle"]];
const logoOf = (k) => `/img/ch-${k}.webp`;
const way = (k, quality = 400) => ({ title: CHANNELS.find((c) => c[0] === k)[1], logo: logoOf(k), regions: ["GB"], quality, evidence: "guide", when: "now", copies: [`home|${k}`, `home|${k}b`], stations: [], checked: true });
const FOR_GAMES = ["sport", "arena", "sport2"];
const shownOn = (g, i) => (g.finished ? [] : [way(FOR_GAMES[i % 3]), ...(i % 2 ? [way(FOR_GAMES[(i + 1) % 3], 300)] : [])]);
const midnight = new Date(now); midnight.setHours(0, 0, 0, 0);
const today = (g) => g.start >= midnight.getTime() && g.start < midnight.getTime() + 24 * HOUR;
/** What's on, and the games worth opening, the most telling first: being played, then today's, then what's next. */
let week; const GAMES = () => (week ??= kept("week", (g) => g.games()).then((got) => {
  const listings = (got?.listings ?? []).map((g, i) => ({ ...g, ways: shownOn(g, i) })), sports = got?.sports ?? [];
  const worth = (g) => (g.on ? 0 : today(g) ? (g.finished ? 2 : 1) : g.finished ? 4 : 3);
  // Of those that are over, the first of a sport with every player's numbers, which is near the top of the week.
  const order = (g) => sports.findIndex((s) => s.key === g.sport);
  const told = (g) => (["nfl", "nba", "mlb"].includes(g.sport) ? 0 : 1);
  const open = [...listings].filter((g) => g.event.sides.length === 2).sort((a, b) => worth(a) - worth(b) || (a.finished ? told(a) - told(b) : 0) || order(a) - order(b) || a.start - b.start);
  // Two, of different sports where there are.
  const first = open[0], second = open.find((g) => g.sport !== first?.sport) ?? open[1];
  // Asked again next time, where nothing came.
  if (!listings.length) week = null;
  // One that's over, for its numbers, and one to watch: being played, or the next to start that's on a channel.
  const over = open.find((g) => g.finished) ?? first, next = open.filter((g) => g !== over && !g.finished && g.ways.length).sort((a, b) => b.on - a.on || a.start - b.start)[0];
  const later = open.find((g) => g !== next && g !== over && !g.finished && !g.on && g.ways.length) ?? over;
  const on = { loading: false, streams_loading: false, listings, later: [], side_feeds: {}, chosen: { regions: ["GB"], sports: sports.map((s) => s.key), teams: [] }, sports, regions: [{ code: "GB", name: "United Kingdom" }] };
  return { over, next, later, sought: soughtIn(on, over), open: [first, second].filter(Boolean), on };
}));
// For the page's stories (script.js).
let seasons, races;
window.jaskGames = () => GAMES().then((g) => g.open); window.jaskWeek = () => GAMES();
const PROGRAMMES = {
  sport: [["Live football", 130], ["Full Time", 45], ["The evening game", 120]], sport2: [["Live football", 120], ["The Touchline", 60], ["Classic matches", 90]], one: [["The Long Weekend", 60], ["Meridian at Ten", 30], ["Quayside", 60], ["Late Ferry", 90]],
  film: [["Charge, then Tears of Steel", 100], ["Sintel", 95], ["Cosmos Laundromat", 110]], news: [["Meridian Now", 60], ["World Report", 30], ["Business Hour", 60], ["Meridian Now", 60]], nature: [["Spring", 30], ["Tide Tables", 45], ["Big Buck Bunny", 30], ["Tide Tables", 60]],
  arena: [["Live basketball", 150], ["Courtside", 45], ["Live basketball", 150]], kids: [["Caminandes", 25], ["The Daily Dweebs", 20], ["Big Buck Bunny", 40], ["Pip and the Moon", 45], ["Caminandes", 30]], music: [["Night Bus Sessions", 90], ["B-Sides", 60], ["Slow Hour", 90]], food: [["One Pot", 30], ["The Fish Man", 45], ["Market Day", 60], ["One Pot", 45]],
};
const schedule = (k) => { let t = Math.floor(now / (30 * MIN)) * 30 * MIN - HOUR; const out = []; for (let i = 0; i < 9; i++) { const [name, mins] = PROGRAMMES[k][i % PROGRAMMES[k].length]; out.push([t, t + mins * MIN, name]); t += mins * MIN; } return out; };
const CARDS = CHANNELS.map(([k, name]) => ({ key: `GB:${k}`, name, logo: logoOf(k), archive: null, keys: [`home|${k}`], on: schedule(k) }));
const places = (...ks) => ks.map((k) => CHANNELS.findIndex((c) => c[0] === k));
const programmeArt = Object.fromEntries(ALL.map((t) => { const a = { id: t.tmdb, title: t.title, year: t.year, poster: posterOf(t), backdrop: backdropOf(t), rating: t.rating, have: true }; return [t.title, t.show ? [null, a] : [a, null]]; }));
programmeArt["Charge, then Tears of Steel"] = programmeArt.Charge;
const TV = { loading: false, guide_loading: false, regions: ["GB"], mine: true, cards: CARDS, lead: places("one", "film", "nature", "news", "kids"), main: places("one", "film", "nature", "news", "kids", "music", "food"), films: places("film"), news: places("news"), documentary: places("nature"), kids: places("kids"), art: programmeArt, past: null, loops: [] };
const GUIDE = () => ({ channels: CHANNELS.map(([k, name], i) => ({ key: `home|${k}`, name, category: "Living room", logo: logoOf(k), favourite: i < 4, schedule: i, group: i })), groups: CHANNELS.map((c) => ["GB", c[2]]), schedules: CHANNELS.map((c) => schedule(c[0])), from: now - 2 * HOUR, until: now + 10 * HOUR, preferred_regions: ["GB"] });
const channel = (k) => { const c = CARDS.find((x) => x.key === k || x.keys.includes(k)) ?? CARDS[0]; return { ...c, streams: c.keys.map((key) => ({ key, quality: 400, region: "GB" })), countries: 1, sisters: [] }; };
const LISTED = { loading: false, region: "GB", cards: CHANNELS.map(([k, name, genre], i) => ({ key: `GB:${k}`, name, logo: logoOf(k), genre, main: true, streams: 2, now: CARDS[i].on[2] })), mine: [], countries: [{ code: "GB", name: "United Kingdom" }], homes: 1 };

const words = (s) => String(s ?? "").toLowerCase().split(/[^\p{L}\p{N}]+/u), fits = (typed, ...names) => { const asked = words(typed).filter(Boolean); return asked.length > 0 && names.some((n) => { const all = words(n); return asked.every((a) => all.some((w) => w.startsWith(a))); }); };
/** The games a search finds, as core has them: those that are over come last. */
const gamesFor = (on, typed) => on.listings.filter((g) => fits(typed, ...g.event.sides.flatMap((s) => s.names), on.sports.find((s) => s.key === g.sport)?.label ?? g.event.league)).sort((a, b) => a.finished - b.finished || a.start - b.start).slice(0, 12);
/** A game with numbers to show, a team of it that's quick to type, and where a search for that has it: near the front. */
const soughtIn = (on, over) => [...on.listings.filter((g) => g.on && ["nba", "nfl", "mlb"].includes(g.sport)), ...[over].filter(Boolean), ...on.listings.filter((g) => g.finished)].flatMap((g) => g.event.sides.map((s) => {
  const word = words(s.short).filter(Boolean).at(-1) ?? "", at = gamesFor(on, word).findIndex((x) => x.id === g.id); return { id: g.id, word, at };
})).filter((x) => /^[a-z]{4,7}$/.test(x.word) && x.at >= 0 && x.at < 2 && !ALL.some((t) => fits(x.word, t.title))).sort((a, b) => a.word.length - b.word.length)[0] ?? null;
/** What a search finds: whatever has a word that begins as it's typed, as core's does (rust/core/src/api/find.rs). */
async function search(what, typed) {
  const titles = ALL.filter((t) => fits(typed, t.title)).map(card), order = ["titles", "games", "channels"];
  // The app before 30 December asks for titles alone.
  if (!what) return titles;
  if (what === "titles") return { titles, weights: titles.map(() => 0), order, guessed: !titles.length };
  // Two of the voices in these films, as their credits name them.
  if (what === "people") return [[1041, "Halina Reijn", "The voice of Sintel"], [1042, "Thom Hoffman", "The voice of the shaman"]].filter(([, name]) => fits(typed, name)).map(([id, name, role]) => ({ id, name, role, photo: null }));
  if (what !== "all") return [];
  const { on } = await GAMES(), league = (g) => on.sports.find((s) => s.key === g.sport)?.label ?? g.event.league;
  const games = gamesFor(on, typed)
    .map((g) => ({ id: g.id, title: g.title, league: league(g), live: g.on, over: g.finished, start: g.start, allDay: false, sides: g.event.sides.map((s) => ({ name: s.names[0] ?? "", logo: s.logo })), ways: g.ways.length }));
  const channels = CARDS.flatMap((c) => { const at = c.on.find((x) => x[0] <= Date.now() && x[1] > Date.now()); return fits(typed, c.name, at?.[2]) ? [{ key: c.key, name: c.name, country: "United Kingdom", logo: c.logo, keys: c.keys, on: at }] : []; });
  return { titles, games, channels, order, sorting: false, guessed: !titles.length };
}

// A copy someone asked for with a Download button: it comes in on their server, at the speed of a home's internet.
let asked = null;
const save = async (init) => { const b = JSON.parse(init.body), t = find(b.show ? "show" : "movie", b.tmdb), from = t && sources(t).sources.find((x) => x.key === b.key); if (from) asked = { t, from, at: Date.now() }; return { queued: 1 }; };
const downloads = () => {
  const items = [];
  if (asked && Date.now() - asked.at < 60000) {
    const { t, from, at } = asked, got = Math.min(from.size, (Date.now() - at) / 1000 * 95e6);
    items.push({ id: "d1", kind: kindOf(t), tmdb: t.tmdb, title: t.title, year: t.year, label: `${from.from} · ${from.version}`, poster: card(t).poster, state: got < from.size ? "running" : "done", size: from.size, got, speed: 95e6, added: at, updated_at: Date.now(), source_key: from.key });
  }
  return { to: "server", server: SERVER.name, torrents_here: false, mobile: false, places: [{ id: "here", name: "MacBook", kind: "desktop", folder: "~/Movies/Almanac", own_folder: true, used: 0, free: 2.1e11, items: [] }, { id: "server", name: SERVER.name, kind: "desktop", folder: "D:\\Library", own_folder: true, used: 9.4e11, free: 4.1e11, items }] };
};
const SERVER = { core: true, name: "Living room PC", account: "signed_in", version: "1.3" };
const find = (kind, id) => ALL.find((t) => kindOf(t) === kind && t.tmdb === Number(id));

async function answer(path, q) {
  const p = path.split("/").filter(Boolean);
  if (p[0] === "health") return SERVER;
  if (p[0] === "account") return p[1] === "devices" ? { devices: [] } : { methods: ["code"] };
  if (p[0] !== "api") return undefined;
  switch (p[1]) {
    case "home": return HOMES[p[2]];
    case "library": return LIBRARY;
    case "owned": return LIBRARY.owned;
    case "title": { const t = find(p[2], p[3]); return t && title(t); }
    case "card-art": { const t = find(p[2], p[3]); return t && { backdrop: art(t.slug, "b"), logo: card(t).logo }; }
    case "season": { const t = find("show", p[2]); return t?.episodes.map((x, i) => ({ season: 1, episode: i + 1, name: nameOf(t, i + 1), overview: Array.isArray(x) ? x[1] : null, still: stillOf(t, i + 1), airDate: `${t.year}-03-0${i + 1}` })) ?? []; }
    case "sources": { const t = find(p[2], p[3]); return t && sources(t); }
    case "scores": return {};
    case "probe": return { duration: CHARGE / 1000 };
    case "search": return search(p[2], q.get("q") ?? "");
    case "playlists": return [{ uid: "home", name: "Living room", kind: "xtream", url: "http://example.com", username: "you", macAddress: "", enabled: true }];
    case "settings": return { tmdbKey: { set: true, last4: "demo" }, omdbKey: { set: false }, values: {} };
    case "servers": return [{ name: "Living room PC", reachable: true, public: false, library: [214, 38], lists: 1, failed: 0, matching: {} }];
    case "addons": return { addons: [{ id: "a", name: "Your add-on", host: "addon.example" }], tmdb: true };
    case "jellyfin": return { connected: true, servers: [{ key: "jf", address: "http://jellyfin.home:8096", name: "you", count: 252, refreshed: now - 20 * MIN }], count: 252 };
    case "downloads": return downloads();
    case "saves": return { items: [], free: 4.1e11 };
    case "syncing": return { jobs: [], settling: false };
    case "watchlist": case "discovered": case "devices": return [];
    case "live":
      switch (p[2]) {
        case undefined: return GUIDE();
        case "on": return (await GAMES()).on;
        case "tv": return TV;
        case "now": { const { on } = await GAMES(); return { ...on, listings: on.listings.filter((l) => l.on), cards: CARDS.slice(0, 6), saved: true }; }
        case "channel": return channel(q.get("key") ?? q.get("stream"));
        case "channels": return LISTED;
        case "month": return { listings: (await GAMES()).on.listings, partial: false };
        case "game": return (await kept(q.get("id"), (g) => g.game(q.get("id")))) ?? {};
        case "table": return (await kept(`table ${q.get("sport")}`, (g) => g.table(q.get("sport")))) ?? [];
        case "teams": return [];
        // As they were when the site was last put up (tools/site-seasons.mjs), with this season's tables as they are now.
        case "season": {
          const sport = q.get("sport"), back = q.get("back") ?? "0", all = await (seasons ??= fetch("/site/demo/seasons.json").then((r) => r.json())), it = all[`${sport}:${back}`];
          if (!it) return {};
          // Each race has a photo that its photographer lets anyone use (races.json; photos.html names them).
          if (sport === "f1") { const by = await (races ??= fetch("/site/demo/races.json").then((r) => r.json()).catch(() => ({}))); return { ...it, rounds: it.rounds.map((r) => (by[r.title] ? { ...r, photo: by[r.title].photo, credit: `Photo: ${by[r.title].by}, ${by[r.title].licence}` } : r)) }; }
          const now = back === "0" && (await kept(`table ${sport}`, (g) => g.table(sport)).catch(() => null));
          return now?.length ? { ...it, tables: now } : it;
        }
        case "mytv": case "categories": return [];
        default: return {};
      }
    default: return {};
  }
}

// The app has no server here: its requests end in this file. Pictures come from TMDB and the art folder (demo.rs).
const plain = window.fetch.bind(window);
// How many pictures are on their way, for the story at the top: it shows a screen when they are there (script.js).
let coming = 0; window.jaskComing = () => coming;
const real = (...what) => { if (!/\.(webp|jpg|png)$/.test(String(what[0]?.url ?? what[0]))) return plain(...what); coming++; const done = () => { coming--; }, asked = plain(...what); asked.then((r) => r.clone().arrayBuffer()).then(done, done); return asked; };
window.fetch = (input, init) => {
  const url = new URL(typeof input === "string" ? input : input.url, location.href);
  if (url.origin !== location.origin) return real(input, init);
  if (!/^\/(api|account|health|meta|admin)\b/.test(url.pathname)) return real(input, init);
  return Promise.resolve(init?.method === "POST" ? (url.pathname === "/api/save" ? save(init) : { ok: true }) : answer(url.pathname, url.searchParams)).then((body) => (body === undefined ? new Response("{}", { status: 404 }) : Response.json(body)));
};
