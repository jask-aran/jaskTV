// Opens the page's screens and plays them. Each is a canvas drawn by the app itself (clients/rune/src/demo.rs), all by one
// program; site/demo/data.js answers what it asks for.
import init, { scene_do, scene_find, scene_open, scene_take, scene_zoom } from "/site/app/app.js";

const $ = (s) => document.querySelector(s), $$ = (s) => [...document.querySelectorAll(s)];
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const small = matchMedia("(max-width: 800px)").matches;

const hero = $(".hero");
const FILM = "movie:1062079", CLIP = `/site/demo/clips/charge${innerWidth <= 800 ? "-small" : ""}.mp4`;
const opened = new Set(), playing = new Set();
let paused = matchMedia("(prefers-reduced-motion: reduce)").matches || !!navigator.connection?.saveData;

/** Whether there is room for it on this page. */
const shown = (canvas) => canvas.offsetParent !== null;
const zoomOf = (canvas) => canvas.clientWidth / canvas.dataset.w;
const resized = new ResizeObserver((all) => { for (const { target } of all) if (opened.has(target) && target.clientWidth) scene_zoom(target.id, zoomOf(target)); });

// The app is downloaded once, for all of them, when the first is needed. Asked again past the cache when that fails: a private
// window's cache can be too small to hold it.
let program;
const app = () => (program ??= (async () => {
  // A browser without WebGPU, or with only a pretend one, draws with the processor: slower, but it's all there.
  const get = (cache) => WebAssembly.compileStreaming(fetch("/site/app/app_bg.wasm", { cache }));
  const [gpu, module_or_path] = await Promise.all([navigator.gpu?.requestAdapter().catch(() => null), get("default").catch(() => get("no-store"))]);
  if (!gpu || gpu.info?.isFallbackAdapter) globalThis.RUNE_CPU_FIRST = "only";
  await init({ module_or_path });
})());

function open(canvas) {
  if (opened.has(canvas) || !shown(canvas)) return;
  opened.add(canvas);
  const { layout, part = "" } = canvas.dataset;
  scene_open(canvas.id, layout, part, zoomOf(canvas), "live" in canvas.dataset, canvas.dataset.name ?? "");
  resized.observe(canvas);
  canvas.parentElement.classList.add("open");
}

class Left extends Error {}
/** Someone chose another part of the story (`PARTS`): what's being done is dropped where it is. */
class Skip extends Error {}
let chosen = null;

const KEYS = { Up: "ArrowUp", Down: "ArrowDown", Left: "ArrowLeft", Right: "ArrowRight", OK: "Enter", Back: "Escape", Menu: "ContextMenu" };
const sendKey = (canvas, type, name, repeat = false) => canvas.dispatchEvent(new KeyboardEvent(type, { key: KEYS[name], code: KEYS[name], repeat, bubbles: true, cancelable: true }));
/** A TV's remote, beside it. It shows what's being pressed, and is there to press once the TV has been taken over. */
const pads = new Map();
// On a phone a piece of the app is laid out for as narrow a place as it has there, so it can be read.
if (small) { $("#sources").dataset.w = 430; $("#watching").dataset.w = 400; }
class Pad {
  constructor(canvas) {
    this.keys = {};
    const pad = document.createElement("div"); pad.className = "pad"; pad.role = "group"; pad.ariaLabel = "Remote"; pad.inert = true; this.element = pad;
    for (const name of Object.keys(KEYS)) {
      const b = this.keys[name] = document.createElement("button"); b.className = name.toLowerCase(); b.ariaLabel = name; b.type = "button"; if (name === "OK") b.textContent = "OK"; pad.append(b);
      // Held, it goes on, as a remote's does.
      let again; const up = () => { if (!b.held) return; b.held = false; clearTimeout(again); this.light(name, false); sendKey(canvas, "keyup", name); };
      b.onpointerdown = (e) => { if (e.button) return; e.preventDefault(); b.setPointerCapture(e.pointerId); b.held = true; this.light(name, true); sendKey(canvas, "keydown", name); const on = () => { sendKey(canvas, "keydown", name, true); again = setTimeout(on, 90); }; if (!/OK|Back|Menu/.test(name)) again = setTimeout(on, 450); };
      b.onpointerup = b.onpointercancel = up;
      // By a keyboard or a screen reader.
      b.onclick = (e) => { if (e.detail) return; sendKey(canvas, "keydown", name); sendKey(canvas, "keyup", name); };
    }
    canvas.closest(".tile").append(pad);
  }
  light(name, on) { this.keys[name]?.classList.toggle("on", on); }
}
for (const c of $$('canvas[data-layout="tv"]')) pads.set(c, new Pad(c));

