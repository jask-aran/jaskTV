// The tour: which step someone is on, the copy of the app that shows it (computer, TV or phone), and a ring round what to press next.
const $ = (s, at = document) => at.querySelector(s), $$ = (s, at = document) => [...at.querySelectorAll(s)];
const SIZE = { desktop: [1200, 800], tv: [1067, 600], phone: [412, 860] };
const small = matchMedia("(max-width: 800px)"), tour = $(".tour"), stage = $(".stage"), next = $("#next");
// A phone runs only the phone's app: a computer's is too small to use there, and each one takes memory.
const phone = small.matches, big = phone ? "phone" : "desktop";
const at = (desktop, onPhone) => (phone ? onPhone : desktop);
// app: whose screen. go: the page it's sent to, by demo_go's names. tap: a place to press once it's there. ring: x, y, width and
// height of what leads to the next step, and what that is. All in the app's own points, which are the same on every screen.
const STEPS = {
  connect: { app: big, go: "settings", tap: at([330, 158], [200, 215]), ring: [at([22, 94, 198, 44], [20, 795, 56, 50]), "Go to Home"] },
  browse: { app: big, go: "home", ring: [at([246, 146, 318, 134], [16, 171, 328, 137]), "Open Sintel"] },
  choose: { app: big, go: "title:movie:45745", ring: [at([275, 593, 310, 48], [17, 548, 220, 48]), "Watch now"] },
  watch: { app: big, go: "play:0:movie|home|sintel:Sintel" },
  live: { app: phone ? "phone" : "tv", go: "live" },
  anywhere: { app: "phone", go: "home" },
};
const NAMES = Object.keys(STEPS), apps = {};
let now = "";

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
  Object.assign(frame, { title: `jaskTV, running: ${name}`, allow: "autoplay; fullscreen", src: `/site/demo/index.html?layout=${name}` });
  $(`[data-app=${name}]`).append(frame);
  apps[name] = { frame, ready: false, sent: 0 };
}
/** Sends the app on show to the step's page. */
function send() {
  const { app: name, go, tap } = STEPS[now], app = apps[name];
  if (!app?.ready) return;
  app.sent = performance.now();
  app.frame.contentWindow.postMessage({ go, tap }, location.origin);
}
addEventListener("message", (e) => {
  const name = Object.keys(apps).find((n) => apps[n].frame.contentWindow === e.source);
  if (!name || e.origin !== location.origin || e.data?.jasktv !== "ready") return;
  apps[name].ready = true;
  if (STEPS[now].app === name) send();
  // The still picture stays while the first posters come.
  setTimeout(() => {
    const { frame } = apps[name];
    if (document.activeElement === frame) frame.blur(); // it took the keyboard as it opened
    frame.classList.add("ready"); ring();
  }, 1500);
});

/** The ring goes once someone finds their own way round, and is back at the next step. */
function ring(on = true) {
  $(".ring")?.remove();
  const { app, ring: r } = STEPS[now];
  if (!on || !r || !apps[app]?.frame.classList.contains("ready")) return;
  const [[x, y, w, h], label] = r, b = document.createElement("button");
  b.className = "ring"; b.ariaLabel = label; b.style.cssText = `left:${x}px;top:${y}px;width:${w}px;height:${h}px`;
  b.onclick = forward;
  $(`[data-app=${app}]`).append(b);
}
// The app was pressed: the page loses the keyboard to it. It also takes it as it opens and changes page, and then it's handed back.
addEventListener("blur", () => setTimeout(() => {
  const app = Object.values(apps).find((a) => a.frame === document.activeElement);
  if (!app) return;
  if (!app.frame.classList.contains("ready") || performance.now() - app.sent < 900) app.frame.blur(); else ring(false);
}));

function show(step) {
  // What was playing stops with its step.
  const was = STEPS[now]?.app;
  if (now === "watch" && was !== STEPS[step].app) apps[was]?.frame.contentWindow.postMessage({ go: "home" }, location.origin);
  now = step;
  const i = NAMES.indexOf(step), { app } = STEPS[step];
  for (const b of $$("[data-step]")) { const on = b.dataset.step === step; b.parentElement.classList.toggle("on", on); on ? b.setAttribute("aria-current", "step") : b.removeAttribute("aria-current"); }
  for (const a of $$("[data-app]")) a.classList.toggle("on", a.dataset.app === app);
  tour.classList.toggle("end", i === NAMES.length - 1);
  if (started) { start(app); send(); const after = STEPS[NAMES[i + 1]]?.app; if (after && apps[app]?.ready) start(after); }
  ring(false);
  setTimeout(() => { if (now === step) ring(); }, 1000);
}
function forward() { const step = NAMES[NAMES.indexOf(now) + 1]; if (step) show(step); }

/** Each app as big as fits, a phone with some room round it. */
function fit() {
  const { width, height } = stage.getBoundingClientRect();
  for (const [name, [w, h]] of Object.entries(SIZE)) { const room = name === "phone" ? 24 : 0; $(`[data-app=${name}]`).style.setProperty("--scale", Math.min((width - room) / w, (height - room) / h)); }
}
let started = false;
for (const b of $$("[data-step]")) b.onclick = () => show(b.dataset.step);
next.onclick = forward;
new ResizeObserver(fit).observe(stage);
if (phone) $("[data-app=phone] img").src = "/site/shots/phone-connect.webp";
fit(); show("connect");
// The page first, then the app.
const idle = window.requestIdleCallback ?? ((f) => setTimeout(f, 300));
const begin = () => idle(() => { started = true; start(big); });
if (document.readyState === "complete") begin(); else addEventListener("load", begin);
