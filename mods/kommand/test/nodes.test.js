// Metrics and node upkeep: figures in words, a drain's plan and progress, their dialogs and keys.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { fmtCpu, fmtMem, spark, pctOf, toneOf, cellOf, sharesOf, usageText, columnsOf } from "../logic/metrics.js";
import { isCordoned, parseTaint, parseImage, taintProblem, hardOf, acceptOf, acceptText, planLines, planSummary, roomLines, progressLines, progressText, activityLines } from "../logic/nodes.js";
import { actionFor } from "../logic/keys.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, api, res, confirm, drain, metrics;
before(async () => {
  ({ host, resetHost, setShared, shared } = await import("./stub-host.js"));
  api = await import("../api.js"); res = await import("../views/resources.js"); confirm = await import("../views/confirm.js");
  drain = await import("../views/drain.js"); metrics = await import("../views/metrics.js");
});
beforeEach(() => {
  resetHost(); api.forgetToken(); api.clearCache();
  setShared("kommand.ctx", "orbstack"); setShared("kommand.ns", "");
  host.focused = () => ({ space: "s1", tab: "t1" });
  host.panes = () => [{ pane: "p1", tab: "t1", mod: "kommand" }];
});

const amount = (extra) => ({ now: 0.25, request: null, limit: null, allocatable: null, pct_request: null, pct_limit: null, pct_allocatable: null, spark: [], ...extra });

test("figures: units, sparkline, and what a percentage is of", () => {
  assert.deepEqual([0, 0.0004, 0.25, 0.9996, 2.24, 12].map(fmtCpu), ["0m", "0m", "250m", "1", "2.2", "12"]);
  assert.deepEqual([0, 512 * 1024, 78 * 2 ** 20, 1023.9 * 2 ** 20, 1.5 * 2 ** 30].map(fmtMem), ["0Ki", "512Ki", "78Mi", "1Gi", "1.5Gi"]);
  assert.equal(spark([0, 0]), "▁▁");
  assert.equal(spark([9, 9, 0, 1, 2, 3, 4]), "▁▃▅▆█", "the last five");
  assert.equal(spark(undefined), "");
  const a = amount({ limit: 1, pct_limit: 85, request: 0.1, pct_request: 250 });
  assert.deepEqual([pctOf(a), toneOf(a)], [85, "warn"]);
  assert.deepEqual([pctOf(amount({ pct_request: 250 })), toneOf(amount({ pct_request: 250 }))], [250, null], "over a request is allowed");
  assert.equal(toneOf(amount({ pct_allocatable: 90 })), "bad");
  assert.equal(cellOf("cpu", { ...a, spark: [1, 2] }), "250m 85% ▅█");
  assert.equal(cellOf("cpu", amount()), "250m");
  assert.equal(cellOf("cpu", undefined), "");
  assert.deepEqual(sharesOf("cpu", a), ["85% of the limit (1)", "250% of the request (100m)"]);
  assert.deepEqual(sharesOf("cpu", amount()), ["no request or limit"]);
  assert.equal(usageText(null), "");
  assert.deepEqual(columnsOf([[1, 1, 9], [2, 5, 8], [3, 2, 7]], 1, 2), [5, 2], "a peak isn't averaged away");
});

test("taint and image as typed", () => {
  for (const ok of ["gpu=yes:NoSchedule", "a.io/x:PreferNoSchedule", "gpu:NoSchedule-", "gpu-", " x=:NoExecute- "]) assert.equal(parseTaint(ok), ok.trim(), ok);
  for (const bad of ["", "-", "gpu", "gpu=yes", "gpu:Nope", "a b:NoSchedule", "x:NoExecute", null]) assert.equal(parseTaint(bad), null, String(bad));
  assert.match(taintProblem("x:NoExecute"), /drain the node instead/);
  assert.equal(taintProblem("x"), "Invalid value.");
  assert.deepEqual(["", "busybox:1.36", "-x", "a b", "a;b"].map(parseImage), ["", "busybox:1.36", null, null, null]);
});