// A Mac's window has three buttons, which the app leaves room for: one leaves, and one fills the screen, where they're gone
// until the pointer is at its top edge. What's only a piece of the app has none.
for (const c of $$('canvas[data-layout="desktop"]:not([data-part])')) {
  const bar = document.createElement("div"), leave = () => c.closest(".taken")?.querySelector(".who button").click();
  bar.className = "lights"; bar.innerHTML = "<div>" + [["Close", "#ff5f57", "M3 3l6 6M9 3 3 9"], ["Minimise", "#febc2e", "M2.500 6h7"], ["Full screen", "#28c840", "M2.500 6h7M6 2.500v7"]].map(([name, colour, d]) => `<button type="button" tabindex="-1" aria-label="${name}" style="--c:${colour}"><svg viewBox="0 0 12 12"><path d="${d}"/></svg></button>`).join("") + "</div>";
  const [close, minimise, full] = bar.querySelectorAll("button"); close.onclick = minimise.onclick = leave; full.onclick = () => { bar.classList.remove("peek"); scene_do(c.id, "full"); c.focus({ preventScroll: true }); };
  c.after(bar);
  c.parentElement.addEventListener("pointermove", (e) => { const r = c.getBoundingClientRect(), y = (e.clientY - r.y) / r.height; bar.classList.toggle("peek", y < (bar.classList.contains("peek") ? 0.075 : 0.012)); });
}

// The app takes the keyboard when it's pressed. In what's only watched that would be the visitor's, who may be reading or
// scrolling with it: it may have it only for what came with the app that's there to use.
const focus = HTMLElement.prototype.focus, fields = "canvas, textarea, input, [data-rune-a11y] *";
let watched = null, taken = null;
HTMLElement.prototype.focus = function (...how) { if (taken || !this.matches(fields) || (watched && !watched.has(this))) focus.apply(this, how); };
/** Someone at one screen. They do what a person can: point, press, scroll, swipe and use a remote, and the app answers as it
    always does. What they aim at is named by its key in the app (`El::key`, clients/rune/src/ui), never by where it is or what it
    says, so it's found in any layout, at any size, and after the app has changed. */
