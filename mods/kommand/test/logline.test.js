// Inside a log line (logic/logline.js).
import { test } from "node:test";
import assert from "node:assert/strict";
import { tokens, fields, pieces } from "../logic/logline.js";

const kinds = (t) => tokens(t).map((x) => [x.kind, t.slice(x.at, x.end)]);

test("what an operator looks for stands out", () => {
  assert.deepEqual(kinds('10.1.2.3 - "GET /pay HTTP/1.1" 502 12ms'), [["ip", "10.1.2.3"], ["method", "GET"], ["bad", "502"], ["dur", "12ms"]]);
  assert.deepEqual(kinds('level=error status=404 url=https://a.b/c?d=1 err="no route"'), [["key", "level"], ["key", "status"], ["warn", "404"], ["key", "url"], ["url", "https://a.b/c?d=1"], ["key", "err"], ["str", '"no route"']]);
  assert.deepEqual(kinds('{"status":200,"id":"x"}'), [["key", '"status"'], ["ok", "200"], ["key", '"id"'], ["str", '"x"']]);
  assert.deepEqual(kinds("listening on 500 ports, 404 of them open"), [], "a number alone is no status");
  for (const t of ["", '"'.repeat(5000), "=".repeat(5000), "\\".repeat(5000)]) assert.ok(Array.isArray(tokens(t)));
});

test("a line's fields: JSON, key=value, or its bare values", () => {
  assert.deepEqual(fields('{"a":{"b":1},"c":"x","d":[1,2],"e":null}'), [{ k: "a.b", v: "1" }, { k: "c", v: "x" }, { k: "d", v: "[1,2]" }, { k: "e", v: "null" }]);
  assert.deepEqual(fields('t=1 msg="a \\"b\\" c"'), [{ k: "t", v: "1" }, { k: "msg", v: 'a "b" c' }]);
  assert.deepEqual(fields('10.1.2.3 "GET / HTTP/1.1" 502'), [{ k: null, v: "10.1.2.3" }, { k: "http", v: "502" }]);
  assert.deepEqual(fields('{"cut": '), []);
});

test("pieces: every character once; the application's colours win, a match stands out", () => {
  const t = "ab status=500 cd", p = pieces(t, 0, t.length, tokens(t), [[0, 2, 1]], [[14, 16]]);
  assert.equal(p.map((x) => x.text).join(""), t);
  assert.deepEqual(p.filter((x) => x.style !== null || x.on || x.kind).map((x) => [x.text, x.style, x.kind, x.on]), [["ab", 1, null, false], ["status", null, "key", false], ["500", null, "bad", false], ["cd", null, null, true]]);
  assert.equal(pieces(t, 3, 9, tokens(t)).map((x) => x.text).join(""), "status");
  assert.deepEqual(pieces("", 0, 0, []), []);
});