const pod = (name, extra) => ({ ns: "shop", name, uid: `u-${name}`, losses: [], stuck: null, unchecked: false, owner: "ReplicaSet/web", unmanaged: false, empty_dirs: [], budget: null, blocked: false, ...extra });
const PLAN = { leaving: [pod("web"), pod("cache", { empty_dirs: ["tmp"], losses: ["local_data"] }), pod("held", { budget: "b: no pod can leave for now", blocked: true }), pod("alone", { owner: null, unmanaged: true, losses: ["unmanaged"] }), pod("db", { owner: "StatefulSet/db", stuck: "volume d attached to this node", losses: ["stuck"] })], staying: [{ ns: "kube-system", name: "ds", why: "DaemonSet" }], cordoned: false, budgets_unknown: null, running: null, unread: [], room: { nodes: 1, moving: 4, on: 1, asked: [2, 4 * 2 ** 30], free: [0.5, 8 * 2 ** 30], cut: 3, single: 2 } };
const ACCEPT = { "u-web": [], "u-cache": ["local_data"], "u-held": [], "u-alone": ["unmanaged"], "u-db": ["stuck"] };

test("a drain in words: what is lost first, then what blocks", () => {
  assert.deepEqual(planLines(PLAN).map((l) => [l.name, l.tone]), [["shop/alone", "bad"], ["shop/db", "bad"], ["shop/held", "warn"], ["shop/cache", "warn"], ["shop/web", null]]);
  assert.equal(planSummary(PLAN), "5 pods will be evicted: 1 lost for good, 1 won't restart elsewhere, 1 blocked by a budget, 1 loses local data.");
  assert.match(planSummary({ leaving: [] }), /No pod/);
  assert.deepEqual(hardOf(PLAN).map((p) => p.name), ["alone", "db"]);
  assert.deepEqual(acceptOf(PLAN), ACCEPT);
  assert.equal(acceptText(PLAN), "losing shop/alone for good; 1 pod stopped while this node is cordoned");
  assert.equal(planLines({ leaving: [{ ns: "shop", name: "job", uid: "j", owner: "Job/migrate", finished: true }] })[0].text, "already finished: only removed");
  assert.ok(!planLines(PLAN).find((l) => l.name === "shop/db").text.includes("recreated"), "never promised");
  const d = { id: 1, node: "node-1", state: "running", message: null, pods: [{ ns: "shop", name: "web", step: "gone" }, { ns: "shop", name: "held", step: "blocked", note: "budget b" }] };
  assert.equal(progressText(d), "1/2 pods gone, 1 blocked");
  assert.deepEqual(progressLines(d).map((l) => l.text), ["blocked: budget b", "gone"]);
  assert.deepEqual(activityLines({ drains: [d], debug_pods: [{ ns: "default", name: "node-debugger-node-1-x", node: "node-1", phase: "Succeeded" }] }).map((l) => l.text),
    ["Drain of node-1: 1/2 pods gone, 1 blocked", "Debug pod on node-1: default/node-debugger-node-1-x (to delete)"]);
  assert.deepEqual(activityLines(null), []);
});

test("room elsewhere: too small, none, and unknown is never fine", () => {
  const lines = (room, extra) => roomLines({ ...PLAN, room: { ...PLAN.room, ...room }, ...extra });
  assert.deepEqual(lines({}).map((l) => l.tone), ["bad", "warn"]);
  assert.equal(lines({})[0].text, "4 pods can move elsewhere, requesting CPU 2, mem 4Gi. Free on 1 node that accepts them: CPU 500m, mem 8Gi. Not everything will fit.");
  assert.equal(lines({})[1].text, "3 workloads cut off, with no ready pod elsewhere, 2 of them with a single replica.");
  assert.deepEqual(lines({ free: [3, 8 * 2 ** 30], cut: 0 }).map((l) => l.tone), [null]);
  assert.deepEqual(lines({ moving: 0, asked: [0, 0], cut: 0 }), [], "nothing to place: each stuck pod says why");
  assert.match(lines({ nodes: 0 })[0].text, /No other node is open/);
  const blind = lines({ nodes: null, free: null, cut: null }, { unread: ["nodes"] });
  assert.deepEqual(blind.map((l) => l.tone), ["warn", "warn", "warn"]);
  assert.match(blind[0].text, /could not be checked/);
});

test("keys: node keys only on nodes; read-only refuses them, not the metrics", () => {
  const on = (kind, readOnly) => (k) => actionFor(k, { kind, hasSelection: true, readOnly }).cmd ?? null;
  assert.deepEqual(["m", "b", "o", "t", "ctrl-o"].map(on("Node", false)), ["metrics", "debug", "cordon", "taint", "drain"]);
  assert.deepEqual(["m", "b", "o", "t", "ctrl-o"].map(on("Pod", false)).slice(0, 2), ["metrics", "debug"]);
  for (const k of ["o", "t", "ctrl-o"]) assert.ok(actionFor(k, { kind: "Pod", hasSelection: true, readOnly: false }).na, k);
  for (const k of ["b", "o", "t", "ctrl-o"]) assert.ok(actionFor(k, { kind: "Node", hasSelection: true, readOnly: true }).disabled, k);
  assert.equal(actionFor("m", { kind: "Node", hasSelection: true, readOnly: true }).cmd, "metrics");
});

