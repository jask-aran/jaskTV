// Opens the page's screens and plays them. Each is a canvas drawn by the app itself (clients/rune/src/demo.rs), all by one
// program; site/demo/data.js answers what it asks for.
import init, { scene_do, scene_open, scene_zoom } from "/site/app/app.js";

const $ = (s) => document.querySelector(s), $$ = (s) => [...document.querySelectorAll(s)];
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const small = matchMedia("(max-width: 800px)").matches;

const FILM = "movie:45745";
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
  // A browser without WebGPU, or with only a pretend one, draws with the processor: slower, but it's all there.
  const gpu = await navigator.gpu?.requestAdapter().catch(() => null);
  if (!gpu || gpu.info?.isFallbackAdapter) globalThis.RUNE_CPU_FIRST = "only";
  const get = (cache) => WebAssembly.compileStreaming(fetch("/site/app/app_bg.wasm", { cache }));
  await init({ module_or_path: await get("default").catch(() => get("no-store")) });
})());

function open(canvas) {
  if (opened.has(canvas) || !shown(canvas)) return;
  opened.add(canvas);
  const { layout, part = "" } = canvas.dataset;
  scene_open(canvas.id, layout, part, zoomOf(canvas), "live" in canvas.dataset);
  resized.observe(canvas);
  canvas.parentElement.classList.add("open");
}

class Left extends Error {}
// The app takes the keyboard when it's pressed. In what's only watched that would be the visitor's, who may be reading or
// scrolling with it: it may have it only for what came with the app that's there to use.
const focus = HTMLElement.prototype.focus, fields = "canvas, textarea, input, [data-rune-a11y] *";
let watched = null;
HTMLElement.prototype.focus = function (...how) { if (!this.matches(fields) || (watched && !watched.has(this))) focus.apply(this, how); };
/** Someone at one screen. They only do what a person can: point, press, scroll, swipe and use a remote. The app answers as it
    always does, so what's seen between two pages is its own. */
