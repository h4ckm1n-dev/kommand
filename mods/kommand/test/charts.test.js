// The shared charts: geometry and words with zero, one, missing and very large values; each drawing renders.
import { test, before } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { fmtInt, percent, shares, donutArcs, sharesText, gauge, gaugeText, sparkRuns, sparkText, timeScale, countdown } from "../logic/charts.js";

register("./stub-host.js", import.meta.url);
let charts, find;
before(async () => { charts = await import("../views/charts.js"); ({ find } = await import("./stub-host.js")); });

const NOW = 1_765_000_000_000, S = NOW / 1000, DAY = 86400;
const finite = (list) => list.flat(Infinity).every(Number.isFinite);

test("percent never hides what is missing or what is there", () => {
  assert.deepEqual([[0, 5000], [1, 5000], [4999, 5000], [5000, 5000], [98, 100], [1, 0], [null, 3]].map(([n, t]) => percent(n, t)),
    ["0%", "< 1%", "> 99%", "100%", "98%", "–", "–"]);
  assert.equal(fmtInt(1234567), "1,234,567");
});

test("shares: whole, in order, a small one still visible; nothing from nothing", () => {
  for (const none of [null, [], [{ n: 0 }], [{ n: NaN }, { n: -3 }, {}]]) assert.deepEqual(shares(none), []);
  assert.deepEqual(shares([{ n: 1 }]).map((p) => [p.from, p.to]), [[0, 1]]);
  const s = shares([{ n: 1, tone: "bad" }, { n: 0 }, { n: 4999, tone: "ok" }], 0.04);
  assert.deepEqual(s.map((p) => p.tone), ["bad", "ok"]);
  assert.ok(Math.abs(s[0].to - 0.04) < 1e-9 && s[1].from === s[0].to && s[1].to === 1);
  const huge = shares([{ n: 1e308 }, { n: 1e308 }]);
  assert.ok(Math.abs(huge[0].to - 0.5) < 1e-9);
  assert.equal(shares(Array.from({ length: 100 }, () => ({ n: 1 })), 0.04).at(-1).to, 1);
});

test("donut arcs stay on the ring, each step under half a turn", () => {
  for (const parts of [[{ n: 3 }], [{ n: 1 }, { n: 4999 }], [{ n: 1e300 }, { n: 2 }, { n: 5 }]]) {
    for (const a of donutArcs(parts, 72, 9)) {
      assert.ok(finite(a.d) && a.d.length >= 2);
      for (const [x, y] of a.d) assert.ok(Math.abs(Math.hypot(x - 36, y - 36) - a.r) < 1e-6);
      for (let i = 1; i < a.d.length; i++) assert.ok(Math.hypot(a.d[i][0] - a.d[i - 1][0], a.d[i][1] - a.d[i - 1][1]) < 2 * a.r);
    }
  }
  assert.equal(sharesText([{ n: 113, label: "healthy" }, { n: 0, label: "failing" }, { n: 2, label: "to watch" }], 115), "113 healthy, 2 to watch (115)");
  assert.equal(sharesText([]), "none");
});

test("gauge: against the limit, else the request; missing values stay missing", () => {
  assert.deepEqual(gauge({ used: 50, request: 25, limit: 100 }), { used: 0.5, request: 0.25, limit: 1, tone: "ok" });
  assert.deepEqual([79, 80, 90].map((used) => gauge({ used, limit: 100 }).tone), ["ok", "warn", "bad"]);
  assert.deepEqual(gauge({ used: 200, limit: 100 }), { used: 1, request: null, limit: 0.5, tone: "bad" });
  assert.equal(gauge({ used: 30, request: 10 }).tone, "ok", "over a request is allowed");
  assert.deepEqual(gauge({}), { used: null, request: null, limit: null, tone: null });
  assert.deepEqual(gauge({ used: 0 }), { used: null, request: null, limit: null, tone: "ok" });
  const mi = (v) => `${v} Mi`;
  assert.equal(gaugeText({ used: 120, limit: 200 }, mi), "120 Mi, 60% of the limit (200 Mi)");
  assert.equal(gaugeText({ used: 5, request: 10 }, mi), "5 Mi, 50% of the request (10 Mi), no limit");
  assert.equal(gaugeText({ used: 5 }, mi), "5 Mi, no request or limit");
  assert.equal(gaugeText({}), "usage unknown");
  assert.equal(gaugeText({ used: -5, limit: 10 }), "usage unknown");
});

