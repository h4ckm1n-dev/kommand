// logic/table.js: which columns fit, how a cell reads, paging, sorting and the /v1/table query. Pure.
import { test } from "node:test";
import assert from "node:assert/strict";
import * as tableMod from "../logic/table.js";
const { columnsToShow, fmtCell, nextPage, sortBy, sortColumn, tableQuery, selectedIndex } = tableMod;

const POD_COLUMNS = [
  { name: "Name", type: "string", priority: 0 },
  { name: "Ready", type: "string", priority: 0 },
  { name: "Status", type: "string", priority: 0 },
  { name: "Restarts", type: "string", priority: 0 },
  { name: "Age", type: "string", priority: 0 },
  { name: "IP", type: "string", priority: 1 },
  { name: "Node", type: "string", priority: 1 },
];
const names = (cols) => cols.map((c) => c.name);

test("columnsToShow: priority > 0 hidden unless wide; each keeps its cell index", () => {
  assert.deepEqual(names(columnsToShow(POD_COLUMNS, 2000, false)), ["Name", "Ready", "Status", "Restarts", "Age"]);
  const wide = columnsToShow(POD_COLUMNS, 2000, true);
  assert.deepEqual(names(wide), ["Name", "Ready", "Status", "Restarts", "Age", "IP", "Node"]);
  assert.deepEqual(wide.map((c) => c.index), [0, 1, 2, 3, 4, 5, 6]);
});

test("columnsToShow: priority 0 first, in server order, even when the server interleaves them", () => {
  const cols = [{ name: "Name", type: "string", priority: 0 }, { name: "Extra", type: "string", priority: 1 }, { name: "Age", type: "string", priority: 0 }];
  assert.deepEqual(names(columnsToShow(cols, 2000, true)), ["Name", "Age", "Extra"]);
  assert.deepEqual(columnsToShow(cols, 2000, true).map((c) => c.index), [0, 2, 1]);
});

test("columnsToShow: a tiny width keeps NAME alone; a narrow one drops the columns that don't fit", () => {
  assert.deepEqual(names(columnsToShow(POD_COLUMNS, 10, false)), ["Name"]);
  assert.deepEqual(names(columnsToShow(POD_COLUMNS, 0, true)), ["Name"]);
  const some = columnsToShow(POD_COLUMNS, 480, false);
  assert.ok(some.length > 1 && some.length < 5, names(some).join());
  assert.equal(some[0].name, "Name");
});

test("columnsToShow: no columns, or no Name column, never throws", () => {
  assert.deepEqual(columnsToShow([], 800, false), []);
  assert.deepEqual(columnsToShow(null, 800, false), []);
  assert.deepEqual(names(columnsToShow([{ name: "Kind", type: "string", priority: 0 }], 10, false)), ["Kind"]);
});

test("fmtCell: a date reads as an age (5m, 2h, 3d) against `now`", () => {
  const now = Date.parse("2026-12-01T12:00:00Z");
  assert.equal(fmtCell("date", "2026-12-01T11:55:00Z", now), "5m");
  assert.equal(fmtCell("date", "2026-12-01T10:00:00Z", now), "2h");
  assert.equal(fmtCell("date", "2026-11-28T12:00:00Z", now), "3d");
  assert.equal(fmtCell("date", "2026-12-01T11:59:30Z", now), "30s");
  assert.equal(fmtCell("date", "2024-11-01T12:00:00Z", now), "2y");
  assert.equal(fmtCell("date", "2026-12-01T12:00:05Z", now), "0s"); // clock skew: never negative
  assert.equal(fmtCell("date", "not a date", now), "not a date");
  assert.equal(fmtCell("date", null, now), "");
});

test("fmtCell: numbers, booleans, missing values, objects and text", () => {
  assert.equal(fmtCell("integer", 3), "3");
  assert.equal(fmtCell("number", 0.5), "0.5");
  assert.equal(fmtCell("boolean", true), "yes");
  assert.equal(fmtCell("boolean", false), "no");
  assert.equal(fmtCell("string", null), "");
  assert.equal(fmtCell("string", undefined), "");
  assert.equal(fmtCell("string", "Running"), "Running");
  assert.equal(fmtCell("string", "5m"), "5m"); // Age is already rendered by kommandd
  assert.equal(fmtCell("string", { a: 1 }), '{"a":1}');
});