class Hand {
  constructor(canvas, there) {
    Object.assign(this, { canvas, there, id: canvas.id, touch: canvas.dataset.layout === "phone", x: canvas.clientWidth * 0.8, y: canvas.clientHeight * 0.92 });
    if (canvas.dataset.layout !== "tv") { this.mark = document.createElement("i"); this.mark.className = this.touch ? "finger" : "cursor"; canvas.parentElement.append(this.mark); this.place(); }
  }
  place() { if (this.mark) this.mark.style.transform = `translate(${this.x}px, ${this.y}px)`; }
  /** Waits, for as long as it's paused too. */
  async rest(ms) { for (let t = performance.now(), left = ms; left > 0 || paused; ) { if (!this.there()) throw new Left(); await new Promise(requestAnimationFrame); const n = performance.now(); if (!paused) left -= Math.min(100, n - t); t = n; } }
  /** Calls `f` each frame with how far along it is, starting and ending gently. */
  async glide(ms, f) { let last = 0; for (let at = 0, t = performance.now(); last < 1; ) { await this.rest(1); const n = performance.now(); at += Math.min(50, n - t); t = n; const p = Math.min(1, at / ms), e = p * p * (3 - 2 * p); f(e, e - last); last = p < 1 ? e : 1; } }
  send(type, more = {}) {
    const r = this.canvas.getBoundingClientRect(), wheel = type === "wheel";
    const what = { clientX: r.x + this.x, clientY: r.y + this.y, cancelable: true, ...(wheel ? {} : { pointerId: this.touch ? 7 : 1, pointerType: this.touch ? "touch" : "mouse", isPrimary: true }), ...more };
    const event = new (wheel ? WheelEvent : PointerEvent)(type, what);
    // Where it is on the canvas, which the browser can't tell for the one lying back.
    Object.defineProperties(event, { offsetX: { value: this.x }, offsetY: { value: this.y } });
    this.canvas.dispatchEvent(event);
  }
  /** Where the app has something of that name on show: the `nth`, waiting for it to come. */
  async find(name, nth = 0) {
    for (let i = 0; i < 40; i++) {
      const o = this.canvas.getBoundingClientRect(), fits = typeof name === "string" ? (x) => x === name : (x) => name.test(x);
      const r = $$(`#${this.id} ~ [data-rune-a11y] :is(button, a, [role=button], [role=tab], [role=link])`).filter((e) => fits((e.getAttribute("aria-label") ?? e.textContent).trim())).map((e) => e.getBoundingClientRect())
        .filter((r) => r.width && r.x + r.width / 2 > o.x && r.x + r.width / 2 < o.right && r.y + r.height / 2 > o.y && r.y + r.height / 2 < o.bottom)[nth];
      if (r) return { x: r.x - o.x + r.width / 2, y: r.y - o.y + r.height / 2 };
      await this.rest(50);
    }
    console.debug(`${this.id}: nothing is called ${name}`);
  }
  async to(x, y, ms) {
    const { x: a, y: b } = this, far = Math.hypot(x - a, y - b);
    if (this.touch) { this.x = x; this.y = y; return this.place(); }
    // A wrist turns a little as it goes.
    const bow = Math.min(40, far * 0.08);
    await this.glide(ms ?? 260 + far * 0.75, (e) => { this.x = a + (x - a) * e; this.y = b + (y - b) * e - Math.sin(e * Math.PI) * bow; this.place(); this.send("pointermove"); });
  }
  /** Whether that is on show now. */
  has(name) { return $$(`#${this.id} ~ [data-rune-a11y] :is(button, [role=button], [role=tab])`).some((e) => name.test((e.getAttribute("aria-label") ?? e.textContent).trim())); }
  async over(name, nth) { const p = await this.find(name, nth); if (p) await this.to(p.x, p.y); return !!p; }
  async press(name, nth) {
    if (!(await this.over(name, nth))) return false;
    await this.rest(180);
    this.mark?.classList.add("down"); this.send("pointerdown", { button: 0, buttons: 1, pressure: 0.5 }); await this.rest(90);
    this.send("pointerup", { button: 0, buttons: 0 }); this.mark?.classList.remove("down");
    return true;
  }
  /** Scrolls the page by so many points: a wheel under the pointer, or a finger. */
  async scroll(by, ms = 1100) {
    if (!this.touch) { this.send("pointermove"); return this.glide(ms, (_, step) => this.send("wheel", { deltaY: by * step, deltaMode: 0 })); }
    const { clientWidth: w, clientHeight: h } = this.canvas, from = by > 0 ? h * 0.74 : h * 0.36, far = Math.min(Math.abs(by), h * 0.42) * Math.sign(by);
    this.x = w * 0.62; this.y = from; this.place(); this.mark.classList.add("down");
    this.send("pointerdown", { button: 0, buttons: 1, pressure: 0.5 });
    await this.glide(380, (e) => { this.y = from - far * e; this.place(); this.send("pointermove", { buttons: 1, pressure: 0.5 }); });
    this.send("pointerup", { button: 0, buttons: 0 }); this.mark.classList.remove("down");
    await this.rest(ms - 380);
  }
  /** Puts a TV's highlight where the next press has to find it, wherever the arrows left it (demo.rs, `scene_do`). */
  async aim(what) { scene_do(this.id, what); await this.rest(420); }
  /** A remote's buttons, one after another. */
  async keys(names, each = 420) {
    for (const key of names.split(" ")) {
      const k = { Up: "ArrowUp", Down: "ArrowDown", Left: "ArrowLeft", Right: "ArrowRight", OK: "Enter", Back: "Escape" }[key];
      const what = { key: k, code: k, cancelable: true };
      this.canvas.dispatchEvent(new KeyboardEvent("keydown", what)); await this.rest(60); this.canvas.dispatchEvent(new KeyboardEvent("keyup", what)); await this.rest(each);
    }
  }
}

