// The tour: which step someone is on, the copy of the app that shows it (computer, TV or phone), and a ring round what to press next.
const $ = (s, at = document) => at.querySelector(s), $$ = (s, at = document) => [...at.querySelectorAll(s)];
const small = matchMedia("(max-width: 800px)"), tour = $(".tour"), stage = $(".stage"), next = $("#next");
// A phone runs only the phone's app: a computer's is too small to use there, and each one takes memory.
const phone = small.matches, big = phone ? "phone" : "desktop";
// app: whose screen. go: the page it's sent to, by demo_go's names. press: what's pressed there first (and where that is, should it not be found). ring: what leads to the
// next step. Both by the name the app gives it for screen readers, so they're found wherever it's drawn.
const STEPS = {
  browse: { app: big, go: "home", ring: "Sintel" },
  choose: { app: big, go: "title:movie:45745", ring: "Watch now" },
  watch: { app: big, go: "play:0:movie|home|sintel:Sintel" },
  live: { app: phone ? "phone" : "tv", go: "live" },
  anywhere: { app: "phone", go: "home" },
  connect: { app: big, go: "settings", press: "Playlists & services", at: phone ? [200, 215] : [330, 158] },
};
const NAMES = Object.keys(STEPS), apps = {};
let now = "", turn = 0;

/** How big each app is in its own points, and how much bigger it's shown. A computer's window takes the room there is, as a
    real one does; the TV and the phone keep their shape. */
function sizes() {
  const { width, height } = stage.getBoundingClientRect(), pad = phone ? 22 : Math.min(56, width * 0.045), w = width - 2 * pad, h = height - 2 * pad;
  const fixed = (aw, ah) => ({ aw, ah, scale: Math.min(w / aw, h / ah) });
  const wide = Math.min(w, h * 1.75), k = Math.min(1.4, Math.max(0.5, Math.min(wide / 1240, h / 780)));
  return { desktop: { aw: Math.round(wide / k), ah: Math.round(h / k), scale: k }, tv: fixed(1067, 600),
    // On a phone it's as wide as there is room for, and as tall as that leaves.
    phone: phone ? { aw: 412, ah: Math.round(Math.min(860, h * 412 / w)), scale: w / 412 } : fixed(412, 860) };
}
function fit() {
  for (const [name, { aw, ah, scale }] of Object.entries(sizes())) {
    $(`[data-app=${name}]`).style.cssText = `--aw:${aw}px;--ah:${ah}px;--scale:${scale}`;
    const view = apps[name]?.frame.contentWindow;
    if (view && view.jasktvScale !== scale) { view.jasktvScale = scale; view.dispatchEvent(new Event("resize")); }
  }
}

// The program is downloaded and compiled once, here, for all of them (demo/index.html asks for it). Asked again past the
// cache when that fails: a private window's cache can be too small to hold it.
let program;
window.jasktvProgram = () => (program ??= (async () => {
  const get = (cache) => WebAssembly.compileStreaming(fetch("/site/app/app_bg.wasm", { cache }));
  return get("default").catch(() => get("no-store"));
})());

/** Starts the app of `name` in its place; its picture stays until it has drawn. */
function start(name) {
  if (apps[name] || navigator.connection?.saveData) return;
  const frame = document.createElement("iframe");
  Object.assign(frame, { title: `jaskTV, running: ${name}`, allow: "autoplay; fullscreen", src: `/site/demo/index.html?layout=${name}&scale=${sizes()[name].scale}` });
  $(`[data-app=${name}]`).append(frame);
  apps[name] = { frame, ready: false, sent: 0 };
}
const tell = (name, what) => { apps[name].sent = performance.now(); apps[name].frame.contentWindow.postMessage(what, location.origin); };

