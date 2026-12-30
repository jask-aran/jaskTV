// The checking mode of the story at the top: open the page with ?check. It writes down every gesture with what it was aimed
// at, whether that was there, whether it could be seen before it acted and whether the screen changed after it; and every
// change of a screen that nobody at it made. Those that shouldn't be are "ghosts": `heroCheck.ghosts()` lists them, and a box in
// the corner counts them. It only looks. tools/site.sh leaves it out of what it puts on the web.
const WIDE = 120, EVERY = 90, SETTLES = 2600;

/** `Hand`: script.js's, whose gestures are listened to. `hero`: the section. `inView`: whether a canvas is there to be seen. */
export function watch({ Hand, hero, inView }) {
  const began = performance.now(), log = [], state = new Map(), now = () => Math.round(performance.now() - began);
  const box = document.body.appendChild(Object.assign(document.createElement("pre"), { style: "position:fixed;left:8px;bottom:8px;z-index:99;margin:0;padding:8px 10px;max-width:46ch;font:11px/1.4 monospace;white-space:pre-wrap;color:#fff;background:#000c;border-radius:8px;pointer-events:none" }));
  let part = "";
  const add = (canvas, what) => { const e = { t: now(), part, screen: canvas?.dataset.layout ?? "", ...what }; log.push(e); if (e.ghost) console.debug("ghost", JSON.stringify(e)); show(); return e; };
  const ghosts = () => log.filter((e) => e.ghost);
  const show = () => { const g = ghosts(); box.textContent = `${log.filter((e) => e.gesture).length} gestures, ${g.length} ghosts, ${Math.round(now() / 1000)} s, ${part}\n` + g.slice(-5).map((e) => `${(e.t / 1000).toFixed(1)} ${e.part} ${e.screen}: ${e.ghost}`).join("\n"); };
  const of = (canvas) => { if (!state.has(canvas)) { const c = document.createElement("canvas"); c.width = WIDE; state.set(canvas, { canvas, at: c.getContext("2d", { willReadFrequently: true }), quiet: 0, cause: -1e9 }); } return state.get(canvas); };

  /** What a screen shows, small enough to compare. */
  function look(s) {
    const { canvas, at } = s, high = Math.round(WIDE * canvas.height / canvas.width) || 1;
    if (at.canvas.height !== high) { at.canvas.height = high; }
    at.drawImage(canvas, 0, 0, WIDE, high);
    const c = canvas.getBoundingClientRect(), t = canvas.closest(".tile").getBoundingClientRect(), cell = c.width / WIDE;
    // Only as much of it as its tile has room for: nobody sees the rest.
    return { data: at.getImageData(0, 0, WIDE, high).data, from: Math.ceil((t.left - c.left) / cell), to: Math.floor((t.right - c.left) / cell) - 1 };
  }
  /** How many of its points are not what they were. A blinking caret is less than this counts. */
  const apart = (x, y) => { const a = x?.data, b = y.data; if (!a || a.length !== b.length) return 1e6; let n = 0; for (let i = 0, col = 0; i < a.length; i += 4, col = (col + 1) % WIDE) if (col >= Math.max(x.from, y.from) && col < Math.min(x.to, y.to) && Math.abs(a[i] - b[i]) + Math.abs(a[i + 1] - b[i + 1]) + Math.abs(a[i + 2] - b[i + 2]) > 36) n++; return n; };
  const MOVED = 6;

  setInterval(() => {
    const canvases = [...hero.querySelectorAll("canvas")];
    for (const canvas of canvases) {
      const s = of(canvas), shown = inView(canvas) && canvas.width > 0 && !document.hidden;
      if (!shown) { s.last = null; s.open = null; continue; }
      // While a tile is given its room, the app draws the part of it that comes into view.
      if (hero.classList.contains("easing")) s.eased = now();
      if (now() - (s.eased ?? -1e9) < 400 && !s.open) { s.last = null; continue; }
      const seen = look(s), moved = s.last ? apart(s.last, seen) : 0;
      // The gesture that is being answered: it did something as soon as the screen isn't what it was.
      if (s.open && s.open.before && apart(s.open.before, seen) > MOVED) { s.open.entry.changed = true; s.open.entry.after = now() - s.open.entry.t; s.open = null; }
      else if (s.open && now() - s.open.entry.t > 2200) nothing(s);
      const film = "playing" in canvas.dataset;
      if (moved > MOVED && s.last && !film && !s.film) {
        const t = now(), still = t - s.quiet > 600;
        // Another of the three can be the cause: a film sent here, or taken away.
        const cause = Math.max(s.cause, ...canvases.map((c) => of(c).sends ?? -1e9));
        if (still && t - cause > SETTLES) add(canvas, { ghost: `changed by itself (${moved} points), ${cause < 0 ? "nobody touched it yet" : `${((t - cause) / 1000).toFixed(1)} s after the last gesture`}` });
        s.quiet = t;
        // It goes on from what caused it: a page still arriving.
        if (t - cause <= SETTLES) s.cause = Math.max(s.cause, t - SETTLES + 700);
      }
      s.film = film; s.last = seen;
    }
  }, EVERY);
  const nothing = (s) => { s.open.entry.changed = false; s.open.entry.ghost = `${s.open.entry.gesture} ${s.open.entry.target ?? ""} did nothing`; console.debug("ghost", JSON.stringify(s.open.entry)); s.open = null; show(); };

  /** A gesture at a screen. What came before it and hasn't been answered was for nothing. */
  function gesture(canvas, what, may) {
    const s = of(canvas); if (s.open) nothing(s);
    const entry = add(canvas, { gesture: what.gesture, ...what });
    s.cause = now(); if (/^(play-on|device-|watch-here|remote-|src-|play$|way-)/.test(what.target ?? "")) s.sends = now();
    if (inView(canvas) && !may && !("playing" in canvas.dataset && !/^(player|pause)/.test(what.target ?? ""))) s.open = { entry, before: s.last ?? look(s) };
    return entry;
  }
  const p = Hand.prototype, was = { put: p.put, lift: p.lift, key: p.key, scroll: p.scroll, find: p.find };
  const visible = (h) => !h.mark || (getComputedStyle(h.mark, "::before").opacity > 0.6 && !h.mark.hidden);
  p.put = function () {
    const out = !inView(this.canvas), late = !visible(this);
    const e = gesture(this.canvas, { gesture: this.moving ? "drag" : "tap", target: this.moving ? this.moving : [this.on].flat()[0] }, `${this.on}`.startsWith("the key "));
    if (out) e.unseen = true; else if (late) add(this.canvas, { ghost: `${e.gesture} ${e.target ?? ""}: the finger wasn't to be seen before it pressed` });
    return was.put.call(this);
  };
  p.key = function (name, ...more) { gesture(this.canvas, { gesture: "key", target: name }); return was.key.call(this, name, ...more); };
  p.scroll = async function (by, ...more) {
    if (this.touch) { this.moving = `${Math.round(by)}`; try { return await was.scroll.call(this, by, ...more); } finally { this.moving = null; } }
    gesture(this.canvas, { gesture: "wheel", target: `${Math.round(by)}` }); const s = of(this.canvas), keep = setInterval(() => { s.cause = now(); }, 200);
    try { return await was.scroll.call(this, by, ...more); } finally { clearInterval(keep); }
  };
  p.find = async function (key, ...more) { const at = await was.find.call(this, key, ...more); if (!at && inView(this.canvas)) add(this.canvas, { ghost: `${[key].flat()[0]} wasn't there` }); return at; };

  // On a phone each letter is a key pressed. As at a computer, one thin letter is too little to be told from nothing.
  let typed = false;
  if (p.letter) { const letter = p.letter; p.letter = function (so) { if (!this.touch) gesture(this.canvas, { gesture: "type", target: so }, true); typed = true; try { return letter.call(this, so); } finally { typed = false; } }; }

  // Pointing at something is a cause too, though it needn't change anything.
  const send = p.send; p.send = function (type, more) { if (type === "pointermove") of(this.canvas).cause = now(); return send.call(this, type, more); };

  return globalThis.heroCheck = {
    log, ghosts,
    part(name) { part = name; add(null, { part: name, begins: true }); },
    /** What the script itself did to a screen. In sight, nobody did that. `why`: what makes that right. */
    did(id, what, why) { if (typed) return; const canvas = document.getElementById(id); if (!canvas || !hero.contains(canvas)) return; if (inView(canvas)) { add(canvas, why ? { by: what, why } : { ghost: `the script did ${what}, and nobody touched it` }); of(canvas).cause = now(); } },
    /** By part, for the report. */
    count() { const kinds = {}; for (const { ghost } of ghosts()) { const k = /did nothing/.test(ghost) ? "gesture that did nothing" : /wasn't to be seen/.test(ghost) ? "press not seen before it acted" : /wasn't there/.test(ghost) ? "target not there" : /the script did/.test(ghost) ? "moved by the script" : "changed by itself"; kinds[k] = (kinds[k] ?? 0) + 1; } return { seconds: Math.round(now() / 1000), gestures: log.filter((e) => e.gesture && !e.unseen).length, ghosts: ghosts().length, kinds }; },
  };
}