test("nextPage: ] goes one page on while rows remain, [ one page back, never below 0", () => {
  assert.deepEqual(nextPage({ offset: 0, limit: 200, total: 450 }, 1), { offset: 200 });
  assert.deepEqual(nextPage({ offset: 400, limit: 200, total: 450 }, 1), { offset: 400 });
  assert.deepEqual(nextPage({ offset: 200, limit: 200, total: 450 }, -1), { offset: 0 });
  assert.deepEqual(nextPage({ offset: 0, limit: 200, total: 450 }, -1), { offset: 0 });
  assert.deepEqual(nextPage({ offset: 0, limit: 200, total: 0 }, 1), { offset: 0 });
  assert.deepEqual(nextPage({ offset: 150, limit: 200, total: 450 }, -1), { offset: 0 });
});

test("sortColumn / sortBy: shift-letter finds the first column starting with it; again flips the order", () => {
  const cols = columnsToShow(POD_COLUMNS, 2000, true);
  assert.equal(sortColumn(cols, "a").name, "Age");
  assert.equal(sortColumn(cols, "R").name, "Ready");
  assert.equal(sortColumn(cols, "z"), null);
  let s = { sort: null, desc: false, offset: 400 };
  s = { ...s, ...sortBy(s, "Age") };
  assert.deepEqual([s.sort, s.desc, s.offset], ["Age", false, 0]);
  s = { ...s, ...sortBy(s, "Age") };
  assert.deepEqual([s.sort, s.desc], ["Age", true]);
  s = { ...s, ...sortBy(s, "Name") };
  assert.deepEqual([s.sort, s.desc], ["Name", false]);
});

test("tableQuery: what /v1/table gets; ns only for a namespaced resource; since/wait only with a rev", () => {
  const q = new URLSearchParams(tableQuery({ ctx: "orbstack", res: { id: "v1/pods", namespaced: true }, ns: "default", filter: "", sort: null, desc: false, offset: 0, limit: 200 }));
  assert.deepEqual(Object.fromEntries(q), { ctx: "orbstack", res: "v1/pods", ns: "default", offset: "0", limit: "200" });
  const n = new URLSearchParams(tableQuery({ ctx: "a b", res: { id: "v1/nodes", namespaced: false }, ns: "default", filter: "web.*", sort: "Age", desc: true, offset: 200, limit: 200, since: 42, wait: 20 }));
  assert.deepEqual(Object.fromEntries(n), { ctx: "a b", res: "v1/nodes", filter: "web.*", sort: "Age", desc: "true", offset: "200", limit: "200", since: "42", wait: "20" });
  const all = new URLSearchParams(tableQuery({ ctx: "c", res: { id: "v1/pods", namespaced: true }, ns: "", offset: 0, limit: 200, since: 0, wait: 20 }));
  assert.equal(all.has("ns"), false);
  assert.equal(all.get("since"), "0");
});

test("selectedIndex: the selected row follows its uid through a reorder; once gone, nothing is selected (never a neighbour)", () => {
  const rows = [{ uid: "a" }, { uid: "b" }, { uid: "c" }];
  assert.equal(selectedIndex(rows, "c", 0), 2);
  assert.equal(selectedIndex(rows, "gone", 1), -1);
  assert.equal(selectedIndex(rows, "gone", 9), -1);
  assert.equal(selectedIndex([], "a", 3), -1);
  // no row picked yet: the implicit selection, kept in range; -1 stays none
  assert.equal(selectedIndex(rows, null, 0), 0);
  assert.equal(selectedIndex(rows, null, 9), 2);
  assert.equal(selectedIndex(rows, null, -1), -1);
  assert.equal(selectedIndex([], null, 0), -1);
});

