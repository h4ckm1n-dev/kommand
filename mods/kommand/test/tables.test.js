// The Pods and Nodes tables: the pure readings, the count of a whole list, and what they draw.
import { test, before, beforeEach, afterEach, mock } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { stateTone } from "../logic/table.js";
import { podState, seconds, restartsOf, newTally, addPods, recentOf, namesFilter, failingFilter } from "../logic/tables/pods.js";
import { quantity, factsOf, pressuresOf, nodeState, nodeOf, tenths, median, imbalance } from "../logic/tables/nodes.js";

const NOW = 1_765_000_000_000, Mi = 1048576;
const PODS = ["Name", "Ready", "Status", "Restarts", "Age", "IP", "Node"].map((name, i) => ({ name, type: "string", priority: i > 4 ? 1 : 0 }));
const USE = [{ name: "CPU", type: "cpu", priority: 0 }, { name: "MEM", type: "mem", priority: 0 }];
const pod = (name, ready, status, restarts, node, ns = "shop") => ({ uid: `u-${name}`, name, namespace: ns, cells: [name, ready, status, restarts, "2h", "10.0.0.1", node] });
const amount = (now, request, limit, allocatable = null) => ({ now, request, limit, allocatable, pct_request: request ? Math.round((now / request) * 100) : null, pct_limit: limit ? Math.round((now / limit) * 100) : null, pct_allocatable: allocatable ? Math.round((now / allocatable) * 100) : null, spark: [now, now] });
const usage = (mem, limit, req = true) => ({ cpu: amount(0.1, req ? 0.2 : null, 1), mem: amount(mem * Mi, req ? 64 * Mi : null, limit && limit * Mi) });
const ROWS = [pod("web", "1/1", "Running", "0", "a"), pod("slow", "1/2", "Running", "3 (5m ago)", "a"), pod("crash", "0/1", "CrashLoopBackOff", "41 (3h ago)", "b"), pod("job", "0/1", "Completed", "0", "b"), pod("wait", "0/1", "Pending", "0", "<none>")];
const ITEMS = { "u-web": usage(95, 100), "u-slow": usage(50, null, false) };
const TABLE = { rev: 1, total: ROWS.length, columns: [...PODS, ...USE], rows: ROWS, complete: true, error: null, metrics: { state: "ok", message: null, raw: null, items: ITEMS } };

test("pod state: a running pod with a container not ready is no healthy one; a finished job is no failure", () => {
  assert.deepEqual([["Running", "2/2"], ["Running", "0/1"], ["Completed", "0/1"], ["CrashLoopBackOff", "0/1"], ["Pending", "0/1"], ["Running", ""], ["", ""]].map((x) => podState(...x).tone), ["ok", "warn", "done", "bad", "warn", "warn", "warn"]);
});

test("restarts: read from the cell", () => {
  assert.deepEqual([seconds("4h9m"), seconds("2d"), seconds("x")], [14940, 172800, null]);
  assert.deepEqual([restartsOf("7 (4h9m ago)"), restartsOf("3"), restartsOf("")], [{ n: 7, ago: 14940 }, { n: 3, ago: null }, { n: 0, ago: null }]);
});

test("pod state: kubectl's other words for a failure, which take no room on the node once over", () => {
  for (const s of ["ErrImagePull", "Init:ErrImagePull", "ErrImageNeverPull", "DeadlineExceeded", "OutOfcpu", "NodeAffinity", "Terminated", "ExitCode:1", "Signal:9"]) assert.equal(podState(s, "0/1").tone, "bad", s);
  for (const s of ["Terminating", "ContainerCreating", "Init:0/1", "PodInitializing", "ExitCode:0"]) assert.equal(podState(s, "0/1").tone, "warn", s);
  assert.deepEqual(["Shutdown", "Helm upgrade succeeded for release kube-system/gke-preemptible-killer"].map((s) => stateTone("status", s)), ["warn", "warn"], "other kinds keep their colours");
  const t = addPods(newTally(), { ...TABLE, rows: ["ExitCode:1", "OutOfcpu", "DeadlineExceeded", "ErrImagePull"].map((s, i) => pod(`p${i}`, "0/1", s, "0", "a")) });
  assert.deepEqual([t.nodes.get("a").all, t.nodes.get("a").pods], [4, 1]);
});