/** Where the app has something of that name to press, in its own points: the largest, as a film is on its card and in a list. */
function find(name, called) {
  const doc = apps[name].frame.contentDocument, view = apps[name].frame.contentWindow;
  const all = $$("[data-rune-a11y] *", doc).map((el) => ({ el, r: el.getBoundingClientRect() })).filter(({ r }) => r.width > 0 && r.height > 0);
  const named = all.filter(({ el }) => (el.getAttribute("aria-label") ?? el.textContent).includes(called));
  const over = (a, b) => { const x = b.x + b.width / 2, y = b.y + b.height / 2; return a.left <= x && x <= a.right && a.top <= y && y <= a.bottom; };
  const most = view.innerWidth * view.innerHeight * 0.4;
  const press = all.filter(({ el, r }) => el.matches("button, a, [role=button], [role=link], [role=tab]") && r.width * r.height < most).map(({ el, r }) => ({ el, r }));
  const r = press.filter((p) => named.some((n) => n.el === p.el || over(p.r, n.r))).map((p) => p.r).sort((a, b) => b.width * b.height - a.width * a.height)[0];
  // A card is two things to press, its poster and the picture beside it: the ring goes round both.
  const left = r && press.find((p) => Math.abs(p.r.right - r.left) < 4 && Math.abs(p.r.top - r.top) < 4 && Math.abs(p.r.height - r.height) < 8)?.r;
  return left ? new DOMRect(left.x, r.y, r.right - left.x, r.height) : r;
}

/** Shows the step in its app: its page, what's pressed there, and then the ring, which follows what it's round. */
async function play(name, { go, press, at, ring }) {
  const mine = ++turn, wait = (ms) => new Promise((r) => setTimeout(r, ms)), over = () => mine !== turn;
  tell(name, { go });
  for (let left = 10; press && left; left--) {
    await wait(250); if (over()) return;
    const r = find(name, press);
    if (r || left === 1) { tell(name, { tap: r ? [r.x + r.width / 2, r.y + r.height / 2] : at }); break; }
  }
  if (!ring) return;
  // A page's things settle into place as it opens.
  await wait(700);
  let shown = null;
  while (!over()) {
    const r = find(name, ring);
    if (r && !shown) { shown = Object.assign(document.createElement("button"), { className: "ring", ariaLabel: ring, onclick: forward }); $(`[data-app=${name}]`).append(shown); }
    if (shown) { shown.hidden = !r; if (r) shown.style.cssText = `left:${r.x}px;top:${r.y}px;width:${r.width}px;height:${r.height}px`; }
    await wait(300);
  }
}
/** The ring goes once someone finds their own way round, and is back at the next step. */
function stop() { turn++; $(".ring")?.remove(); }

addEventListener("message", (e) => {
  const name = Object.keys(apps).find((n) => apps[n].frame.contentWindow === e.source);
  if (!name || e.origin !== location.origin || e.data?.jasktv !== "ready") return;
  const { frame } = apps[name];
  apps[name].ready = true;
  if (STEPS[now].app === name) play(name, STEPS[now]);
  // The still picture stays while the first posters come.
  setTimeout(() => {
    if (document.activeElement === frame) frame.blur(); // it took the keyboard as it opened
    frame.classList.add("ready");
    const after = STEPS[NAMES[NAMES.indexOf(now) + 1]]?.app; if (after) start(after);
  }, 1500);
});
// The app was pressed: the page loses the keyboard to it. It also takes it as it opens and changes page, and then it's handed back.
addEventListener("blur", () => setTimeout(() => {
  const app = Object.values(apps).find((a) => a.frame === document.activeElement);
  if (!app) return;
  if (!app.frame.classList.contains("ready") || performance.now() - app.sent < 900) app.frame.blur(); else stop();
}));

function show(step) {
  // What was playing stops with its step.
  const was = STEPS[now]?.app, i = NAMES.indexOf(step), { app } = STEPS[step];
  if (now === "watch" && was !== app && apps[was]?.ready) tell(was, { go: "home" });
  now = step;
  for (const b of $$("[data-step]")) { const on = b.dataset.step === step; b.parentElement.classList.toggle("on", on); on ? b.setAttribute("aria-current", "step") : b.removeAttribute("aria-current"); }
  for (const a of $$("[data-app]")) a.classList.toggle("on", a.dataset.app === app);
  tour.classList.toggle("end", i === NAMES.length - 1);
  stop();
  if (!started) return;
  start(app);
  if (apps[app]?.ready) { play(app, STEPS[step]); const after = STEPS[NAMES[i + 1]]?.app; if (after) start(after); }
}
function forward() { const step = NAMES[NAMES.indexOf(now) + 1]; if (step) show(step); }

let started = false;
for (const b of $$("[data-step]")) b.onclick = () => show(b.dataset.step);
next.onclick = forward;
new ResizeObserver(fit).observe(stage);
fit(); show("browse");
// The page first, then the app.
const idle = window.requestIdleCallback ?? ((f) => setTimeout(f, 300));
const begin = () => idle(() => { started = true; start(big); });
if (document.readyState === "complete") begin(); else addEventListener("load", begin);
