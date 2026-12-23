// The Ressources view, the confirm dialog and the detail dialog against a scripted host and kommandd:
// the long poll, what each key does, what each answer of kommandd shows. Drawing is only checked not to
// throw (layout and paint are `herdr-app check`'s).
import { test, before, beforeEach, afterEach, mock } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, textOf, api, res, confirm, detail, edit, forwards;
before(async () => {
  ({ host, resetHost, setShared, shared, textOf } = await import("./stub-host.js"));
  api = await import("../api.js");
  res = await import("../views/resources.js");
  confirm = await import("../views/confirm.js");
  detail = await import("../views/detail.js");
  edit = await import("../views/edit.js");
  forwards = await import("../views/forwards.js");
});

const CLUSTERS = [
  { context: "orbstack", current: true, policy: { mode: "normal", confirm: "normal", prod: false }, status: { reachable: true } },
  { context: "acme-cloud", current: false, policy: { mode: "normal", confirm: "normal", prod: true }, status: { reachable: true } },
  { context: "staging", current: false, policy: { mode: "read-only", confirm: "normal", prod: false }, status: { reachable: true } },
];
const COLUMNS = [{ name: "Name", type: "string", priority: 0 }, { name: "Status", type: "string", priority: 0 }, { name: "Age", type: "string", priority: 0 }, { name: "IP", type: "string", priority: 1 }];
const row = (name, ns = "default") => ({ uid: `u-${name}`, name, namespace: ns, cells: [name, "Running", "5m", "10.0.0.1"] });
const table = (rev, names, extra = {}) => ({ rev, total: names.length, columns: COLUMNS, rows: names.map((n) => row(n)), complete: true, error: null, ...extra });

/** kommandd scripted by path: `routes[path prefix]` answers {status, body} (a function gets the request). */
function scriptFetch(routes) {
  const calls = [];
  globalThis.fetch = async (url, init = {}) => {
    const u = new URL(url);
    calls.push({ path: u.pathname, q: Object.fromEntries(u.searchParams), method: init.method, body: init.body ? JSON.parse(init.body) : undefined });
    const key = Object.keys(routes).find((p) => u.pathname === p);
    let a = key ? routes[key] : { status: 404, body: { message: "no route" } };
    if (typeof a === "function") a = a(calls.at(-1));
    if (a instanceof Error) throw a;
    const text = JSON.stringify(a.body ?? null);
    return { ok: a.status >= 200 && a.status < 300, status: a.status, text: async () => text };
  };
  return calls;
}
/** The changes asked (a dialog also reads /v1/managed when it opens). */
const acts = (calls) => calls.filter((c) => c.method !== "GET");
const tables = (calls) => calls.filter((c) => c.path === "/v1/table");

function fakeCx() {
  const cx = {
    notified: 0, tasks: [], afters: [],
    notify() { cx.notified++; },
    spawn(f) { const p = f(cx); cx.tasks.push(p); return p; },
    stop_propagation() { cx.stopped = true; },
    timer: { every() {}, after(ms, f) { cx.afters.push(f); } },
  };
  cx.settle = async () => { for (let i = 0; i < 20 && cx.tasks.length; i++) await Promise.all(cx.tasks.splice(0)); };
  return cx;
}
const key = (keystroke, key_char = keystroke, mods = {}) => ({ keystroke, key: keystroke.split("-").at(-1), key_char, modifiers: { shift: false, control: false, alt: false, platform: false, ...mods } });

/** A Ressources view, initialised as in a window (not `check`), on screen. */
function view(cx) {
  const self = { handle: { focus() { self.focused = (self.focused ?? 0) + 1; } } };
  res.init(self, cx);
  return self;
}

beforeEach(() => {
  resetHost();
  api.forgetToken();
  api.clearCache();
  setShared("kommand.ctx", "orbstack");
  setShared("kommand.ns", "default");
  host.focused = () => ({ space: "s1", tab: "t1" });
  host.panes = () => [{ pane: "p1", tab: "t1", mod: "kommand" }];
  mock.timers.enable({ apis: ["Date"], now: 1_000_000 });
});
afterEach(() => mock.timers.reset());

// ---- long poll ---------------------------------------------------------------------------------

