import test from "node:test";
import assert from "node:assert/strict";
import { sortThemes, matching, inMode, half } from "../logic/themes.js";

const T = [{ name: "Theme 10", dark: true }, { name: "theme 9", dark: false }, { name: "Nord", dark: true }];

test("themes: numbers in order, whatever the case", () => {
  assert.deepEqual(sortThemes(T).map((t) => t.name), ["Nord", "theme 9", "Theme 10"]);
});

test("themes: search and the dark / light split", () => {
  assert.equal(matching(T, " THEME ").length, 2);
  assert.equal(matching(T, "").length, 3);
  assert.deepEqual(inMode(matching(T, "theme"), "light").map((t) => t.name), ["theme 9"]);
  assert.equal(half(T[0]), "dark");
});
