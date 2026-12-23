// Every view renders with the host stubbed (stub-host.js), with no data, with data and with an error: a view
// that throws while rendering blanks its block. Layout and paint are `herdr-app check`'s and the app's.
// Plus the pure parts: the sidebar's cluster dot and hover text, the bar's pill, the picker's rows.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { matching } from "../logic/match.js";
import { register } from "node:module";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, click, find, argsOf, side, bar, picker, look, Main;
before(async () => {
  ({ host, resetHost, setShared, shared, click, find, argsOf } = await import("./stub-host.js"));
  side = await import("../views/side.js");
  bar = await import("../views/bar.js");
  look = await import("../views/look.js");
  picker = await import("../views/picker.js");
  Main = (await import("../main.js")).default;
});
beforeEach(() => { resetHost(); host.checking = () => true; }); // no polling: each test sets the state it renders

const cx = { notify() {}, spawn() {}, timer: { every() {}, after() {} }, focus_handle: () => ({ focus() {}, is_focused: () => false }) };
const CLUSTERS = [
  { context: "orbstack", current: true, policy: { mode: "normal", confirm: "normal", prod: false }, status: { reachable: true, version: "v1.31.0" } },
  { context: "acme-cloud", current: false, policy: { mode: "normal", confirm: "normal", prod: true }, status: { reachable: false, message: "Cluster unreachable", raw: "dial tcp: i/o timeout" } },
  { context: "staging", current: false, policy: { mode: "read-only", confirm: "strict", prod: false }, status: { reachable: true } },
];
const ERROR = { message: "kommandd is not answering", raw: "GET /v1/health: refused", status: 0 };
const RESOURCES = [
  { id: "v1/pods", group: "", version: "v1", kind: "Pod", plural: "pods", namespaced: true, verbs: ["get", "list", "watch", "delete"], short_names: ["po"] },
  { id: "apps/v1/deployments", group: "apps", version: "v1", kind: "Deployment", plural: "deployments", namespaced: true, verbs: ["list"], short_names: ["deploy"] },
  { id: "v1/nodes", group: "", version: "v1", kind: "Node", plural: "nodes", namespaced: false, verbs: ["list"], short_names: ["no"] },
  { id: "v1/bindings", group: "", version: "v1", kind: "Binding", plural: "bindings", namespaced: true, verbs: ["create"], short_names: [] },
];

for (const [name, data] of [["side", CLUSTERS], ["bar", { version: "0.1.0", clusters: CLUSTERS }]]) {
  test(`renders: ${name}, empty, with data, with an error, on each context`, () => {
    const v = name === "side" ? side : bar;
    for (const ctx of [null, "orbstack", "acme-cloud", "staging", "gone"]) {
      setShared("kommand.ctx", ctx);
      for (const st of [{ data: null, error: null }, { data, error: null }, { data: null, error: ERROR }, { data, error: ERROR }, { data: name === "side" ? [] : { version: null, clusters: null }, error: null }]) {
        const self = {};
        v.init(self, cx);
        Object.assign(self, st);
        assert.doesNotThrow(() => v.render(self, cx), `${ctx} ${JSON.stringify(st).slice(0, 60)}`);
      }
    }
  });
}

test("renders: picker, each kind, loading, rows, filtered to nothing, error", () => {
  for (const kind of ["res", "ctx", "ns"]) {
    host.props = () => ({ view: "picker", kind, overlay: "ov1" });
    const self = {};
    picker.init(self, cx);
    assert.doesNotThrow(() => picker.render(self, cx));
    self.items = picker.itemsOf(kind, kind === "res" ? RESOURCES : kind === "ctx" ? CLUSTERS : { rows: [{ name: "default" }] });
    assert.doesNotThrow(() => picker.render(self, cx));
    self.filter = "zzz";
    assert.doesNotThrow(() => picker.render(self, cx));
    self.items = null; self.error = { message: "Cluster unreachable", raw: "dial tcp" };
    assert.doesNotThrow(() => picker.render(self, cx));
  }
});

test("main: routes by props().view; an unknown view shows a placeholder", () => {
  for (const view of ["side", "bar", "picker", "resources", "confirm", "detail", "edit", "forwards", "logs", "later", undefined]) {
    host.props = () => (view ? { view } : null);
    const m = new Main();
    m.init({}, cx);
    assert.doesNotThrow(() => m.render(cx), String(view));
  }
});