test("tally: phases, near the limit, restarted lately, per node", () => {
  const t = addPods(newTally(), TABLE, NOW);
  assert.deepEqual([t.pods, t.bad, t.warn, t.ok, t.done], [5, 1, 2, 1, 1]);
  assert.deepEqual([t.near.map((x) => [x.name, x.pct]), t.top.name, t.measured, t.unlimited], [[["web", 95]], "web", 2, 1]);
  assert.equal(addPods(newTally(), { ...TABLE, metrics: { items: {} } }).unmeasured, 1, "running and not measured: said");
  assert.deepEqual([recentOf(t, NOW).map((x) => x.name), recentOf(t, NOW + 3600e3)], [["slow"], []]);
  const b = t.nodes.get("b"), { biggest, ...a } = t.nodes.get("a");
  assert.deepEqual(biggest.map((x) => x.name), ["web", "slow"]);
  assert.deepEqual([a, b.all, b.pods, b.unsure], [{ all: 2, pods: 2, cpu: 0.2, mem: 64 * Mi, unsure: 1 }, 2, 1, 1], "a finished pod takes no room; one without a full request makes the sum a minimum");
  assert.equal(failingFilter(t), "^(CrashLoopBackOff)$");
  assert.equal(namesFilter([{ name: "a.b" }, { name: "a.b" }, { name: "c" }]), "^(a\\.b|c)$");
  assert.equal(namesFilter([{ name: "db-0", ns: "prod" }]), "^(prod/db-0)$", "not its namesake elsewhere");
  assert.equal(namesFilter(Array.from({ length: 41 }, (_, i) => ({ name: `p${i}` }))), null);
});

const DESCRIBE = `Name:               node-1
Taints:             dedicated=db:NoSchedule
                    gpu=true:NoExecute
Unschedulable:      false
Conditions:
  Type             Status  LastHeartbeatTime
  ----             ------  -----------------
  MemoryPressure   True    Tue, 22 Dec 2026
  DiskPressure     False   Tue, 22 Dec 2026
  Ready            True    Tue, 22 Dec 2026
Addresses:
  InternalIP:  10.0.0.1
Capacity:
  cpu:                4
  pods:               110
Allocatable:
  cpu:                3
  memory:             8132124Ki
  pods:               100
Non-terminated Pods:          (37 in total)
  Namespace                   Name    CPU Requests
Allocated resources:
  (Total limits may be over 100 percent, i.e., overcommitted.)
  Resource           Requests      Limits
  --------           --------      ------
  cpu                1776m (59%)   21500m (716%)
  memory             5481Mi (69%)  21482Mi (270%)
Events:              <none>
`;
test("describe: requests, room, taints, pressures; what it doesn't say is null, never none", () => {
  const f = factsOf(DESCRIBE);
  assert.deepEqual([f.taints, f.pressures, f.pods, f.room], [["dedicated=db:NoSchedule", "gpu=true:NoExecute"], ["Memory"], 37, 100]);
  assert.deepEqual([f.cpu, f.mem.request, f.mem.limits], [{ request: 1.776, limits: 716, allocatable: 3 }, 5481 * Mi, 270]);
  assert.deepEqual(factsOf("Taints:             <none>\n").taints, []);
  const none = factsOf("");
  assert.deepEqual([none.taints, none.pressures, none.pods, none.cpu.request], [null, null, null, null]);
  assert.deepEqual(factsOf(DESCRIBE.replace("True    Tue", "Unknown Tue")).pressures, [], "a kubelet that no longer answers isn't short of memory");
  assert.deepEqual([quantity("1.5Gi"), quantity("<none>")], [1.5 * 1024 * Mi, null]);
});