// ---- views -------------------------------------------------------------------------------------

function scriptFetch(routes) {
  const calls = [];
  globalThis.fetch = async (url, init = {}) => {
    const u = new URL(url);
    calls.push({ path: u.pathname, q: Object.fromEntries(u.searchParams), method: init.method, body: init.body ? JSON.parse(init.body) : undefined });
    let a = routes[u.pathname] ?? { status: 404, body: { message: "no route" } };
    if (typeof a === "function") a = a(calls.at(-1));
    return { ok: a.status < 300, status: a.status, text: async () => JSON.stringify(a.body) };
  };
  return calls;
}
const ok = (body) => ({ status: 200, body });
const acts = (calls) => calls.filter((c) => c.method !== "GET");
function fakeCx() {
  const cx = { tasks: [], notify() {}, spawn(f) { const p = f(cx); cx.tasks.push(p); return p; }, stop_propagation() {}, timer: { every() {}, after() {} } };
  cx.settle = async () => { for (let i = 0; i < 20 && cx.tasks.length; i++) await Promise.all(cx.tasks.splice(0)); };
  return cx;
}
const key = (k, control = false) => ({ keystroke: control ? `ctrl-${k}` : k, key: k, key_char: control ? undefined : k, modifiers: { shift: false, control, alt: false, platform: false } });
const NODE = { id: "v1/nodes", kind: "Node", namespaced: false };
const NODES = (status, extra = {}) => ({ rev: 1, total: 1, complete: true, error: null, rows: [{ uid: "n1", name: "node-1", cells: ["node-1", status] }],
  columns: [{ name: "Name", type: "string", priority: 0 }, { name: "Status", type: "string", priority: 0 }, { name: "CPU", type: "cpu", priority: 0 }, { name: "MEM", type: "mem", priority: 0 }],
  metrics: { state: "ok", items: { n1: { cpu: amount({ pct_allocatable: 95, allocatable: 4, spark: [1, 2] }), mem: amount() } } }, ...extra });
const CLUSTERS = [{ context: "orbstack", current: true, policy: { mode: "normal", confirm: "normal", prod: false }, status: { reachable: true } }];

async function nodesView(status, activity = {}, extra) {
  setShared("kommand.res", NODE);
  const calls = scriptFetch({ "/v1/clusters": ok(CLUSTERS), "/v1/table": ok(NODES(status, extra)), "/v1/nodes/activity": ok({ drains: [], debug_pods: [], ...activity }) });
  const cx = fakeCx(), self = { handle: { focus() {} } };
  res.init(self, cx);
  res.tick(self, cx); await cx.settle();
  res.onKey(self, key("down"), cx);
  return { self, cx, calls };
}

test("Resources on nodes: o closes or reopens by status; t, b, ctrl-o and m open their dialogs", async () => {
  let v = await nodesView("Ready");
  for (const k of [key("o"), key("t"), key("b"), key("o", true), key("m")]) res.onKey(v.self, k, v.cx);
  assert.deepEqual(host.overlays.map((o) => [o.props.view, o.props.action, o.props.name]),
    [["confirm", "cordon", "node-1"], ["confirm", "taint", "node-1"], ["confirm", "debug", "node-1"], ["drain", undefined, "node-1"], ["metrics", undefined, "node-1"]]);
  assert.equal(host.overlays[2].props.ns, "default", "every namespace shown: the debug pod goes in default");
  assert.doesNotThrow(() => res.render(v.self, v.cx));
  host.overlays = [];
  v = await nodesView("Ready,SchedulingDisabled");
  res.onKey(v.self, key("o"), v.cx);
  assert.equal(host.overlays[0].props.action, "uncordon");
  assert.equal(isCordoned(undefined, undefined), false);
});

test("Resources on nodes: drains and leftover debug pods show; no metrics-server is only a note", async () => {
  const { self, cx, calls } = await nodesView("Ready", { drains: [{ id: 3, ctx: "orbstack", node: "node-1", state: "running", pods: [] }], debug_pods: [{ ns: "default", name: "node-debugger-node-1-x", node: "node-1", phase: "Running" }] },
    { metrics: { state: "absent", message: "metrics-server is not installed", raw: null, items: {} } });
  assert.equal(calls.filter((c) => c.path === "/v1/nodes/activity").length, 1);
  assert.equal(self.activity.drains.length, 1);
  assert.equal(self.error ?? null, null);
  assert.doesNotThrow(() => res.render(self, cx));
});