class Hand {
  constructor(canvas, there) {
    Object.assign(this, { canvas, there, id: canvas.id, layout: canvas.dataset.layout, touch: canvas.dataset.layout === "phone", x: canvas.clientWidth * 0.8, y: canvas.clientHeight * 0.92 });
    this.pad = pads.get(canvas);
    if (canvas.dataset.layout !== "tv") { this.mark = document.createElement("i"); this.mark.className = this.touch ? "finger" : "cursor"; canvas.parentElement.append(this.mark); this.place(); }
  }
  place() { if (this.mark) this.mark.style.transform = `translate(${this.x}px, ${this.y}px)`; }
  /** Waits, for as long as it's paused too. */
  async rest(ms) { for (let t = performance.now(), left = ms; left > 0 || paused; ) { if (!this.there()) throw new Left(); if (chosen && hero.contains(this.canvas)) throw new Skip(); await new Promise(requestAnimationFrame); const n = performance.now(); if (!paused) left -= Math.min(100, n - t); t = n; } }
  /** Calls `f` each frame with how far along it is, starting and ending gently. */
  async glide(ms, f) { let last = 0; for (let at = 0, t = performance.now(); last < 1; ) { await this.rest(1); const n = performance.now(); at += Math.min(50, n - t); t = n; const p = Math.min(1, at / ms), e = p * p * (3 - 2 * p); f(e, e - last); last = p < 1 ? e : 1; } }
  send(type, more = {}) {
    const r = this.canvas.getBoundingClientRect(), wheel = type === "wheel";
    const what = { clientX: r.x + this.x, clientY: r.y + this.y, cancelable: true, ...(wheel ? {} : { button: -1, buttons: 0, pointerId: this.touch ? 7 : 1, pointerType: this.touch ? "touch" : "mouse", isPrimary: true }), ...more };
    const event = new (wheel ? WheelEvent : PointerEvent)(type, what);
    // Where it is on the canvas, which the browser can't tell for the one lying back.
    Object.defineProperties(event, { offsetX: { value: this.x }, offsetY: { value: this.y } });
    this.canvas.dispatchEvent(event);
  }
  /** Whether it's out of sight: a phone has room for one of the three, whose turn it is. It's sent to a page, and nobody presses anything. */
  get away() { return small && hero.contains(this.canvas) && (hero.dataset.turn ?? this.layout) !== this.layout; }
  /** Where a component is on the canvas, by its key, or the first there is of several. */
  async where(key) {
    for (const k of [key].flat()) { const r = await Promise.race([scene_find(this.id, k), wait(500)]); if (r) { const [x, y, w, h] = r.map((n) => n * zoomOf(this.canvas)); return { x: x + w / 2, y: y + h / 2, top: y }; } }
  }
  /** The same, waiting for it to come, and scrolling to it where the page has it further on. */
  async find(key) {
    const { clientWidth: w, clientHeight: h } = this.canvas;
    for (let i = 0; i < 40; i++) {
      const at = await this.where(key);
      if (at && at.x > 0 && at.x < w && at.y > 0 && at.y < h) {
        return at;
      }
      // It has had a moment to come by itself.
      if (at && i % 10 === 4) await this.bring(key, 0.25, 900);
      await this.rest(50);
    }
    console.debug(`${this.id}: nothing has the key ${key}`);
  }
  /** Whether the tile has room for that much of the screen. */
  shows(at) { return this.canvas.getBoundingClientRect().x + at.x < this.canvas.closest(".tile").getBoundingClientRect().right - 12; }
  /** Scrolls until a component is so far down the screen, by as much as that takes here. */
  async bring(key, to = 0.3, ms = 1500) {
    for (let i = 0; i < 2; i++) {
      const at = await this.where(key), h = this.canvas.clientHeight;
      if (!at) return console.debug(`${this.id}: nothing to scroll to has the key ${key}`);
      const by = at.top - h * to;
      if (Math.abs(by) < h * (i ? 0.2 : 0.03)) return;
      // A wheel turns what it's over, which mustn't be the menu.
      if (!this.touch && !i) await middle(this);
      await this.scroll(by, ms);
    }
  }
  async to(x, y, ms) {
    const { x: a, y: b } = this, far = Math.hypot(x - a, y - b);
    if (this.touch) { this.x = x; this.y = y; return this.place(); }
    // A wrist turns a little as it goes.
    const bow = Math.min(40, far * 0.08);
    await this.glide(ms ?? 260 + far * 0.75, (e) => { this.x = a + (x - a) * e; this.y = b + (y - b) * e - Math.sin(e * Math.PI) * bow; this.place(); this.send("pointermove"); });
  }
  async over(key) {
    let at = await this.find(key); this.on = !!at; if (!at) return;
    await this.to(at.x, at.y);
    // It may have moved meanwhile, as when a page's head opens out.
    at = await this.where(key); if (at && Math.hypot(at.x - this.x, at.y - this.y) > 4) await this.to(at.x, at.y);
  }
  async press(key) { await this.over(key); await this.rest(180); await this.tap(); }
  /** Presses what it's over. */
  async tap() {
    if (!this.on) return;
    this.mark?.classList.add("down"); this.send("pointerdown", { button: 0, buttons: 1, pressure: 0.5 });
    // Whoever takes over meanwhile doesn't find it held down.
    try { await this.rest(90); } finally { this.send("pointerup", { button: 0 }); this.mark?.classList.remove("down"); }
  }
  /** Scrolls the page by so many points: a wheel under the pointer, or a finger. */
  async scroll(by, ms = 1100) {
    if (!this.touch) { this.send("pointermove"); return this.glide(ms, (_, step) => this.send("wheel", { deltaY: by * step, deltaMode: 0 })); }
    const { clientWidth: w, clientHeight: h } = this.canvas, from = by > 0 ? h * 0.74 : h * 0.36, far = Math.min(Math.abs(by), h * 0.42) * Math.sign(by);
    this.x = w * 0.62; this.y = from; this.place(); this.mark.classList.add("down");
    this.send("pointerdown", { button: 0, buttons: 1, pressure: 0.5 });
    try { await this.glide(460, (e) => { this.y = from - far * e; this.place(); this.send("pointermove", { buttons: 1, pressure: 0.5 }); }); }
    finally { this.send("pointerup", { button: 0 }); this.mark.classList.remove("down"); }
    await this.rest(ms - 460);
  }
  /** Puts a TV's highlight on a component, by its key, as if that button had got it there. */
  async aim(keys, button = "Down") {
    let key = [keys].flat()[0]; for (const k of [keys].flat()) if (await this.where(k)) { key = k; break; }
    this.pad?.light(button, true); scene_do(this.id, `focus:${key}`); try { await this.rest(140); } finally { this.pad?.light(button, false); } await this.rest(420); }
  /** One of a remote's buttons, down and up again. */
  async key(name, down = 90) {
    this.pad?.light(name, true); sendKey(this.canvas, "keydown", name);
    try { await this.rest(down); } finally { sendKey(this.canvas, "keyup", name); this.pad?.light(name, false); }
  }
  /** A remote's buttons, one after another. */
  async keys(names, each = 600) {
    for (const name of names.split(" ")) {
      // Up held goes to the menu at the top, wherever the highlight is.
      await this.key(name === "Top" ? "Up" : name, name === "Top" ? 650 : 90);
      await this.rest(each);
    }
  }
}