const NODES = ["Name", "Status", "Roles", "Age", "Version"].map((name) => ({ name, type: "string", priority: 0 }));
const node = (name, status = "Ready") => ({ uid: `n-${name}`, name, namespace: null, cells: [name, status, "<none>", "68d", "v1"] });
test("node state: closed and pressures; unread incidents aren't \"no pressure\"", () => {
  assert.deepEqual([nodeState("Ready", []), nodeState("Ready"), nodeState("Ready,SchedulingDisabled", ["Memory"]), nodeState("NotReady")].map((s) => [s.tone, s.text]), [["ok", "Ready"], ["unknown", "Ready, pressures unknown"], ["warn", "Ready, cordoned, memory pressure"], ["bad", "NotReady"]]);
  const inc = [{ rule: "node_pressure", subject: { name: "a" }, raw: "MemoryPressure: x\nDiskPressure: y" }];
  assert.deepEqual(pressuresOf({ complete: true, incidents: inc, sources: [{ kind: "Node", state: "ok" }] }).get("a"), ["Memory", "Disk"]);
  for (const a of [null, { complete: false, incidents: [] }, { complete: true, incidents: [], sources: [{ kind: "Node", state: "error" }] }]) assert.equal(pressuresOf(a), null);
});

test("node: exact requests from describe, a minimum from the pods; compared only when exact", () => {
  const u = { cpu: amount(1, null, null, 4), mem: amount(6e9, null, null, 8e9) };
  const tally = { nodes: new Map([["a", { pods: 12, cpu: 2, mem: 4e9, unsure: 1 }]]) };
  const a = nodeOf(NODES, node("a"), u, { tally });
  assert.deepEqual([a.pods, a.room, a.cpu.requestPct, a.cpu.atLeast, a.cpu.usedPct, a.mem.usedPct], [12, null, 50, true, 25, 75]);
  assert.equal(nodeOf(NODES, node("a"), u, { tally, facts: factsOf(DESCRIBE) }).cpu.atLeast, false);
  const bare = nodeOf(NODES, node("a"), null);
  assert.deepEqual([bare.pods, bare.cpu.used, bare.cpu.requestPct], [null, null, null]);
  const full = nodeOf(NODES, node("b"), { ...u, cpu: amount(3.6, null, null, 4) }, { tally: { nodes: new Map([["b", { pods: 1, cpu: 0, mem: 0, unsure: 0 }]]) } });
  assert.equal(imbalance([a, full]), "CPU used: 25% on a, 90% on b");
  assert.equal(imbalance([a, { ...full, closed: true }]), null, "a closed node takes no pod: no imbalance to fix");
  assert.equal(imbalance([a]), null);
  const [low, high] = [["a", 0.4, 1], ["b", 3.6, 0]].map(([name, cpu, unsure]) => nodeOf(NODES, node(name), u, { tally: { nodes: new Map([[name, { pods: 1, cpu, mem: 4e9, unsure }]]) } }));
  assert.equal(imbalance([low, high]), null, "\"at least 10%\" may well be 90%");
  assert.deepEqual([tenths([5, 85, 90, 140, null]), median([30, null, 10, 20])], [[1, 0, 0, 0, 0, 0, 0, 0, 1, 2], 20]);
});

// ---- drawn, against a scripted kommandd ----------------------------------------------------------
register("./stub-host.js", import.meta.url);
let ui, api, view;
before(async () => { ui = await import("./stub-host.js"); api = await import("../api.js"); view = await import("../views/resources.js"); });
beforeEach(() => {
  ui.resetHost(); api.forgetToken(); api.clearCache();
  ui.setShared("kommand.ctx", "c"); ui.setShared("kommand.ns", ""); ui.setShared("kommand.view", "resources");
  mock.timers.enable({ apis: ["Date"], now: NOW });
});
afterEach(() => mock.timers.reset());

