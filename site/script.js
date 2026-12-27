// Opens the page's screens and plays them. Each is a canvas drawn by the app itself (clients/rune/src/demo.rs), all by one
// program; site/demo/data.js answers what it asks for.
import init, { scene_do, scene_open, scene_take, scene_zoom } from "/site/app/app.js";

const $ = (s) => document.querySelector(s), $$ = (s) => [...document.querySelectorAll(s)];
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const small = matchMedia("(max-width: 800px)").matches;

const FILM = "movie:45745", CLIP = "/site/demo/clips/sintel.mp4";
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
let watched = null, taken = null;
HTMLElement.prototype.focus = function (...how) { if (taken || !this.matches(fields) || (watched && !watched.has(this))) focus.apply(this, how); };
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
    const what = { clientX: r.x + this.x, clientY: r.y + this.y, cancelable: true, ...(wheel ? {} : { button: -1, buttons: 0, pointerId: this.touch ? 7 : 1, pointerType: this.touch ? "touch" : "mouse", isPrimary: true }), ...more };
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
  async over(name, nth) { const p = await this.find(name, nth); if (p) await this.to(p.x, p.y); return this.on = !!p; }
  async press(name, nth) { await this.over(name, nth); await this.rest(180); await this.tap(); }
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
  /** Puts a TV's highlight where the next press has to find it, wherever the arrows left it (demo.rs, `scene_do`). */
  async aim(what) { scene_do(this.id, what); await this.rest(420); }
  /** A remote's buttons, one after another. */
  async keys(names, each = 600) {
    for (const key of names.split(" ")) {
      const k = { Up: "ArrowUp", Down: "ArrowDown", Left: "ArrowLeft", Right: "ArrowRight", OK: "Enter", Back: "Escape" }[key];
      const what = { key: k, code: k, cancelable: true };
      this.canvas.dispatchEvent(new KeyboardEvent("keydown", what)); try { await this.rest(60); } finally { this.canvas.dispatchEvent(new KeyboardEvent("keyup", what)); }
      await this.rest(each);
    }
  }
}

/** Three people doing the same thing. Nobody starts the next before all have done this, and a moment has passed. */
const together = ({ desktop, tv, phone }) => {
  const each = (...does) => Promise.all([desktop, tv, phone].map((h, i) => h && does[i]?.(h)));
  const rest = (ms) => (desktop ?? tv ?? phone).rest(ms);
  const step = async (pc, remote, finger, after = 750) => { await each(pc, remote, finger); await rest(after); };
  /** All find it first, in their own time, and then press at once. A TV's highlight starts at `from` and gets there by `keys`. */
  const press = async (name, from, keys, after = 1500) => {
    await step((h) => h.over(name), async (h) => { await h.aim(from); if (keys) await h.keys(keys, 450); }, (h) => h.over(name), 450);
    await step((h) => h.tap(), (h) => h.keys("OK", 30), (h) => h.tap(), after);
  };
  return { step, press };
};
const middle = (h) => h.to(h.canvas.clientWidth * 0.5, h.canvas.clientHeight * 0.55);