/** Three people doing the same thing. Nobody starts the next before all have done this, and a moment has passed. */
const together = ({ desktop, tv, phone }) => {
  const each = (...does) => Promise.all([desktop, tv, phone].map((h, i) => h && !h.away && does[i]?.(h)));
  const rest = (ms) => (desktop ?? tv ?? phone).rest(ms);
  const step = async (pc, remote, finger, after = 750) => { await each(pc, remote, finger); await rest(after); };
  /** All find the component first, in their own time, and then press at once. `key`: its key, or one for each layout that has
      another. `go`: the page it opens (demo.rs, `go`), for whichever is out of sight or has no such thing to press there. */
  const press = async (key, { go, button = "Up", after = 1500 } = {}) => {
    const of = (h) => key[h.layout] ?? key, gone = [desktop, tv, phone].filter((h) => h?.away);
    const over = async (h) => { h.on = false; if (go && h.went === go) return; const at = go && (await h.where(of(h))); if (!at || h.shows(at)) await h.over(of(h)); if (!h.on) gone.push(h); };
    await step(over, (h) => h.aim(of(h), button), over, 450);
    for (const h of [desktop, tv, phone]) if (h) h.went = go && (gone.includes(h) || h.went === go) ? (h.went !== go && scene_do(h.id, go), go) : null;
    await step((h) => h.tap(), (h) => h.key("OK"), (h) => h.tap(), after);
  };
  return { step, press };
};
/** The pages' keys, in the order of the app's `Dest::ALL`. */
const PAGE = { home: "nav-0", movies: "nav-1", shows: "nav-2", live: "nav-3", library: "nav-4" };
/** The first thing to carry on with (demo.rs, `scene_find`). */
const RESUME = "watching:0";
/** One of the films on the server (demo/data.js, `LIBRARY`): Tears of Steel. */
const OWNED = "movie:133701";
/** The league whose season is shown: one with playoffs. */
const SEASON = "nfl";
const middle = (h) => h.to(h.canvas.clientWidth * 0.5, h.canvas.clientHeight * 0.55);

/** The story at the top, part by part, as its bar has it. `by`: who says what it's about, and who does on a phone's page, where a
    computer's is too small to read. `at`: the page to come in on, where someone chooses it; or `after`, the part it can't do without.
    `s`: about how long it takes. `room`, `lit`: as `lead` has them. `game`: only where there's a game to open. */
