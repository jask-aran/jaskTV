// Test-only: resolves "cloudflare:workers" to a stub and the source's imports to its .ts files, so src/ runs under
// plain Node (node:sqlite).
import { register } from "node:module";
register("data:text/javascript," + encodeURIComponent(`
export async function resolve(spec, ctx, next) {
  if (spec === "cloudflare:workers") return { url: "data:text/javascript,export class DurableObject { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }", shortCircuit: true };
  return next(/^[.][/][a-z-]+$/.test(spec) ? spec + ".ts" : spec, ctx);
}`));
globalThis.WebSocketRequestResponsePair = class { constructor(a, b) { this.a = a; this.b = b; } };
