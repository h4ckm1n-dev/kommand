import { test } from "node:test";
import assert from "node:assert/strict";
import { paletteOf } from "../logic/palette.js";
import { contrast } from "../logic/contrast.js";

const MIN_CONTRAST = 4.5; // WCAG AA

const MOCHA = { background: "#1e1e2e", accent: "#cba6f7", ansi1: "#f38ba8", ansi2: "#a6e3a1", ansi3: "#f9e2af" };
const LATTE = { background: "#eff1f5", accent: "#8839ef", ansi1: "#d20f39", ansi2: "#40a02b", ansi3: "#df8e1d" };
const GREY = { background: "#101010", accent: "#aaaaaa", ansi1: "#777777", ansi2: "#888888", ansi3: "#999999" };
const SWAPPED = { ...MOCHA, ansi1: "#a6e3a1", ansi2: "#f38ba8" };

test("Mocha keeps its own colours", () => {
  const p = paletteOf(MOCHA);
  assert.deepEqual([p.RED, p.GREEN, p.YELLOW, p.MAUVE], [MOCHA.ansi1, MOCHA.ansi2, MOCHA.ansi3, MOCHA.accent]);
});

test("on every theme, accents read as text and as a fill", () => {
  for (const t of [MOCHA, LATTE, GREY, SWAPPED]) {
    const { INK, ...accents } = paletteOf(t);
    for (const [name, c] of Object.entries(accents)) {
      assert.ok(contrast(c, t.background) >= MIN_CONTRAST, `${name} ${c} on ${t.background}`);
      assert.ok(contrast(INK, c) >= MIN_CONTRAST, `ink on ${name} ${c}`);
    }
  }
});

test("a state keeps its meaning when the theme's red is not red", () => {
  for (const t of [GREY, SWAPPED]) {
    const p = paletteOf(t);
    assert.equal(p.RED, "#f38ba8");
    assert.equal(p.GREEN, "#a6e3a1");
  }
});