const PARTS = [
  { id: "home", at: "home", s: 5.5, by: ["desktop", "desktop"], says: "Everything you have and everything you’re watching, on one page" },
  { id: "films", at: "home", s: 6, by: ["tv", "tv"], says: "Your films, wherever they come from" },
  { id: "shows", at: "movies", s: 6, by: ["phone", "phone"], says: "Shows you’ve saved, and new ones to discover" },
  { id: "week", at: "shows", s: 3.5, by: ["tv", "tv"], says: "This week’s games, with the scores as they happen", game: true },
  { id: "game", at: "live", s: 12.5, by: ["desktop", "phone"], says: "Open one for the score, the stats and the table", room: "desktop", game: true },
  { id: "season", at: "live", s: 10, by: ["tv", "tv"], says: "The whole season, with its tables and playoffs", room: "tv", game: true },
  { id: "now", at: "live", s: 5.5, by: ["tv", "tv"], says: "What’s on now, on all your channels", room: "tv" },
  { id: "library", at: "live:tv", s: 4, by: ["phone", "desktop"], says: "The films and shows on your own media server" },
  { id: "sources", at: "library", s: 14, by: ["desktop", "phone"], says: "Every copy you have: your server, Jellyfin, playlists and add-ons", room: "desktop" },
  // Then apart: one film, started on the computer, moved to the TV, run from the phone, and taken along.
  { id: "computer", at: "home", s: 11.5, by: ["desktop", "desktop"], says: "Start watching on your computer…", room: "desktop", lit: ["desktop"] },
  { id: "tv", after: "computer", s: 3, by: ["tv", "tv"], says: "…keep going on your TV…", room: "tv", lit: ["tv"] },
  { id: "phone", after: "computer", s: 12, by: ["phone", "phone"], says: "…controlled from your phone…", room: "tv", lit: ["tv", "phone"] },
  { id: "along", after: "computer", s: 8.5, by: ["phone", "phone"], says: "…and take it with you", room: "phone", lit: ["phone"] },
];
/** Each section's screens, over and over. */
const STORIES = {
  // A look round the whole app, a page at a time, and home again to carry on with a film.
  hero: { from: "home", ready: RESUME, async tell(who) {
    const { step, press } = together(who), { desktop, tv, phone } = who, [game] = await window.jaskGames();
    /** Down the page to a component, each their own way; a remote goes a row at a time. */
    const down = (key, to) => step((h) => h.bring(key, to), (h) => h.keys("Down Down Down", 560), (h) => h.bring(key, to), 1100);
    let began;
    const does = {
      // First together: the whole app, a page at a time, the same on all three, which take turns to say what it is.
      home: () => down("home-recent"),
      async films() { await press(PAGE.movies, { go: "movies" }); await down("seeall-0-server-recent"); },
      async shows() { await press(PAGE.shows, { go: "shows" }); await down("discovery"); },
      week: () => press(PAGE.live, { go: "live", after: 2600 }),
      async game() {
        if (!navigator.connection?.saveData) fetch(CLIP).then((r) => r.blob()).catch(() => {});
        // A phone keeps the finished ones folded away.
        const listed = [`now-${game.id}`, `game-${game.id}`];
        await step(null, null, async (h) => { if (!(await h.where(listed))) await h.press("results"); }, 100);
        await press({ desktop: `cell-${game.id}`, tv: `cell-${game.id}`, phone: listed }, { go: `live:game:${game.id}`, button: "Down", after: 1300 });
        // Everything about it, where it opened in the week. A phone has a page of it, and a TV's is a card that fits.
        await step(null, (h) => h.keys("Right", 900), async (h) => { await h.rest(1500); await h.scroll(240, 1400); }, 3400);
        // Away again; a phone's is on a page of its own. The computer goes on from it: what shuts it is at the right,
        // which the tile cuts off, and nothing's pressed there.
        await step(null, null, async (h) => { await h.scroll(-320, 800); await h.over("live-back"); }, 300);
        await step(null, (h) => h.key("Back"), (h) => h.tap(), 700);
      },
      async season() {
        await press(`sport-${SEASON}`, { go: `live:season:${SEASON}`, after: 700 });
        await press("sport-span-Season", { go: `live:season:${SEASON}`, after: 1900 });
        await step((h) => h.scroll(260, 1600), (h) => h.keys("Down Down Down", 620), (h) => h.scroll(260, 1600), 1500);
      },
      async now() {
        // Without games, as where ESPN can't be reached, nobody has been to Live TV yet.
        if (!game) await press(PAGE.live, { go: "live", after: 300 });
        await press("live-tab-1", { go: "live:tv" }); await down("tv-head-1");
      },
      // Then where it all comes from: the server at home, and every other place that has one of its films.
      library: () => press(PAGE.library, { go: "library", after: 3000 }),
      async sources() {
        await press(Array.from({ length: 12 }, (_, n) => `mine-${n}-${OWNED}`), { go: `title:${OWNED}`, button: "Right", after: 1100 });
        await press("sources", { go: `sources:${OWNED}`, button: "Right", after: 1900 });
        // A computer goes through them one kind at a time; a phone down the list, where each has a heading.
        const list = async (h) => { await h.rest(900); await h.scroll(300, 2200); await h.rest(1500); };
        await step(async (h) => { for (const n of [1, 2, 3, 4, 0]) { await h.press(`src-filter-${n}`); await h.rest(750); } }, null, list, 700);
        // Out of its copies, and out of the film.
        for (const _ of "12") await step((h) => h.key("Back"), (h) => h.key("Back"), (h) => h.key("Back"), 500);
      },
      // The screens are each other's devices (demo.rs), so this is what the app does between any two.
      async computer() {
        await press(PAGE.home, { go: "home", after: 900 });
        await desktop.press(RESUME); began = performance.now(); await desktop.rest(700); await middle(desktop); await desktop.rest(2600);
        // The player's buttons go while nobody moves, and come back for whoever does.
        await desktop.to(desktop.x - 60, desktop.y + 50); await desktop.press("player-devices"); await desktop.rest(1100); await desktop.over(`play-on-${tv.id}`); await desktop.rest(500); await desktop.tap();
        await tv.rest(700);
      },
      tv: () => tv.rest(3000),
      async phone() {
        await phone.rest(500); await phone.press("nav-devices"); await phone.rest(1000); await phone.press(`remote-${tv.id}`); await phone.over("remote-playPause-0");
        // Stopped, gone on with, and taken back, each where the film has something to see.
        await phone.rest(Math.max(600, 15_500 - (performance.now() - began))); await phone.tap(); await phone.rest(1700); await phone.tap(); await phone.rest(500);
        await phone.over("remote-seek--10000"); await phone.rest(1900); await phone.tap(); await phone.rest(2200);
        await phone.press("devices-back"); await phone.rest(700);
      },
      async along() {
        await phone.press(`watch-here-${tv.id}`); await phone.rest(5500);
        // All home again, where the next time round begins.
        await Promise.all([phone.key("Back"), tv.keys("Top", 300), middle(desktop)]);
        await phone.rest(1300);
      },
    };
    const parts = PARTS.filter((p) => game || !p.game); bar.has(parts);
    for (let i = 0; i < parts.length; ) {
      if (chosen) {
        // Everyone has stopped by now, wherever they were.
        i = Math.max(0, parts.indexOf(chosen)); chosen = null;
        for (const h of [desktop, tv, phone]) { h.went = null; scene_do(h.id, parts[i].at); }
        await wait(700);
      }
      const p = parts[i];
      bar.at(p); lead(p.room, p.lit); say(p.by[small ? 1 : 0], p.says);
      try { await does[p.id](); i++; } catch (e) { if (!(e instanceof Skip)) throw e; await wait(550); }
    }
  } },
  films: { from: "movies", async tell({ desktop: h }) { h.x = h.canvas.clientWidth * 0.6; h.y = h.canvas.clientHeight * 0.6; h.mark.hidden = true; await h.rest(900); await h.scroll(1100, 11000); await h.rest(800); await h.scroll(-1100, 7000); await h.rest(500); } },
  sources: { from: `sources:${FILM}`, async tell({ desktop: h }) {
    await h.rest(1500);
    // Jellyfin, playlists, add-ons, and all of them again.
    for (const n of [2, 3, 4, 0]) { await h.press(`src-filter-${n}`); await h.rest(1300); }
  } },
  sport: { from: "live", async tell({ tv: h }) {
    for (const game of await window.jaskGames()) {
      await h.rest(900); await h.aim(`cell-${game.id}`); await h.rest(700); await h.key("OK"); await h.rest(1900);
      await h.keys("Down Down Down", 900); await h.rest(900); await h.key("Back"); await h.rest(900);
    }
    await h.keys("Down Right Down", 800);
  } },
  watching: { from: "home", async tell({ desktop: h }) { for (const n of [0, 1, 2, 3, 1]) { await h.over(`kw-${n}`); await h.rest(1100); } } },
  live: { from: "live:tv", async tell({ desktop: h }) { await h.rest(600); await h.to(h.canvas.clientWidth * 0.6, h.canvas.clientHeight * 0.45); await h.scroll(260, 2200); await h.rest(1200); await h.scroll(-260, 1800); await h.rest(1200); } },
};

