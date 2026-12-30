// Opens the page's screens and plays them. Each is a canvas drawn by the app itself (clients/rune/src/demo.rs), all by one
// program; site/demo/data.js answers what it asks for.
import init, * as scenes from "/site/app/app.js";
import { controlActivatesNatively, releaseForSwitch } from "./keys.js";
import { t } from "/site/i18n.js";
const { scene_do: ask, scene_find, scene_hits, scene_open, scene_take, scene_zoom } = scenes;

const $ = (s) => document.querySelector(s), $$ = (s) => [...document.querySelectorAll(s)];
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const small = matchMedia("(max-width: 800px)").matches;

// Not on the page that has only a phone (phone.html), beside the account pages.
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
/** What was to be pressed isn't there. Nobody goes on as if it had been: the part ends, and the story goes to the next. */
class Lost extends Error {}
let chosen = null;
/** The checking mode's (check.js), which the page has only with ?check. */
let check;
const scene_do = (id, what) => { check?.did(id, what); ask(id, what); };

const KEYS = { Up: "ArrowUp", Down: "ArrowDown", Left: "ArrowLeft", Right: "ArrowRight", OK: "Enter", Back: "Escape", Menu: "ContextMenu" };
const sendKey = (canvas, type, name, repeat = false) => canvas.dispatchEvent(new KeyboardEvent(type, { key: KEYS[name], code: KEYS[name], repeat, bubbles: true, cancelable: true }));
/** A TV's remote, beside it. It shows what's being pressed, and is there to press once the TV has been taken over. */
const pads = new Map();
// On a phone a piece of the app is laid out for as narrow a place as it has there, so it can be read.
if (small && hero) { $("#sources").dataset.w = 430; $("#watching").dataset.w = 400; }
class Pad {
  constructor(canvas) {
    this.keys = {};
    const pad = document.createElement("div"); pad.className = "pad"; pad.role = "group"; pad.ariaLabel = t("Remote"); pad.dataset.i18nAriaLabel = "Remote"; pad.inert = true; this.element = pad;
    for (const name of Object.keys(KEYS)) {
      const b = this.keys[name] = document.createElement("button"); b.className = name.toLowerCase(); b.ariaLabel = t(name); b.dataset.i18nAriaLabel = name; b.type = "button"; if (name === "OK") { b.textContent = t("OK"); b.dataset.i18n = "OK"; } pad.append(b);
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
  bar.className = "lights"; bar.innerHTML = "<div>" + [["Close", "#ff5f57", "M3 3l6 6M9 3 3 9"], ["Minimise", "#febc2e", "M2.500 6h7"], ["Full screen", "#28c840", "M2.500 6h7M6 2.500v7"]].map(([name, colour, d]) => `<button type="button" tabindex="-1" data-key="${name}" style="--c:${colour}"><svg viewBox="0 0 12 12"><path d="${d}"/></svg></button>`).join("") + "</div>";
  for (const b of bar.querySelectorAll("button")) { b.dataset.i18nAriaLabel = b.dataset.key; b.ariaLabel = t(b.dataset.key); }
  const [close, minimise, full] = bar.querySelectorAll("button"); close.onclick = minimise.onclick = leave; full.onclick = () => { bar.classList.remove("peek"); scene_do(c.id, "full"); c.focus({ preventScroll: true }); };
  c.after(bar);
  // They come where the wordmark is while the pointer is there.
  const near = (on) => { if (on === bar.classList.contains("near")) return; bar.classList.toggle("near", on); scene_do(c.id, `buttons:${on ? "on" : "off"}`); };
  c.parentElement.addEventListener("pointerleave", () => near(false));
  // As when the app opens on a Mac, to look at it: http://localhost:8791/?opens
  if (new URLSearchParams(location.search).has("opens")) setTimeout(() => { near(true); setTimeout(() => near(false), 4000); }, 6000);
  c.parentElement.addEventListener("pointermove", (e) => { const r = c.getBoundingClientRect(), y = (e.clientY - r.y) / r.height; const pt = r.width / 1240, x = (e.clientX - r.x) / pt, down = (e.clientY - r.y) / pt; near(x > 20 && x < 216 && down > 20 && down < 79); bar.classList.toggle("peek", y < (bar.classList.contains("peek") ? 0.075 : 0.012)); });
}

// The app takes the keyboard when it's pressed. In what's only watched that would be the visitor's, who may be reading or
// scrolling with it: it may have it only for what came with the app that's there to use.
const focus = HTMLElement.prototype.focus, fields = "canvas, textarea, input, [data-rune-a11y] *";
let watched = null, taken = null, release = null;
HTMLElement.prototype.focus = function (...how) { if (taken || !this.matches(fields) || (watched && !watched.has(this))) focus.apply(this, how); };
/** A phone's keyboard, as the phone draws it. How high it is, in the app's points. */
const KEYBOARD = 272;
function keyboard(canvas) {
  const e = document.createElement("div"); e.className = "keys"; e.ariaHidden = "true";
  e.innerHTML = [..."qwertyuiop", "\n", ..."asdfghjkl", "\n", "⇧", ..."zxcvbnm", "⌫", "\n", "?123", ",", " ", ".", "⏎"].join("\0").split("\0\n\0").map((line) => `<p>${line.split("\0").map((k) => `<i data-key="${k}"${/^([a-z,.])$/.test(k) ? "" : ` class="${k === " " ? "space" : "wide"}"`}>${k}</i>`).join("")}</p>`).join("");
  // It comes up from under the glass, not from under the phone.
  const glass = document.createElement("div"); glass.className = "glass"; glass.append(e); canvas.after(glass); e.offsetWidth; return e;
}
/** Whether the screen it's about is out of the window (`look`, below). */
let offstage = false;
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
  /** A finger is only there around what it does: it comes, is seen, presses, and goes. */
  leave(ms = 650) { if (this.touch) { clearTimeout(this.leaving); this.leaving = setTimeout(() => this.mark.classList.remove("near"), ms); } }
  /** Whether the story stands still: it's paused, or it's about a screen that isn't in the window. */
  get held_up() { return paused || (offstage && !!hero?.contains(this.canvas)); }
  /** Waits, for as long as it's paused too. */
  async rest(ms) { for (let t = performance.now(), left = ms; left > 0 || this.held_up; ) { if (this.held_up) this.lift(); if (!this.there()) throw new Left(); if (chosen && hero?.contains(this.canvas)) throw new Skip(); await new Promise(requestAnimationFrame); const n = performance.now(); if (!this.held_up) left -= Math.min(100, n - t); t = n; } }
  /** Drops what it was doing, where it is. */
  stop() { this.lift(); this.apart = false; this.into = null; this.board(false); this.notice?.classList.remove("on"); this.leave(0); }
  /** Down, and up again, once each: held down while the story is paused, a finger would open what holding does. */
  put() { this.held = true; this.mark?.classList.add("down"); if (!this.apart) this.send("pointerdown", { button: 0, buttons: 1, pressure: 0.5 }); }
  lift() { if (!this.held) return; this.held = false; if (!this.apart) this.send("pointerup", { button: 0 }); this.mark?.classList.remove("down"); }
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
  /** Where a component is on the canvas, by its key, or the first there is of several. */
  async where(key) {
    for (const k of [key].flat()) { const r = await Promise.race([scene_find(this.id, k), wait(500)]); if (r) { const z = zoomOf(this.canvas), [x, y, w, h] = r.map((n) => n * z); return { key: k, x: x + w / 2, y: y + h / 2, top: y, z }; } }
  }
  /** Whether a press there would be that component's. The app says: a bar or a sheet may lie over it. */
  async hits(at) {
    const { clientWidth: w, clientHeight: h } = this.canvas;
    return at.x > 0 && at.x < w && at.y > 0 && at.y < h && !!(await Promise.race([scene_hits(this.id, at.key, at.x / at.z, at.y / at.z), wait(500)]));
  }
  /** The same as `where`, waiting for it to come, for as long as a slow device takes, and scrolling to it where it's further on. */
  async find(key) {
    for (let end = performance.now() + 6000, moved = 0; performance.now() < end; ) {
      const at = await this.where(key);
      if (at && (await this.hits(at))) return at;
      // Under a bar or a sheet it has a moment to come out by itself.
      if (at && moved < 2 && (at.y < this.canvas.clientHeight * 0.12 || at.y > this.canvas.clientHeight * 0.86)) { moved++; await this.bring(key, 0.4, 900); }
      await this.rest(60);
    }
    console.debug(`${this.id}: nothing to press has the key ${key}`);
  }
  /** Scrolls until a component is so far down the screen: in one go, and not at all where it's near enough. */
  async bring(key, to = 0.3, ms = 1500) {
    const at = await this.where(key), h = this.canvas.clientHeight;
    if (!at) return console.debug(`${this.id}: nothing to scroll to has the key ${key}`);
    const by = at.top - h * to;
    if (Math.abs(by) < h * 0.05) return;
    // A wheel turns what it's over, which mustn't be the menu.
    if (!this.touch) await middle(this);
    await this.scroll(by, ms);
  }
  async to(x, y, ms) {
    if (this.touch) {
      clearTimeout(this.leaving);
      // From a little below, as a thumb comes, or from where it is still to be seen.
      if (!this.mark.classList.contains("near")) { this.x = Math.min(this.canvas.clientWidth - 8, x + 24); this.y = Math.min(this.canvas.clientHeight - 8, y + 56); this.place(); this.mark.classList.add("near"); ms ??= 320; }
    }
    const { x: a, y: b } = this, far = Math.hypot(x - a, y - b);
    // A wrist turns a little as it goes.
    const bow = this.touch ? 0 : Math.min(40, far * 0.08);
    await this.glide(ms ?? (this.touch ? 160 + far * 0.6 : 260 + far * 0.75), (e) => { this.x = a + (x - a) * e; this.y = b + (y - b) * e - Math.sin(e * Math.PI) * bow; this.place(); if (!this.touch) this.send("pointermove"); });
  }
  async over(key) { const at = await this.find(key); if (!at) { this.on = null; throw new Lost(`${this.id}: ${key}`); } this.on = key; await this.to(at.x, at.y); }
  async press(key) { await this.over(key); await this.rest(this.touch ? 240 : 200); await this.tap(); }
  /** Presses what it's over, where that is now: pages and sheets move while someone waits. */
  async tap() {
    if (!this.on) return;
    for (let i = 0; i < 4; i++) { const at = await this.find(this.on); if (!at) throw new Lost(`${this.id}: ${this.on}`); if (Math.hypot(at.x - this.x, at.y - this.y) < 3) break; await this.to(at.x, at.y, 160); }
    this.put();
    // Whoever takes over meanwhile doesn't find it held down.
    try { await this.rest(110); } finally { this.lift(); this.leave(); }
  }
  /** Scrolls the page by so many points: a wheel under the pointer, or a finger that takes the page along with it, and lets go
      while it still moves, so that the app carries on a little by itself. */
  async scroll(by, ms = 1100) {
    if (!this.touch) { this.send("pointermove"); return this.glide(ms, (_, step) => this.send("wheel", { deltaY: by * step, deltaMode: 0 })); }
    const { clientWidth: w, clientHeight: h } = this.canvas, from = by > 0 ? h * 0.72 : h * 0.34, far = Math.min(Math.abs(by), h * 0.45) * Math.sign(by);
    await this.to(w * 0.6, from); await this.rest(160); this.put();
    try { for (let p = 0, t = performance.now(), long = 380 + Math.abs(far) * 0.9; p < 1 && this.held; ) { await this.rest(1); const n = performance.now(); p = Math.min(1, p + Math.min(50, n - t) / long); t = n; this.y = from - far * Math.sin(p * 1.32) / Math.sin(1.32); this.place(); if (this.held) this.send("pointermove", { buttons: 1, pressure: 0.5 }); } }
    finally { this.lift(); this.leave(300); }
    await this.rest(500);
  }
  /** A phone's way back: a finger in from the edge, which the phone answers with an arrow, and not the app. */
  async back() {
    const { clientHeight: h } = this.canvas, arrow = this.arrow ??= this.canvas.parentElement.appendChild(Object.assign(document.createElement("b"), { className: "backward" }));
    await this.to(5, h * 0.56); await this.rest(200);
    this.apart = true; this.on = "back, from the edge"; arrow.style.top = `${h * 0.56}px`; this.put();
    try { await this.glide(260, (e) => { this.x = 5 + 62 * e; this.place(); arrow.style.setProperty("--in", e); }); await this.rest(90); sendKey(this.canvas, "keydown", "Back"); sendKey(this.canvas, "keyup", "Back"); }
    finally { this.lift(); this.apart = false; arrow.style.setProperty("--in", 0); this.leave(250); }
  }
  /** A phone's own keyboard, over the foot of its screen: there while its search field is typed in. */
  board(on) {
    if (!this.touch || !!this.letters?.classList.contains("up") === on) return;
    this.letters ??= keyboard(this.canvas); this.letters.classList.toggle("up", on); scenes.scene_keys?.(this.id, on ? KEYBOARD : 0);
  }
  /** What a phone says over whatever is on it, as it says a reminder; a press on it is the phone's to answer. */
  async told(title, text) {
    this.notice ??= this.canvas.parentElement.appendChild(Object.assign(document.createElement("div"), { className: "notice" }));
    this.notice.replaceChildren(Object.assign(document.createElement("img"), { src: "/site/icon.png", alt: "" }), Object.assign(document.createElement("b"), { textContent: title }), Object.assign(document.createElement("span"), { textContent: text }));
    this.notice.offsetWidth; this.notice.classList.add("on"); await this.rest(2100);
  }
  async answer(page) {
    const k = this.notice.getBoundingClientRect(), c = this.canvas.getBoundingClientRect();
    await this.to(k.x - c.x + k.width * 0.6, k.y - c.y + k.height / 2); await this.rest(240);
    this.apart = true; this.on = "the reminder"; this.put();
    try { await this.rest(110); } finally { this.lift(); this.apart = false; this.leave(); }
    this.notice.classList.remove("on"); check?.did(this.id, page, "the reminder was pressed"); ask(this.id, page);
  }
  /** Types a word, letter by letter: on a phone each key is pressed. */
  async type(word, also = []) {
    for (let i = 1; i <= word.length; i++) {
      // As a person does: not evenly, and with a breath after a space.
      if (!this.touch) { await this.rest(170 + ((i * 97) % 5) * 45 + (word[i - 2] === " " ? 220 : 0)); this.letter(word.slice(0, i)); continue; }
      const key = this.letters.querySelector(`[data-key="${word[i - 1]}"]`), k = key.getBoundingClientRect(), c = this.canvas.getBoundingClientRect();
      await this.to(k.x - c.x + k.width / 2, k.y - c.y + k.height / 2, also.length ? 120 : undefined); await this.rest(also.length ? 40 : 90);
      this.apart = true; this.on = `the key ${word[i - 1]}`; this.put(); key.classList.add("on"); for (const x of [this, ...also]) x.letter(word.slice(0, i));
      try { await this.rest(also.length ? 75 : 110); } finally { this.lift(); this.apart = false; key.classList.remove("on"); this.leave(); }
      await this.rest(70);
    }
  }
  /** Takes a word out again, letter by letter, as a held key does. */
  async rub(word, also = []) { for (let i = word.length - 1; i >= 0; i--) { await this.rest(50); for (const x of [this, ...also]) x.letter(word.slice(0, i)); } await this.rest(250); }
  letter(so) { scene_do(this.id, `${this.into ?? "type"}:${so}`); }
  /** Puts a TV's highlight on a component, by its key, as if that button had got it there. */
  async aim(keys, button = "Down") {
    let key = [keys].flat()[0]; for (const k of [keys].flat()) if (await this.where(k)) { key = k; break; }
    this.pad?.light(button, true); scene_do(this.id, `focus:${key}`); try { await this.rest(140); } finally { this.pad?.light(button, false); } await this.rest(420); }
  /** The key of what a TV's highlight is on, where the app says so in time. */
  focused() { return Promise.race([scenes.scene_focus(this.id), wait(120)]); }
  /** Takes a TV's highlight to a component with the remote's own arrows, one press after another, asking the app where it is. */
  async seek(key, pace = 150) {
    const on = () => Promise.race([scenes.scene_focus(this.id), wait(120)]), end = performance.now() + 4000;
    if (/^nav-/.test(key)) await this.keys("Top", 250);
    for (let i = 0, last, tried = 0; i < 22 && performance.now() < end; i++) {
      const now = await on(); if (now === key) return;
      // It can't say where it is: straight there.
      if (!now && i > 1) break;
      const a = now && (await this.where(now)), b = await this.where(key);
      let way = !a ? "Down" : !b ? "Down" : Math.abs(b.y - a.y) > 14 * a.z ? (b.y > a.y ? "Down" : "Up") : b.x > a.x ? "Right" : "Left";
      // Nothing further that way: along the line first.
      if (now === last && ++tried) way = a && b && /Down|Up/.test(way) && tried % 2 ? (b.x > a.x ? "Right" : "Left") : way; else tried = 0;
      last = now; await this.key(way);
      for (let j = 0; j < 8 && (await on()) === now; j++) await this.rest(40);
      await this.rest(pace);
    }
    if (!(await this.where(key))) throw new Lost(`${this.id}: the remote couldn't get to ${key}`);
    await this.aim(key);
  }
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

if (hero && new URLSearchParams(location.search).has("check")) check = (await import("/site/check.js").catch(() => null))?.watch({ Hand, hero, inView: (c) => c.parentElement.classList.contains("drawn") && !c.parentElement.classList.contains("dark") && !taken && (!small || hero.dataset.turn === c.dataset.layout) });
/** The pages' keys, in the order of the app's `Dest::ALL`. */
const PAGE = { home: "nav-0", movies: "nav-1", shows: "nav-2", live: "nav-3", library: "nav-4" };
/** The first thing to carry on with (demo.rs, `scene_find`). */
const RESUME = "watching:0";
const middle = (h) => h.to(h.canvas.clientWidth * 0.5, h.canvas.clientHeight * 0.55);

/** The story at the top, part by part, as its bar has it: someone's evening with one movie, and a game after it. Where the three
    stand side by side it begins at the computer. A narrow window has room for one of them, so there it's told with the phone, and
    goes to the TV where the movie does. `by`: who does it, or where it happens, and says what it's about. `at`: the page that one has to be on, where someone
    chooses the part; or `after`, the part it can't do without. `s`: about how long it takes. `room`, `lit`: as `lead` has them. */
const alone = small || !hero, first = alone ? "phone" : "desktop";
const REAL = "web.story.real";
const PARTS = !alone ? [
  // Each moment is one of two things: all three make the same move at once, or one of them acts while the others are dim and
  // still. Only where the phone runs the TV do two take part, one after the other.
  { id: "home", by: "desktop", at: "home", s: 7, says: "web.story.home" },
  { id: "discover", by: "tv", at: "movies", s: 11, says: "web.story.discover" },
  // One movie, which the room goes to in turn: started on the computer, moved to the TV, run from the phone, and taken along.
  { id: "play", by: "desktop", at: `title:${FILM}`, s: 6, says: "web.story.play", room: "desktop", lit: ["desktop"] },
  { id: "tv", by: "tv", after: "play", s: 4.4, says: "web.story.tv", room: "tv", lit: ["tv"] },
  { id: "remote", by: "phone", after: "play", s: 10, says: "web.story.remote", room: "phone", lit: ["tv", "phone"] },
  // Together for the week's games. Then the computer searches, the phone types for the TV, and the TV opens what it found.
  { id: "week", by: "tv", at: "home", s: 4, says: "web.story.week", game: true },
  { id: "search", by: "desktop", at: "live", s: 13, says: "web.story.search", room: "desktop", lit: ["desktop"] },
  { id: "game", by: "tv", at: "live", s: 6.4, says: "web.story.game", room: "tv", lit: ["tv"], over: true },
  { id: "season", by: "desktop", at: "live", s: 10.5, says: "web.story.season", room: "desktop", lit: ["desktop"], game: true },
  { id: "reminder", by: "phone", at: "live", s: 7, says: "web.story.reminder", room: "phone", lit: ["phone"], game: true },
] : [
  { id: "home", by: first, at: "home", s: alone ? 7 : 9, says: "web.story.home" },
  { id: "search", by: first, at: "home", s: 7, says: "web.story.phoneSearch", room: first, lit: [first] },
  { id: "copies", by: first, at: `title:${FILM}`, s: 5.2, says: "web.story.phoneCopies", room: first, lit: [first] },
  alone ? { id: "send", by: "phone", at: `title:${FILM}`, s: 4, says: "web.story.phoneSend", linked: true }
    : { id: "play", by: "desktop", at: `sources:${FILM}`, s: 7, says: "web.story.phonePlay", room: "desktop", lit: ["desktop"] },
  { id: "tv", by: "tv", after: alone ? "send" : "play", s: 4, says: alone ? "web.story.phoneTv" : "web.story.phoneTvTogether", room: "tv", lit: ["tv"], linked: true },
  { id: "remote", by: alone ? "phone" : "tv", after: alone ? "send" : "play", s: 8.5, says: "web.story.remote", room: "tv", lit: ["tv", "phone"], linked: true },
  { id: "along", by: "phone", after: alone ? "send" : "play", s: 9, says: "web.story.phoneAlong", room: "phone", lit: ["phone"], linked: true },
  { id: "game", by: first, at: "home", s: 9, says: "web.story.phoneGame", room: first, lit: [first] },
];
/** What plays the best copy of the movie, and another (data.js, `sources`). */
const BEST = "play-jellyfin|0|charge", OTHER = "play-playlist|2|charge";
const fetchClip = () => { if (hero && !navigator.connection?.saveData) fetch(CLIP).then((r) => r.blob()).catch(() => {}); };
/** Waits until a movie is on there. */
const playsOn = async (h) => { for (let i = 0; i < 160 && !("playing" in h.canvas.dataset); i++) await h.rest(50); if (!("playing" in h.canvas.dataset)) throw new Lost(`${h.id}: nothing plays`); };
/** Waits for the pictures that are on their way (data.js), but not for long: they'd come up by themselves otherwise. */
const pictures = async () => { for (let still = 0, i = 0; still < 5 && i < 70; i++) { await wait(60); still = window.jaskComing?.() ? 0 : still + 1; } };
/** Puts screens on other pages while they're dark: none is seen going there by itself. `until`: what the one to watch has when it's there. */
async function curtain(all, change, h, until) {
  const screens = all.map((x) => x.canvas.parentElement); for (const s of screens) s.classList.add("dark");
  await wait(380); for (const x of all) x.board(false); change();
  for (let i = 0; i < 100 && !(await h.where(until)); i++) await wait(50);
  await pictures(); await wait(400);
  // What a TV says about the stream it lost goes while nobody sees it.
  for (const x of all) if (await x.where("taken-ok")) { sendKey(x.canvas, "keydown", "OK"); sendKey(x.canvas, "keyup", "OK"); await wait(300); }
  for (const s of screens) s.classList.remove("dark"); await wait(350);
}
/** Each section's screens, over and over. */
const STORIES = {
  hero: { from: "home", ready: RESUME, async tell(who) {
    const { tv, phone, desktop } = who, h = who[first], all = Object.values(who), { over: game, next, later, sought } = await window.jaskWeek();
    /** Several at once, each at their own screen. Over once all are, also where one of them is told to stop. */
    const both = async (...does) => { for (const r of await Promise.allSettled(does.map((f) => f()))) if (r.status === "rejected") throw r.reason; };
    /** Where the TV says that its stream went to another device, it's told OK: nothing else there answers until it is. */
    const heard = async () => { if (await tv?.where("taken-ok")) { await tv.key("OK"); await tv.rest(300); } };
    /** The remote on one of the TV's own buttons, and pressed. */
    const picks = async (key) => { await heard(); await tv.seek(key); await tv.rest(200); await tv.key("OK"); };
    /** The same, in one move. */
    const goes = async (key) => { await heard(); for (let i = 0; i < 3 && !(await tv.where(key)); i++) { await tv.key("Back"); await tv.rest(350); } await tv.aim(key, "Up"); await tv.key("OK"); };
    /** One move, by all of them at once, which takes at least so long. */
    const together = (ms, ...does) => both(() => h.rest(ms), ...does);
    /** The first of these there is. */
    const first1 = async (x, keys) => { for (let i = 0; i < 40; i++) { for (const k of keys) if (await x.where(k)) return k; await x.rest(50); } throw new Lost(`${x.id}: ${keys[0]}`); };
    const wide = !alone && {
      // Down their homes, all at once, and on to the movies together.
      async home() {
        await h.rest(1100);
        await together(1700, async () => { await middle(h); await h.scroll(230, 1100); }, () => tv.keys("Down Down", 420), () => phone.scroll(240));
        await together(1000, () => h.press(PAGE.movies), () => goes(PAGE.movies), () => phone.press(PAGE.movies));
      },
      // All three down to what's at the front. Then it's the TV's: from one to the next, on to a row, and into something.
      async discover() {
        await together(2200, async () => { await first1(h, ["hero-0"]); await h.bring("hero-0", 0.1, 1600); },
          async () => { for (let i = 0; i < 7 && (await tv.focused()) !== "hero-0"; i++) { await tv.key("Down"); await tv.rest(260); } },
          async () => { for (let i = 0; i < 4; i++) { if (await phone.where("hero-0")) { await phone.bring("hero-0", 0.2, 800); await phone.bring("hero-0", 0.2, 800); break; } await phone.scroll(360, 800); } });
        lead("tv", ["tv"]); await tv.rest(300); await tv.aim("hero-next", "Right"); await tv.keys("OK OK OK", 1150); await tv.keys("Down Right Right", 420); await tv.key("OK"); await tv.rest(1700);
        // Out of it again as it goes dim: a title's page has no menu.
        lead("desktop", ["desktop"]); await tv.key("Back");
      },
      // The phone in someone's hand: it pauses the TV, and then the movie comes to it.
      async remote() {
        await phone.press("nav-devices"); await phone.rest(500); await phone.press(`remote-${tv.id}`); await phone.rest(700);
        await phone.press("remote-playPause-0"); await phone.rest(700); await phone.press("remote-playPause-0"); await phone.rest(400);
        say("phone", "web.story.phoneAlong"); await phone.press("devices-back"); await phone.rest(400); lead("phone", ["phone"]);
        await phone.press(`watch-here-${tv.id}`); phone.leave(60); await playsOn(phone); await phone.rest(1900);
        // Its buttons go by themselves, also just before they're pressed; a press on the picture brings them.
        for (let i = 0; ; i++) {
          // It can go as it's pressed, too: whether that did anything is seen by the movie being gone.
          try { await phone.press("player-back"); for (let j = 0; j < 12 && "playing" in phone.canvas.dataset; j++) await phone.rest(50); } catch (e) { if (!(e instanceof Lost)) throw e; }
          if (!("playing" in phone.canvas.dataset)) break;
          if (i > 2) throw new Lost(`${phone.id}: out of the movie`);
          await phone.to(phone.canvas.clientWidth * 0.5, phone.canvas.clientHeight * 0.6); phone.on = "the picture"; await phone.rest(120); phone.put(); try { await phone.rest(90); } finally { phone.lift(); }
          await phone.rest(300);
        }
        await phone.rest(250);
      },
      async week() {
        await together(3900, () => h.press(PAGE.live), () => goes(PAGE.live), () => phone.press(PAGE.live));
      },
      async search() {
        await h.press("search"); await h.rest(250); await h.type("violet"); await h.over(await first1(h, ["search-0-show:75214", "search-1-show:75214"])); await h.rest(1100);
        if (!sought) return;
        say("tv", "web.story.typePhone"); lead("tv", ["tv", "phone"]); await tv.rest(500); await goes("nav-search"); await tv.rest(500);
        // The TV asks the phone, which has a box to type in at once.
        await tv.aim(`tv-kb-on-${phone.id}`); await tv.rest(250); await tv.key("OK"); await phone.find("ask-text-input"); phone.board(true); phone.into = "say"; await phone.rest(700);
        try { await phone.type(sought.word); } finally { phone.into = null; }
        await phone.press("ask-text-send"); phone.board(false); await tv.find(`found-game-${sought.at}`); await tv.rest(900);
      },
      // The TV by itself: what it found, for its numbers.
      async game() {
        const id = sought?.id ?? game.id, n = sought && `found-game-${sought.at}`, key = n && (await tv.where(n)) ? n : `cell-${id}`;
        await tv.aim(key); await tv.rest(200); await tv.key("OK"); await tv.rest(1700); await tv.keys("Down Down Down", 850); await tv.rest(900);
      },
      // The computer by itself: every league's season, then into one of them.
      async season() {
        if (!(await h.where("sport-span-Season"))) { await h.press(PAGE.live); await h.rest(300); }
        await h.press("sport-span-Season"); await h.rest(1500); await middle(h); await h.scroll(160, 1100); await h.rest(700);
        say("desktop", "web.story.races"); await h.press("lane-f1"); await h.rest(1100); await middle(h); await h.scroll(320, 1600); await h.rest(700);
      },
      // The phone by itself: it says so, and one tap is the game. Then all of them go home, where it begins again.
      async reminder() {
        if (later) { await phone.rest(500); await phone.told(later.title, t("Starting now")); await phone.answer(`open:game/${encodeURIComponent(later.id)}`); await phone.rest(2300); }
        lead(); say(first, REAL); await wait(300); await together(900, () => h.press(PAGE.home), () => goes(PAGE.home), () => phone.press(PAGE.home));
        await h.find(RESUME);
      },
      async play() {
        fetchClip();
        if (!(await h.where("play")) && (await h.where("trending-2"))) { await h.bring("trending-2", 0.4, 900); await h.press("trending-2"); await h.find("play"); await h.rest(300); }
        if (!(await h.where("play"))) { if (!(await h.where("home-recent"))) { await h.press(PAGE.home); await h.rest(700); } await h.press(Array.from({ length: 12 }, (_, n) => `recent-${FILM}-${n}`)); await h.rest(900); }
        await h.press("play"); await playsOn(h); await h.rest(1100); await h.press("player-devices"); await h.find(`device-${tv.id}`); await h.rest(700); await h.press(`device-${tv.id}`);
      },
    };
    const does = {
      async home() {
        await h.rest(900);
        if (!h.touch) { await h.over(RESUME); await h.rest(1100); }
        await h.bring("home-recent", 0.42, 1600); await h.rest(1300);
      },
      async search() {
        // The tile takes its room first, so the field is in view.
        await h.rest(hero ? 900 : 300);
        await h.press(h.touch ? "nav-search" : "search"); h.board(true); await h.rest(700);
        await h.type("cha"); await h.find(`search-0-${FILM}`); await h.rest(1900);
        await h.over(`search-0-${FILM}`); await h.rest(250); h.board(false); await h.tap(); await h.find("play");
      },
      async copies() {
        await h.rest(700); await h.press("sources"); if (!(await h.find(BEST))) throw new Lost(`${h.id}: no copies`); await h.rest(2300);
        // Down the list, as it's read, and back to the best.
        if (!h.touch) { await h.over(OTHER); await h.rest(700); } else await h.rest(1100);
        // By itself, a phone goes back from here the way it came, to a page with the menu.
        if (!hero) for (let i = 0; i < 4 && !(await h.where(PAGE.live)); i++) { if (await h.where("nav-search-close")) await h.press("nav-search-close"); else await h.back(); await h.rest(700); }
      },
      // The screens are each other's devices (demo.rs), so this is what the app does between any two.
      async play() {
        fetchClip();
        await h.press(BEST); await h.rest(700); await middle(h); await h.rest(2600);
        // The player's buttons go while nobody moves, and come back for whoever does.
        await h.press("player-devices"); await h.rest(900); await h.press(`device-${tv.id}`);
      },
      async send() {
        fetchClip();
        if (await h.where("close-sources")) { await h.press("close-sources"); await h.rest(400); }
        await h.press("play-on"); await h.rest(800); await h.press(`device-${tv.id}`); await h.rest(500);
      },
      async tv() {
        await playsOn(tv); await tv.rest(alone ? 3300 : 4300);
        // A phone that sent it is out of sight now, and is home by the time it's back.
        if (small) scene_do(phone.id, "home");
      },
      async remote() {
        await phone.rest(700); await phone.press("nav-devices"); await phone.rest(700); await phone.press(`remote-${tv.id}`); await phone.rest(900);
        await phone.press("remote-playPause-0"); await phone.rest(1500); await phone.press("remote-playPause-0"); await phone.rest(1200);
      },
      async along() {
        await phone.press("devices-back"); await phone.rest(600); await phone.press(`watch-here-${tv.id}`); phone.leave(60); await playsOn(phone); await phone.rest(3800);
        // Its buttons go by themselves, and a press on the picture brings them.
        for (let i = 0; i < 3 && !(await phone.where("player-back")); i++) {
          await phone.to(phone.canvas.clientWidth * 0.5, phone.canvas.clientHeight * 0.6); phone.on = "the picture"; await phone.rest(200); phone.put(); try { await phone.rest(90); } finally { phone.lift(); }
          await phone.rest(350);
        }
        await phone.press("player-back"); await phone.rest(600);
      },
      async game() {
        await h.rest(hero ? 600 : 200); await h.press(PAGE.live); await h.rest(1200);
        if (next) {
          // Where it can be watched. Nothing is pressed there: there's no game to show here.
          await h.press(h.touch ? [`now-${next.id}`, `game-${next.id}`] : `cell-${next.id}`); await h.rest(700);
          if (!h.touch) await h.over((await h.where("way-0")) ? "way-0" : "way-1");
          await h.rest(h.touch ? 3000 : 2200);
        } else { await h.press("live-tab-1"); await h.rest(2600); }
        // And home, where it begins again.
        await h.press(PAGE.home); await h.find(RESUME); await h.rest(700);
      },
      ...wide,
    };
    // A phone by itself has no other to send a movie to, and without the internet there are channels, but no games.
    const parts = PARTS.filter((p) => (hero || !p.linked) && (next || !p.game) && (game || !p.over)).map((p) => (p.id === "game" && !next ? { ...p, says: "web.story.gameChannels" } : p)), from = (id) => Math.max(0, parts.findIndex((p) => p.id === id));
    bar.has(parts.map((p) => p.id));
    for (let i = 0, slips = 0, went = false; i < parts.length; ) {
      if (chosen) {
        i = from(chosen); chosen = null; went = true; const { at, by } = parts[i], who1 = who[by] ?? h;
        // Everyone has stopped by now, wherever they were. Their screens go dark for a moment, and come back on the right page.
        await curtain(all, () => { for (const x of all) scene_do(x.id, x === who1 ? at : !alone && /^(live|movies)$/.test(at) ? at : "home"); }, who1, { home: who1 === h ? RESUME : "nav-search", movies: "nav-search", live: "live-tab-0" }[at] ?? (at.startsWith("sources") ? BEST : "play"));
      }
      const p = parts[i]; check?.part(p.id);
      // It opens with what this is, unless somebody went to the part themselves.
      const real = hero && !i && !went; went = false;
      bar.at(p.id); if (hero) { lead(p.room, p.lit); say(p.by, real ? REAL : p.says); }
      try { if (real) { await h.rest(3200); say(p.by, p.says); } await does[p.id](); i++; }
      catch (e) {
        if (e instanceof Left || (!(e instanceof Skip || e instanceof Lost) && ++slips > 5)) throw e;
        for (const x of all) x.stop();
        // Without what it was to press, on to the next that needs nothing from this one.
        if (!(e instanceof Skip)) { console.debug(e.message); chosen ??= (parts.slice(i + 1).find((x) => x.at && !x.at.startsWith("sources")) ?? parts[0]).id; }
        await wait(300);
      }
    }
  } },
  /** The same, by a phone alone. */
  get phone() { return this.hero; },
  // Through the app's pages, down each and a little way back. Its pointer isn't shown: it would lie back with the screen.
  films: { from: "movies", async tell({ desktop: h }) {
    h.mark.hidden = true;
    for (const [page, down, tab] of [["movies", 460], ["shows", 270], ["live", 460, "live-tab-1"], ["library", 260], ["home", 460]]) {
      await h.press(PAGE[page]); if (tab) { await h.rest(900); await h.press(tab); }
      // A wheel turns what it's over, which mustn't be the menu.
      await h.to(h.canvas.clientWidth * 0.6, h.canvas.clientHeight * 0.6, 300);
      const z = zoomOf(h.canvas); await h.rest(1100); await h.scroll(down * z, 4200); await h.rest(700); await h.scroll(-200 * z, 1900); await h.rest(500);
    }
  } },
  sources: { from: `sources:${FILM}`, async tell({ desktop: h }) {
    await h.rest(1500);
    // Jellyfin, playlists, add-ons, and all of them again.
    for (const n of [2, 3, 4, 0]) { await h.press(`src-filter-${n}`); await h.rest(1300); }
    // One of them, kept on their server.
    await h.press(`dl-new-${OTHER.slice(5)}`); await h.rest(2600);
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

/** Says something over one of the three at the top, and nothing over the others. `key` is a message key, so a language
    change can say the same thing again in the new one. */
const words = Object.fromEntries($$(".hero .lit").map((tile) => [tile.querySelector("canvas").dataset.layout, tile.querySelector(".say")]));
let spoken = 0, saying = null;
const lineOf = (key) => { let what = t(key); if (small && /.{30}/.test(what)) what = what.replace("\n", " "); return what; };
async function say(over, key) {
  // Two lines, broken where it reads well; a line too long for a phone breaks where it has to.
  const before = key ? lineOf(key) : "";
  if (before && words[over].classList.contains("on") && words[over].querySelector("span").textContent === before) { saying = { over, key }; return; }
  const turn = ++spoken; for (const p of Object.values(words)) p.classList.remove("on");
  if (!key) { saying = null; return; }
  // A phone has room for one of them, which is whose turn it is.
  hero.dataset.turn = over;
  await wait(260); if (turn !== spoken) return;
  const p = words[over], what = lineOf(key);
  // The button to stop it, and the bar, go with the words, and come and go as they do.
  if (button.parentElement !== p) { const had = document.activeElement; p.prepend(button); p.append(bar.element); if (p.contains(had)) had.focus({ preventScroll: true }); p.offsetWidth; }
  p.querySelector("span").textContent = what; p.classList.add("on"); saying = { over, key };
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
    // Where there's room for one of the three, the computer has no part in it.
    const screens = $$(`#${section.id} canvas`).filter((c) => shown(c) && !(section === hero && alone && c.dataset.layout === "desktop")), who = {};
    if (section === hero) { lead(); say(first, REAL); }
    for (const c of screens) { open(c); if (!hands.has(c)) hands.set(c, new Hand(c, there)); who[c.dataset.layout] = hands.get(c); }
    while (there()) {
      // Only where someone comes in: from then on they find their own way back to the start.
      const go = () => { for (const c of screens) scene_do(c.id, from); };
      if (section === hero && screens.every((c) => c.parentElement.classList.contains("drawn"))) await curtain(Object.values(who), go, who[first], ready);
      // Once each has drawn its page, and a moment after.
      else { go(); if (ready) { for (const h of Object.values(who)) { for (let i = 0; i < 60 && !(await h.where(ready)); i++) await wait(50); } await pictures(); await wait(500); for (const c of screens) { const s = c.parentElement; s.classList.add("drawn"); setTimeout(() => s.classList.add("settled"), 1100); } await wait(900); } else await wait(2600); }
      try { for (;;) await tell(who); }
      // Something it was to press isn't there: from the start.
      catch (e) { if (!(e instanceof Lost)) throw e; console.debug(e.message); }
    }
  } catch (e) {
    for (const c of section.querySelectorAll("canvas")) hands.get(c)?.stop();
    if (e instanceof Left) return;
    console.error(e);
    // One that shows the app did start.
    for (const s of $$(".screen")) if (!s.classList.contains("drawn")) s.classList.add("failed");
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

const button = $("#pause") ?? document.createElement("button"), told = () => { button.ariaLabel = paused ? t("Play") : t("Pause"); button.classList.toggle("paused", paused); bar.element.classList.toggle("paused", paused || offstage); };
/** How far along the story is: a piece for each part, as wide as it's long, which goes there when it's pressed. */
const bar = (() => {
  const element = $("#along") ?? document.createElement("span"), of = new Map(PARTS.map((p) => {
    const b = document.createElement("button"); b.type = "button"; b.ariaLabel = b.title = t(p.says).replace("\n", " "); b.style.setProperty("--s", p.s); b.append(document.createElement("i")); element.append(b);
    b.onclick = () => { chosen = p.after ?? p.id; paused = false; told(); bar.at(chosen); begin(hero); };
    return [p.id, b];
  }));
  return {
    element,
    has(ids) { for (const [id, b] of of) b.hidden = !ids.includes(id); },
    at(id) { const n = PARTS.findIndex((p) => p.id === id); PARTS.forEach((p, i) => { const b = of.get(p.id); b.className = i < n ? "done" : ""; if (i === n) { b.offsetWidth; b.className = "now"; } b.ariaCurrent = i === n ? "step" : null; }); },
    relabel() { for (const p of PARTS) { const b = of.get(p.id); b.ariaLabel = b.title = t(p.says).replace("\n", " "); } },
  };
})();
button.onclick = () => { paused = !paused; told(); if (!paused) for (const s of $$("[data-play]")) if (s.dataset.seen === "yes") begin(s); };
told();
// The static chrome is already translated by /site/i18n.js; lift and bar labels and the caption on show are ours.
document.addEventListener("i18nchange", () => {
  told(); bar.relabel();
  if (saying) { const p = words[saying.over]; if (p?.classList.contains("on")) p.querySelector("span").textContent = lineOf(saying.key); }
});

/** A narrow window can end above the foot of the phone, where its menu and its search are. Nothing is done there that can't be
    seen: the story waits until the screen it's about is in the window. */
if (small && hero) {
  const much = new Map(), look = () => { const c = $(`.hero canvas[data-layout="${hero.dataset.turn ?? "phone"}"]`).parentElement, now = (much.get(c) ?? 0) < Math.min(0.9, (0.85 * innerHeight) / c.clientHeight) && !taken; if (now !== offstage) { offstage = now; told(); } };
  const sees = new IntersectionObserver((all) => { for (const e of all) much.set(e.target, e.intersectionRatio); look(); }, { threshold: Array.from({ length: 21 }, (_, i) => i / 20) });
  for (const c of $$(".hero .screen")) sees.observe(c);
  new MutationObserver(look).observe(hero, { attributeFilter: ["data-turn"] });
}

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
  const giveBack = () => {
    if (taken !== canvas) return;
    document.activeElement?.blur(); taken = null; release = null;
    if (pads.has(canvas)) pads.get(canvas).element.inert = true; scene_take(canvas.id, false);
    moving(tile, () => { hero.classList.remove("using"); tile.classList.remove("taken"); }); button.dataset.i18n = "Try it yourself"; button.textContent = t("Try it yourself");
    begin(hero);
  };
  button.onclick = async () => {
    if (taken === canvas) { giveBack(); return; }
    releaseForSwitch(taken, canvas, release);
    try { await app(); } catch (e) { console.error(e); return tile.querySelector(".screen").classList.add("failed"); }
    if (taken) return;
    lead(); open(canvas); taken = canvas; release = giveBack; scene_take(canvas.id, true); if (pads.has(canvas)) pads.get(canvas).element.inert = false;
    // Nothing plays on behind it.
    for (const c of $$(".hero canvas")) if (c !== canvas && opened.has(c)) scene_do(c.id, "home");
    moving(tile, () => { hero.classList.add("using"); tile.classList.add("taken"); }); button.dataset.i18n = "Give it back"; button.textContent = t("Give it back");
    // The app gives the focus back to what had it before, and a space there would end this.
    button.blur();
    if (canvas.tabIndex < 0) canvas.tabIndex = 0;
    canvas.focus({ preventScroll: true });
  };
}

// The ones further down are for the visitor from a press anywhere on the screen, where they stand. What's only a piece of the
// app has nowhere to go, so a press on it opens the whole app at the end, on that page.
const PAGES = { sources: `sources:${FILM}`, watching: "home" };
for (const section of $$("[data-play]")) {
  if (section === hero) continue;
  const canvas = section.querySelector("canvas"), screen = canvas.parentElement, tag = screen.appendChild(Object.assign(document.createElement("button"), { type: "button", className: "yours", textContent: t("Try it yourself") }));
  tag.dataset.i18n = "Try it yourself";
  const back = () => {
    if (taken !== canvas) return;
    document.activeElement?.blur(); taken = null; release = null; pads.get(canvas)?.element.setAttribute("inert", ""); scene_take(canvas.id, false);
    section.classList.remove("taken"); tag.dataset.i18n = "Try it yourself"; tag.textContent = t("Try it yourself"); tag.style.translate = ""; begin(section);
  };
  // At the pointer, and in its corner where there's none.
  screen.addEventListener("pointermove", (e) => {
    if (taken === canvas || e.pointerType !== "mouse") return;
    const r = screen.getBoundingClientRect(); tag.classList.add("at");
    tag.style.translate = `${Math.min(e.clientX - r.x + 16, r.width - tag.offsetWidth - 8)}px ${Math.min(e.clientY - r.y + 18, r.height - tag.offsetHeight - 8)}px`;
  });
  screen.addEventListener("pointerleave", () => { tag.classList.remove("at"); if (taken !== canvas) tag.style.translate = ""; });
  screen.addEventListener("click", async (e) => {
    if (taken === canvas) { if (e.target === tag) back(); return; }
    releaseForSwitch(taken, canvas, release);
    const page = PAGES[section.dataset.play];
    if (page) { const all = $("#open"); if (all) await all.onclick({ target: all }); $("#try").scrollIntoView({ behavior: "smooth", block: "center" }); if (opened.has($("#app"))) scene_do("app", page); return; }
    try { await app(); } catch (x) { console.error(x); return screen.classList.add("failed"); }
    if (taken) return;
    open(canvas); taken = canvas; release = back; scene_take(canvas.id, true); pads.get(canvas)?.element.removeAttribute("inert");
    tag.classList.remove("at"); tag.style.translate = ""; section.classList.add("taken"); tag.dataset.i18n = "Give it back"; tag.textContent = t("Give it back"); tag.blur();
    if (canvas.tabIndex < 0) canvas.tabIndex = 0;
    canvas.focus({ preventScroll: true });
  });
  // Out of sight it's nobody's, and keys are the page's again.
  new IntersectionObserver(([e]) => { if (!e.isIntersecting) back(); }).observe(section);
}

// Pressing something in the app can leave the browser's focus beside its canvas, so whatever is typed goes to the canvas.
// Not what's typed in a field, the browser's own shortcuts, or Tab, which is the way out.
for (const type of ["keydown", "keyup"]) addEventListener(type, (e) => {
  const name = taken && pads.has(taken) && Object.keys(KEYS).find((k) => KEYS[k] === e.key);
  if (name) pads.get(taken).light(name, type === "keydown");
  if (!taken || !e.isTrusted || e.target === taken || e.key === "Tab" || e.ctrlKey || e.metaKey || e.altKey || e.target.closest?.("input, textarea") || controlActivatesNatively(e.target, e.key)) return;
  e.preventDefault(); e.stopImmediatePropagation();
  taken.dispatchEvent(new KeyboardEvent(type, { key: e.key, code: e.code, shiftKey: e.shiftKey, repeat: e.repeat, bubbles: true, cancelable: true }));
}, true);

// The last is the app itself, to use.
if (small && hero) { $("#yours").className = "screen whole small"; Object.assign($("#app").dataset, { layout: "phone", w: 412 }); }
if (hero) $("#open").onclick = async ({ target }) => {
  releaseForSwitch(taken, $("#app"), release);
  taken = null; release = null;
  target.disabled = true; target.dataset.i18n = "Starting…"; target.textContent = t("Starting…");
  try { await app(); watched = new Set($$(fields)); open($("#app")); target.remove(); } catch (e) { console.error(e); target.disabled = false; target.dataset.i18n = "It didn’t start. Try again"; target.textContent = t("It didn’t start. Try again"); }
};

for (const s of $$("[data-play]")) s.id ||= s.dataset.play === "hero" ? "hero" : `play-${s.dataset.play}`;
for (const s of $$("[data-play]")) seen.observe(s);
// What it's about can be read while the app comes.
if (hero) say(first, REAL);
