// The tour: which step someone is on, the copy of the app that shows it (computer, TV or phone), and a ring round what to press next. The app is the real one, and it does all the moving: this only follows it.
const $ = (s, at = document) => at.querySelector(s), $$ = (s, at = document) => [...at.querySelectorAll(s)];
const small = matchMedia("(max-width: 800px)"), tour = $(".tour"), stage = $(".stage"), next = $("#next");
// A phone runs only the phone's app: a computer's is too small to use there, and each one takes memory.
const phone = small.matches, big = phone ? "phone" : "desktop";
// app: whose screen. go: the page it's sent to, by demo_go's names. ring: what to press there next. here: what's on show only
// while the app is at this step, so the tour follows someone who gets there by pressing the app itself. Both by the names the
// app gives things for screen readers, so they're found wherever it's drawn.
const STEPS = {
  browse: { app: big, go: "home", ring: "Sintel", here: "Continue watching" },
  choose: { app: big, go: "title:movie:45745", ring: "Watch now", here: "Watch now" },
  watch: { app: big, go: "play:0:movie|home|sintel:Sintel", here: "Pause" },
  live: { app: phone ? "phone" : "tv", go: "live" },
  anywhere: { app: "phone", go: "home" },
  connect: { app: big, go: "settings", ring: "Playlists & services" },
};
const NAMES = Object.keys(STEPS), apps = {};
let now = "";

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

/** Starts the app of `name` in its place. */
function start(name) {
  if (apps[name]) return;
  const frame = document.createElement("iframe");
  Object.assign(frame, { title: `jaskTV, running: ${name}`, allow: "autoplay; fullscreen", src: `/site/demo/index.html?layout=${name}&scale=${sizes()[name].scale}` });
  $(`[data-app=${name}]`).append(frame);
  apps[name] = { frame, ready: false, sent: performance.now() };
}
function send(name, go) { apps[name].sent = performance.now(); apps[name].frame.contentWindow.postMessage({ go }, location.origin); }

/** What the app has on show: everything it names for screen readers, with where it is in the app's own points. */
function shown(name) {
  const doc = apps[name].frame.contentDocument;
  return $$("[data-rune-a11y] *", doc).map((el) => ({ r: el.getBoundingClientRect(), called: el.getAttribute("aria-label") ?? el.textContent, press: el.matches("button, a, [role=button], [role=link], [role=tab]") }))
    .filter(({ r }) => r.width > 0 && r.height > 0);
}
/** Where to press what's called that: the largest, as a film is on its card and in a list. */
function find(all, called) {
  const named = all.filter((x) => x.called.includes(called)), over = (a, b) => { const x = b.x + b.width / 2, y = b.y + b.height / 2; return a.left <= x && x <= a.right && a.top <= y && y <= a.bottom; };
  const press = all.filter((x) => x.press && x.r.width * x.r.height < 250_000);
  const r = press.filter((p) => named.some((n) => n === p || over(p.r, n.r))).map((p) => p.r).sort((a, b) => b.width * b.height - a.width * a.height)[0];
  // A card's picture carries on with the film. The poster beside it opens its page, which is where the tour goes.
  return r && (press.find((p) => Math.abs(p.r.right - r.left) < 4 && Math.abs(p.r.top - r.top) < 4 && Math.abs(p.r.height - r.height) < 8)?.r ?? r);
}

/** Keeps up with the app: the step it's at, when someone presses their own way there, and the ring round what's next. */
function follow() {
  const { app } = STEPS[now], a = apps[app];
  let ring;
  // A page takes a moment to change and settle.
  if (a?.ready && !document.hidden && performance.now() - a.sent > 1100) {
    const all = shown(app);
    if (STEPS[now].here) {
      const at = ["watch", "choose", "browse"].find((step) => all.some((x) => x.called.includes(STEPS[step].here)));
      if (at && at !== now) mark(at);
    }
    if (STEPS[now].ring) ring = find(all, STEPS[now].ring);
  }
  let shape = $(".ring");
  if (!ring) return shape?.remove();
  if (!shape) { shape = document.createElement("div"); shape.className = "ring"; $(`[data-app=${app}]`).append(shape); }
  shape.style.cssText = `left:${ring.x}px;top:${ring.y}px;width:${ring.width}px;height:${ring.height}px`;
}

addEventListener("message", (e) => {
  const name = Object.keys(apps).find((n) => apps[n].frame.contentWindow === e.source);
  if (!name || e.origin !== location.origin || e.data?.jasktv !== "ready") return;
  apps[name].ready = true;
  if (STEPS[now].app === name) send(name, STEPS[now].go);
  // The next screen's app starts once this one has.
  setTimeout(ahead, 2000);
});
/** Has the app of the step after this one ready, where that's another. */
function ahead() { const { app } = STEPS[now], after = STEPS[NAMES[NAMES.indexOf(now) + 1]]?.app; if (after && apps[app]?.ready && !saving) start(after); }
// The app takes the keyboard as it opens and changes page: it's the page's until the app is pressed.
addEventListener("blur", () => setTimeout(() => {
  const app = Object.values(apps).find((a) => a.frame === document.activeElement);
  if (app && performance.now() - app.sent < 900) app.frame.blur();
}));

/** Shows which step someone is on. */
function mark(step) {
  now = step;
  for (const b of $$("[data-step]")) { const on = b.dataset.step === step; b.parentElement.classList.toggle("on", on); on ? b.setAttribute("aria-current", "step") : b.removeAttribute("aria-current"); }
  for (const a of $$("[data-app]")) a.classList.toggle("on", a.dataset.app === STEPS[step].app);
  tour.classList.toggle("end", step === NAMES.at(-1));
}
/** Takes the tour to a step. */
function show(step) {
  const was = STEPS[now].app, { app, go } = STEPS[step];
  // What was playing stops with its step.
  if (was !== app && apps[was]?.ready) send(was, "home");
  mark(step); $(".ring")?.remove(); start(app);
  if (apps[app].ready) { send(app, go); ahead(); }
}

// Someone saving data starts the app themselves: it's a big download.
const saving = !!navigator.connection?.saveData;
for (const b of $$("[data-step]")) b.onclick = () => show(b.dataset.step);
next.onclick = () => show(apps[big] ? NAMES[NAMES.indexOf(now) + 1] ?? now : now);
$(`[data-app=${big}]`).classList.toggle("asks", saving);
new ResizeObserver(fit).observe(stage);
mark(NAMES[0]); fit();
setInterval(follow, 300);
// The page first, then the app.
const idle = window.requestIdleCallback ?? ((f) => setTimeout(f, 300)), begin = () => idle(() => start(big));
if (!saving) { if (document.readyState === "complete") begin(); else addEventListener("load", begin); }
