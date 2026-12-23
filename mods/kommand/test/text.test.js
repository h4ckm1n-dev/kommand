import { test } from "node:test";
import assert from "node:assert/strict";
import { visible, stamp } from "../logic/text.js";
import { diffLines } from "../logic/ops.js";

test("visible: what can't be seen is named, emoji and French spaces stay", () => {
  assert.equal(visible("a\u202eb\u200b\x1b[0m\r"), "a⟨U+202E⟩b⟨U+200B⟩⟨U+001B⟩[0m⟨U+000D⟩");
  assert.equal(visible("é ⚠\ufe0f\t👩\u200d💻\n", true), "é ⚠\ufe0f\t👩\u200d💻\n");
  assert.equal(visible("a\u00a0: b"), "a\u00a0: b");
  assert.equal(visible("\u{e0101}"), "⟨U+E0101⟩");
  assert.equal(visible(null), "");
});

test("a diff's line can't read otherwise than what is applied", () => {
  assert.deepEqual(diffLines("+  run: a\u202e\u00a0b\u2028+x\n"), [{ text: "+  run: a⟨U+202E⟩⟨U+00A0⟩b⟨U+2028⟩+x", tone: "add" }]);
});

test("a date reads the same whatever the engine's locale", () => assert.equal(stamp(new Date(2026, 0, 5, 9, 7)), "2026-01-05 09:07"));
