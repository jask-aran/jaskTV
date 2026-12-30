// The first page of the three devices at the top of the website, as pictures (site/devices/first-*.webp), which stand in their
// screens while the app downloads. The app itself draws them: run it after each build of the app for the site (tools/site.sh
// does before a deploy, where they're older). It uses this computer's Chrome or Chromium, hidden, and closes only that.
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

const site = fileURLToPath(new URL("../site/", import.meta.url)), sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const TYPES = { html: "text/html", js: "text/javascript", css: "text/css", wasm: "application/wasm", webp: "image/webp", svg: "image/svg+xml", png: "image/png", woff2: "font/woff2", json: "application/json" };
const server = createServer(async (q, r) => {
  const path = new URL(q.url, "http://x").pathname;
  try { const file = await readFile(site + (path === "/" ? "index.html" : path.replace(/^\/site\//, "").replaceAll("..", ""))); r.writeHead(200, { "Content-Type": TYPES[/\w+$/.exec(path)?.[0]] ?? "text/html" }).end(file); } catch { r.writeHead(404).end(); }
}).listen(0, "127.0.0.1");
await new Promise((r) => server.once("listening", r));

const port = 9500 + Math.floor(Math.random() * 90);
const windows = "/mnt/c/Program Files/Google/Chrome/Application/chrome.exe", there = existsSync(windows);
const chrome = spawn(there ? windows : "chromium", ["--headless=new", `--remote-debugging-port=${port}`, `--user-data-dir=${there ? "C:\\Users\\jaska\\AppData\\Local\\Temp\\" : "/tmp/"}jasktv-check-${port}`, "--mute-audio", "--no-first-run", "about:blank"], { stdio: "ignore", ...(there && { cwd: "/mnt/c" }) });
let send;
try {
  let page; for (let i = 0; i < 60 && !page; i++) { await sleep(150); page = (await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json()).catch(() => [])).find((x) => x.type === "page"); }
  const ws = new WebSocket(page.webSocketDebuggerUrl), asked = new Map(); let n = 0; await new Promise((r) => (ws.onopen = r));
  ws.onmessage = ({ data }) => { const d = JSON.parse(data); asked.get(d.id)?.(d.result ?? d.error); };
  send = (method, params = {}) => new Promise((r) => { asked.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  const ev = async (e) => (await send("Runtime.evaluate", { expression: e, returnByValue: true, awaitPromise: true })).result?.value;
  await send("Page.enable"); await send("Emulation.setDeviceMetricsOverride", { width: 3400, height: 1700, deviceScaleFactor: 1, mobile: false });
  // Nothing's pressed for someone who'd rather things kept still, so each stays on its first page.
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await send("Page.navigate", { url: `http://127.0.0.1:${server.address().port}/` });
  for (let i = 0; i < 100 && !(await ev(`document.querySelectorAll(".hero .screen.open").length === 3`)); i++) await sleep(150);
  // By the app itself, and not the last pictures it stands behind.
  for (let i = 0; i < 100 && !(await ev(`document.querySelectorAll(".hero .screen.drawn.settled").length === 3`)); i++) await sleep(150);
  if (!(await ev(`document.querySelectorAll(".hero .screen.drawn.settled").length === 3`))) throw new Error("the app drew no first page");
  await sleep(3000);
  for (const device of ["desktop", "tv", "phone"]) {
    // The whole screen by itself, with nothing of the page over it.
    const box = JSON.parse(await ev(`(() => { const c = document.querySelector("#hero-${device}"), s = c.parentElement; document.querySelector("#only")?.remove(); document.head.insertAdjacentHTML("beforeend", '<style id="only">.lights, .cursor, .finger, .phone .bar, .phone::before, .phone::after, .say, .pad { display: none !important; } #' + c.closest("section, .hero").id + ' .tile { overflow: visible !important; } .screen:has(#hero-${device}) { position: fixed !important; inset: 20px auto auto 20px !important; z-index: 99; border-radius: 0 !important; }</style>'); for (let e = s.parentElement; e; e = e.parentElement) { e.style.overflow = "visible"; e.style.zIndex = e === s.closest(".tile") ? 9 : ""; } const r = c.getBoundingClientRect(); return JSON.stringify({ x: r.x, y: r.y, width: r.width, height: r.height }); })()`));
    await sleep(900);
    const shot = () => send("Page.captureScreenshot", { format: "webp", quality: 80, clip: { ...box, scale: 1 }, captureBeyondViewport: true });
    // A page of posters is far bigger than this: a black one hasn't been drawn yet, and never goes on the site.
    let { data } = await shot(); for (let i = 0; i < 12 && data.length < 14000; i++) { await sleep(1500); ({ data } = await shot()); }
    if (data.length < 14000) { console.error(`${device}: nothing was drawn, so its old picture stays`); process.exitCode = 1; continue; }
    await writeFile(`${site}devices/first-${device}.webp`, Buffer.from(data, "base64"));
    console.log(device, Math.round(box.width), "x", Math.round(box.height), Math.round(data.length * 0.75 / 1024) + " KB");
  }
} finally { await Promise.race([send?.("Browser.close"), sleep(1500)]); chrome.kill(); server.close(); process.exit(process.exitCode); }