test("parseFilter / tableQuery: `-l <selector>` is a label selector (labels=, no filter); a leading / goes", () => {
  const { parseFilter } = tableMod;
  assert.deepEqual(parseFilter("-l app=web,tier!=db"), { filter: "", labels: "app=web,tier!=db" });
  assert.deepEqual(parseFilter("  -l   app in (a,b) "), { filter: "", labels: "app in (a,b)" });
  assert.deepEqual(parseFilter("/crash"), { filter: "crash", labels: "" });
  assert.deepEqual(parseFilter("/-l app=web"), { filter: "", labels: "app=web" });
  assert.deepEqual(parseFilter("-lfoo"), { filter: "-lfoo", labels: "" }); // not the flag: a regex
  assert.deepEqual(parseFilter("-l"), { filter: "", labels: "" });
  assert.deepEqual(parseFilter("web.*"), { filter: "web.*", labels: "" });
  assert.deepEqual(parseFilter(null), { filter: "", labels: "" });
  const base = { ctx: "o", res: { id: "v1/pods", namespaced: true }, ns: "default", offset: 0, limit: 200 };
  const l = Object.fromEntries(new URLSearchParams(tableQuery({ ...base, filter: "-l app=web,tier!=db" })));
  assert.equal(l.labels, "app=web,tier!=db");
  assert.equal("filter" in l, false);
  const f = Object.fromEntries(new URLSearchParams(tableQuery({ ...base, filter: "/crash" })));
  assert.equal(f.filter, "crash");
  assert.equal("labels" in f, false);
});

test("stateTone: a Status/Phase word reads as ok, warn or bad; anything else has no tone", () => {
  const { stateTone } = tableMod;
  assert.equal(stateTone("Status", "Running"), "ok");
  assert.equal(stateTone("Phase", "Bound"), "ok");
  assert.equal(stateTone("Status", "Completed"), "ok");
  assert.equal(stateTone("Status", "Pending"), "warn");
  assert.equal(stateTone("Status", "Terminating"), "warn");
  assert.equal(stateTone("Status", "ContainerCreating"), "warn");
  assert.equal(stateTone("Status", "CrashLoopBackOff"), "bad");
  assert.equal(stateTone("Status", "Init:Error"), "bad");
  assert.equal(stateTone("Status", "ImagePullBackOff"), "bad");
  assert.equal(stateTone("Status", "NotReady"), "bad");
  assert.equal(stateTone("Ready", "Running"), null); // only state columns
  assert.equal(stateTone("Status", ""), null);
});

test("a table as CSV: quoted, no usage column, never a formula", async () => {
  const { csvOf } = await import("../logic/table.js");
  const cols = [{ name: "Name", type: "string" }, { name: "CPU", type: "cpu" }, { name: "Note", type: "string" }];
  assert.equal(csvOf(cols, [{ namespace: "n", cells: ["a", null, 'x,"y"'] }, { namespace: null, cells: ["b", null, "=1+1"] }]), `Namespace,Name,Note\nn,a,"x,""y"""\n,b,'=1+1\n`);
});

test("thresholds: the user's own, else 80 and 90", async () => {
  const { toneOf, marksOf, setThresholds } = await import("../logic/metrics.js"), { gauge } = await import("../logic/charts.js");
  const { newTally, addPods } = await import("../logic/tables/pods.js");
  assert.deepEqual([70, 85, 95].map((pct_limit) => toneOf({ pct_limit }, "mem")), [null, "warn", "bad"]);
  setThresholds({ cpu: [50, 60] });
  assert.deepEqual([toneOf({ pct_limit: 70 }, "cpu"), toneOf({ pct_limit: 70 }, "mem")], ["bad", null]);
  assert.deepEqual(["cpu", "mem"].map((k) => gauge({ used: 70, limit: 100 }, marksOf(k)).tone), ["bad", "ok"]); // the bar says what the figure says
  setThresholds({ mem: [50, 60] });
  const near = newTally(); addPods(near, { columns: [], rows: [{ uid: "a", name: "a", namespace: "n", cells: [] }], metrics: { items: { a: { mem: { pct_limit: 55 } } } } });
  assert.equal(near.near.length, 1);
  setThresholds(undefined);
});

test("a prompt is drawn as text: headings apart, cut between words, nothing lost", async () => {
  const { prose, wrapWords } = await import("../logic/yamlpaint.js");
  assert.deepEqual(prose("# A\nb: c").map((l) => l[0][0]), ["key", "block"]);
  const line = "one two  three abcdefghijklmnop", rows = wrapWords([["block", line]], 8).map((r) => r.map(([, s]) => s).join(""));
  assert.deepEqual([rows.join(""), rows], [line, ["one two ", " three ", "abcdefgh", "ijklmnop"]]);
  assert.deepEqual(wrapWords([["block", ""]], 8), [[]]);
});