test("pane: a terminal has a ✕ that closes it, and it alone; a page has nothing over it, and no focus is taken", () => {
  const taken = [], cx = { focus_handle: () => taken.push("focus"), spawn: () => taken.push("spawn") };
  const draw = (p) => { host.props = () => ({ view: "pane", pane: "n7", ...p }); const m = new Main(); m.init({}, cx); return m.render(cx); };
  assert.ok(!find(draw({ terminal: null }), "pane-x-n7"));
  const el = draw({ terminal: "t1" });
  let stopped = 0;
  argsOf(find(el, "pane-x-n7"), "on_mouse_down")[1]({}, { stop_propagation() { stopped++; } });
  assert.equal(stopped, 1); // the terminal below would take the press: no click then
  click(el, "pane-x-n7", { stop_propagation() {} });
  assert.deepEqual(host.runs, [["pane.close", { pane: "n7" }]]);
  assert.deepEqual(taken, []);
});

test("side: the cluster dot is red when unreachable, else peach on prod, else green", () => {
  assert.deepEqual(CLUSTERS.map(side.clusterDot), [look.GREEN, look.RED, look.GREEN]);
  const prodUp = { ...CLUSTERS[1], status: { reachable: true } };
  assert.equal(side.clusterDot(prodUp), look.PEACH);
});

test("side: the hover text says why a cluster can't be reached, raw under it", () => {
  assert.equal(side.clusterTip(CLUSTERS[1]), "Production: strict confirmation\nCluster unreachable\ndial tcp: i/o timeout");
  assert.equal(side.clusterTip(CLUSTERS[2]), "Read-only");
  assert.equal(side.clusterTip(CLUSTERS[0]), "Kubernetes v1.31.0");
});

test("bar: the context pill is peach on prod and names read-only", () => {
  const t = { raised: "#313244", border: "#45475a", foreground: "#cdd6f4" };
  assert.deepEqual(bar.pill(t, CLUSTERS[1], "acme-cloud"), { text: "acme-cloud · prod", bg: `${look.PEACH}1f`, line: `${look.PEACH}4d`, fg: look.PEACH });
  assert.deepEqual(bar.pill(t, CLUSTERS[0], "orbstack"), { text: "orbstack", bg: "#313244", line: "#45475a", fg: "#cdd6f4" });
  assert.equal(bar.pill(t, CLUSTERS[2], "staging").text, "staging · read-only");
  assert.equal(bar.pill(t, null, null).text, "no context");
});

test("bar: kommand.resources / contexts / namespaces open the picker once; other commands nothing", () => {
  for (const c of ["resources", "contexts", "namespaces", "focus", "other"]) {
    bar.command({}, c);
    picker.close({}); // the picker closed before the next key
  }
  assert.deepEqual(host.overlays.map((o) => o.props.kind), ["res", "ctx", "ns"]);
  assert.ok(host.overlays.every((o) => o.mod === "kommand" && o.props.view === "picker"));
});

test("bar: ⌘K while a picker is open doesn't stack a second one; once closed it opens again", () => {
  bar.command({}, "resources");
  bar.command({}, "resources");
  bar.command({}, "contexts");
  assert.equal(host.overlays.length, 1);
  picker.close({});
  bar.command({}, "resources");
  assert.equal(host.overlays.length, 2);
  picker.close({});
});

test("picker: a non-array answer gives no rows instead of throwing; a missing group sorts as core", () => {
  for (const kind of ["res", "ctx"]) for (const bad of [null, {}, "oops", { rows: "x" }]) assert.deepEqual(picker.itemsOf(kind, bad), [], `${kind} ${JSON.stringify(bad)}`);
  assert.deepEqual(picker.itemsOf("ns", { rows: "x" }).map((i) => i.value), [""]);
  const items = picker.itemsOf("res", [{ id: "x/v1/foos", kind: "Foo", plural: "foos", version: "v1", verbs: ["list"] }, { id: "a/v1/foos", kind: "Foo", group: "a", plural: "foos", version: "v1", verbs: ["list"] }]);
  assert.deepEqual(items.map((i) => i.value.id), ["x/v1/foos", "a/v1/foos"]);
});

test("picker: picking a resource sets it shared and shows the existing Resources tab (by name) in place", () => {
  host.props = () => ({ view: "picker", kind: "res", overlay: "ov1" });
  host.focused = () => ({ space: "s1", tab: "t2" });
  host.spaces = () => [{ id: "s1", active: true, tabs: [{ id: "t0", name: "Triage" }, { id: "t1", name: "Resources" }, { id: "t2", name: "2" }] }];
  host.panes = () => [{ pane: "p9", tab: "t9", mod: "kommand" }, { pane: "p0", tab: "t0", mod: "kommand" }, { pane: "p1", tab: "t1", mod: "kommand" }, { pane: "p2", tab: "t2", terminal: "x" }];
  picker.choose({ kind: "res" }, { value: RESOURCES[1] });
  assert.deepEqual(shared("kommand.res"), { id: "apps/v1/deployments", kind: "Deployment", namespaced: true });
  assert.deepEqual(host.runs, [["tab.select", { id: "t1" }], ["pane.focus", { pane: "p1" }]]);
  assert.deepEqual(host.closed, ["ov1"]);
});

