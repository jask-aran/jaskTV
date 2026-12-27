// Opens the page's screens and plays them. Each is a canvas drawn by the app itself (clients/rune/src/demo.rs), all by one
// program; site/demo/data.js answers what it asks for.
import init, { scene_do, scene_open, scene_zoom } from "/site/app/app.js";

const $ = (s) => document.querySelector(s), $$ = (s) => [...document.querySelectorAll(s)];
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const small = matchMedia("(max-width: 800px)").matches;

// What each section's screens do, over and over: how long it's on show, what the app does (demo.rs, `scene_do`) and what's
// said meanwhile. `tv` and the like is for that screen only: a TV is moved round with a remote, the others are scrolled.
const FILM = "movie:45745", SHELF = "watching-shelf-all";
const PLAYS = {
  hero: [
    [2600, { all: "home" }, "Browse everything you have"],
    [1000, { tv: `next:${SHELF}`, desktop: "scroll:260", phone: "scroll:220" }],
    [1000, { tv: `next:${SHELF}` }],
    [1800, { tv: `next:${SHELF}`, desktop: "scroll:0", phone: "scroll:0" }],
    [3200, { all: `title:${FILM}` }, "Pick a film"],
    [3400, { all: `sources:${FILM}` }, "See every copy of it"],
    [6500, { all: "play:4:movie|home|sintel:Sintel" }, "Watch"],
    [4200, { all: "live" }, "Follow your teams"],
    [4200, { all: "live:guide" }, "See what’s on"],
  ],
  films: [[2600, { all: "movies" }], [3000, { all: "scroll:320" }], [3000, { all: "scroll:680" }], [2600, { all: "shows" }], [3000, { all: "scroll:320" }]],
  sources: [[1800, { all: `sources:${FILM}` }], [1100, { all: "next:sources-sheet" }], [1100, { all: "next:sources-sheet" }], [1100, { all: "next:sources-sheet" }], [2200, { all: "next:sources-sheet" }]],
  sport: [[4500, { all: "live" }], [4500, { all: "live:week:1" }]],
  watching: [[60000, { all: "home" }]],
  guide: [[4500, { all: "live:guide" }], [4500, { all: "live:tv" }]],
};

const opened = new Set(), playing = new Set();
let paused = matchMedia("(prefers-reduced-motion: reduce)").matches || !!navigator.connection?.saveData;

/** A phone shows one screen at the top: three at once is a lot to ask of it. */
const shown = (canvas) => canvas.offsetParent !== null;
const zoomOf = (canvas) => canvas.clientWidth / canvas.dataset.w;
const resized = new ResizeObserver((all) => { for (const { target } of all) if (opened.has(target) && target.clientWidth) scene_zoom(target.id, zoomOf(target)); });

// The app is downloaded once, for all of them, when the first is needed. Asked again past the cache when that fails: a private
// window's cache can be too small to hold it.
let program;
const app = () => (program ??= (async () => {
  const get = (cache) => WebAssembly.compileStreaming(fetch("/site/app/app_bg.wasm", { cache }));
  await init({ module_or_path: await get("default").catch(() => get("no-store")) });
})());

function open(canvas, screens = [canvas]) {
  if (opened.has(canvas) || !shown(canvas)) return;
  opened.add(canvas);
  const { layout, part = "" } = canvas.dataset;
  // One screen of a section plays the film, its TV where it has one: the others stop on a picture of it.
  const live = "live" in canvas.dataset, film = live || canvas === (screens.find((c) => c.dataset.layout === "tv") ?? screens[0]);
  scene_open(canvas.id, layout, part, zoomOf(canvas), live, film);
  resized.observe(canvas);
  canvas.parentElement.classList.add("open");
}

/** Plays a section for as long as it's on show. */
async function play(section) {
  if (playing.has(section)) return;
  playing.add(section);
  try {
    await app();
    const screens = $$(`#${section.id} canvas`).filter(shown), steps = PLAYS[section.dataset.play];
    for (const c of screens) open(c, screens);
    const tell = (what) => { for (const c of screens) scene_do(c.id, what); };
    const on = () => section.dataset.seen === "yes" && !document.hidden;
    for (let i = 0; on(); i = (i + 1) % steps.length) {
      const [ms, what, words] = steps[i];
      for (const c of screens) { const w = what[c.dataset.layout] ?? what.all; if (w) scene_do(c.id, w); }
      if (words && section.id === "hero") $("#doing").textContent = words;
      await wait(ms);
      if (paused && on()) { tell("pause"); while (paused && on()) await wait(200); tell("resume"); }
    }
    // Nobody sees it now: its film stops too.
    tell("pause");
  } catch (e) {
    console.error(e);
    for (const s of $$(".screen")) s.classList.add("failed");
  } finally { playing.delete(section); }
}

const seen = new IntersectionObserver((all) => {
  for (const { target, isIntersecting } of all) { target.dataset.seen = isIntersecting ? "yes" : "no"; if (isIntersecting) begin(target); }
}, { threshold: 0.2 });
// Someone saving data starts it themselves: it's a big download.
const begin = (section) => { if (!(paused && navigator.connection?.saveData)) play(section); };
document.addEventListener("visibilitychange", () => { if (!document.hidden) for (const s of $$("[data-play]")) if (s.dataset.seen === "yes") begin(s); });

const button = $("#pause"), say = () => { button.ariaLabel = paused ? "Play" : "Pause"; button.classList.toggle("paused", paused); };
button.onclick = () => { paused = !paused; say(); if (!paused) for (const s of $$("[data-play]")) if (s.dataset.seen === "yes") begin(s); };
say();

// The last is the app itself, to use.
if (small) { $("#yours").className = "screen whole small"; Object.assign($("#app").dataset, { layout: "phone", w: 412 }); }
$("#open").onclick = async ({ target }) => {
  target.disabled = true; target.textContent = "Starting…";
  try { await app(); open($("#app")); target.remove(); } catch (e) { console.error(e); target.disabled = false; target.textContent = "It didn’t start. Try again"; }
};

// The page first, then the app.
for (const s of $$("[data-play]")) s.id ||= s.dataset.play === "hero" ? "hero" : `play-${s.dataset.play}`;
const start = () => (window.requestIdleCallback ?? ((f) => setTimeout(f, 300)))(() => { for (const s of $$("[data-play]")) seen.observe(s); });
if (document.readyState === "complete") start(); else addEventListener("load", start);