/** Says something over one of the three at the top, and nothing over the others. */
const words = Object.fromEntries($$(".hero .lit").map((t) => [t.querySelector("canvas").dataset.layout, t.querySelector(".say")]));
let spoken = 0;
async function say(over, what) {
  if (what && words[over].classList.contains("on") && words[over].querySelector("span").textContent === what) return;
  const turn = ++spoken; for (const p of Object.values(words)) p.classList.remove("on");
  if (!what) return;
  // A phone has room for one of them, which is whose turn it is.
  hero.dataset.turn = over;
  await wait(260); if (turn !== spoken) return;
  const p = words[over];
  // The button to stop it, and the bar, go with the words, and come and go as they do.
  if (button.parentElement !== p) { const had = document.activeElement; p.prepend(button); p.append(bar.element); if (p.contains(had)) had.focus({ preventScroll: true }); p.offsetWidth; }
  p.querySelector("span").textContent = what; p.classList.add("on");
}
/** Gives one of the three the room for all of it, which the others give up; evens them out again, where none is named. `lit`: the
    ones it's about, where it goes from one to another: the rest dim and keep still. */
let eased; const lead = (room = "", lit) => {
  for (const c of $$(".hero canvas")) c.parentElement.classList.toggle("aside", !!lit && !lit.includes(c.dataset.layout));
  if ((hero.dataset.room ?? "") === room) return;
  // Only this goes gently, not a window being resized.
  clearTimeout(eased); hero.classList.add("easing"); hero.dataset.room = room; eased = setTimeout(() => hero.classList.remove("easing"), 1000);
};

