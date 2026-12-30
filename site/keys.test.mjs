import test from "node:test";
import assert from "node:assert/strict";
import { controlActivatesNatively, releaseForSwitch } from "./keys.js";

// A target whose `closest` understands the simple selectors keys.js uses.
const matches = (selector, tag, attrs) => selector.split(",").some((raw) => {
  const s = raw.trim();
  if (s === "a[href]") return tag === "a" && "href" in attrs;
  if (s === '[role="button"]') return attrs.role === "button";
  return s === tag;
});
const control = (tag, attrs = {}) => ({ closest: (selector) => matches(selector, tag, attrs) ? {} : null });

test("remote buttons, links and page buttons activate natively", () => {
  const controls = [["button", {}], ["a", { href: "#app" }], ["input", {}], ["textarea", {}], ["select", {}], ["summary", {}], ["div", { role: "button" }]];
  for (const [tag, attrs] of controls) {
    const target = control(tag, attrs);
    assert.equal(controlActivatesNatively(target, "Enter"), true, `${tag} Enter`);
    assert.equal(controlActivatesNatively(target, " "), true, `${tag} Space`);
    assert.equal(controlActivatesNatively(target, "ArrowDown"), false, `${tag} ArrowDown`);
  }
  assert.equal(controlActivatesNatively(control("button"), "Enter"), true, "#open is a button");
  assert.equal(controlActivatesNatively(control("a", { href: "/download" }), " "), true, "links answer Space");
  assert.equal(controlActivatesNatively(control("button", { class: "page" }), "Enter"), true, "a page button is still a button");
  assert.equal(controlActivatesNatively(control("a"), "Enter"), false, "a link without href has nothing to activate");
  assert.equal(controlActivatesNatively(control("div"), "Enter"), false);
  assert.equal(controlActivatesNatively({ closest: () => null }, "Enter"), false);
});

test("switching tiles or opening the Try the app releases the old screen", () => {
  const old = {}, next = {}, calls = [];
  assert.equal(releaseForSwitch(old, next, () => calls.push("old")), true);
  assert.deepEqual(calls, ["old"]);
  assert.equal(releaseForSwitch(old, old, () => calls.push("same")), false);
  assert.deepEqual(calls, ["old"]);
  assert.equal(releaseForSwitch(null, next, () => calls.push("none")), false);
  // Opening #app while a hero canvas is active routes through its release.
  assert.equal(releaseForSwitch(old, {}, () => calls.push("try")), true);
  assert.deepEqual(calls, ["old", "try"]);
});
