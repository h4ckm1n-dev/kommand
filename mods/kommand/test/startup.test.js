// Opening on Resources (logic/startup.js): a fresh app home gets a space, the Resources tab, and loses the
// shell tab herdr put in that space; an app home with spaces just shows Resources; a space is made only
// after EMPTY_TICKS empty checks in a row with the layout ready; nothing while the layout loads or is
// unavailable, nothing after the give-up delay. And the driver, openAtStart, runs once however often called.
import { test } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { START, GIVE_UP_MS, EMPTY_TICKS, step } from "../logic/startup.js";

register("./stub-host.js", import.meta.url);

const world = (over = {}) => ({ layout: "ready", spaces: [], panes: [], elapsed: 0, ...over });
const space = (tabs) => ({ id: "sp1", active: true, tabs: tabs.map((id) => ({ id })) });

test("waits while this machine's layout loads", () => {
  const r = step(START, world({ layout: "loading" }));
  assert.deepEqual(r.state, START);
  assert.deepEqual(r.runs, []);
  assert.equal(r.show, false);
});

test("an unavailable layout (no core yet) waits, touching nothing", () => {
  const r = step(START, world({ layout: "unavailable" }));
  assert.equal(r.state.phase, "wait");
  assert.deepEqual(r.runs, []);
  assert.equal(r.show, false);
});

/** Steps from START with the same world until something runs or shows; answers the steps taken. */
function settle(w, max = 20) {
  let s = START;
  for (let i = 1; i <= max; i++) {
    const r = step(s, w);
    if (r.runs.length || r.show) return { i, r };
    s = r.state;
  }
  return { i: max, r: null };
}

test("no space is made before EMPTY_TICKS empty checks in a row", () => {
  assert.ok(EMPTY_TICKS >= 2);
  const { i, r } = settle(world());
  assert.equal(i, EMPTY_TICKS);
  assert.deepEqual(r.runs, [["space.new", { name: "Kommand" }]]);
});

test("restored spaces arriving after the layout is ready: shown, no second space", () => {
  let s = START;
  for (let i = 1; i < EMPTY_TICKS; i++) s = step(s, world()).state; // empty, but not long enough
  const r = step(s, world({ spaces: [space(["tb9"])] }));
  assert.deepEqual(r.runs, []);
  assert.equal(r.show, true);
  assert.equal(r.state.phase, "done");
});

test("a layout that drops back to loading starts the empty count again", () => {
  let s = START;
  for (let i = 1; i < EMPTY_TICKS; i++) s = step(s, world()).state;
  s = step(s, world({ layout: "loading" })).state;
  for (let i = 1; i < EMPTY_TICKS; i++) {
    const r = step(s, world());
    assert.deepEqual(r.runs, []);
    s = r.state;
  }
  assert.deepEqual(step(s, world()).runs, [["space.new", { name: "Kommand" }]]);
});

test("spaces already there: shows Resources once, makes and closes nothing", () => {
  const r = step(START, world({ spaces: [space(["tb1"])] }));
  assert.equal(r.show, true);
  assert.deepEqual(r.runs, []);
  assert.equal(r.state.phase, "done");
  assert.equal(step(r.state, world()).show, false);
});

test("fresh app home: space, then Resources, then the shell tab closed", () => {
  let { r } = settle(world());
  assert.deepEqual(r.runs, [["space.new", { name: "Kommand" }]]);
  assert.equal(r.show, false);

  // the space isn't there yet: no second space
  r = step(r.state, world());
  assert.deepEqual(r.runs, []);

  r = step(r.state, world({ spaces: [space(["tb1"])], panes: [{ pane: "p1", tab: "tb1", terminal: "t1" }] }));
  assert.equal(r.show, true);
  assert.deepEqual(r.runs, []);

  // the Resources tab isn't there yet: the shell stays (closing it would close the space)
  const shellOnly = world({ spaces: [space(["tb1"])], panes: [{ pane: "p1", tab: "tb1", terminal: "t1" }] });
  r = step(r.state, shellOnly);
  assert.deepEqual(r.runs, []);
  assert.equal(r.show, false);

  r = step(r.state, world({
    spaces: [space(["tb1", "tb2"])],
    panes: [{ pane: "p1", tab: "tb1", terminal: "t1" }, { pane: "p2", tab: "tb2", terminal: null, mod: "kommand" }],
  }));
  assert.deepEqual(r.runs, [["tab.close", { id: "tb1", confirmed: true }]]);
  assert.equal(r.state.phase, "done");
});

test("gives up after the delay, whatever the phase", () => {
  for (const phase of ["wait", "space", "tidy"]) {
    const r = step({ phase, shellTabs: ["tb1"] }, world({ elapsed: GIVE_UP_MS + 1, layout: "loading" }));
    assert.equal(r.state.phase, "done");
    assert.deepEqual(r.runs, []);
    assert.equal(r.show, false);
  }
});

test("openAtStart: one driver however many inits; space.new and tab.close issued once", async () => {
  const { host, resetHost } = await import("./stub-host.js");
  resetHost();
  const res = await import(`../views/resources.js?once=${Date.now()}`); // a fresh module: its own flag
  const timers = [];
  const cx = { timer: { every: (_ms, f) => { const t = { f, cancelled: false, cancel() { t.cancelled = true; } }; timers.push(t); return t; } } };
  res.openAtStart(cx);
  res.openAtStart(cx);
  res.openAtStart(cx);
  assert.equal(timers.length, 1);

  // a fresh app home, as the host sees it through the steps
  const tick = () => { const t = timers[0]; if (!t.cancelled) t.f(cx); };
  for (let i = 0; i < EMPTY_TICKS + 2; i++) tick();
  host.spaces = () => [{ id: "sp1", active: true, tabs: [{ id: "tb1" }] }];
  host.panes = () => [{ pane: "p1", tab: "tb1", terminal: "t1" }];
  tick(); // show(): no Resources pane yet → tab.new
  host.spaces = () => [{ id: "sp1", active: true, tabs: [{ id: "tb1" }, { id: "tb2" }] }];
  host.panes = () => [{ pane: "p1", tab: "tb1", terminal: "t1" }, { pane: "p2", tab: "tb2", terminal: null, mod: "kommand" }];
  tick(); tick(); tick();
  const names = host.runs.map(([n]) => n);
  assert.deepEqual(names.filter((n) => n === "space.new").length, 1);
  assert.deepEqual(names.filter((n) => n === "tab.new").length, 1);
  assert.deepEqual(host.runs.filter(([n]) => n === "tab.close"), [["tab.close", { id: "tb1", confirmed: true }]]);
  assert.equal(timers[0].cancelled, true);
});