const hands = new Map();
/** Plays a section for as long as it's on show. */
async function play(section) {
  if (playing.has(section)) return;
  playing.add(section);
  const { from, ready, tell } = STORIES[section.dataset.play], there = () => section.dataset.seen === "yes" && !document.hidden && !taken?.closest(`#${section.id}`);
  try {
    await app();
    const screens = $$(`#${section.id} canvas`).filter(shown), who = {};
    if (section === hero) { lead(); say("desktop", PARTS[0].says); }
    for (const c of screens) { open(c); if (!hands.has(c)) hands.set(c, new Hand(c, there)); who[c.dataset.layout] = hands.get(c); }
    while (there()) {
      // Only where someone comes in: from then on they find their own way back to the start.
      for (const c of screens) scene_do(c.id, from);
      // Once each has drawn its page, and a moment after.
      if (ready) { for (const h of hands.values()) if (screens.includes(h.canvas)) { for (let i = 0; i < 60 && !(await h.where(ready)); i++) await wait(50); wait(900).then(() => h.canvas.parentElement.classList.add("drawn")); } await wait(500); } else await wait(2600);
      for (;;) await tell(who);
    }
  } catch (e) {
    if (e instanceof Left) return;
    console.error(e);
    for (const s of $$(".screen")) s.classList.add("failed");
  } finally {
    playing.delete(section);
    // It came back on show while it was ending.
    if (there()) begin(section);
  }
}

const seen = new IntersectionObserver((all) => {
  for (const { target, isIntersecting } of all) { target.dataset.seen = isIntersecting ? "yes" : "no"; if (isIntersecting) begin(target); }
}, { threshold: 0.2 });
// Someone saving data starts it themselves: it's a big download.
const begin = (section) => { if (!(paused && navigator.connection?.saveData)) play(section); };
document.addEventListener("visibilitychange", () => { if (!document.hidden) for (const s of $$("[data-play]")) if (s.dataset.seen === "yes") begin(s); });

const button = $("#pause"), told = () => { button.ariaLabel = paused ? "Play" : "Pause"; button.classList.toggle("paused", paused); bar.element.classList.toggle("paused", paused); };
/** How far along the story is: a piece for each part, as wide as it's long, which goes there when it's pressed. */
const bar = (() => {
  const element = $("#along"), of = new Map(PARTS.map((p) => {
    const b = document.createElement("button"); b.type = "button"; b.ariaLabel = b.title = p.says; b.style.setProperty("--s", p.s); b.append(document.createElement("i")); element.append(b);
    b.onclick = () => { chosen = PARTS.find((x) => x.id === (p.after ?? p.id)); paused = false; told(); bar.at(chosen); begin(hero); };
    return [p, b];
  }));
  return {
    element,
    has(parts) { for (const [p, b] of of) b.hidden = !parts.includes(p); },
    at(part) { const n = PARTS.indexOf(part); PARTS.forEach((p, i) => { const b = of.get(p); b.className = i < n ? "done" : ""; if (i === n) { b.offsetWidth; b.className = "now"; } b.ariaCurrent = i === n ? "step" : null; }); },
  };
})();
button.onclick = () => { paused = !paused; told(); if (!paused) for (const s of $$("[data-play]")) if (s.dataset.seen === "yes") begin(s); };
told();

/** Lets a device go from how it stood to how it stands. The app measures its canvas as it appears on the page, turned and
    half grown, so until it's there the canvas gives the size it will have. */
function go(screen, transform, how, origin = "50% 50%") {
  const canvas = screen.querySelector("canvas"), box = Element.prototype.getBoundingClientRect;
  canvas.getBoundingClientRect = () => { const r = box.call(canvas), at = getComputedStyle(canvas), w = parseFloat(at.width), h = parseFloat(at.height); return new DOMRect(r.x + (r.width - w) / 2, r.y + (r.height - h) / 2, w, h); };
  const move = screen.going = screen.animate([{ transformOrigin: origin, transform }, { transformOrigin: origin, transform: "none" }], how);
  const there = () => { if (screen.going === move) delete canvas.getBoundingClientRect; };
  move.finished.then(there, there);
}

// Its clock tells the time.
const clock = $(".bar time"), tick = () => { clock.textContent = new Date().toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }).replace(/\s?[ap]\.?m\.?$/i, ""); setTimeout(tick, 60_100 - (Date.now() % 60_000)); };
tick();