/** Each section's screens, over and over. `all`: what they do at once, the next thing waiting for the slowest. */
const all = (...them) => Promise.all(them);
const STORIES = {
  // An evening: look round, choose a film, see its copies, watch it, then what's on live, and home again.
  hero: { from: "home", async tell({ desktop, tv, phone, say }) {
    const pc = (f) => desktop && f(desktop), t = (f) => tv && f(tv), ph = (f) => phone && f(phone);
    say("Browse everything you have");
    await all(
      pc(async (h) => { await h.over(/^Violet Evergarden/); await h.rest(500); await h.scroll(420, 1300); await h.rest(700); await h.scroll(-420, 1100); await h.over("Open title"); }),
      t(async (h) => { await h.keys("Down Down Right Right Down Down Right Right", 400); await h.aim("next:watching-shelf-all"); }),
      ph(async (h) => { await h.rest(700); await h.scroll(260, 1500); await h.scroll(-300, 1300); }));
    say("Pick a film");
    await all(pc((h) => h.press("Open title")), t(async (h) => { await h.rest(180); await h.keys("OK"); }), ph((h) => h.press("Open title")));
    await all(
      pc(async (h) => { await h.rest(1300); await h.to(h.canvas.clientWidth * 0.55, h.canvas.clientHeight * 0.6); await h.scroll(300, 1200); await h.over(/^Sprite Fright/); await h.rest(400); await h.scroll(-320, 900); await h.over(/^Sources/); }),
      t(async (h) => { await h.rest(1100); await h.aim("focus:play"); await h.keys("Down Right Right", 460); await h.aim("focus:play"); await h.rest(300); await h.aim("focus:sources"); }),
      ph(async (h) => { await h.rest(1500); await h.scroll(260, 1400); await h.scroll(-300, 1100); }));
    say("See every copy of it");
    await all(pc((h) => h.press(/^Sources/)), t(async (h) => { await h.rest(180); await h.keys("OK"); }), ph((h) => h.press(/^Sources/)));
    await all(
      pc(async (h) => { await h.rest(700); if (await h.press(/^Playlists/)) await h.rest(900); await h.press(/^All/); await h.rest(500); }),
      t(async (h) => { await h.rest(800); await h.keys("Down Down Down", 480); }),
      ph(async (h) => { await h.rest(700); if (await h.press(/^Playlists/)) await h.rest(900); await h.press(/^All/); await h.rest(500); }));
    await all(pc((h) => h.keys("Back")), t((h) => h.keys("Back")), ph((h) => h.keys("Back")));
    await all(pc((h) => h.over("Watch now")), t((h) => h.aim("focus:play")), ph((h) => h.rest(500)));
    say("Watch");
    await all(pc((h) => h.press("Watch now")), t(async (h) => { await h.rest(180); await h.keys("OK", 0); }), ph((h) => h.press("Watch now")));
    await all(pc(async (h) => { await h.rest(500); await h.to(h.canvas.clientWidth * 0.93, h.canvas.clientHeight * 0.9); await h.rest(8000); }), t((h) => h.rest(9000)), ph((h) => h.rest(9000)));
    await all(pc((h) => h.keys("Back", 900)), t((h) => h.keys("Back", 900)), ph((h) => h.keys("Back", 900)));
    say("Follow your teams");
    await all(
      pc(async (h) => { await h.over("Live TV"); }),
      t(async (h) => { await h.keys("Back", 700); await h.aim("focus:nav-0"); await h.keys("Right Right Right", 280); }),
      ph(async (h) => { await h.press("Back (Esc)"); await h.rest(700); }));
    await all(pc((h) => h.press("Live TV")), t(async (h) => { await h.rest(180); await h.keys("OK"); }), ph((h) => h.press("Live TV")));
    // It opens where it was left, which is the guide the second time.
    const sport = async (h) => { await h.rest(500); if (!h.has(/^Season$/)) await h.press("Sport"); };
    await all(pc(sport), ph(sport), t(async (h) => { await h.rest(500); if (!h.has(/^Season$/)) { await h.aim("next:live-tabs"); await h.keys("OK"); } }));
    await all(
      pc(async (h) => { await h.rest(900); await h.to(h.canvas.clientWidth * 0.6, h.canvas.clientHeight * 0.55); await h.scroll(360, 1400); await h.rest(500); await h.scroll(-360, 1000); await h.over("Guide"); }),
      t(async (h) => { await h.rest(900); await h.keys("Down Down Down Right Right", 480); await h.aim("next:live-tabs"); await h.keys("Right Right", 280); }),
      ph(async (h) => { await h.rest(900); await h.scroll(280, 1600); await h.scroll(-320, 1200); }));
    say("See what’s on");
    await all(pc((h) => h.press("Guide")), t(async (h) => { await h.rest(180); await h.keys("OK", 280); }), ph((h) => h.press("Guide")));
    await all(
      pc(async (h) => { await h.rest(800); await h.to(h.canvas.clientWidth * 0.55, h.canvas.clientHeight * 0.5); await h.rest(900); await h.scroll(200, 1200); await h.rest(500); await h.over("Home"); }),
      t(async (h) => { await h.rest(800); await h.keys("Down Right Right Down", 480); await h.aim("focus:nav-3"); await h.keys("Left Left Left", 240); }),
      ph(async (h) => { await h.rest(900); await h.scroll(200, 1600); await h.rest(600); }));
    await all(pc((h) => h.press("Home")), t(async (h) => { await h.rest(180); await h.keys("OK", 240); }), ph((h) => h.press("Home")));
    await all(pc((h) => h.rest(900)), t((h) => h.rest(900)), ph((h) => h.rest(900)));
  } },
  films: { from: "movies", async tell({ desktop: h }) { h.x = h.canvas.clientWidth * 0.6; h.y = h.canvas.clientHeight * 0.6; h.mark.hidden = true; await h.rest(900); await h.scroll(1100, 11000); await h.rest(800); await h.scroll(-1100, 7000); await h.rest(500); } },
  sources: { from: `sources:${FILM}`, async tell({ desktop: h }) {
    await h.rest(1500);
    for (const name of [/^Jellyfin/, /^Playlists/, /^Add-ons/, /^All/]) { await h.press(name); await h.rest(1300); }
  } },
  sport: { from: "live", async tell({ tv: h }) { await h.rest(900); await h.keys("Down Down Right Right Down Left Up Up", 750); await h.rest(700); } },
  watching: { from: "home", async tell({ desktop: h }) { for (const name of [/^Sintel/, /^Sprite Fright/, /^Charge/, /^Caminandes/, /^Sprite Fright/]) { await h.over(name); await h.rest(1100); } } },
  guide: { from: "live:guide", async tell({ desktop: h }) { await h.rest(600); await h.to(h.canvas.clientWidth * 0.6, h.canvas.clientHeight * 0.45); await h.scroll(260, 2200); await h.rest(1200); await h.scroll(-260, 1800); await h.rest(1200); } },
};

