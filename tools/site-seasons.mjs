// The seasons the website's Live TV shows (site/demo/seasons.json), as this PC's own server has them: public league news, the
// same for everyone. Their tables are asked for again by the visitor's browser (site/demo/data.js). Run it before a deploy
// (tools/site.sh does), with the server running; without it the ones there stay.
import { readFileSync, writeFileSync } from "node:fs";
const secret = JSON.parse(readFileSync("/mnt/c/Users/jaska/jaskTV-build/core/jasktv-core-state.json", "utf8")).access_secret;
const all = {}, wait = (ms) => new Promise((r) => setTimeout(r, ms));
async function season(sport, back) {
  // The server answers with what it has, and goes on collecting the rest.
  for (let i = 0; ; i++) {
    const r = await fetch(`http://127.0.0.1:7000/api/live/season?sport=${sport}&back=${back}`, { headers: { Authorization: `Bearer ${secret}` }, signal: AbortSignal.timeout(20_000) });
    if (!r.ok) throw new Error(`${sport} ${back}: ${r.status}`);
    const { partial, ...it } = await r.json();
    if (!partial || i === 12) { if (partial) console.error(`${sport} ${back}: something is still missing from it`); return it; }
    await wait(4000);
  }
}
await Promise.all(["nba", "f1", "motogp", "indycar", "epl", "ucl", "ufc", "nfl"].flatMap((sport) => [0, 1].map(async (back) => { all[`${sport}:${back}`] = await season(sport, back); })));
writeFileSync(new URL("../site/demo/seasons.json", import.meta.url), JSON.stringify(Object.fromEntries(Object.entries(all).sort()),
  // Photos of players and races are kept by the server for its own people: the website doesn't put them out again. A race
  // still has its circuit's shape, which is free to use.
  (_, v) => (typeof v === "string" && v.startsWith("/img/web/") ? null : v)));