// The phone is held on its side for as long as a film is on in it, whoever put it on (demo.rs, `playing`).
const held = $("#hero-phone");
new MutationObserver(() => {
  const screen = held.parentElement, on = "playing" in held.dataset, mid = () => { const r = screen.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; };
  if (screen.classList.contains("turned") === on) return;
  const [x, y] = mid();
  held.dataset.w = on ? 892 : 412; screen.classList.toggle("turned", on);
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const [u, v] = mid();
  go(screen, `translate(${x - u}px, ${y - v}px) rotate(${on ? 90 : -90}deg)`, { duration: 650, easing: "cubic-bezier(.4, 0, .1, 1)" });
}).observe(held, { attributeFilter: ["data-playing"] });

// Any of the three at the top can be taken over: the same app, just as it is, for the visitor's own mouse, finger or keys.
/** Changes the page, and lets the tile and its device go from where they were to where they are. The app draws at its new size
    at once, so nothing is stretched on the way. */
function moving(tile, change) {
  const box = (e) => e.getBoundingClientRect(), screen = tile.querySelector(".screen"), a = box(tile), b = box(screen);
  change();
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const c = box(tile), d = box(screen), how = { duration: 520, easing: "cubic-bezier(.3, .7, .1, 1)" };
  tile.animate([{ clipPath: `inset(0 ${c.right - a.right}px 0 ${a.left - c.left}px round 14px)` }, { clipPath: "inset(0 0 0 0 round 14px)" }], how);
  go(screen, `translate(${b.x - d.x}px, ${b.y - d.y}px) scale(${b.width / d.width})`, how, "0 0");
}
for (const tile of $$(".hero .lit")) {
  const canvas = tile.querySelector("canvas"), button = tile.querySelector(".who button");
  button.onclick = async () => {
    if (taken) {
      document.activeElement?.blur(); taken = null; if (pads.has(canvas)) pads.get(canvas).element.inert = true; scene_take(canvas.id, false);
      moving(tile, () => { hero.classList.remove("using"); tile.classList.remove("taken"); }); button.textContent = "Take over";
      return begin(hero);
    }
    try { await app(); } catch (e) { console.error(e); return tile.querySelector(".screen").classList.add("failed"); }
    if (taken) return;
    lead(); open(canvas); taken = canvas; scene_take(canvas.id, true); if (pads.has(canvas)) pads.get(canvas).element.inert = false;
    // Nothing plays on behind it.
    for (const c of $$(".hero canvas")) if (c !== canvas && opened.has(c)) scene_do(c.id, "home");
    moving(tile, () => { hero.classList.add("using"); tile.classList.add("taken"); }); button.textContent = "Give it back";
    // The app gives the focus back to what had it before, and a space there would end this.
    button.blur();
    if (canvas.tabIndex < 0) canvas.tabIndex = 0;
    canvas.focus({ preventScroll: true });
  };
}

// Pressing something in the app can leave the browser's focus beside its canvas, so whatever is typed goes to the canvas.
// Not what's typed in a field, the browser's own shortcuts, or Tab, which is the way out.
for (const type of ["keydown", "keyup"]) addEventListener(type, (e) => {
  const name = taken && pads.has(taken) && Object.keys(KEYS).find((k) => KEYS[k] === e.key);
  if (name) pads.get(taken).light(name, type === "keydown");
  if (!taken || !e.isTrusted || e.target === taken || e.key === "Tab" || e.ctrlKey || e.metaKey || e.altKey || e.target.closest?.("input, textarea") || (e.target.closest?.(".who") && (e.key === "Enter" || e.key === " "))) return;
  e.preventDefault(); e.stopImmediatePropagation();
  taken.dispatchEvent(new KeyboardEvent(type, { key: e.key, code: e.code, shiftKey: e.shiftKey, repeat: e.repeat, bubbles: true, cancelable: true }));
}, true);

// The last is the app itself, to use.
if (small) { $("#yours").className = "screen whole small"; Object.assign($("#app").dataset, { layout: "phone", w: 412 }); }
$("#open").onclick = async ({ target }) => {
  target.disabled = true; target.textContent = "Starting…";
  try { await app(); watched = new Set($$(fields)); open($("#app")); target.remove(); } catch (e) { console.error(e); target.disabled = false; target.textContent = "It didn’t start. Try again"; }
};

for (const s of $$("[data-play]")) s.id ||= s.dataset.play === "hero" ? "hero" : `play-${s.dataset.play}`;
for (const s of $$("[data-play]")) seen.observe(s);
// What it's about can be read while the app comes.
say("desktop", PARTS[0].says);
