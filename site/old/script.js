// Runs the preview: one frame, three copies of the app (computer, TV, phone), and which one shows as the page scrolls.
const $ = (s, at = document) => at.querySelector(s), $$ = (s, at = document) => [...at.querySelectorAll(s)];
const APPS = { desktop: [1440, 900, 14], tv: [1067, 600, 6], phone: [412, 860, 44] };
const small = matchMedia("(max-width: 800px)"), still = matchMedia("(prefers-reduced-motion: reduce)");
// The app and its page in each scene. A phone runs the phone's app only: a computer's window is too small to use there, and
// each app takes memory.
const big = small.matches ? "phone" : "desktop";
const SCENES = { desktop: [big, "home"], sources: [big, "sources:movie:45745"], tv: ["tv", "live"], remote: ["tv", "home"], phone: ["phone", "home"] };
const REMOTE = ["ArrowDown", "ArrowRight", "ArrowRight", "ArrowDown", "ArrowRight", "ArrowRight", "ArrowRight", "ArrowUp", "ArrowLeft", "ArrowLeft", null, "ArrowLeft", "ArrowLeft"];
const stage = $(".stage"), device = $(".device"), captions = $(".captions");
const apps = {};

// The program is downloaded and compiled once, here, for all of them (demo/index.html asks for it). Asked again past the
// cache when that fails: a private window's cache can be too small to hold it.
let program;
window.jasktvProgram = () => (program ??= (async () => {
  const get = (cache) => WebAssembly.compileStreaming(fetch("/site/app/app_bg.wasm", { cache }));
  return get("default").catch(() => get("no-store"));
})());
let scene = "";

/** Starts the app of `name` in its place; its picture stays until it has drawn. */
function start(name) {
  if (apps[name]) return apps[name];
  if ((small.matches && name !== "phone") || navigator.connection?.saveData) return null;
  const frame = document.createElement("iframe");
  frame.tabIndex = -1;
  frame.title = `jaskTV preview, ${name}`;
  frame.src = `/site/demo/old.html?layout=${name}&start=${first(name)}`;
  $(`[data-app=${name}]`).append(frame);
  return (apps[name] = { frame, ready: false, first: first(name), page: first(name) });
}
const first = (name) => Object.values(SCENES).find((s) => s[0] === name)[1];

/** Sends an app to a page. */
function go(name, page) {
  const app = start(name);
  if (!app || app.page === page) return;
  app.page = page;
  if (app.ready) send(app);
}
const send = (app) => app.frame.contentWindow.postMessage({ go: app.page, keys: scene === "remote" && !still.matches ? REMOTE : null }, location.origin);
addEventListener("message", (e) => {
  const app = Object.values(apps).find((a) => a.frame.contentWindow === e.source);
  if (!app || e.origin !== location.origin) return;
  if (e.data?.jasktv !== "ready") return;
  app.ready = true;
  // The still picture stays while the first posters come.
  setTimeout(() => app.frame.classList.add("ready"), 2000);
  if (app.page !== app.first) send(app);
  // It takes the keyboard as it opens, as an app does: it's the page's until the app is clicked.
  for (const ms of [0, 400, 1500]) setTimeout(() => { if (!device.classList.contains("in-use") && document.activeElement === app.frame) app.frame.blur(); }, ms);
});

// The app takes the mouse, the wheel and the keys only once it's clicked, and gives them back when the pointer leaves or
// something else is pressed: until then the wheel scrolls this page.
function use(on) {
  const app = apps[SCENES[scene][0]];
  device.classList.toggle("in-use", on && !!app?.ready);
  if (on && app?.ready) { app.page = ""; app.frame.contentWindow.postMessage({}, location.origin); app.frame.focus(); } else if (document.activeElement?.tagName === "IFRAME") document.activeElement.blur();
}
device.addEventListener("click", () => use(true));
device.addEventListener("pointerleave", (e) => { if (e.pointerType === "mouse") use(false); });
addEventListener("pointerdown", (e) => { if (!device.contains(e.target)) use(false); });

/** The frame as big as fits under the captions, in the shape of the scene's app. */
function fit() {
  const [w, h, r] = APPS[SCENES[scene][0]], box = stage.getBoundingClientRect(), pad = small.matches ? 40 : 48;
  const wide = box.width - pad, tall = box.height - captions.offsetHeight - 26 - 56;
  const scale = Math.min(wide / w, tall / h, 1.15);
  device.style.cssText = `--w:${w * scale}px;--h:${h * scale}px;--r:${r * Math.min(1, scale * 1.1)}px`;
  for (const [name, [aw, ah]] of Object.entries(APPS)) $(`[data-app=${name}]`).style.setProperty("--scale", Math.min((box.width - pad) / aw, tall / ah, 1.15));
}

function show(next) {
  if (next === scene) return;
  if (scene) use(false);
  scene = next;
  const [name, page] = SCENES[scene];
  document.body.dataset.scene = scene;
  if (name === "tv") $("[data-app=tv] img").src = `/site/old/shots/${scene}.webp`;
  $('meta[name="theme-color"]').content = getComputedStyle(document.body).getPropertyValue("--wall").trim();
  for (const c of $$("[data-for]")) c.classList.toggle("on", c.dataset.for === scene);
  for (const a of $$("[data-app]")) a.classList.toggle("on", a.dataset.app === name);
  fit();
  if (started) go(name, page);
}

// A scene is the step at the middle of the window. After the show the room is in daylight again.
const steps = $$(".step"), works = $(".works");
function look() {
  const middle = innerHeight / 2;
  const at = steps.findLast((s) => s.getBoundingClientRect().top < middle) ?? steps[0];
  show(at.dataset.step);
  document.body.dataset.scene = works.getBoundingClientRect().top < middle ? "desktop" : scene;
}
let asked = false, started = false;
addEventListener("scroll", () => { if (!asked) { asked = true; requestAnimationFrame(() => { asked = false; look(); }); } }, { passive: true });
addEventListener("resize", () => { if (scene) fit(); });
look();
document.fonts.ready.then(fit);
// The page first, then the first app; each of the others while the one before it shows.
const idle = window.requestIdleCallback ?? ((f) => setTimeout(f, 300));
addEventListener("load", () => idle(() => { started = true; go(...SCENES[scene]); }));
new IntersectionObserver((seen) => { if (seen.some((x) => x.isIntersecting)) start("tv"); }).observe($("[data-step=sources]"));
new IntersectionObserver((seen) => { if (seen.some((x) => x.isIntersecting)) start("phone"); }).observe($("[data-step=remote]"));