test("sparkline: a gap where values are missing, a peak kept when there are more values than pixels", () => {
  assert.deepEqual(sparkRuns([], 90, 20), []);
  assert.deepEqual(sparkRuns([null, null], 90, 20), []);
  assert.deepEqual(sparkRuns([5], 90, 20), [[[45, 0]]]);
  assert.equal(sparkRuns([1, 2, null, 3, 4], 90, 20).length, 2);
  assert.ok(finite(sparkRuns([0, 0, 0], 90, 20)));
  const long = Array.from({ length: 100_000 }, (_, i) => (i === 54_321 ? 99 : 1));
  const [run] = sparkRuns(long, 90, 20);
  assert.equal(run.length, 90);
  assert.ok(run.some(([, y]) => y === 0));
  assert.equal(sparkText([12, 55, null, 40]), "from 12 to 40, maximum 55");
  assert.equal(sparkText(null), "no history");
});

test("time scale: old on the left, now on the right, labels that never touch", () => {
  const a = timeScale(3 * DAY, 400, NOW), at = [S - 3 * DAY, S - DAY, S - 3600, S - 60, S].map(a.x);
  assert.ok(at.every((x, i) => !i || x > at[i - 1]), "in order");
  assert.deepEqual(a.ticks.map((k) => k.label), ["1 wk", "1 d", "1 h", "10 min", "now"]);
  assert.deepEqual([a.ticks[0].x, a.ticks.at(-1).x], [0, 400]);
  assert.equal(a.x(S + 50), 400, "a clock ahead of ours is now");
  assert.equal(a.x(S - 4000 * DAY), 0, "older than the scale: its start");
  assert.equal(timeScale(4000 * DAY, 400, NOW).x(S - 4000 * DAY), 0);
  for (const w of [60, 200, 700]) for (const old of [0, null, 1e9]) {
    const named = timeScale(old, w, NOW).ticks.filter((k) => k.label).map((k) => k.x);
    assert.ok(named.every((x, i) => !i || x - named[i - 1] >= 40), `${w} ${old}`);
  }
});

test("sparkline: the last value is marked only when there is one", () => {
  assert.ok(find(charts.sparkline("s", [1, 2, 3]), "s-last"));
  assert.equal(find(charts.sparkline("s", [1, 2, NaN]), "s-last"), null);
});

test("countdown: days, hours, expired, unknown", () => {
  const c = (d) => countdown(S + d * DAY, { now: NOW });
  assert.deepEqual([60, 10, 1, -3].map((d) => [c(d).text, c(d).tone]), [["expires in 60 d", "ok"], ["expires in 10 d", "warn"], ["expires in 24 h", "bad"], ["expired 3 d ago", "bad"]]);
  assert.deepEqual([c(-3).left, c(4000).left], [0, 1]);
  assert.deepEqual(countdown(null), { left: null, tone: null, text: "expiry unknown" });
});

test("every chart draws with nothing, one, missing and huge values", () => {
  for (const v of [null, [], [{ n: 1 }], [{ n: 1, tone: "bad" }, { n: 1e300, color: "#fff" }]]) assert.doesNotThrow(() => charts.donut("d", v));
  for (const v of [{}, { used: 1 }, { used: 9, request: 1, limit: 2 }]) assert.doesNotThrow(() => charts.limitBar("l", v));
  for (const v of [null, [], [1], [1, null, 2, 3]]) assert.doesNotThrow(() => charts.sparkline("s", v));
  for (const v of [null, [], [{ n: 0 }], [{ n: 1, tone: "bad" }, { n: 1e300, tone: "ok" }]]) assert.doesNotThrow(() => charts.shareBar("o", v));
  for (const v of [null, 0, S + 1e12]) assert.doesNotThrow(() => charts.countdownBar("c", v));
});