test("long poll: first request answers at once, the next waits for a change (since=rev&wait=20)", async () => {
  const calls = scriptFetch({ "/v1/table": { status: 200, body: table(7, ["web-1", "web-2"]) }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  assert.deepEqual(tables(calls).map((c) => [c.q.res, c.q.ns, c.q.since, c.q.wait]), [["v1/pods", "default", undefined, undefined]]);
  assert.equal(res.rowsOf(self).length, 2);
  mock.timers.tick(1000);
  res.tick(self, cx);
  await cx.settle();
  assert.deepEqual(tables(calls).slice(1).map((c) => [c.q.since, c.q.wait]), [["7", "20"]]);
  res.close(self);
});

test("long poll: nothing while the pane isn't on screen, and nothing after close", async () => {
  const calls = scriptFetch({ "/v1/table": { status: 200, body: table(1, ["a"]) }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  host.focused = () => ({ space: "s1", tab: "t-other" });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  assert.equal(tables(calls).length, 0);
  host.window = () => ({ visible: false });
  host.focused = () => ({ space: "s1", tab: "t1" });
  res.tick(self, cx); await cx.settle();
  assert.equal(tables(calls).length, 0, "hidden window");
  host.window = () => ({ visible: true });
  res.tick(self, cx); await cx.settle();
  assert.equal(tables(calls).length, 1, "on screen again: loads by itself");
  await res.close(self);
  mock.timers.tick(5000);
  res.tick(self, cx); await cx.settle();
  assert.equal(tables(calls).length, 1, "closed");
});

test("long poll: another namespace or resource starts over without since; stale rows never show", async () => {
  let rev = 3;
  const calls = scriptFetch({ "/v1/table": () => ({ status: 200, body: table(rev++, ["a"]) }), "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  setShared("kommand.ns", "kube-system");
  assert.deepEqual(res.rowsOf(self), [], "the old namespace's rows are gone before any tick sees the change");
  assert.equal(res.keyContext(self).hasRow, false);
  res.tick(self, cx);
  assert.equal(self.table, null, "the old namespace's rows are dropped at once");
  await cx.settle();
  setShared("kommand.res", { id: "v1/nodes", kind: "Node", namespaced: false });
  res.tick(self, cx); await cx.settle();
  assert.deepEqual(tables(calls).map((c) => [c.q.res, c.q.ns, c.q.since]), [["v1/pods", "default", undefined], ["v1/pods", "kube-system", undefined], ["v1/nodes", undefined, undefined]]);
});

test("a context switch before the next tick: ctrl-d acts on no row of the old table (no confirm opens)", async () => {
  const { self, cx } = await loaded("staging", table(1, ["api"]));
  setShared("kommand.ctx", "other");
  res.onKey(self, key("ctrl-d", undefined, { control: true }), cx);
  assert.equal(host.overlays.length, 0, "no confirm for the old context's row under the new context");
  assert.equal(self.flash.text, "No row selected");
  assert.equal(self.table, null, "the key reconciled the view first");
  assert.doesNotThrow(() => res.render(self, cx));
});

test("a reply for the old context that lands before any tick saw the switch is dropped", async () => {
  let release;
  const gate = new Promise((ok) => { release = ok; });
  const asked = [];
  scriptFetch({ "/v1/clusters": { status: 200, body: CLUSTERS } });
  const base = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    const u = new URL(url);
    if (u.pathname !== "/v1/table") return base(url, init);
    asked.push(u.searchParams.get("ctx"));
    if (asked.length > 1) return new Promise(() => {}); // the follow-up request: stays in flight
    await gate;
    const t = JSON.stringify(table(1, ["old-row"]));
    return { ok: true, status: 200, text: async () => t };
  };
  const cx = fakeCx();
  const self = view(cx); // orbstack's first request in flight
  setShared("kommand.ctx", "acme-cloud"); // no tick runs
  release();
  for (let i = 0; i < 20; i++) await new Promise((ok) => setImmediate(ok));
  assert.equal(self.table, null, "orbstack's rows were not stored");
  assert.deepEqual(res.rowsOf(self), []);
  assert.deepEqual(asked, ["orbstack", "acme-cloud"], "the reply handler asked again, for the new context");
});

test("long poll: kommandd down → plain error in place of the rows, retried every 5 s, rows back by themselves", async () => {
  let down = true;
  const calls = scriptFetch({ "/v1/table": () => (down ? new Error("connect ECONNREFUSED") : { status: 200, body: table(2, ["a"]) }), "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  assert.equal(self.error.message, "kommandd is not answering");
  assert.match(self.error.raw, /ECONNREFUSED/);
  assert.doesNotThrow(() => res.render(self, cx));
  mock.timers.tick(4000); res.tick(self, cx); await cx.settle();
  assert.equal(tables(calls).length, 1, "not before 5 s");
  down = false;
  mock.timers.tick(1100); res.tick(self, cx); await cx.settle();
  assert.equal(self.error, null);
  assert.equal(res.rowsOf(self).length, 1);
});

test("long poll: a table error (bad filter) shows its message and waits 5 s, not a busy loop", async () => {
  const bad = table(4, ["a"], { error: { kind: "bad_filter", message: "Invalid filter: unclosed parenthesis", raw: "regex parse error" } });
  const calls = scriptFetch({ "/v1/table": { status: 200, body: bad }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  assert.equal(self.error.message, "Invalid filter: unclosed parenthesis");
  assert.equal(self.error.kind, "bad_filter");
  mock.timers.tick(3000); res.tick(self, cx); await cx.settle();
  assert.equal(tables(calls).length, 1);
  assert.deepEqual(res.keyContext(self).hasRow, false, "no row actions on an error");
});

// ---- keys --------------------------------------------------------------------------------------

async function loaded(clusterCtx = "orbstack", body = table(5, ["web-1", "web-2"])) {
  setShared("kommand.ctx", clusterCtx);
  const calls = scriptFetch({ "/v1/table": { status: 200, body }, "/v1/clusters": { status: 200, body: CLUSTERS },
    "/v1/actions/terminal": (c) => ({ status: 200, body: { argv: ["kubectl", "--context", clusterCtx, "logs"], title: `Logs · ${c.body.ns}/${c.body.pod} · ${clusterCtx}` } }) });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  return { self, cx, calls };
}

test("keys: ↓ selects the next row; ↵ opens a pod's containers, y and d the detail dialog on it", async () => {
  const { self, cx } = await loaded();
  res.onKey(self, key("down", undefined), cx);
  assert.equal(self.selUid, "u-web-2");
  res.onKey(self, key("enter", "\n"), cx);
  assert.deepEqual([host.overlays[0].props.view, host.overlays[0].props.name], ["containers", "web-2"]);
  host.overlays.length = 0;
  res.onKey(self, key("y"), cx);
  res.onKey(self, key("d"), cx);
  assert.deepEqual(host.overlays.map((o) => [o.props.view, o.props.mode, o.props.name, o.props.ns, o.props.res]), [["detail", "yaml", "web-2", "default", "v1/pods"], ["detail", "describe", "web-2", "default", "v1/pods"]]);
  assert.ok(cx.stopped);
});

test("marks: x and ctrl-x mark rows, one dialog names them all; Esc unmarks", async () => {
  const { self, cx } = await loaded("acme-cloud", table(5, ["a", "b", "c", "d"]));
  res.onKey(self, key("x"), cx);
  assert.deepEqual([[...self.marks.keys()], self.at], [["u-a"], 1], "marked, and on to the next");
  res.onKey(self, key("down", undefined), cx);
  res.onKey(self, key("ctrl-x", undefined, { control: true }), cx);
  assert.deepEqual([...self.marks.keys()], ["u-a", "u-b", "u-c"]);
  assert.match(textOf(res.render(self, cx)), /3 marked/);
  res.onKey(self, key("ctrl-d", undefined, { control: true }), cx);
  const p = host.overlays.at(-1).props;
  assert.deepEqual([p.name, p.strict, p.lines.map((l) => l.text), p.send.path], ["3 objects", true, ["default/a", "default/b", "default/c"], "/v1/actions/many"]);
  assert.deepEqual(p.send.body.items[0], { ns: "default", name: "a", uid: "u-a" });
  res.render(self, cx);
  assert.equal(self.marks.size, 3, "the dialog may be left: they stay");
  setShared("kommand.many", Date.now()); res.render(self, cx);
  assert.equal(self.marks.size, 0, "done: they go");
  res.onKey(self, key("x"), cx); res.onKey(self, key("escape", undefined), cx);
  assert.equal(self.marks.size, 0);
});

test("marks: a node filtered out still counts, so cordon never turns into uncordon; a node's key goes through the frame", async () => {
  const { self, cx } = await loaded();
  self.marks.set("u-1", { ns: "", name: "n1", uid: "u-1", res: { id: "v1/nodes", kind: "Node" }, cordoned: false });
  self.marks.set("u-2", { ns: "", name: "n2", uid: "u-2", res: { id: "v1/nodes", kind: "Node" }, cordoned: true });
  res.perform(self, { cmd: "cordon" }, cx);
  assert.equal(host.overlays.at(-1).props.action, "cordon", "one is open, though no row shows it");
  self.marks.delete("u-1");
  res.perform(self, { cmd: "cordon" }, cx);
  assert.equal(host.overlays.at(-1).props.action, "uncordon");
});

test("several objects: the dialog says how many namespaces, and what Argo CD manages", async () => {
  const confirm = await import("../views/confirm.js"), cx = fakeCx(), self = { handle: { focus() {} } };
  const items = [{ ns: "a", name: "x", uid: "1" }, { ns: "b", name: "y", uid: "2" }];
  host.props = () => ({ view: "confirm", ctx: "orbstack", ns: "", name: "2 objects", action: "scale", many: "2 × Deployment", send: { path: "/v1/actions/many", body: { res: "apps/v1/deployments", action: "scale", items } } });
  scriptFetch({ "/v1/managed": (c) => ({ status: 200, body: { warning: c.q.name === "x" ? "Argo" : null } }) });
  confirm.init(self, cx); await cx.settle();
  const text = textOf(confirm.render(self, cx));
  assert.match(text, /2 namespaces/); assert.match(text, /Argo CD manages 1 of them/);
});

test("ctrl-z: asks kommandd for the faulty rows only, says how many are hidden", async () => {
  const { self, cx, calls } = await loaded("orbstack", table(5, [], { hidden: 12 }));
  res.onKey(self, key("ctrl-z", undefined, { control: true }), cx); await cx.settle();
  assert.equal(tables(calls).at(-1).q.faults, "true");
  assert.match(textOf(res.render(self, cx)), /12 hidden.*Nothing wrong in default/);
});

test("every workload in one table: the keys act on the kind the row says", async () => {
  setShared("kommand.res", { id: "kommand/workloads", kind: "Workload", namespaced: true });
  const { self, cx } = await loaded("orbstack", { ...table(5, []), columns: [{ name: "Kind", type: "string", priority: 0 }, ...COLUMNS], total: 1, rows: [{ uid: "u1", name: "db", namespace: "default", cells: ["StatefulSet", "db", "1/1", "5m", ""] }] });
  assert.deepEqual([res.subject(self).res, res.subject(self).kind], ["apps/v1/statefulsets", "StatefulSet"]);
  res.onKey(self, key("ctrl-r", undefined, { control: true }), cx);
  assert.deepEqual([host.overlays.at(-1).props.action, host.overlays.at(-1).props.res], ["restart", "apps/v1/statefulsets"]);
});

test("containers: ↵ reads the logs of the one chosen; what can't be done says why", async () => {
  const { containers } = { containers: await import("../views/containers.js") };
  const c = { name: "api", kind: "", state: "running", tone: "ok", running: true, restarts: 0, last: null, message: null, image: "i", ports: [{ port: 8080, name: "http" }], cpu: { now: null }, mem: { now: null }, stdin: false };
  host.props = () => ({ ctx: "orbstack", ns: "default", name: "web-1" });
  const cx = fakeCx(), self = { handle: { focus() {} } };
  containers.init(self, cx);
  self.data = { containers: [{ ...c, name: "init", kind: "init", running: false }, c] };
  containers.onKey(self, key("s"), cx); assert.match(self.flash, /init is not running/);
  containers.onKey(self, key("down", undefined), cx);
  containers.onKey(self, key("a"), cx); assert.match(self.flash, /reads nothing/);
  containers.onKey(self, key("enter", "\n"), cx);
  assert.deepEqual([host.overlays.at(-1).props.view, host.overlays.at(-1).props.only], ["logs", "api"]);
  containers.onKey(self, key("f"), cx);
  assert.deepEqual([host.overlays.at(-1).props.action, host.overlays.at(-1).props.value], ["forward", 8080]);
  assert.match(textOf(containers.render(self, cx)), /api.*running/);
  containers.close?.(self);
});

test("from YAML: what it would do first, then a dialog that sends the same digest", async () => {
  const files = await import("../views/files.js");
  host.props = () => ({ view: "files", ctx: "acme-cloud", ns: "default", strict: true, prod: true, overlay: "o" });
  const calls = scriptFetch({ "/v1/files": { status: 200, body: { objects: [{ kind: "ConfigMap", ns: "default", name: "a" }], digest: "d1", expect: "a", ns: "default", diff: "+x: 1" } } });
  const cx = fakeCx(), self = { handle: { focus() {} } };
  files.init(self, cx);
  self.path = { value: () => "~/a.yaml", focus() {}, release() {} };
  files.check(self, cx); await cx.settle();
  assert.deepEqual([calls[0].body.path, calls[0].body.dry_run, self.step], ["~/a.yaml", true, "plan"]);
  assert.match(textOf(files.render(self, cx)), /ConfigMap default\/a/);
  files.onKey(self, key("enter", "\n"), cx);
  const p = host.overlays.at(-1).props;
  assert.deepEqual([p.strict, p.name, p.send.body], [true, "a", { path: "~/a.yaml", digest: "d1", delete: false }]);
  // the namespace named is the objects' own, not the one shown behind; the request keeps the latter as the default
  const placed = (...objects) => { self.plan.objects = objects; files.ask(self, true); return host.overlays.at(-1).props; };
  const far = placed({ kind: "ConfigMap", ns: "payments", name: "a" });
  assert.deepEqual([far.place, far.ns], ["payments", "default"]);
  const d = dialog(far); assert.match(textOf(confirm.render(d.self, d.cx)), /Namespace payments/);
  assert.equal(placed({ kind: "A", ns: "payments", name: "a" }, { kind: "B", name: "b" }).place, "2 namespaces: payments, default");
});

test("keys: l opens the logs of the pod, over the table", async () => {
  const { self, cx, calls } = await loaded();
  res.onKey(self, key("l"), cx);
  await cx.settle();
  assert.deepEqual(host.overlays.at(-1).props, { view: "logs", ctx: "orbstack", res: "v1/pods", kind: "Pod", ns: "default", name: "web-1", prod: false });
  assert.equal(calls.filter((c) => c.path === "/v1/actions/terminal").length, 0);
});

test("keys: s asks kommandd for the pod's shell and opens the terminal window; a strict answer asks for the name", async () => {
  const { self, cx } = await loaded();
  let strict = false;
  const calls = scriptFetch({ "/v1/shell/target": { status: 200, body: { pod: "web-1", uid: "u-web-1", container: "api", containers: ["api"], prod: true } },
    "/v1/shell/pod": () => (strict ? { status: 412, body: { message: "type", expect: "web-1" } } : { status: 200, body: { argv: ["sh"], key: "k" } }) });
  host.exec = async () => ({ code: 0, stdout: JSON.stringify({ address: "t1" }), stderr: "" });
  res.onKey(self, key("s"), cx); await cx.settle();
  assert.equal(calls.find((c) => c.path === "/v1/shell/pod").body.uid, "u-web-1");
  assert.equal(host.overlays.at(-1).layout.children[1].content.terminal, "t1");
  strict = true;
  res.onKey(self, key("s"), cx); await cx.settle();
  const o = host.overlays.at(-1);
  assert.deepEqual([o.props.view, o.props.action, o.props.strict, o.props.prod, o.props.name, o.props.ctx], ["confirm", "shell", true, true, "web-1", "orbstack"]);
});

test("keys: ctrl-d opens the confirm dialog; strict on prod, normal elsewhere", async () => {
  let { self, cx } = await loaded();
  res.onKey(self, key("ctrl-d", undefined, { control: true }), cx);
  assert.deepEqual([host.overlays.at(-1).props.action, host.overlays.at(-1).props.strict], ["delete", false]);
  ({ self, cx } = await loaded("acme-cloud"));
  res.onKey(self, key("ctrl-d", undefined, { control: true }), cx);
  const p = host.overlays.at(-1).props;
  assert.deepEqual([p.view, p.action, p.strict, p.prod, p.ctx, p.ns, p.kind, p.name], ["confirm", "delete", true, true, "acme-cloud", "default", "Pod", "web-1"]);
});

test("keys: read-only — ctrl-d and s say why and send nothing; l still opens the logs", async () => {
  const { self, cx, calls } = await loaded("staging");
  const n = calls.length;
  res.onKey(self, key("ctrl-d", undefined, { control: true }), cx);
  assert.equal(self.flash.text, "Read-only on staging");
  res.onKey(self, key("s"), cx);
  assert.equal(self.flash.text, "Read-only on staging");
  assert.equal(host.overlays.length, 0);
  assert.equal(calls.length, n);
  res.onKey(self, key("l"), cx); await cx.settle();
  assert.equal(host.overlays.at(-1).props.view, "logs");
  assert.doesNotThrow(() => res.render(self, cx));
});

test("keys: shift-letter sorts by that column, again flips; ] pages; w widens; : opens the picker", async () => {
  const { self, cx, calls } = await loaded("orbstack", { ...table(5, ["a", "b"]), total: 450 });
  res.onKey(self, key("shift-a", "A", { shift: true }), cx);
  assert.deepEqual([self.q.sort, self.q.desc], ["Age", false]);
  res.onKey(self, key("shift-a", "A", { shift: true }), cx);
  assert.deepEqual([self.q.sort, self.q.desc], ["Age", true]);
  res.onKey(self, key("shift-z", "Z", { shift: true }), cx);
  assert.match(self.flash.text, /No column/);
  res.onKey(self, key("]"), cx);
  assert.equal(self.q.offset, 200);
  res.onKey(self, key("w"), cx);
  assert.equal(self.wide, true);
  res.onKey(self, key("shift-;", ":", { shift: true }), cx);
  assert.deepEqual(host.runs.at(-1), ["kommand.resources", undefined]);
  await cx.settle();
  const last = tables(calls).at(-1).q;
  assert.deepEqual([last.sort, last.desc, last.offset, last.since], ["Age", "true", "200", undefined]);
});

test("keys: the filter field has the keyboard while filtering (l types, it doesn't open logs); Esc leaves", async () => {
  const { self, cx } = await loaded();
  self.filtering = true;
  cx.stopped = false;
  res.onKey(self, key("l"), cx);
  assert.equal(host.runs.length, 0);
  assert.equal(cx.stopped, false, "the key goes on to the field");
  res.onKey(self, key("escape", undefined), cx);
  assert.equal(self.filtering, false);
  assert.ok(self.focused >= 1, "the table has the keyboard again");
});

const DEPLOYS = { id: "apps/v1/deployments", kind: "Deployment", namespaced: true };
/** From the Deployments, sorted, of every namespace: ↵ on the second. */
async function gone(answer = { status: 200, body: { res: "v1/pods", kind: "Pod", namespaced: true, ns: "shop", only: { labels: "app=web" } } }) {
  setShared("kommand.res", DEPLOYS); setShared("kommand.ns", "");
  const { self, cx } = await loaded();
  Object.assign(self.q, { sort: "Age", desc: true });
  const calls = scriptFetch({ "/v1/table": { status: 200, body: table(6, ["web-1", "web-2"]) }, "/v1/clusters": { status: 200, body: CLUSTERS }, "/v1/relations": answer });
  res.onKey(self, key("down", undefined), cx);
  res.onKey(self, key("enter", "\n"), cx);
  res.onKey(self, key("enter", "\n"), cx); // held: asked once
  await cx.settle();
  return { self, cx, calls };
}
const esc = (self, cx) => res.onKey(self, key("escape", undefined), cx);

test("↵ on a Deployment shows its pods, in its namespace; Esc comes back to the same row, sort and namespace", async () => {
  const { self, cx, calls } = await gone();
  const asked = calls.filter((c) => c.path === "/v1/relations");
  assert.deepEqual(asked.map((c) => c.q), [{ ask: "down", ctx: "orbstack", res: DEPLOYS.id, ns: "default", name: "web-2" }]);
  assert.deepEqual([shared("kommand.res").id, shared("kommand.ns"), self.q.filter], ["v1/pods", "shop", "-l app=web"]);
  assert.ok(tables(calls).some((c) => c.q.labels === "app=web" && c.q.ns === "shop"));
  assert.match(textOf(res.render(self)), /Deployment web-2/);
  self.q.filter = "crash"; esc(self, cx);
  assert.equal(self.q.filter, "-l app=web", "a filter typed goes first");
  esc(self, cx); await cx.settle();
  assert.deepEqual([shared("kommand.res").id, shared("kommand.ns"), self.q.filter, self.q.sort, self.q.desc, self.selUid], [DEPLOYS.id, "", "", "Age", true, "u-web-2"]);
  assert.equal(esc(self, cx), false, "the start of the path");
});

test("another namespace chosen by hand forgets the path; nowhere to go is said, and nothing moves", async () => {
  let { self, cx } = await gone();
  assert.equal(res.pathOf(self).length, 1);
  setShared("kommand.ns", "blog");
  assert.equal(res.pathOf(self).length, 0);
  ({ self, cx } = await gone({ status: 400, body: { message: "This Service chooses no pod by labels" } }));
  assert.deepEqual([self.flash.text, shared("kommand.res").id, res.pathOf(self).length], ["This Service chooses no pod by labels", DEPLOYS.id, 0]);
});

test("an answer that comes after the table was changed moves nothing", async () => {
  const { self, cx } = await gone(() => { setShared("kommand.res", { id: "v1/secrets", kind: "Secret", namespaced: true }); return { status: 200, body: { res: "v1/pods", kind: "Pod", namespaced: true, ns: "shop", only: "all" } }; });
  assert.deepEqual([shared("kommand.res").id, self.going], ["v1/secrets", false]);
});

test("keys: other keys (cmd-k, q) go on to the app", async () => {
  const { self, cx } = await loaded();
  cx.stopped = false;
  res.onKey(self, key("cmd-k", "k", { platform: true }), cx);
  res.onKey(self, key("q"), cx);
  assert.equal(cx.stopped, false);
});

test("render: every state draws (loading, rows, all namespaces, wide, empty, filtered, error, no context)", async () => {
  const { self, cx } = await loaded();
  const draw = () => assert.doesNotThrow(() => res.render(self, cx));
  draw();
  setShared("kommand.ns", ""); draw();
  assert.equal(res.columnsOf(self)[0].name, "Namespace");
  self.wide = true; draw();
  assert.ok(res.columnsOf(self).some((c) => c.name === "IP"));
  const t = { selected: "#313244", hover: "#45475a", foreground: "#cdd6f4", muted: "#a6adc8" };
  for (const [i, r] of res.rowsOf(self).entries()) assert.doesNotThrow(() => res.rowEl(self, t, res.columnsOf(self), r, i));
  self.table = { ...self.table, rows: [] }; draw();
  self.q.filter = "zzz"; draw();
  self.error = { message: "Cluster unreachable", raw: "dial tcp" }; self.showRaw = true; draw();
  setShared("kommand.ctx", null); draw();
  self.table = null; self.error = null; draw();
});

test("a delete that found its object gone (404): the row goes from the table until the table changes", async () => {
  const { self, cx } = await loaded();
  setShared("kommand.removed", { ctx: "orbstack", res: "v1/pods", ns: "default", name: "web-1", at: 5 });
  res.render(self, cx);
  assert.deepEqual(res.rowsOf(self).map((r) => r.name), ["web-2"]);
  setShared("kommand.removed", { ctx: "other", res: "v1/pods", ns: "default", name: "web-2", at: 6 });
  res.render(self, cx);
  assert.deepEqual(res.rowsOf(self).map((r) => r.name), ["web-2"], "another context's delete hides nothing here");
  self.rev = 99; // the table moved on: kommandd's rows are the truth again
  assert.deepEqual(res.rowsOf(self).map((r) => r.name), ["web-1", "web-2"]);
});

// ---- confirm dialog ----------------------------------------------------------------------------

const DELETE = { view: "confirm", action: "delete", ctx: "acme-cloud", res: "v1/pods", kind: "Pod", ns: "default", name: "web-1", strict: true, prod: true, overlay: "ov7" };
function dialog(p) {
  host.props = () => p;
  const cx = fakeCx();
  const self = { handle: { focus() {} } };
  confirm.init(self, cx);
  return { self, cx };
}

test("confirm: strict — the button is off until the exact name is typed; the typed name is sent", async () => {
  const calls = scriptFetch({ "/v1/actions/delete": { status: 200, body: { message: "Deleted: Pod default/web-1 on acme-cloud" } } });
  const { self, cx } = dialog(DELETE);
  assert.equal(confirm.canSend(self, DELETE), false);
  self.typed = "web-"; assert.equal(confirm.canSend(self, DELETE), false);
  confirm.send(self, cx); await cx.settle();
  assert.equal(acts(calls).length, 0, "nothing sent with the button off");
  self.typed = "Web-1"; assert.equal(confirm.canSend(self, DELETE), false, "exactly: case counts");
  self.typed = "web-1"; assert.equal(confirm.canSend(self, DELETE), true);
  assert.doesNotThrow(() => confirm.render(self, cx));
  confirm.send(self, cx); await cx.settle();
  assert.deepEqual(acts(calls)[0].body, { ctx: "acme-cloud", res: "v1/pods", ns: "default", name: "web-1", confirm: { confirmed: true, typed: "web-1" } });
  assert.deepEqual(host.closed, ["ov7"]);
  assert.deepEqual(host.notes.map((n) => [n.level, n.body]), [["success", "Deleted: Pod default/web-1 on acme-cloud"]]);
});

test("confirm: normal — sendable at once; the server's 403 / 412 / 400 message shows as-is and the dialog stays", async () => {
  const p = { ...DELETE, ctx: "orbstack", strict: false, prod: false };
  for (const [status, body] of [
    [403, { error: "read_only", message: "Read-only: this cluster refuses any change." }],
    [400, { error: "bad_request", message: "Invalid name: web_1" }],
  ]) {
    resetHost();
    scriptFetch({ "/v1/actions/delete": { status, body } });
    const { self, cx } = dialog(p);
    assert.equal(confirm.canSend(self, p), true);
    confirm.send(self, cx); await cx.settle();
    assert.equal(self.error.message, body.message);
    assert.deepEqual(host.closed, []);
    assert.equal(self.sending, false, "can try again");
    assert.doesNotThrow(() => confirm.render(self, cx));
  }
});

test("confirm: a 412 asking for the name turns the dialog strict, with kommandd's message", async () => {
  const p = { ...DELETE, ctx: "orbstack", strict: false, prod: false };
  const calls = scriptFetch({ "/v1/actions/delete": { status: 412, body: { error: "confirmation_required", message: 'Type "web-1" to confirm.', expect: "web-1" } } });
  const { self, cx } = dialog(p);
  confirm.send(self, cx); await cx.settle();
  assert.equal(acts(calls)[0].body.confirm.typed, null);
  assert.equal(self.error.message, 'Type "web-1" to confirm.');
  assert.equal(self.strict, true);
  assert.equal(confirm.canSend(self, p), false);
});

test("confirm: 404 on delete is not an error — info toast, dialog closes, the row is marked gone", async () => {
  scriptFetch({ "/v1/actions/delete": { status: 404, body: { message: "Already deleted: Pod default/web-1" } } });
  const { self, cx } = dialog({ ...DELETE, strict: false });
  confirm.send(self, cx); await cx.settle();
  assert.deepEqual(host.notes.map((n) => [n.level, n.body]), [["info", "Already deleted: Pod default/web-1"]]);
  assert.deepEqual(host.closed, ["ov7"]);
  const rm = shared("kommand.removed");
  assert.deepEqual([rm.ctx, rm.res, rm.ns, rm.name], ["acme-cloud", "v1/pods", "default", "web-1"]);
  assert.equal(self.error, null);
});

test("confirm: a shell on prod sends the typed pod name, then opens the terminal window", async () => {
  const calls = scriptFetch({ "/v1/shell/pod": { status: 200, body: { argv: ["sh"], key: "k", container: "api" } } });
  host.exec = async () => ({ code: 0, stdout: JSON.stringify({ address: "t7" }), stderr: "" });
  const { self, cx } = dialog({ ...DELETE, action: "shell", shell: { kind: "pod", ctx: "acme-cloud", ns: "default", name: "web-1", uid: "u1", container: "api" } });
  self.typed = "web-1";
  confirm.send(self, cx); await cx.settle();
  const b = calls.find((c) => c.path === "/v1/shell/pod").body;
  assert.deepEqual([b.name, b.uid, b.container, b.confirm], ["web-1", "u1", "api", { confirmed: true, typed: "web-1" }]);
  assert.equal(host.overlays.at(-1).layout.children[1].content.terminal, "t7");
});

test("confirm: sending twice (↵ in the field and on the dialog) sends once", async () => {
  const calls = scriptFetch({ "/v1/actions/delete": { status: 200, body: { message: "ok" } } });
  const { self, cx } = dialog({ ...DELETE, strict: false });
  confirm.send(self, cx); confirm.send(self, cx); await cx.settle();
  assert.equal(acts(calls).length, 1);
});

// ---- detail dialog -----------------------------------------------------------------------------

test("detail: YAML from /v1/object, describe from /v1/describe; errors in plain words; every state draws", async () => {
  const calls = scriptFetch({ "/v1/object": { status: 200, body: { yaml: "kind: Pod\n" } }, "/v1/describe": { status: 502, body: { message: "Cluster unreachable", raw: "dial tcp" } } });
  host.props = () => ({ view: "detail", mode: "yaml", ctx: "orbstack", res: "v1/pods", kind: "Pod", ns: "default", name: "web-1", overlay: "ov3" });
  const cx = fakeCx();
  const self = { handle: { focus() {} } };
  detail.init(self, cx);
  assert.doesNotThrow(() => detail.render(self, cx));
  await cx.settle();
  assert.deepEqual([calls[0].path, calls[0].q], ["/v1/object", { ctx: "orbstack", res: "v1/pods", ns: "default", name: "web-1" }]);
  assert.ok(self.state.yaml.editor);
  assert.doesNotThrow(() => detail.render(self, cx));
  self.mode = "describe";
  assert.doesNotThrow(() => detail.render(self, cx));
  assert.equal(detail.textOf("describe", { text: "Name: web-1" }), "Name: web-1");
  assert.equal(detail.pathOf("describe", { ctx: "c", res: "v1/nodes", ns: "", name: "n1" }), "/v1/describe?ctx=c&res=v1%2Fnodes&ns=&name=n1");
});

test("confirm: opens at one height that fits the strict layout, normal or strict (a 412 can turn it strict)", () => {
  const n = confirm.confirmSpec({ ...DELETE, strict: false }), st = confirm.confirmSpec(DELETE);
  assert.equal(n.height, st.height);
  assert.ok(st.height >= 380, String(st.height));
});

test("confirm: the name to type is never in the part that scrolls, however long the list", async () => {
  const { find } = await import("./stub-host.js");
  const { self, cx } = dialog({ ...DELETE, name: "20 objects", lines: Array.from({ length: 20 }, (_, i) => ({ text: `pod-${i}` })) });
  const all = confirm.render(self, cx);
  assert.match(textOf(find(all, "c-typed")), /Type "20 objects"/);
  assert.doesNotMatch(textOf(find(all, "c-middle")), /Type "/);
  self.error = { message: "Refused by the cluster" };
  const after = confirm.render(self, cx);
  assert.match(textOf(find(after, "c-error")), /Refused/);
  assert.doesNotMatch(textOf(find(after, "c-middle")), /Refused/);
});

test("confirm: a delete's options are sent only when they aren't the usual ones; a uid goes along", async () => {
  const calls = scriptFetch({ "/v1/actions/delete": { status: 200, body: { message: "ok" } } });
  const P = { ...DELETE, strict: false, uid: "u-1" }, { self, cx } = dialog(P);
  confirm.onKey(self, key("o"), cx); confirm.onKey(self, key("o"), cx); confirm.onKey(self, key("f"), cx);
  assert.match(textOf(confirm.render(self, cx)), /What it made: kept/);
  confirm.send(self, cx); await cx.settle();
  const b = acts(calls)[0].body;
  assert.deepEqual([b.uid, b.propagation, b.force], ["u-1", "orphan", true]);
});

// ---- final review fixes ------------------------------------------------------------------------

test("clusters on their own pace: a /v1/clusters that hangs never holds the table back", async () => {
  let release;
  const hanging = new Promise((r) => { release = r; });
  const calls = [];
  globalThis.fetch = async (url) => {
    const u = new URL(url);
    calls.push({ path: u.pathname, q: Object.fromEntries(u.searchParams) });
    if (u.pathname === "/v1/clusters") { await hanging; return { ok: true, status: 200, text: async () => JSON.stringify(CLUSTERS) }; }
    return { ok: true, status: 200, text: async () => JSON.stringify(table(3, ["web-1"])) };
  };
  const cx = fakeCx();
  const self = view(cx);
  for (let i = 0; i < 10; i++) await new Promise((r) => setImmediate(r)); // not settle(): the clusters task hangs
  assert.equal(res.rowsOf(self).length, 1, "rows shown while /v1/clusters is still out");
  assert.equal(self.clusters, null);
  // the next long poll goes out at once too, and no second /v1/clusters stacks up
  mock.timers.tick(1000);
  res.tick(self, cx);
  for (let i = 0; i < 10; i++) await new Promise((r) => setImmediate(r));
  assert.equal(tables(calls).length, 2);
  assert.equal(calls.filter((c) => c.path === "/v1/clusters").length, 1);
  release();
  await cx.settle();
  assert.deepEqual(self.clusters, CLUSTERS);
  // read again only after CLUSTERS_MS
  mock.timers.tick(res.CLUSTERS_MS);
  res.tick(self, cx); await cx.settle();
  assert.equal(calls.filter((c) => c.path === "/v1/clusters").length, 2);
  await res.close(self);
});

test("the selected row vanishes: nothing selected, 'Selection gone', ctrl-d acts on no neighbour", async () => {
  let names = ["web-1", "web-2", "web-3"], rev = 1;
  const calls = scriptFetch({ "/v1/table": () => ({ status: 200, body: table(rev++, names) }), "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  res.onKey(self, key("down", undefined), cx);
  assert.equal(self.selUid, "u-web-2");
  names = ["web-1", "web-3"]; // web-2 is gone on the next long poll
  mock.timers.tick(1000);
  res.tick(self, cx); await cx.settle();
  assert.equal(self.selUid, null);
  assert.equal(self.at, -1);
  assert.equal(self.flash.text, "Selection gone");
  assert.equal(res.keyContext(self).hasRow, false);
  res.onKey(self, key("ctrl-d", undefined, { control: true }), cx);
  assert.equal(host.overlays.length, 0, "no confirm on web-3");
  assert.equal(self.flash.text, "No row selected");
  assert.doesNotThrow(() => res.render(self, cx));
  // ↓ picks a row again, from the top
  res.onKey(self, key("down", undefined), cx);
  assert.equal(self.selUid, "u-web-1");
  assert.equal(calls.filter((c) => c.path === "/v1/actions/delete").length, 0);
});

test("the selected row not in another view (filter, namespace) is dropped quietly", async () => {
  let names = ["web-1", "web-2"];
  scriptFetch({ "/v1/table": (c) => ({ status: 200, body: table(1, c.q.filter ? names.filter((n) => n.includes(c.q.filter)) : names) }), "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  res.onKey(self, key("down", undefined), cx);
  assert.equal(self.selUid, "u-web-2");
  self.q.filter = "web-1";
  res.tick(self, cx); await cx.settle();
  assert.equal(self.selUid, null);
  assert.equal(self.flash, null, "a filter change is not news");
});

test("filter field: `-l app=web,tier!=db` sends labels and no filter, shows it in the breadcrumb; `/crash` sends crash", async () => {
  const calls = scriptFetch({ "/v1/table": { status: 200, body: table(1, []) }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = view(cx);
  await cx.settle();
  self.q.filter = "-l app=web,tier!=db";
  res.tick(self, cx); await cx.settle();
  let q = tables(calls).at(-1).q;
  assert.equal(q.labels, "app=web,tier!=db");
  assert.equal(q.filter, undefined);
  assert.doesNotThrow(() => res.render(self, cx)); // breadcrumb with the selector, "No Pod … with -l …"
  self.q.filter = "/crash";
  res.tick(self, cx); await cx.settle();
  q = tables(calls).at(-1).q;
  assert.equal(q.filter, "crash");
  assert.equal(q.labels, undefined);
});

// ---- day-to-day changes ------------------------------------------------------------------------

const DEPLOY = { id: "apps/v1/deployments", kind: "Deployment", namespaced: true };
const DCOLS = [{ name: "Name", type: "string", priority: 0 }, { name: "Ready", type: "string", priority: 0 }];
const DTABLE = { rev: 1, total: 1, columns: DCOLS, rows: [{ uid: "d1", name: "web", namespace: "default", cells: ["web", "1/3"] }], complete: true, error: null };
const ctrl = (k) => key(`ctrl-${k}`, undefined, { control: true });

test("keys on a Deployment: c ctrl-r u ask first (c knows the replicas), h e open their dialogs, l its pods' logs", async () => {
  setShared("kommand.res", DEPLOY);
  const { self, cx, calls } = await loaded("orbstack", DTABLE);
  for (const k of [key("c"), ctrl("r"), key("u")]) res.onKey(self, k, cx);
  assert.deepEqual(host.overlays.map((o) => [o.props.view, o.props.action, o.props.replicas]), [["confirm", "scale", 3], ["confirm", "restart", undefined], ["confirm", "undo", undefined]]);
  res.onKey(self, key("h"), cx); res.onKey(self, key("e"), cx);
  assert.deepEqual(host.overlays.slice(3).map((o) => [o.props.view, o.props.mode, o.modal]), [["detail", "history", undefined], ["edit", undefined, true]]);
  res.onKey(self, key("l"), cx); await cx.settle();
  assert.deepEqual([host.overlays.at(-1).props.view, host.overlays.at(-1).props.res, host.overlays.at(-1).props.name], ["logs", DEPLOY.id, "web"]);
  assert.doesNotThrow(() => res.render(self, cx));
});

test("keys: p asks for the previous container's logs; f on a pod opens the port-forward dialog", async () => {
  const { self, cx, calls } = await loaded();
  res.onKey(self, key("p"), cx); await cx.settle();
  assert.deepEqual([host.overlays.at(-1).props.view, host.overlays.at(-1).props.previous], ["logs", true]);
  res.onKey(self, key("f"), cx);
  assert.equal(host.overlays.at(-1).props.action, "forward");
});

test("keys: a CRD that shares a core kind's name (Knative Service) gets none of its keys", async () => {
  setShared("kommand.res", { id: "serving.knative.dev/v1/services", kind: "Service", namespaced: true });
  const { self, cx } = await loaded();
  res.onKey(self, key("f"), cx);
  assert.equal(host.overlays.length, 0);
  assert.match(self.flash.text, /pod, service or workload/);
});

test("keys: v shows the object's events in the same table; a node's in every namespace", async () => {
  const { self, cx, calls } = await loaded();
  res.onKey(self, key("v"), cx); await cx.settle();
  let q = tables(calls).at(-1).q;
  assert.deepEqual([q.res, q.ns, q.filter], ["v1/events", "default", "^(Pod/web-1)$"]);
  setShared("kommand.res", { id: "v1/nodes", kind: "Node", namespaced: false });
  res.tick(self, cx); await cx.settle();
  self.table = { ...self.table, rows: [{ uid: "n1", name: "node-1", cells: ["node-1"] }] };
  mock.timers.tick(1000);
  res.onKey(self, key("v"), cx); await cx.settle();
  q = tables(calls).at(-1).q;
  assert.deepEqual([q.res, q.ns ?? "", q.filter], ["v1/events", "", "^(Node/node-1)$"]);
});

test("confirm: scale — off until a valid number; strict also wants the name; Argo CD's warning shows", async () => {
  const calls = scriptFetch({ "/v1/managed": { status: 200, body: { warning: "Managed by Argo" } }, "/v1/actions/scale": { status: 200, body: { message: "ok" } } });
  const p = { ...DELETE, action: "scale", res: DEPLOY.id, kind: "Deployment", name: "web", replicas: 3 };
  const { self, cx } = dialog(p);
  await cx.settle();
  assert.equal(self.warning, "Managed by Argo");
  self.typed = "web";
  for (const bad of ["", "x", "-1", "1001"]) { self.extra = bad; assert.equal(confirm.canSend(self, p), false, bad); assert.doesNotThrow(() => confirm.render(self, cx)); }
  self.extra = "0"; self.typed = "";
  assert.equal(confirm.canSend(self, p), false, "the name too");
  self.typed = "web";
  assert.doesNotThrow(() => confirm.render(self, cx));
  confirm.send(self, cx); await cx.settle();
  assert.deepEqual(acts(calls)[0].body, { ctx: "acme-cloud", res: DEPLOY.id, ns: "default", name: "web", confirm: { confirmed: true, typed: "web" }, replicas: 0 });
});

test("confirm: restart, undo and forward go to their own routes; no port typed lets kommandd choose", async () => {
  const calls = scriptFetch({ "/v1/actions/restart": { status: 200, body: {} }, "/v1/actions/undo": { status: 200, body: {} }, "/v1/forwards": { status: 200, body: { id: 1, local: 5001, remote: 80 } } });
  for (const action of ["restart", "undo"]) {
    const { self, cx } = dialog({ ...DELETE, action, kind: "Deployment", strict: false });
    confirm.send(self, cx); await cx.settle();
  }
  for (const extra of ["", "9000:80"]) {
    const { self, cx } = dialog({ ...DELETE, action: "forward", kind: "Service", strict: false });
    self.extra = extra;
    confirm.send(self, cx); await cx.settle();
  }
  assert.deepEqual(acts(calls).map((c) => c.path), ["/v1/actions/restart", "/v1/actions/undo", "/v1/forwards", "/v1/forwards"]);
  const conf = { confirmed: true, typed: null };
  assert.deepEqual(acts(calls).slice(2).map((c) => c.body), [{ ctx: "acme-cloud", ns: "default", kind: "service", name: "web-1", confirm: conf }, { ctx: "acme-cloud", ns: "default", kind: "service", name: "web-1", local: 9000, remote: 80, confirm: conf }]);
  assert.match(host.notes.at(-1).body, /127\.0\.0\.1:5001 → Service web-1:80/);
});

// ---- edit --------------------------------------------------------------------------------------

/** The edit dialog on `kind: A`, its editor holding `text`. */
async function editing(routes, extra = {}) {
  const calls = scriptFetch({ "/v1/object": { status: 200, body: { yaml: "kind: A\n" } }, ...routes });
  host.props = () => ({ view: "edit", ctx: "orbstack", res: DEPLOY.id, kind: "Deployment", ns: "default", name: "web", strict: false, overlay: "ov9", ...extra });
  const cx = fakeCx();
  const self = { handle: { focus() {} } };
  edit.init(self, cx);
  assert.doesNotThrow(() => edit.render(self, cx));
  await cx.settle();
  self.text = "kind: A\n";
  self.editor = { value: () => self.text, focus() {}, release() {} };
  return { self, cx, calls };
}
const DRY = { status: 200, body: { diff: "--- a\n+++ b\n@@ -1 +1 @@\n-kind: A\n+kind: B\n", changed: true, warning: "Managed by Argo" } };

test("edit: ⌘S only dry-runs; ↵ then applies exactly the text checked, with the base it started from", async () => {
  const { self, cx, calls } = await editing({ "/v1/actions/apply": (c) => (c.body.dry_run ? DRY : { status: 200, body: { message: "Changed" } }) });
  edit.check(self, cx); await cx.settle();
  assert.equal(acts(calls).length, 0, "nothing typed, nothing sent");
  self.text = "kind: B\n";
  edit.apply(self, cx); await cx.settle();
  assert.equal(acts(calls).length, 0, "no apply without a diff first");
  edit.check(self, cx); await cx.settle();
  assert.equal(self.step, "diff");
  assert.deepEqual([acts(calls)[0].body.dry_run, self.diff.length, self.warning], [true, 3, "Managed by Argo"]);
  assert.doesNotThrow(() => edit.render(self, cx));
  self.text = "kind: C\n";
  edit.apply(self, cx); await cx.settle();
  const b = acts(calls)[1].body;
  assert.deepEqual([b.yaml, b.base, b.dry_run, b.confirm], ["kind: B\n", "kind: A\n", undefined, { confirmed: true, typed: null }]);
  assert.deepEqual(host.closed, ["ov9"]);
});

test("edit: strict wants the name typed on the diff", async () => {
  const { self, cx, calls } = await editing({ "/v1/actions/apply": (c) => (c.body.dry_run ? DRY : { status: 200, body: {} }) }, { strict: true, prod: true });
  self.text = "kind: B\n";
  edit.check(self, cx); await cx.settle();
  edit.apply(self, cx); await cx.settle();
  assert.equal(acts(calls).length, 1, "only the dry run");
  assert.doesNotThrow(() => edit.render(self, cx));
  self.typed = "web";
  edit.apply(self, cx); await cx.settle();
  assert.equal(acts(calls)[1].body.confirm.typed, "web");
});

test("edit: Esc goes back from the diff, then asks before dropping an edit; an untouched one closes at once", async () => {
  const { self, cx } = await editing({ "/v1/actions/apply": DRY });
  self.text = "kind: B\n";
  edit.check(self, cx); await cx.settle();
  edit.back(self, cx);
  assert.deepEqual([self.step, host.closed.length], ["edit", 0]);
  edit.back(self, cx);
  assert.deepEqual([self.leaving, host.closed.length], [true, 0]);
  assert.doesNotThrow(() => edit.render(self, cx));
  edit.back(self, cx);
  assert.deepEqual(host.closed, ["ov9"]);
  const other = await editing({});
  edit.back(other.self, other.cx);
  assert.equal(host.closed.length, 2);
});

test("edit: someone else's change (409) shows its diff, keeps the edit and offers to reload", async () => {
  const { self, cx } = await editing({ "/v1/actions/apply": { status: 409, body: { message: "has changed", raw: "-x\n+y" } } });
  self.text = "kind: B\n";
  edit.check(self, cx); await cx.settle();
  assert.deepEqual([self.step, self.error.conflict, self.error.raw, self.text], ["edit", true, "-x\n+y", "kind: B\n"]);
  assert.doesNotThrow(() => edit.render(self, cx));
});

// ---- port-forwards -----------------------------------------------------------------------------

test("forwards: ↵ opens the browser on the local port, a stopped one doesn't; ctrl-d stops the selected one", async () => {
  const list = [{ id: 1, ctx: "orbstack", ns: "default", kind: "pod", name: "web-1", local: 5001, remote: 80, stopped: null }, { id: 2, ctx: "orbstack", ns: "default", kind: "service", name: "db", local: 5002, remote: 5432, stopped: "stopped" }];
  const calls = scriptFetch({ "/v1/forwards": { status: 200, body: list }, "/v1/forwards/2": { status: 200, body: {} } });
  host.props = () => ({ view: "forwards", overlay: "ov4" });
  const cx = fakeCx(), self = { handle: { focus() {} } };
  forwards.init(self, cx);
  assert.doesNotThrow(() => forwards.render(self, cx));
  await cx.settle();
  assert.doesNotThrow(() => forwards.render(self, cx));
  const opened = [];
  host.exec = async (cmd, args) => { opened.push([cmd, ...args]); return { code: 0, stdout: "", stderr: "" }; };
  forwards.onKey(self, key("enter", "\n"), cx);
  forwards.onKey(self, key("down", undefined), cx);
  forwards.onKey(self, key("enter", "\n"), cx);
  await cx.settle();
  assert.deepEqual(opened, [["/usr/bin/open", "http://127.0.0.1:5001"]]);
  forwards.onKey(self, ctrl("d"), cx); await cx.settle();
  assert.deepEqual(calls.filter((c) => c.method === "DELETE").map((c) => c.path), ["/v1/forwards/2"]);
  assert.deepEqual(self.data.map((f) => f.id), [1]);
});

test("edit: a ↵ landing as the diff appears applies nothing; q waits for the answer, :q! says that the end is not known", async () => {
  const { self, cx, calls } = await editing({ "/v1/actions/apply": (c) => (c.body.dry_run ? DRY : { status: 422, body: { message: "Refused by the cluster" } }) });
  self.text = "kind: B\n";
  edit.check(self, cx); await cx.settle();
  edit.onKey(self, key("enter", "\n"), cx); await cx.settle();
  assert.equal(acts(calls).length, 1, "only the dry run");
  mock.timers.tick(edit.READ_MS);
  edit.onKey(self, { ...key("enter", "\n"), is_held: true }, cx);
  assert.equal(self.busy, false, "a ↵ still down applies nothing");
  assert.match(textOf(edit.render(self, cx)), /Nothing has changed yet/);
  edit.onKey(self, key("enter", "\n"), cx);
  assert.doesNotMatch(textOf(edit.render(self, cx)), /Nothing has changed yet/);
  assert.equal(edit.quit(self, cx, false), true, "stays");
  assert.match(self.told, /wait for the cluster's answer/);
  await cx.settle();
  assert.equal(acts(calls).length, 2);
  assert.equal(self.error.message, "Refused by the cluster");
  edit.onKey(self, key("enter", "\n"), cx);
  assert.equal(edit.quit(self, cx, true), false);
  edit.close(self);
  assert.deepEqual([host.notes.length, host.notes[0].level], [1, "warning"]);
  assert.match(host.notes[0].body, /may have gone through.*Deployment web/);
  await cx.settle();
});

test("confirm: Argo CD's warning still shows when the change was sent before the check answered, or it failed", async () => {
  scriptFetch({ "/v1/managed": { status: 502, body: { message: "Cluster unreachable" } }, "/v1/actions/undo": { status: 200, body: { message: "Started", warning: "Argo will undo" } } });
  const { self, cx } = dialog({ ...DELETE, action: "undo", kind: "Deployment", strict: false });
  assert.match(self.argo, /check/);
  await cx.settle();
  assert.match(self.argo, /could not tell whether/);
  assert.doesNotThrow(() => confirm.render(self, cx));
  confirm.send(self, cx); await cx.settle();
  assert.deepEqual([host.notes.at(-1).level, host.notes.at(-1).body], ["warning", "Started\nArgo will undo"]);
});

test("detail: a Secret opens masked; x reveals; hidden before the answer comes, it is never drawn", async () => {
  const { editors } = await import("./stub-host.js");
  editors.length = 0;
  const waiting = [];
  globalThis.fetch = (url) => new Promise((done) => waiting.push({ url: String(url), answer: (yaml) => done({ ok: true, status: 200, text: async () => JSON.stringify({ yaml }) }) }));
  host.props = () => ({ view: "detail", mode: "yaml", ctx: "orbstack", res: "v1/secrets", kind: "Secret", ns: "default", name: "db", overlay: "ov3" });
  const cx = fakeCx(), self = { handle: { focus() {} } };
  const flush = () => new Promise((r) => setImmediate(r));
  detail.init(self, cx); await flush();
  waiting[0].answer("masked"); await flush();
  detail.toggleReveal(self, cx); await flush(); // asks for the values
  detail.toggleReveal(self, cx); await flush(); // hidden again before they come
  assert.deepEqual(waiting.map((w) => w.url.includes("reveal=true")), [false, true, false]);
  waiting[2].answer("masked again"); await flush();
  waiting[1].answer("CLEAR"); await flush();
  assert.deepEqual(editors, ["masked", "masked again"]);
  detail.toggleReveal(self, cx); await flush();
  waiting[3].answer("CLEAR"); await flush();
  assert.equal(editors.at(-1), "CLEAR");
  assert.doesNotThrow(() => detail.render(self, cx));
  detail.close(self);
});

test("nvim: n and ctrl-e open the object's text, ctrl-l its logs as a page; edit is a write", async () => {
  const calls = scriptFetch({ "/v1/actions/editor": { status: 200, body: { argv: ["kommandd", "text"], title: "t" } }, "/v1/actions/terminal": { status: 200, body: { argv: ["kommandd", "page"], title: "t" } } });
  const cx = fakeCx(), target = { ctx: "orbstack", res: DEPLOY.id, kind: "Deployment", ns: "default", name: "web" };
  for (const cmd of ["nvim", "nvim-edit", "nvim-logs"]) { res.actOn({}, cmd, target, null, cx); await cx.settle?.(); await new Promise((r) => setImmediate(r)); }
  const obj = { ctx: "orbstack", res: DEPLOY.id, ns: "default", name: "web" };
  assert.deepEqual(acts(calls).map((c) => c.body), [{ ...obj, what: "yaml" }, { ...obj, what: "edit" }, { ...obj, page: true, kind: "workload-logs" }]);
  const { actionFor } = await import("../logic/keys.js");
  assert.ok(actionFor("ctrl-e", { kind: "Deployment", readOnly: true }).disabled);
  assert.equal(actionFor("n", { kind: "Deployment", readOnly: true }).cmd, "nvim");
});

test("⌘S: every page of the table asked for as it is shown, and saved whole", async () => {
  const names = Array.from({ length: 501 }, (_, i) => `p${i}`);
  const calls = scriptFetch({ "/v1/table": (c) => ({ status: 200, body: table(1, names.slice(+c.q.offset, +c.q.offset + +c.q.limit), { total: 501 }) }) });
  setShared("kommand.res", { id: "v1/configmaps", kind: "ConfigMap", namespaced: true });
  const self = view(fakeCx()), cx = fakeCx();
  host.exec = async (bin) => ({ code: 0, stderr: "", stdout: bin.endsWith("osascript") ? "/me/maps.csv\n" : "" });
  calls.length = 0;
  res.saveTable(self, cx);
  await cx.settle();
  assert.deepEqual(tables(calls).filter((c) => c.q.limit === "500").map((c) => [c.q.res, c.q.ns, c.q.offset]), [["v1/configmaps", "default", "0"], ["v1/configmaps", "default", "500"]]);
  assert.equal(host.files.at(-1)[1].trim().split("\n").length, 502); // the names of the columns first
});
