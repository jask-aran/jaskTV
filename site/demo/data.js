// What the preview's app is told. It is the real app (clients/rune, built by `tools/rune.sh demo`): it asks a server for
// everything, and here this file answers: a few well-known titles (titles.js), Blender's open films, which can really play, and
// made-up channels, programmes and clubs. Times are counted from now, so something is always on.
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
  ["cliffs", 900001, "The Cosmic Cliffs", 2024, 8.4, ["Documentary"], "Six hours at the edge of a star nursery, and the people who pointed a telescope at it.", ["First Light", "Seven Mirrors", "The Long Exposure", "Dust", "Newborn", "What the Red Hides"]],
  ["aurora", 900002, "Aurora Season", 2025, 8.1, ["Documentary", "Nature"], "One winter under the northern lights, seen from the ground and from four hundred kilometres up.", ["September", "Solar Wind", "The Quiet Week", "Overhead", "Last Dark"]],
  ["caminandes", 900003, "Caminandes", 2013, 7.4, ["Comedy", "Family"], "Koro the llama wants what is on the other side. The other side has opinions.", ["Llama Drama", "Gran Dillama", "Llamigos"]],
  ["rings", 900004, "Ringfall", 2023, 7.9, ["Documentary", "Science"], "The last orbits of a small spacecraft at Saturn.", ["Approach", "The Gap", "Twenty-Two Dives", "Signal Lost"]],
  ["pad", 900005, "Storm on the Pad", 2022, 7.7, ["Documentary"], "Everything that has to go right before anyone counts backwards.", ["Rollout", "Weather Hold", "Wet Dress", "T Minus"]],
  ["sun", 900006, "Quiet Sun", 2024, 7.5, ["Documentary", "Science"], "A star at its calmest is still a star.", ["Minimum", "Spot", "Flare"]],
  ["moon", 900007, "Last Steps", 2022, 8.0, ["History", "Documentary"], "Three days in a valley on the Moon, and nobody back since.", ["Descent", "Orange Soil", "The Walk Home"]],
  ["bloom", 900008, "Bloom", 2021, 7.2, ["Nature"], "The smallest things in the sea, visible from space.", ["Ross Sea", "Marmara", "Bothnia"]],
].map(([slug, tmdb, title, year, rating, genres, overview, episodes]) => ({ slug, tmdb, title, year, rating, genres, overview, episodes, show: true }));

const mine = TITLES.map((t) => ({ ...t, slug: `t${t.tmdb}` }));
const LOGOS = new Set(["sprite", "sintel", "charge", "cosmos", "spring", "agent", "tears", "bunny", "coffee", "dweebs", "elephants"]);
const ALL = [...mine, ...FILMS, ...SHOWS], by = Object.fromEntries(ALL.flatMap((t) => [[t.slug, t], [t.title, t]]));
const kindOf = (t) => (t.show ? "show" : "movie");
const posterOf = (t) => t.poster ?? art(t.slug, "p"), backdropOf = (t) => (t.poster ? null : art(t.slug, "b")); // a well-known title is only ever its poster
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
const SHOW_LIST = ["Violet Evergarden", "The Cosmic Cliffs", "SPY x FAMILY", "Caminandes", "House", "Aurora Season", "Vinland Saga", "Ringfall", "Attack on Titan", "Bloom", "Mob Psycho 100", "Quiet Sun", "Last Steps", "Storm on the Pad"];
const HOMES = {
  movies: { featured: cards(["Sprite Fright", "Sintel", "Charge", "Spring", "Agent 327: Operation Barbershop"]), catalogueReady: true, allTitle: "All movies", all: cards(FILM_LIST), owned: cards(["Sintel", "Pulp Fiction", "Tears of Steel"]),
    shelves: [pick("popular", "Popular", FILM_LIST), pick("new", "Short films", OPEN, "wide"), pick("server-recent", "Recently added to your server", ["Sintel", "Pulp Fiction", "Coffee Run", "Tears of Steel", "The Dark Knight", "Elephants Dream", "Cosmos Laundromat"])] },
  shows: { featured: cards(["The Cosmic Cliffs", "Aurora Season", "Caminandes", "Storm on the Pad"]), catalogueReady: true, allTitle: "All shows", all: cards(SHOW_LIST), owned: cards(["Vinland Saga", "Caminandes"]),
    shelves: [pick("popular", "Popular", SHOW_LIST), pick("new", "New episodes", ["Aurora Season", "The Cosmic Cliffs", "Caminandes", "Quiet Sun", "Bloom"], "wide"), pick("anime", "Anime", ["Vinland Saga", "Mob Psycho 100", "Violet Evergarden", "Attack on Titan", "SPY x FAMILY"])] },
};