/** Each section's screens, over and over. */
const STORIES = {
  // A look round the whole app, a page at a time, and home again to carry on with a film.
  hero: { from: "home", async tell(who) {
    const { step, press } = together(who), { say } = who;
    say("Everything you have, in one place");
    await step(middle, (h) => h.keys("Down"));
    await step((h) => h.scroll(420, 1400), (h) => h.keys("Down Down"), (h) => h.scroll(260, 1400), 1000);
    await step((h) => h.scroll(-460, 1400), (h) => h.keys("Up Up"), (h) => h.scroll(-300, 1400));
    say("Films");
    await press("Movies", "focus:nav-0", "Right");
    await step(middle, (h) => h.keys("Down"));
    await step((h) => h.scroll(380, 1400), (h) => h.keys("Right Right"), (h) => h.scroll(250, 1400), 1000);
    say("Shows");
    await press("Shows", "focus:nav-1", "Right");
    await step(middle, (h) => h.keys("Down"));
    await step((h) => h.scroll(380, 1400), (h) => h.keys("Right Right"), (h) => h.scroll(250, 1400), 1000);
    say("Your teams, live");
    await press("Live TV", "focus:nav-2", "Right");
    // It opens where it was left, which is the guide the second time.
    if (![who.desktop, who.tv, who.phone].some((h) => h?.has(/^Season$/))) await press("Sport", "focus:live-tab-0", "");
    if (!navigator.connection?.saveData) fetch(CLIP).then((r) => r.blob()).catch(() => {});
    await step(middle, (h) => h.keys("Down"));
    await step((h) => h.scroll(340, 1400), (h) => h.keys("Down Down"), (h) => h.scroll(260, 1400), 1000);
    await step((h) => h.scroll(-380, 1400), (h) => h.keys("Up Up"), (h) => h.scroll(-300, 1400));
    say("What’s on");
    await press("Guide", "focus:live-tab-0", "Right Right");
    await step(middle, (h) => h.keys("Down"));
    await step((h) => h.scroll(200, 1400), (h) => h.keys("Down Down"), (h) => h.scroll(200, 1400), 1000);
    say("What you keep");
    await press("Library", "focus:nav-3", "Right");
    await step(middle, (h) => h.keys("Down"));
    await step((h) => h.scroll(300, 1400), (h) => h.keys("Down Down"), (h) => h.scroll(220, 1400), 1000);
    say("Carry on where you left off");
    await press("Home", "focus:nav-1", "Left");
    const film = /^Resume 2010/, resumes = (h) => h.tap();
    // In a TV's gliding shelf the highlight is on the whole card, and only a press on its picture carries on with it.
    await step((h) => h.over(film), async (h) => { await h.aim("next:watching-shelf-all"); const p = await h.find(film); if (p) await h.to(p.x, p.y, 1); h.on = !!p; }, (h) => h.over(film), 700);
    await step(resumes, resumes, resumes, 600);
    await step(async (h) => { await middle(h); await h.rest(9000); }, (h) => h.rest(9500), (h) => h.rest(9500), 0);
    // A TV's first Back only puts the player's buttons away, if they're still up.
    const back = async (h) => { await h.keys("Back", 30); await h.rest(500); if ("playing" in h.canvas.dataset) await h.keys("Back", 30); };
    await step(back, back, back, 1200);
  } },
  films: { from: "movies", async tell({ desktop: h }) { h.x = h.canvas.clientWidth * 0.6; h.y = h.canvas.clientHeight * 0.6; h.mark.hidden = true; await h.rest(900); await h.scroll(1100, 11000); await h.rest(800); await h.scroll(-1100, 7000); await h.rest(500); } },
  sources: { from: `sources:${FILM}`, async tell({ desktop: h }) {
    await h.rest(1500);
    for (const name of [/^Jellyfin/, /^Playlists/, /^Add-ons/, /^All/]) { await h.press(name); await h.rest(1300); }
  } },
  sport: { from: "live", async tell({ tv: h }) { await h.rest(900); await h.keys("Down Down Right Right Down Left Up Up", 950); await h.rest(700); } },
  watching: { from: "home", async tell({ desktop: h }) { for (const name of [/^Sintel/, /^Sprite Fright/, /^Charge/, /^Caminandes/, /^Sprite Fright/]) { await h.over(name); await h.rest(1100); } } },
  guide: { from: "live:guide", async tell({ desktop: h }) { await h.rest(600); await h.to(h.canvas.clientWidth * 0.6, h.canvas.clientHeight * 0.45); await h.scroll(260, 2200); await h.rest(1200); await h.scroll(-260, 1800); await h.rest(1200); } },
};

const hands = new Map();
/** Plays a section for as long as it's on show. */
async function play(section) {
  if (playing.has(section)) return;
  playing.add(section);
  const { from, tell } = STORIES[section.dataset.play], there = () => section.dataset.seen === "yes" && !document.hidden && !taken?.closest(`#${section.id}`);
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

/** Lets a device go from how it stood to how it stands. The app measures its canvas as it appears on the page, turned and
    half grown, so until it's there the canvas gives the size it will have. */
function go(screen, transform, how, origin = "50% 50%") {
  const canvas = screen.querySelector("canvas"), box = Element.prototype.getBoundingClientRect;
  canvas.getBoundingClientRect = () => { const r = box.call(canvas), at = getComputedStyle(canvas), w = parseFloat(at.width), h = parseFloat(at.height); return new DOMRect(r.x + (r.width - w) / 2, r.y + (r.height - h) / 2, w, h); };
  const move = screen.going = screen.animate([{ transformOrigin: origin, transform }, { transformOrigin: origin, transform: "none" }], how);
  const there = () => { if (screen.going === move) delete canvas.getBoundingClientRect; };
  move.finished.then(there, there);
}

// The phone is held on its side for as long as a film is on in it, whoever put it on (demo.rs, `playing`).
const held = $("#hero-phone");
new MutationObserver(() => {
  const screen = held.parentElement, on = "playing" in held.dataset, mid = () => { const r = screen.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; };
  if (screen.classList.contains("turned") === on) return;
  const [x, y] = mid();
  held.dataset.w = on ? 860 : 412; screen.classList.toggle("turned", on);
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const [u, v] = mid();
  go(screen, `translate(${x - u}px, ${y - v}px) rotate(${on ? 90 : -90}deg)`, { duration: 650, easing: "cubic-bezier(.4, 0, .1, 1)" });
}).observe(held, { attributeFilter: ["data-playing"] });

// Any of the three at the top can be taken over: the same app, just as it is, for the visitor's own mouse, finger or keys.
const hero = $(".hero");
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
      document.activeElement?.blur(); taken = null; scene_take(canvas.id, false);
      moving(tile, () => { hero.classList.remove("using"); tile.classList.remove("taken"); }); button.textContent = "Take over";
      return begin(hero);
    }
    try { await app(); } catch (e) { console.error(e); return tile.querySelector(".screen").classList.add("failed"); }
    if (taken) return;
    open(canvas); taken = canvas; scene_take(canvas.id, true);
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

// The page first, then the app.
for (const s of $$("[data-play]")) s.id ||= s.dataset.play === "hero" ? "hero" : `play-${s.dataset.play}`;
const start = () => (window.requestIdleCallback ?? ((f) => setTimeout(f, 300)))(() => { for (const s of $$("[data-play]")) seen.observe(s); });
if (document.readyState === "complete") start(); else addEventListener("load", start);