const hands = new Map();
/** Plays a section for as long as it's on show. */
async function play(section) {
  if (playing.has(section)) return;
  playing.add(section);
  const { from, tell } = STORIES[section.dataset.play], there = () => section.dataset.seen === "yes" && !document.hidden;
  try {
    await app();
    const screens = $$(`#${section.id} canvas`).filter(shown), who = { say: (words) => { $("#doing").textContent = words; } };
    for (const c of screens) { open(c); if (!hands.has(c)) hands.set(c, new Hand(c, there)); who[c.dataset.layout] = hands.get(c); }
    while (there()) {
      // Only where someone comes in: from then on they find their own way back to the start.
      for (const c of screens) scene_do(c.id, from);
      await wait(1200);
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

const button = $("#pause"), say = () => { button.ariaLabel = paused ? "Play" : "Pause"; button.classList.toggle("paused", paused); };
button.onclick = () => { paused = !paused; say(); if (!paused) for (const s of $$("[data-play]")) if (s.dataset.seen === "yes") begin(s); };
say();

// The last is the app itself, to use.
if (small) { $("#yours").className = "screen whole small"; Object.assign($("#app").dataset, { layout: "phone", w: 412 }); }
$("#open").onclick = async ({ target }) => {
  target.disabled = true; target.textContent = "Starting…";
  try { await app(); watched = new Set($$(fields)); open($("#app")); target.remove(); } catch (e) { console.error(e); target.disabled = false; target.textContent = "It didn’t start. Try again"; }
};

// The page first, then the app.
for (const s of $$("[data-play]")) s.id ||= s.dataset.play === "hero" ? "hero" : `play-${s.dataset.play}`;
const start = () => (window.requestIdleCallback ?? ((f) => setTimeout(f, 300)))(() => { for (const s of $$("[data-play]")) seen.observe(s); });
if (document.readyState === "complete") start(); else addEventListener("load", start);