/** `answers[path](query)` → a body, or {status, body}. */
function script(answers) {
  const calls = [];
  globalThis.fetch = async (url) => {
    const u = new URL(url), q = Object.fromEntries(u.searchParams);
    calls.push([u.pathname, q]);
    const a = answers[u.pathname]?.(q) ?? { status: 404, body: { message: "no route" } }, r = a.status ? a : { status: 200, body: a };
    return { ok: r.status < 300, status: r.status, text: async () => JSON.stringify(r.body) };
  };
  return calls;
}
async function open(res, answers) {
  const calls = script(answers), tasks = [], cx = { notify() {}, stop_propagation() {}, spawn: (f) => tasks.push(f(cx)), timer: { every() {}, after() {} } };
  ui.setShared("kommand.res", res);
  const self = { handle: { focus() {} } };
  view.init(self, cx);
  self.width = 1200; self.height = 800;
  const settle = async () => { for (let i = 0; i < 40 && tasks.length; i++) await Promise.all(tasks.splice(0)); };
  const tick = async () => { view.tick(self, cx, () => true); await settle(); };
  self.next = 0; await tick(); mock.timers.tick(600); await tick();
  return { self, cx, calls, tick, el: () => view.render(self) };
}
const PODRES = { id: "v1/pods", kind: "Pod", namespaced: true }, NODERES = { id: "v1/nodes", kind: "Node", namespaced: false };
const strip = (v) => ui.textOf(ui.find(v.el(), "res-strip"));
const GREEN = "#a6e3a1", RED = "#f38ba8", YELLOW = "#f9e2af";
/** A list served by pages, as kommandd does. */
const paged = (rows, over = {}) => (q) => ({ ...TABLE, total: rows.length, rows: rows.slice(Number(q.offset), Number(q.offset) + Number(q.limit)), ...over });

test("pods: every cell is its own column's, the node shows, a pod not ready isn't green", async () => {
  const v = await open(PODRES, { "/v1/table": () => TABLE }), cols = view.columnsOf(v.self), t = { dim: "d", muted: "m", foreground: "f" };
  assert.deepEqual(cols.map((c) => c.name), ["Namespace", "Name", "Ready", "Status", "Restarts", "CPU", "MEM", "Node", "Age"]);
  const row = view.rowEl(v.self, t, cols, ROWS[1], 1);
  assert.equal(ui.textOf(row), "shop slow 1/2 ▲ Running, not ready 3 5m 100m 10% 50Mi a 2h", "no percentage without a limit");
  assert.ok(!ui.inksOf(row).includes(GREEN));
  assert.ok(ui.inksOf(view.rowEl(v.self, t, cols, ROWS[0], 0)).includes(RED), "95% of its memory limit");
});

test("pods: the strip counts, names what is near its limit, filters on click and clears on the next", async () => {
  const v = await open(PODRES, { "/v1/table": () => TABLE });
  assert.match(strip(v), /5 ✕ 1 failed ▲ 2 not ready ✓ 1 ready ■ 1 completed 1 near its memory limit 95% web 1 without a limit 1 restarted in the last hour slow/);
  assert.equal(v.calls.filter(([p]) => p === "/v1/table").length, 1, "the table's own rows are the whole list: nothing else is read");
  ui.click(v.el(), "pods-bad", v.cx); await v.tick();
  assert.equal(v.self.q.filter, "^(CrashLoopBackOff)$");
  mock.timers.tick(10);
  ui.click(v.el(), "pods-bad", v.cx); await v.tick();
  assert.equal(v.self.q.filter, "");
  v.self.q.filter = "x"; v.self.next = 0; const later = pod("late", "1/1", "Running", "1 (9s ago)", "a");
  script({ "/v1/table": () => ({ ...TABLE, rev: 2, rows: [later] }) }); await v.tick(); await v.tick();
  assert.match(ui.textOf(view.rowEl(v.self, { dim: "d" }, view.columnsOf(v.self), later, 0)), / 1 9s /, "restarted since the last count: dated all the same");
  mock.timers.tick(60_000);
  assert.match(ui.textOf(view.rowEl(v.self, { dim: "d" }, view.columnsOf(v.self), later, 0)), / 1 1m/, "and it ages until the next answer");
  v.self.width = 753;
  assert.deepEqual(view.columnsOf(v.self).map((c) => c.name), ["Namespace", "Name", "Status", "Restarts", "MEM"], "little room: what matters first");
  v.self.height = 380; v.el();
  assert.equal(v.self.strip, null, "a terminal under the table: the rows keep the room");
  assert.ok(ui.find(v.el(), "res-hints"));
  v.self.height = 170;
  assert.equal(ui.find(v.el(), "res-hints"), null, "tiny: one line of keys");
  assert.match(ui.textOf(ui.find(v.el(), "res-status")), /\? keys/);
});

