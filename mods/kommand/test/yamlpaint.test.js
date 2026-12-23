import { test } from "node:test";
import assert from "node:assert/strict";
import { codeHues } from "../logic/palette.js";
import { paint, wrap, marked } from "../logic/yamlpaint.js";

const kinds = (line, i = 0) => paint(line)[i].filter(([k, s]) => s.trim() && k !== "punct").map(([k, s]) => `${k}:${s.trim()}`);

test("keys, values and what they are", () => {
  assert.deepEqual(kinds("  replicas: 3"), ["key:replicas", "number:3"]);
  assert.deepEqual(kinds("paused: false # why"), ["key:paused", "bool:false", "comment:# why"]);
  assert.deepEqual(kinds("kind: Deployment"), ["key:kind", "type:Deployment"]);
  assert.deepEqual(kinds("- image: ghcr.io/x/web:1.4"), ["key:image", "text:ghcr.io/x/web:1.4"]);
  assert.deepEqual(kinds("url: https://x.io/a?b=c#d"), ["key:url", "text:https://x.io/a?b=c#d"]);
  assert.deepEqual(kinds("app.io/note: it's the user's value"), ["key:app.io/note", "text:it's the user's value"]);
  assert.deepEqual(kinds('f:metadata: {"a": 1, b: [x, true]}'), ["key:f:metadata", 'key:"a"', "number:1", "key:b", "text:x", "bool:true"]);
  assert.deepEqual(kinds("- --port=80"), ["text:--port=80"]);
  assert.deepEqual(kinds("- 10.0.0.1:80"), ["text:10.0.0.1:80"]);
  assert.deepEqual(kinds("password: <masked 12 characters>"), ["key:password", "mask:<masked 12 characters>"]);
});

test("JSON kept in a text is read too", () => {
  assert.deepEqual(kinds('a: |\n  {"k":"v","n":3,"l":[true]}', 1), ['key:"k"', 'text:"v"', 'key:"n"', "number:3", 'key:"l"', "bool:true"]);
});

test("a text under `|` or an open quote is not read as YAML, and ends where it ends", () => {
  const t = "a:\n  run: |\n    key: 1\n\n    # no\n  next: 2\nq: \"one\n  b: two\"\nz: 1\nl:\n- |\n  k: v\n- k: 1\n- s: |\n    x: 1\n  t: 2", at = (i) => kinds(t, i);
  assert.deepEqual(at(2), ["block:key: 1"]); assert.deepEqual(at(4), ["block:# no"]);
  assert.deepEqual(at(5), ["key:next", "number:2"]);
  assert.deepEqual(at(7), ['text:b: two"']); assert.deepEqual(at(8), ["key:z", "number:1"]);
  assert.deepEqual(at(11), ["block:k: v"]); assert.deepEqual(at(12), ["key:k", "number:1"]);
  assert.deepEqual(at(14), ["block:x: 1"]); assert.deepEqual(at(15), ["key:t", "number:2"]);
});

test("nothing is lost or added, whatever the text; wrapping and matches neither", () => {
  const bits = ["a", ": ", ":", "- ", "-", "'", '"', "#", " #", "{", "}", "[", ",", "|", ">", "&x", "*", "\\", "  ", "\n", "é", "3", "true", "\t"];
  let seed = 7;
  const next = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648;
  for (let n = 0; n < 3000; n++) {
    const text = Array.from({ length: 24 }, () => bits[Math.floor(next() * bits.length)]).join("");
    const lines = paint(text), join = (p) => p.map(([, s]) => s).join("");
    assert.equal(lines.map(join).join("\n"), text);
    for (const l of lines) { assert.equal(wrap(l, 5).map(join).join(""), join(l)); assert.equal(join(marked(l, 0, [[1, 3], [6, 9]], null)), join(l)); }
  }
  assert.deepEqual(marked([["key", "abc"], ["text", "def"]], 10, [[12, 14]], null), [["key", "ab"], ["key", "c", 1], ["text", "d", 1], ["text", "ef"]]);
});

test("a grey theme still gives code its colours", () => {
  const grey = Object.fromEntries([2, 3, 4, 5, 6].map((n) => [`ansi${n}`, "#9a9a9a"])), hues = Object.values(codeHues({ background: "#111111", ...grey }));
  assert.equal(new Set(hues).size, 5); assert.ok(!hues.includes("#9a9a9a"));
  assert.equal(codeHues({ background: "#111111", ...grey, ansi4: "#89b4fa" }).blue, "#89b4fa");
});