const episodeKey = (t, e) => `series|home|${t.slug}-${e}`;
const watching = (t, progress, left, e) => ({
  key: `${kindOf(t)}:${t.tmdb}`, card: card(t), name: t.title, identity: t.slug, art: (e && stillOf(t, e)) || backdropOf(t), progress, left, state: "watching", updated_at: now - HOUR,
  detail: e ? `S1 E${e}` : `${t.year}`, season: e ? 1 : null, episode: e ?? null, episode_name: e ? nameOf(t, e) : null, up_next: progress === 0, new_episode: progress === 0,
  play: { url: "", title: t.title, subtitle: e ? `S1 E${e} · ${nameOf(t, e)}` : null, mediaKey: e ? episodeKey(t, e) : `movie|home|${t.slug}`, tmdb: t.tmdb, show: t.show, season: e ? 1 : null, episode: e ?? null },
});
const stillOf = (t, e) => (t.slug === "caminandes" ? [art("cam1", "b"), art("caminandes", "b"), art("cam3", "b")][e - 1] : backdropOf(t));
const LIBRARY = {
  watching: [watching(by.Sintel, 0.42, "9 min left"), watching(by["The Cosmic Cliffs"], 0.62, "17 min left", 3), watching(by["Sprite Fright"], 0.3, "7 min left"), watching(by["Aurora Season"], 0, null, 4), watching(by.Charge, 0.7, "1 min left"), watching(by.Caminandes, 0, null, 2), watching(by["Cosmos Laundromat"], 0.2, "10 min left")],
  watchlist: cards(["Interstellar", "Violet Evergarden", "Spring", "The Godfather", "Agent 327: Operation Barbershop", "SPY x FAMILY", "Wing It!", "Last Steps", "Oppenheimer", "Mob Psycho 100", "Big Buck Bunny", "Storm on the Pad"]),
  owned: cards(["Coffee Run", "Vinland Saga", "Tears of Steel", "Pulp Fiction", "Ringfall", "Elephants Dream", "Attack on Titan", "Bloom", "The Dark Knight", "Cosmos Laundromat", "House", "The Daily Dweebs", "Quiet Sun", "Glass Half"]),
};

const ref = (t) => ({ tmdb: t.tmdb, movie: !t.show, title: t.title, year: t.year, poster: posterOf(t), rating: t.rating });
const title = (t) => {
  const episodes = (t.episodes ?? []).map((x, i) => ({ season: 1, episode: i + 1, label: `S1 E${i + 1}`, name: nameOf(t, i + 1), overview: Array.isArray(x) ? x[1] : null, still: stillOf(t, i + 1), url: "", mediaKey: episodeKey(t, i + 1),
    position: i < 2 ? { p: 45 * MIN, d: 46 * MIN, t: now - 48 * HOUR } : null }));
  const mates = ALL.filter((x) => x !== t && x.show === t.show);
  const wide = backdropOf(t) ?? posterOf(t);
  return { card: { ...card(t), backdrop: wide }, own: [], episodes, continuation: LIBRARY.watching.find((w) => w.identity === t.slug) ?? null, recommended: null,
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
  container: ext.toUpperCase(), stream: true, server: origin === "playlist" || origin === "addon", probe: { ...probe, duration: (t.runtime ?? 46) * 60, languages: ["en"], size } })) });