test("pods: a list on several pages is counted whole; one page missing and nothing is counted, nor green", async () => {
  const many = Array.from({ length: 1100 }, (_, i) => pod(`p${i}`, i % 100 ? "1/1" : "0/1", "Running", "0", `n${i % 5}`));
  let v = await open(PODRES, { "/v1/table": paged(many) });
  assert.match(strip(v), /1,100 ▲ 11 not ready ✓ 1,089 ready .*On 5 nodes n0 220 at least 220 on each/);
  assert.deepEqual(v.calls.filter(([, q]) => q.limit === "500").map(([, q]) => q.offset), ["0", "500", "1000"]);
  for (const bad of [{ status: 502, body: { message: "cut" } }, paged(many, { complete: false })({ offset: 500, limit: 500 })]) {
    v = await open(PODRES, { "/v1/table": (q) => (q.limit === "500" && q.offset === "500" ? bad : paged(many)(q)) });
    assert.doesNotMatch(strip(v), /ready/);
    assert.ok(!ui.colorsOf(ui.find(v.el(), "res-strip")).includes(GREEN));
  }
});

test("pods: the list moved between two pages: read again, so a failing pod can't slip through", async () => {
  const all = Array.from({ length: 600 }, (_, i) => pod(`p${i}`, i === 500 ? "0/1" : "1/1", i === 500 ? "CrashLoopBackOff" : "Running", "0", "a"));
  let moved = false;
  const v = await open(PODRES, { "/v1/table": (q) => {
    const first = q.limit === "500" && q.offset === "0" && !moved, r = paged(moved ? all.slice(1) : all, { rev: moved ? 2 : 1 })(q);
    if (first) moved = true;
    return r;
  } });
  assert.match(strip(v), /599 ✕ 1 failed ✓ 598 ready/);
});

test("pods: no metrics is said, with kommandd's reason", async () => {
  const v = await open(PODRES, { "/v1/table": () => ({ ...TABLE, columns: PODS, metrics: { state: "absent", message: "metrics-server is not installed", raw: null, items: {} } }) });
  assert.match(strip(v), /Memory not measured metrics-server is not installed/);
});

const nodesTable = (rows, items) => ({ rev: 1, total: rows.length, columns: [...NODES, ...USE], rows, complete: true, error: null, metrics: { state: "ok", message: null, raw: null, items } });
const nodeUse = (cpu, mem) => ({ cpu: amount(cpu, null, null, 4), mem: amount(mem, null, null, 10e9) });
test("a few nodes: a card each, requests, room, taints and the pods that take most; what isn't read says so", async () => {
  const rows = [node("a"), node("b", "Ready,SchedulingDisabled")], items = { "n-a": nodeUse(1, 9.5e9), "n-b": nodeUse(1, 2e9) };
  const v = await open(NODERES, { "/v1/table": (q) => (q.res === "v1/nodes" ? nodesTable(rows, items) : TABLE), "/v1/describe": (q) => (q.name === "a" ? { text: DESCRIBE } : { status: 403, body: { message: "refused" } }) });
  const a = ui.textOf(ui.find(v.el(), "node-a")), b = ui.textOf(ui.find(v.el(), "node-b"));
  assert.match(a, /a ▲ memory pressure 37 of 100 pods CPU 1 of 4 used 25% requested 44% limits 716% Memory 8.8Gi .* used 95% requested 57%/);
  assert.match(a, /taints: dedicated=db:NoSchedule, gpu=true:NoExecute Using the most memory 95Mi web 50Mi slow/);
  assert.match(b, /b ▲ cordoned, pressures unknown 1 pods, limit unknown .*requested ≥ 0%.*taints unknown Pods not measured/);
  ui.click(v.el(), "big-shop-web", v.cx);
  assert.deepEqual([ui.shared("kommand.res").id, ui.shared("kommand.find").name, ui.shared("kommand.ns")], ["v1/pods", "web", "shop"]);
});