test("picker: with no Resources pane in this space, a pick opens one tab for it", () => {
  host.props = () => ({ view: "picker", kind: "res", overlay: "ov1" });
  host.focused = () => ({ space: "s1", tab: "t2" });
  host.spaces = () => [{ id: "s1", active: true, tabs: [{ id: "t2" }] }];
  host.panes = () => [{ pane: "p9", tab: "t9", mod: "kommand" }];
  picker.choose({ kind: "res" }, { value: RESOURCES[2] });
  assert.deepEqual(shared("kommand.res"), { id: "v1/nodes", kind: "Node", namespaced: false });
  assert.deepEqual(host.runs, [["tab.new", { name: "Resources", mod: "kommand", props: { view: "resources" } }]]);
});

test("picker: resources listable only, sorted by kind; exact short name first", () => {
  const items = picker.itemsOf("res", RESOURCES);
  assert.deepEqual(items.map((i) => i.label), ["Deployment", "Node", "Pod"]);
  assert.equal(items.find((i) => i.label === "Node").hint, "core/v1 · no · cluster");
  assert.equal(matching(items, "po")[0].label, "Pod");
  assert.equal(matching(items, "deploy")[0].label, "Deployment");
  assert.equal(matching(items, "NO")[0].label, "Node");
  assert.deepEqual(matching(items, "zzz"), []);
  assert.equal(matching(items, " ").length, 3);
});

test("picker: namespaces start with every namespace; contexts carry their policy", () => {
  const ns = picker.itemsOf("ns", { rows: [{ name: "kube-system" }, { name: "default" }] });
  assert.deepEqual(ns.map((i) => i.value), ["", "default", "kube-system"]);
  assert.equal(matching(ns, "all")[0].value, "");
  const ctx = picker.itemsOf("ctx", CLUSTERS);
  assert.equal(ctx[1].hint, "prod · Cluster unreachable");
  assert.equal(ctx[1].tone, look.PEACH);
  assert.equal(ctx[2].hint, "read-only");
});

test("picker: a namespace can be typed — offered when valid and not listed, even when listing is refused", () => {
  host.props = () => ({ view: "picker", kind: "ns", overlay: "ov1" });
  const self = {};
  picker.init(self, cx);
  // the user may not list namespaces: kommandd's message shows, and a typed name is still offered
  self.items = null; self.error = { message: "Access denied: list Namespace", raw: "forbidden" };
  self.filter = "team-a";
  assert.deepEqual(picker.shown(self).map((i) => [i.value, i.hint]), [["team-a", "typed namespace"]]);
  assert.doesNotThrow(() => picker.render(self, cx));
  picker.choose(self, picker.shown(self)[0]);
  assert.equal(shared("kommand.ns"), "team-a");
  assert.deepEqual(host.closed, ["ov1"]);
  // not a DNS label: nothing offered
  for (const bad of ["Team-A", "team_a", "-a", "a-", "a.b", "a".repeat(64), ""]) {
    self.filter = bad;
    assert.deepEqual(picker.shown(self), [], bad);
  }
  self.filter = "";
  assert.doesNotThrow(() => picker.render(self, cx)); // the "type a name" hint
  // listed already: once, not twice; a prefix of a listed one is offered too
  self.error = null;
  self.items = picker.itemsOf("ns", { rows: [{ name: "default" }, { name: "team-ab" }] });
  self.filter = "default";
  assert.deepEqual(picker.shown(self).map((i) => i.value), ["default"]);
  self.filter = "team-a";
  assert.deepEqual(picker.shown(self).map((i) => i.value), ["team-ab", "team-a"]);
  // other pickers take no free text
  assert.deepEqual(picker.shown({ kind: "ctx", items: [], filter: "foo" }), []);
});

test("every picture named in full is Kommand's own and exists: the host's mods, and their pictures, are not installed", async () => {
  const { readdirSync, readFileSync, existsSync } = await import("node:fs"), root = new URL("../", import.meta.url);
  const files = readdirSync(new URL("views/", root), { recursive: true }).filter((f) => f.endsWith(".js"));
  const named = files.flatMap((f) => [...readFileSync(new URL(`views/${f}`, root), "utf8").matchAll(/["'`]mods\/([^"'`$]+\.svg)["'`]/g)].map((m) => m[1]));
  assert.ok(named.includes("kommand/icons/close.svg"));
  for (const n of named) assert.ok(n.startsWith("kommand/") && existsSync(new URL(n.slice("kommand/".length), root)), n);
});