// Live TV
const CLUBS = { harbour: ["Harbour City", "HAR", "1d6fb8"], ironbridge: ["Ironbridge", "IRO", "b3261e"], northgate: ["Northgate", "NOR", "1f7a4d"], saltmarsh: ["Saltmarsh", "SAL", "e0a100"], kestrel: ["Kestrel Park", "KES", "5b3fa8"], redfern: ["Redfern", "RED", "c8461b"], oldport: ["Old Port", "OLD", "0f8b8d"], highfield: ["Highfield", "HIG", "27364b"] };
const side = (k, score, periods = []) => ({ id: k, names: [CLUBS[k][0]], short: CLUBS[k][0], logo: `/img/club-${k}.webp`, colour: CLUBS[k][2], score: score == null ? null : String(score), periods });
const CHANNELS = [["sport", "KITE Sport", "sports"], ["sport2", "KITE Sport 2", "sports"], ["one", "Harbour One", "entertainment"], ["film", "Reel", "movies"], ["news", "Meridian News", "news"], ["nature", "Fieldnotes", "documentary"], ["arena", "Arena+", "sports"], ["kids", "Pip!", "kids"], ["music", "Lowband", "music"], ["food", "Table Four", "lifestyle"]];
const logoOf = (k) => `/img/ch-${k}.webp`;
const way = (k, quality = 400) => ({ title: CHANNELS.find((c) => c[0] === k)[1], logo: logoOf(k), regions: ["GB"], quality, evidence: "guide", when: "now", copies: [`home|${k}`, `home|${k}b`], stations: [], checked: true });
const SPORTS = [["football", "Football", "1e6b3a"], ["basketball", "Basketball", "b4551a"], ["cricket", "Cricket", "1d428a"]].map(([key, label, colour]) => ({ key, label, colour, logo: null, group: "Sports", teams: true, season: false, meeting: false, away_first: false }));
const midnight = new Date(now); midnight.setHours(0, 0, 0, 0);
const at = (day, hour) => midnight.getTime() + day * 24 * HOUR + hour * HOUR;
const game = (id, sport, league, a, b, start, extra = {}, ways = [way("sport")]) => ({ id, sport, title: `${CLUBS[a.id][0]} v ${CLUBS[b.id][0]}`, start, on: false, finished: false, ways, elsewhere: [], ...extra, event: { league, sides: [a, b], stage: extra.stage ?? null, close: !!extra.close, leaders: extra.leaders ?? [], days: 1 } });
const LISTINGS = [
  game("g1", "football", "Coastal League", side("harbour", 2), side("ironbridge", 2), now - 82 * MIN, { on: true, stage: "82'", close: true }, [way("sport"), way("arena"), way("sport2", 300)]),
  game("g2", "basketball", "National Hoops", side("kestrel", 88, ["24", "31", "33"]), side("redfern", 91, ["28", "26", "37"]), now - 95 * MIN, { on: true, stage: "4th, 6:12", close: true }, [way("arena"), way("sport2")]),
  game("g3", "football", "Coastal League", side("northgate", 1), side("oldport", 0), now - 34 * MIN, { on: true, stage: "34'" }, [way("sport2")]),
  game("g4", "football", "Coastal League", side("saltmarsh"), side("highfield"), now + 95 * MIN, {}, [way("sport"), way("sport2")]),
  game("g5", "basketball", "National Hoops", side("oldport"), side("harbour"), now + 3.5 * HOUR, {}, [way("arena")]),
  game("g6", "cricket", "Summer Series", side("northgate"), side("saltmarsh"), at(1, 14), {}, [way("sport")]),
  game("g7", "football", "Coastal League", side("ironbridge"), side("kestrel"), at(1, 19.5), {}, [way("sport"), way("arena")]),
  game("g8", "basketball", "National Hoops", side("redfern"), side("highfield"), at(2, 20), {}, [way("arena")]),
  game("g9", "football", "Coastal League", side("oldport"), side("saltmarsh"), at(3, 17), {}, [way("sport2")]),
  game("g10", "cricket", "Summer Series", side("harbour"), side("northgate"), at(4, 13), {}, [way("sport")]),
  game("g11", "football", "Coastal League", side("highfield"), side("harbour"), at(5, 15), {}, [way("sport"), way("arena")]),
];
const names = Object.keys(CLUBS);
for (let i = 0; i < 24; i++) {
  const { key } = SPORTS[i % 3], a = names[(i * 3) % 8], b = names[(i * 3 + 1 + (i % 5)) % 8];
  if (a !== b) LISTINGS.push(game(`m${i}`, key, ["Coastal League", "National Hoops", "Summer Series"][i % 3], side(a), side(b), at(1 + (i % 6), 12 + ((i * 7) % 10)), {}, [way(["sport", "arena", "sport2"][i % 3])]));
}
const ON = { loading: false, streams_loading: false, listings: LISTINGS, later: [], side_feeds: {}, chosen: { regions: ["GB"], sports: SPORTS.map((s) => s.key), teams: ["harbour"] }, sports: SPORTS, regions: [{ code: "GB", name: "United Kingdom" }] };
const PROGRAMMES = {
  sport: [["Harbour City v Ironbridge", 130], ["Full Time", 45], ["Saltmarsh v Highfield", 120]], sport2: [["Northgate v Old Port", 120], ["The Touchline", 60], ["Classic Matches", 90]], one: [["The Long Weekend", 60], ["Meridian at Ten", 30], ["Quayside", 60], ["Late Ferry", 90]],
  film: [["Tears of Steel", 100], ["Sintel", 95], ["Cosmos Laundromat", 110]], news: [["Meridian Now", 60], ["World Report", 30], ["Business Hour", 60], ["Meridian Now", 60]], nature: [["Aurora Season", 60], ["Bloom", 60], ["Tide Tables", 45], ["Ringfall", 60]],
  arena: [["Kestrel Park v Redfern", 150], ["Courtside", 45], ["Old Port v Harbour City", 150]], kids: [["Caminandes", 25], ["The Daily Dweebs", 20], ["Big Buck Bunny", 40], ["Pip and the Moon", 45], ["Caminandes", 30]], music: [["Night Bus Sessions", 90], ["B-Sides", 60], ["Slow Hour", 90]], food: [["One Pot", 30], ["The Fish Man", 45], ["Market Day", 60], ["One Pot", 45]],
};
const schedule = (k) => { let t = Math.floor(now / (30 * MIN)) * 30 * MIN - HOUR; const out = []; for (let i = 0; i < 9; i++) { const [name, mins] = PROGRAMMES[k][i % PROGRAMMES[k].length]; out.push([t, t + mins * MIN, name]); t += mins * MIN; } return out; };
const CARDS = CHANNELS.map(([k, name]) => ({ key: `GB:${k}`, name, logo: logoOf(k), archive: null, keys: [`home|${k}`], on: schedule(k) }));
const places = (...ks) => ks.map((k) => CHANNELS.findIndex((c) => c[0] === k));
const programmeArt = Object.fromEntries(ALL.map((t) => { const a = { id: t.tmdb, title: t.title, year: t.year, poster: posterOf(t), backdrop: backdropOf(t), rating: t.rating, have: true }; return [t.title, t.show ? [null, a] : [a, null]]; }));
const TV = { loading: false, guide_loading: false, regions: ["GB"], mine: true, cards: CARDS, lead: places("one", "film", "nature", "news", "kids"), main: places("one", "film", "nature", "news", "kids", "music", "food"), films: places("film"), news: places("news"), documentary: places("nature"), kids: places("kids"), art: programmeArt, past: null, loops: [] };
const GUIDE = () => ({ channels: CHANNELS.map(([k, name], i) => ({ key: `home|${k}`, name, category: "Living room", logo: logoOf(k), favourite: i < 4, schedule: i, group: i })), groups: CHANNELS.map((c) => ["GB", c[2]]), schedules: CHANNELS.map((c) => schedule(c[0])), from: now - 2 * HOUR, until: now + 10 * HOUR, preferred_regions: ["GB"] });
const channel = (k) => { const c = CARDS.find((x) => x.key === k || x.keys.includes(k)) ?? CARDS[0]; return { ...c, streams: c.keys.map((key) => ({ key, quality: 400, region: "GB" })), countries: 1, sisters: [] }; };
const LISTED = { loading: false, region: "GB", cards: CHANNELS.map(([k, name, genre], i) => ({ key: `GB:${k}`, name, logo: logoOf(k), genre, main: true, streams: 2, now: CARDS[i].on[2] })), mine: [], countries: [{ code: "GB", name: "United Kingdom" }], homes: 1 };