test("a node whose describe is refused: its pressures come from the incidents, and unread it is no green", async () => {
  const rows = [node("a")], base = { "/v1/table": (q) => (q.res === "v1/nodes" ? nodesTable(rows, { "n-a": nodeUse(1, 2e9) }) : TABLE), "/v1/describe": () => ({ status: 403, body: { message: "refused" } }) };
  const state = async (more) => { api.clearCache(); const v = await open(NODERES, { ...base, ...more }), el = ui.find(v.el(), "node-a-state"); return [ui.textOf(el), ui.inksOf(el).includes(GREEN)]; };
  assert.deepEqual(await state({}), ["? pressures unknown", false]);
  const inc = (incidents) => ({ "/v1/incidents": () => ({ complete: true, sources: [], incidents }) });
  assert.deepEqual(await state(inc([{ rule: "node_pressure", subject: { name: "a" }, raw: "MemoryPressure: x" }])), ["▲ memory pressure", false]);
  assert.deepEqual(await state(inc([])), ["✓ Ready", true]);
});

test("many nodes: no describe; states, spread, versions, pods per node; sorting ignores the added column", async () => {
  const rows = Array.from({ length: 6 }, (_, i) => node(`n${i}`, i === 0 ? "NotReady" : "Ready")), items = Object.fromEntries(rows.slice(1).map((r, i) => [r.uid, nodeUse(i + 0.4, 9.3e9)]));
  const pods = Array.from({ length: 3 }, (_, i) => pod(`p${i}`, "1/1", "Running", "0", "n1"));
  const answers = { "/v1/table": (q) => (q.res === "v1/nodes" ? nodesTable(rows, items) : paged(pods)(q)), "/v1/incidents": () => ({ complete: true, sources: [], incidents: [{ rule: "node_pressure", subject: { name: "n2" }, raw: "DiskPressure: full" }] }) };
  let v = await open(NODERES, answers);
  assert.match(strip(v), /6 ✕ 1 not ready ▲ 1 under pressure ✓ 4 ready .*CPU: median 60% 2 at 80% or more 110% n5 1 not measured .*Memory: median 93% 5 at 80% or more .*Kubernetes v1/);
  assert.equal(v.calls.filter(([p]) => p === "/v1/describe").length, 0);
  const cols = view.columnsOf(v.self), t = { dim: "d", muted: "m", foreground: "f" };
  assert.match(ui.textOf(view.rowEl(v.self, t, cols, rows[1], 1)), /^n1 ✓ Ready – 3 /);
  assert.match(ui.textOf(view.rowEl(v.self, t, cols, rows[2], 2)), /Ready, disk pressure – 0 /);
  view.onKey(v.self, { keystroke: "shift-p", key: "p", key_char: "P", modifiers: { shift: true } }, v.cx);
  assert.equal(v.self.q.sort, null, "kommandd has no such column");
  api.clearCache();
  v = await open(NODERES, { ...answers, "/v1/incidents": () => ({ status: 502, body: { message: "x" } }) });
  assert.match(strip(v), /pressures unknown/);
  script({ ...answers }); mock.timers.tick(5100); await v.tick();
  assert.doesNotMatch(strip(v), /pressures unknown/, "asked again in 5 s, not 30");
});

test("another context or namespace: the old count goes at once", async () => {
  const v = await open(PODRES, { "/v1/table": (q) => (q.ns === "big" ? { ...paged(Array.from({ length: 900 }, (_, i) => pod(`p${i}`, "1/1", "Running", "0", "a")))(q), ...(q.limit === "500" && { complete: false }) } : TABLE) });
  assert.match(strip(v), /1 failed/);
  ui.setShared("kommand.ns", "big"); mock.timers.tick(2000); await v.tick();
  assert.match(strip(v), /counting pods/);
});