function dialog(mod, props, routes) {
  const calls = scriptFetch(routes);
  host.props = () => ({ overlay: "ov1", ctx: "orbstack", ...props });
  const cx = fakeCx(), self = { handle: { focus() {} } };
  mod.init(self, cx);
  self.input = { value: () => self.typed ?? "", set_value(v) { self.shown = v; }, focus() {}, release() {} };
  return { self, cx, calls };
}

test("drain dialog: off until the lost pods are accepted and, on prod, the name typed; then it follows", async () => {
  const p = { view: "drain", name: "node-1", strict: true, prod: true };
  const { self, cx, calls } = dialog(drain, p, { "/v1/nodes/drain-plan": ok(PLAN), "/v1/actions/drain": ok({ id: 7 }), "/v1/drains/7": ok({}) });
  assert.doesNotThrow(() => drain.render(self));
  await cx.settle();
  assert.equal(drain.canStart(self, p), false, "just read");
  self.planAt -= drain.READ_MS;
  self.typed = "node-1";
  assert.equal(drain.canStart(self, p), false, "a pod would be lost");
  drain.onKey(self, key("l", true), cx);
  assert.equal(self.accepted, false, "ctrl-l opens logs elsewhere");
  drain.onKey(self, key("space"), cx);
  self.typed = "dc";
  assert.equal(drain.canStart(self, p), false, "not the name");
  drain.start(self, cx); await cx.settle();
  assert.equal(acts(calls).length, 0);
  self.typed = "node-1";
  assert.doesNotThrow(() => drain.render(self));
  drain.start(self, cx); drain.start(self, cx); await cx.settle();
  assert.deepEqual(acts(calls).map((c) => c.body), [{ ctx: "orbstack", name: "node-1", accept: ACCEPT, confirm: { confirmed: true, typed: "node-1" } }]);
  self.data = { drains: [{ id: 7, ctx: "orbstack", node: "node-1", state: "running", message: null, pods: [] }] };
  assert.doesNotThrow(() => drain.render(self));
  assert.equal(drain.canStart(self, p), false, "one at a time");
  drain.onKey(self, key("d", true), cx); await cx.settle();
  assert.equal(acts(calls).at(-1).path, "/v1/drains/7");
  self.data.drains[0].state = "stopped";
  assert.doesNotThrow(() => drain.render(self));
  self.followed = null;
  assert.equal(drain.drainOf(self), null, "an older drain doesn't hide the plan");
});

test("drain dialog: a pod that came since is said, and must be accepted again", async () => {
  const p = { view: "drain", name: "node-1", strict: false };
  const { self, cx, calls } = dialog(drain, p, { "/v1/nodes/drain-plan": ok(PLAN), "/v1/actions/drain": { status: 409, body: { error: "plan_changed", message: "Not in the accepted plan: shop/new" } } });
  await cx.settle();
  self.planAt -= drain.READ_MS; self.accepted = true;
  drain.start(self, cx); await cx.settle();
  assert.match(self.problem.message, /shop\/new/);
  assert.equal(self.accepted, false);
  assert.equal(calls.filter((c) => c.path === "/v1/nodes/drain-plan").length, 2);
});

test("drain dialog: a kommandd restart is said; the plan is read again, nothing accepted nor typed is kept", async () => {
  const p = { view: "drain", name: "node-1", strict: true };
  const { self, cx, calls } = dialog(drain, p, { "/v1/nodes/drain-plan": ok({ ...PLAN, cordoned: true }) });
  await cx.settle();
  const running = { drains: [{ id: 7, ctx: "orbstack", node: "node-1", state: "running", pods: [] }] };
  self.typed = "node-1"; self.accepted = true; self.followed = 7;
  drain.watch(self, { drains: [] }, cx);
  assert.equal(self.lost, false, "just asked: not listed yet");
  drain.watch(self, running, cx);
  drain.watch(self, { drains: [] }, cx); await cx.settle();
  assert.deepEqual([self.lost, self.typed, self.shown, self.accepted, self.followed], [true, "", "", false, null]);
  assert.equal(calls.filter((c) => c.path === "/v1/nodes/drain-plan").length, 2);
  self.data = { drains: [] };
  assert.doesNotThrow(() => drain.render(self));
  self.lost = false;
  drain.watch(self, running, cx);
  drain.watch(self, { drains: [{ ...running.drains[0], state: "done" }] }, cx);
  drain.watch(self, { drains: [] }, cx);
  assert.equal(self.lost, false, "over, then removed from the list");
});