const SERVER = { core: true, name: "Living room PC", account: "signed_in", version: "1.3" };
const find = (kind, id) => ALL.find((t) => kindOf(t) === kind && t.tmdb === Number(id));

function answer(path, q) {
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
    case "search": { const text = (q.get("q") ?? "").toLowerCase(); return ALL.filter((t) => t.title.toLowerCase().includes(text)).map(card); }
    case "playlists": return [{ uid: "home", name: "Living room", kind: "xtream", url: "http://example.com", username: "you", macAddress: "", enabled: true }];
    case "settings": return { tmdbKey: { set: true, last4: "demo" }, omdbKey: { set: false }, values: {} };
    case "servers": return [{ name: "Living room PC", reachable: true, public: false, library: [214, 38], lists: 1, failed: 0, matching: {} }];
    case "addons": return { addons: [{ id: "a", name: "Your add-on", host: "addon.example" }], tmdb: true };
    case "jellyfin": return { connected: true, servers: [{ key: "jf", address: "http://jellyfin.home:8096", name: "you", count: 252, refreshed: now - 20 * MIN }], count: 252 };
    case "saves": return { items: [], free: 4.1e11 };
    case "syncing": return { jobs: [], settling: false };
    case "watchlist": case "discovered": case "devices": return [];
    case "live":
      switch (p[2]) {
        case undefined: return GUIDE();
        case "on": return ON;
        case "tv": return TV;
        case "now": return { ...ON, listings: LISTINGS.filter((l) => l.on), cards: CARDS.slice(0, 6), saved: true };
        case "channel": return channel(q.get("key") ?? q.get("stream"));
        case "channels": return LISTED;
        case "month": return { listings: LISTINGS, partial: false };
        case "mytv": case "categories": return [];
        default: return {};
      }
    default: return {};
  }
}

// The app has no server here: its requests end in this file. Pictures come from TMDB and the art folder (demo.rs).
const real = window.fetch.bind(window);
window.fetch = (input, init) => {
  const url = new URL(typeof input === "string" ? input : input.url, location.href);
  if (url.origin !== location.origin) return real(input, init);
  if (!/^\/(api|account|health|meta|admin)\b/.test(url.pathname)) return real(input, init);
  const body = init?.method === "POST" ? { ok: true } : answer(url.pathname, url.searchParams);
  return Promise.resolve(body === undefined ? new Response("{}", { status: 404 }) : Response.json(body));
};
