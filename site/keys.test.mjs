import test from "node:test";
import assert from "node:assert/strict";
import { controlActivatesNatively, releaseForSwitch } from "./keys.js";

const inSelector = (selector) => ({ closest: (s) => s.includes(selector) ? {} : null });

test("remote buttons and Give it back answer Enter and Space", () => {
  for (const selector of ["pad button", "yours", "who"]) {
    assert.equal(controlActivatesNatively(inSelector(selector), "Enter"), true, selector);
    assert.equal(controlActivatesNatively(inSelector(selector), " "), true, selector);
    assert.equal(controlActivatesNatively(inSelector(selector), "ArrowDown"), false, selector);
  }
  assert.equal(controlActivatesNatively({ closest: () => null }, "Enter"), false);
});

test("switching tiles releases the old screen through its own handler", () => {
  const old = {}, next = {}, calls = [];
  assert.equal(releaseForSwitch(old, next, () => calls.push("old")), true);
  assert.deepEqual(calls, ["old"]);
  assert.equal(releaseForSwitch(old, old, () => calls.push("same")), false);
  assert.deepEqual(calls, ["old"]);
  assert.equal(releaseForSwitch(null, next, () => calls.push("none")), false);
});