test("drain dialog: once started nothing stays armed, whatever becomes of the drain", async () => {
  const p = { view: "drain", name: "node-1", strict: true };
  const answers = { "/v1/nodes/drain-plan": ok(PLAN), "/v1/actions/drain": ok({ id: 7 }) };
  const listed = (state) => ({ drains: [{ id: 7, ctx: "orbstack", node: "node-1", state, message: null, pods: [] }] });
  for (const [then, lost] of [[["running", "stopped"], false], [["running"], true], [[], true]]) {
    const { self, cx, calls } = dialog(drain, p, answers);
    await cx.settle();
    self.planAt -= drain.READ_MS; self.accepted = true; self.typed = "node-1";
    drain.start(self, cx); await cx.settle();
    for (const state of then) { self.data = listed(state); drain.watch(self, self.data, cx); drain.render(self); }
    self.data = { drains: [] };
    for (let i = 0; i < 3; i++) drain.watch(self, self.data, cx);
    await cx.settle();
    if (self.plan) self.planAt -= drain.READ_MS;
    assert.ok(self.plan, "a new plan is read");
    assert.deepEqual([self.lost, self.accepted, self.typed, drain.canStart(self, p)], [lost, false, "", false], then.join());
    drain.onKey(self, key("enter"), cx); await cx.settle();
    assert.equal(acts(calls).length, 1, "↵ starts no second drain");
  }
});

test("confirm: a taint needs a valid one; debug sends kind and image, then opens a terminal", async () => {
  const p = { view: "confirm", action: "taint", res: "v1/nodes", kind: "Node", ns: "", name: "node-1", strict: false };
  let d = dialog(confirm, p, { "/v1/nodes/taints": ok({ taints: ["a:NoSchedule"] }), "/v1/actions/taint": ok({ message: "ok" }) });
  await d.cx.settle();
  assert.equal(d.self.info, "Current taints: a:NoSchedule");
  d.self.extra = "nope";
  assert.equal(confirm.canSend(d.self, p), false);
  d.self.extra = "a:NoSchedule-";
  assert.doesNotThrow(() => confirm.render(d.self, d.cx));
  confirm.send(d.self, d.cx); await d.cx.settle();
  assert.equal(acts(d.calls)[0].body.taint, "a:NoSchedule-");
  const q = { ...p, action: "debug", ns: "default" };
  d = dialog(confirm, q, { "/v1/actions/debug": ok({ argv: ["sh"], title: "Node" }) });
  d.self.extra = "";
  confirm.send(d.self, d.cx); await d.cx.settle();
  assert.deepEqual(acts(d.calls)[0].body, { ctx: "orbstack", ns: "default", name: "node-1", kind: "node", image: "", confirm: { confirmed: true, typed: null } });
  assert.deepEqual(host.runs.at(-1)?.[1]?.argv, ["sh"]);
});

test("metrics dialog: every state draws; the period changes only with Prometheus", () => {
  const { self, cx } = dialog(metrics, { view: "metrics", res: "v1/pods", kind: "Pod", ns: "shop", name: "web" }, {});
  const usage = { cpu: amount({ pct_limit: 95, limit: 1 }), mem: amount() };
  for (const data of [null, { usage: null, note: { state: "absent", message: "metrics-server is not installed", raw: "404" }, points: [], prometheus: false },
    { usage, note: { state: "ok" }, points: [[1000, 0.1, 5], [1030, 0.2, 6]], prometheus: false }, { usage: null, note: { state: "ok" }, points: [], prometheus: true, error: { message: "Prometheus is not answering" } }]) {
    self.data = data;
    assert.doesNotThrow(() => metrics.render(self));
    metrics.onKey(self, key("right"), cx);
  }
  assert.equal(self.at, 1);
});

test("drain options: seconds for each pod, minutes before giving up; anything else is said", async () => {
  const { parseDrain } = await import("../logic/nodes.js");
  assert.deepEqual([parseDrain(""), parseDrain("grace=0 timeout=90")], [{}, { grace: 0, timeout: 90 }]);
  for (const bad of ["grace", "timeout=0", "grace=-1", "timeout=2000"]) assert.ok(parseDrain(bad).error, bad);
});
