// logic/side.js (what the sidebar shows and where a key moves), and views/side.js on the stubbed host.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { catalog, sideRows, stateOf, unreadOf, toggleGroup, togglePin, sawKind, sawNs, troubleOf, sideKey, startKey, hintsFor, pluralOf, keyOfKind, DEFAULT_PINS, GROUPS } from "../logic/side.js";
import { actionFor } from "../logic/keys.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, find, argsOf, textOf, drawn, side, api, bar, nav, res0;
before(async () => {
  ({ host, resetHost, setShared, shared, find, argsOf, textOf, drawn } = await import("./stub-host.js"));
  side = await import("../views/side.js");
  api = await import("../api.js");
  bar = await import("../views/bar.js");
  nav = await import("../views/nav.js");
  res0 = await import("../views/resources.js");
});
beforeEach(() => { resetHost(); Object.assign(api.health, { key: null, data: null, error: null }); api.forgetToken(); api.clearCache(); });

const res = (id, kind, namespaced = true, verbs = ["list", "watch"]) => ({ id, kind, namespaced, verbs });
const CORE = [
  res("v1/pods", "Pod"), res("v1/services", "Service"), res("v1/events", "Event"), res("v1/nodes", "Node", false), res("v1/configmaps", "ConfigMap"),
  res("apps/v1/deployments", "Deployment"), res("apps/v1/statefulsets", "StatefulSet"), res("networking.k8s.io/v1/ingresses", "Ingress"),
  res("events.k8s.io/v1/events", "Event"), res("coordination.k8s.io/v1/leases", "Lease"),
];
const ARGO = res("argoproj.io/v1alpha1/applications", "Application");
const CRDS = [
  ARGO, res("argoproj.io/v1alpha1/appprojects", "AppProject"), res("bitnami.com/v1alpha1/sealedsecrets", "SealedSecret"),
  res("cert-manager.io/v1/certificates", "Certificate"), res("acme.cert-manager.io/v1/orders", "Order"),
  res("kyverno.io/v2/policyexceptions", "PolicyException"), res("policies.kyverno.io/v1/policyexceptions", "PolicyException"),
  res("metrics.example.com/v1/things", "Thing"), res("metrics.example.com/v1/others", "Other", true, ["create"]),
];
const FULL = [...CORE, ...CRDS];
const VIEWS = [{ id: "triage", label: "Triage", live: true, command: "kommand.triage" }, { id: "apps", label: "Applications", live: true, command: "kommand.apps" }, { id: "history", label: "Chronologie" }];
const rows = (o = {}) => sideRows({ state: stateOf(o.raw), kinds: FULL, views: VIEWS, ctx: "orbstack", ...o });
const labels = (list, type) => list.filter((r) => r.type === type).map((r) => r.label);
const row = (list, key) => list.find((r) => r.key === key);
const all = (r) => [...r.top, ...r.mid, ...r.foot];

test("groups: the administrator's order, without what the cluster lacks", () => {
  const { mid } = rows({ raw: { open: ["work", "net"] } });
  assert.deepEqual(labels(mid, "group"), ["Workloads", "Network", "Configuration", "Cluster", "Extensions"]); // no storage, no access here
  assert.deepEqual(mid.filter((r) => r.parent === "g:work").map((r) => r.label), ["Pods", "All workloads", "Deployments", "StatefulSets"]);
  assert.deepEqual(mid.filter((r) => r.parent === "g:net").map((r) => r.label), ["Services", "Ingresses"]);
  assert.deepEqual(GROUPS.map((g) => g.id), ["work", "net", "conf", "store", "cluster", "access"]);
});

test("extensions: only this cluster's, by product; a subdomain goes with its parent; built-in groups are not extensions", () => {
  const { custom } = catalog(FULL);
  assert.deepEqual(custom.map((g) => [g.label, g.kinds.map((k) => k.label)]), [
    ["Argo", ["Applications", "AppProjects"]], ["cert-manager", ["Certificates", "Orders"]],
    ["Kyverno", ["PolicyExceptions", "PolicyExceptions (policies)"]], ["metrics.example.com", ["Things"]], ["Sealed Secrets", ["SealedSecrets"]],
  ]);
  assert.equal(labels(rows({ kinds: CORE }).mid, "group").includes("Extensions"), false);
  // a product with a single kind needs no group of its own
  const { mid } = rows({ raw: { open: ["custom"] } });
  assert.equal(row(mid, "in:bitnami.com/sealedsecrets").parent, "g:custom");
  assert.equal(row(mid, "g:x:argoproj.io").open, false);
});

test("labels: the plural with the kind's capitals", () => {
  for (const [k, p, want] of [["Ingress", "ingresses", "Ingresses"], ["NetworkPolicy", "networkpolicies", "NetworkPolicies"], ["Endpoints", "endpoints", "Endpoints"], ["IngressRouteTCP", "ingressroutetcps", "IngressRouteTCPs"], ["Foo", "bars", "Foo"]]) assert.equal(pluralOf(k, p), want);
});

test("pins: a default set, then the admin's; one absent from the cluster is hidden, not lost", () => {
  const pinned = (r) => r.mid.filter((x) => x.key.startsWith("pin:")).map((x) => x.label);
  assert.deepEqual(pinned(rows()), ["Pods", "Deployments", "Services", "Ingresses", "Nodes", "Events"]);
  const s = togglePin(stateOf(null), ARGO);
  assert.deepEqual(pinned(rows({ raw: s })).at(-1), "Argo Applications"); // not to be taken for the Applications view
  assert.equal(pinned(rows({ raw: s, kinds: CORE })).includes("Argo Applications"), false);
  assert.equal(s.pins.length, DEFAULT_PINS.length + 1);
  const off = togglePin(stateOf(null), res("v1/pods", "Pod"));
  assert.equal(pinned(rows({ raw: off })).includes("Pods"), false);
  assert.ok(row(rows({ raw: off }).mid, "recent:/pods"), "unpinned, still in sight");
  assert.deepEqual(stateOf({ pins: [] }).pins, [], "no pin at all is a choice");
});

test("pins: another version of the same kind is the same kind", () => {
  const kinds = [res("autoscaling/v1/horizontalpodautoscalers", "HorizontalPodAutoscaler")];
  const { mid } = rows({ kinds, raw: { pins: [res("autoscaling/v2/horizontalpodautoscalers", "HorizontalPodAutoscaler")] } });
  assert.deepEqual(row(mid, "pin:autoscaling/horizontalpodautoscalers").act.ref.id, "autoscaling/v1/horizontalpodautoscalers");
});

test("recents: last opened first, three shown, those in sight keep their place, none twice", () => {
  let s = stateOf(null);
  for (const r of [CORE[4], CRDS[1], CRDS[2], CRDS[3]]) s = sawKind(s, r);
  const recent = (o) => rows(o).mid.filter((r) => r.recent).map((r) => r.label);
  assert.deepEqual(recent({ raw: s }), ["Certificates", "SealedSecrets", "AppProjects"]);
  assert.equal(sawKind(s, CRDS[2]), s, "already in sight: nothing moves");
  assert.equal(sawKind(s, CORE[0]), s, "pinned: not a recent");
  assert.equal(sawKind(s, CORE[4]).recent[0].id, "v1/configmaps");
  // Certificates is absent here, so ConfigMaps is the third one drawn: opening it must not move it
  const shown = [CRDS[2], CRDS[1], CORE[4]];
  assert.equal(sawKind(s, CORE[4], shown), s);
  assert.deepEqual(recent({ raw: { ...s, open: ["custom"] } }), ["Certificates", "AppProjects", "ConfigMaps"], "in an open group: not repeated");
});

test("namespaces: those used on this cluster, and back to all in one action", () => {
  let s = stateOf(null);
  for (const n of ["a", "b", "c", "d"]) s = sawNs(s, "orbstack", n);
  const quick = (o) => rows({ raw: s, ...o }).top.slice(1).map((r) => r.act.ns);
  assert.deepEqual(quick(), ["d", "c", "b"]);
  assert.deepEqual(quick({ ns: "c" }), ["", "d", "b"]);
  assert.deepEqual(quick({ nsShown: 2 }), ["d", "c"]);
  assert.deepEqual(quick({ ctx: "acme-cloud" }), []);
  assert.equal(sawNs(s, "orbstack", "c"), s);
  assert.equal(sawNs(s, "orbstack", ""), s);
  assert.equal(rows({ ns: "c" }).top[0].label, "c");
});

test("the current kind is marked once: at its pin, in its open group, else as a recent; not under another view", () => {
  const on = (o) => all(rows({ view: "resources", ...o })).filter((r) => r.on && r.type !== "cluster").map((r) => r.key);
  assert.deepEqual(on({ res: CORE[0] }), ["pin:/pods"]);
  assert.deepEqual(on({ res: CORE[0], raw: { open: ["work"] } }), ["pin:/pods"]);
  assert.equal(row(rows({ view: "resources", res: CORE[0], raw: { open: ["work"] } }).mid, "in:/pods").echo, true);
  assert.deepEqual(on({ res: CORE[4], raw: { open: ["conf"] } }), ["in:/configmaps"]);
  assert.deepEqual(on({ res: ARGO, raw: sawKind(stateOf(null), ARGO) }), ["recent:argoproj.io/applications"]);
  assert.deepEqual(on({ res: CORE[0], view: "triage" }), ["v:triage"]);
});

test("cluster-wide kinds are told apart", () => {
  const { mid } = rows({ raw: { open: ["cluster"] } });
  assert.deepEqual([...new Set(mid.filter((r) => r.wide).map((r) => r.label))], ["Nodes"]);
  assert.match(side.tipOf(row(mid, "pin:/nodes")), /does not depend on the namespace/);
});

test("discovery failed or slow: Kubernetes' own kinds stay usable; a failure is said, with its reason", () => {
  const failed = { message: "Cluster unreachable", raw: "dial tcp" };
  const raw = togglePin(stateOf(null), ARGO);
  const bad = rows({ kinds: null, failed, raw });
  assert.deepEqual(labels(bad.mid, "group"), GROUPS.map((g) => g.label));
  assert.equal(bad.mid.find((r) => r.type === "note").tip, "Cluster unreachable\ndial tcp");
  assert.ok(row(bad.mid, "pin:argoproj.io/applications"), "a custom pin still opens");
  const slow = rows({ kinds: null, raw });
  assert.equal(slow.mid.some((r) => r.type === "note"), false);
  assert.equal(row(slow.mid, "pin:argoproj.io/applications"), undefined, "not known yet: not promised");
  assert.ok(row(slow.mid, "pin:/pods").act);
  assert.equal(rows({ failed }).mid.some((r) => r.type === "note"), false, "the last good list is still there");
});

const INCIDENTS = { complete: true, counts: { critical: 1, warning: 2, ok: 9 }, incidents: [
  { severity: "critical", count: 3, subject: { kind: "Deployment", res: "apps/v1/deployments" }, target: { kind: "Pod", res: "v1/pods" } },
  { severity: "warning", count: 1, subject: { kind: "Node", res: "v1/nodes" }, target: null },
  { severity: "warning", count: 1, subject: { kind: "Certificate", res: "cert-manager.io/v1/certificates" }, target: null },
] };

test("trouble: an incident is marked on one kind only, as one; a closed group tells what it hides", () => {
  const t = troubleOf(INCIDENTS);
  assert.deepEqual([...t], [["/pods", { critical: 1, warning: 0 }], ["/nodes", { critical: 0, warning: 1 }], ["cert-manager.io/certificates", { critical: 0, warning: 1 }]]);
  const { mid } = rows({ data: INCIDENTS });
  assert.deepEqual(row(mid, "v:triage").trouble.critical, 1);
  assert.deepEqual(row(mid, "g:custom").trouble, { critical: 0, warning: 1 });
  assert.deepEqual(row(mid, "g:work").trouble, { critical: 0, warning: 0 }, "its pods are pinned above");
  // nothing pinned: one incident on a Deployment's three pods is one problem in the closed group, not four
  assert.deepEqual(row(rows({ data: INCIDENTS, raw: { pins: [] } }).mid, "g:work").trouble, { critical: 1, warning: 0 });
  // pinned and in its open group: said at the pin
  const open = rows({ data: INCIDENTS, raw: { open: ["work", "custom"] } }).mid;
  assert.deepEqual([row(open, "pin:/pods").trouble.critical, row(open, "in:/pods").trouble, row(open, "g:custom").trouble], [1, null, null]);
  assert.equal(troubleOf({ ...INCIDENTS, complete: false }).size, 0, "not read whole yet: nothing claimed");
  assert.equal(troubleOf(null).size, 0);
  assert.equal(side.troubleTip({ critical: 3, warning: 1 }), "3 critical, 1 warning");
  assert.equal(side.troubleTip({ critical: 0, warning: 0 }), null);
});

test("unknown is not healthy: a source kommandd can't read, or a failed request, shows on Triage and its kinds", () => {
  const sources = [{ kind: "Pod", state: "error", message: "Pod: access denied", raw: "403" }, { kind: "Node", state: "ok" }, { kind: "Application", state: "absent" }];
  const refused = { ...INCIDENTS, incidents: [], counts: { critical: 0, warning: 0, ok: 0 }, sources };
  const doubted = (o) => rows(o).mid.filter((r) => r.doubt).map((r) => r.key);
  assert.deepEqual(doubted({ data: refused }), ["v:triage", "pin:/pods"]);
  assert.match(side.tipOf(row(rows({ data: refused }).mid, "pin:/pods")), /unknown\nPod: access denied\n403/);
  assert.deepEqual(doubted({ data: refused, raw: { pins: [] } }), ["v:triage", "g:work"], "a closed group says it too");
  assert.deepEqual(doubted({ error: { message: "Cluster unreachable", raw: null } }), ["v:triage", "pin:/pods", "pin:/nodes", "g:custom"]);
  assert.deepEqual(doubted({ data: INCIDENTS }), []);
  assert.equal(unreadOf(null, null).size, 0);
  assert.equal(row(rows().mid, "v:triage").waiting, true, "no answer yet: said as such");
  assert.equal(row(rows({ data: INCIDENTS }).mid, "v:triage").waiting, false);
});

test("two API groups with the same kind name are told apart among pins and recents", () => {
  const [a, b] = [CRDS[5], CRDS[6]];
  const { mid } = rows({ raw: { pins: [a], recent: [b, CRDS[3]] } });
  assert.deepEqual(mid.filter((r) => /^(pin|recent):/.test(r.key)).map((r) => r.label), ["Kyverno PolicyExceptions", "policies.kyverno.io PolicyExceptions", "Certificates"]);
});

test("catalog: made once per answer, and quickly with thousands of CRDs", () => {
  const many = [...FULL, ...Array.from({ length: 4000 }, (_, i) => res(`g${i % 40}.big.example.io/v1/k${i}s`, `K${i}`))];
  const t = performance.now(), c = catalog(many);
  assert.ok(performance.now() - t < 500);
  assert.equal(catalog(many), c);
  assert.equal(c.custom.flatMap((g) => g.kinds).length, 4000 + CRDS.length - 1);
});

test("remembered: toggling, and whatever was stored", () => {
  const s = toggleGroup(stateOf(null), "net");
  assert.deepEqual(s.open, ["net"]);
  assert.deepEqual(toggleGroup(s, "net").open, []);
  for (const junk of [null, 3, "x", { pins: 1, recent: {}, ns: 4, open: "a" }, { pins: [null, {}], recent: [7] }]) assert.doesNotThrow(() => rows({ raw: junk }));
  const pod = res("v1/pods", "Pod");
  const s2 = stateOf({ pins: [pod, pod, { id: "", kind: "X" }], recent: [ARGO, { ...ARGO, id: "argoproj.io/v1/applications" }], ns: { a: ["x", 3, "x", null], b: 4 }, open: ["net", 2, "net"] });
  assert.deepEqual([s2.pins.length, s2.recent, s2.ns, s2.open], [1, [ARGO], { a: ["x"], b: [] }, ["net"]]);
});

test("keys: ↑↓ skip labels and what is coming, ← → fold, ← goes up to the group, * pins", () => {
  const list = all(rows({ raw: { open: ["work"] } }));
  assert.equal(sideKey(list, "v:triage", "down").cur, "v:apps");
  assert.equal(sideKey(list, "v:apps", "down").cur, "pin:/pods");
  assert.equal(sideKey(list, "ns", "up").cur, "ns");
  assert.deepEqual(sideKey(list, "in:/pods", "left"), { cur: "g:work" });
  assert.deepEqual(sideKey(list, "g:work", "left"), { act: { do: "toggle", id: "work" } });
  assert.deepEqual(sideKey(list, "g:net", "left"), { cur: "g:net" });
  assert.deepEqual(sideKey(list, "g:net", "right"), { act: { do: "toggle", id: "net" } });
  assert.deepEqual(sideKey(list, "g:work", "right"), { cur: "in:/pods" });
  assert.equal(sideKey(list, "in:/pods", "*").pin.id, "v1/pods");
  assert.equal(sideKey(list, "v:triage", "enter").act.command, "kommand.triage");
  assert.equal(sideKey(list, "v:triage", "q"), null);
  assert.equal(startKey(list), "v:triage");
  // `*` means nothing else in Kommand, `:` the same thing as everywhere
  assert.equal(actionFor("*", { kind: "Pod", hasRow: true }), null);
  assert.equal(actionFor(":").cmd, "resources");
  assert.deepEqual(hintsFor(row(list, "g:work")).map((h) => h.glyph), ["←", "Esc"]);
});

// ---- the view, on the stubbed host ---------------------------------------------------------------

const cx = { notify() {}, stop_propagation() {}, spawn() {}, timer: { every() {}, after() {} } };
const press = (self, key) => side.onKey(self, { key, keystroke: key, key_char: key.length === 1 ? key : null, modifiers: {} }, cx);
function view() {
  host.checking = () => true;
  let held = false; // the keyboard comes with ⌘L
  const self = { handle: { focus() { held = true; }, is_focused: () => held } };
  side.init(self, cx);
  self.kinds.data = FULL; self.kinds.of = "orbstack"; self.data = [{ context: "orbstack" }, { context: "acme-cloud", policy: { prod: true } }];
  setShared("kommand.ctx", "orbstack");
  return self;
}
const onTab = (name) => {
  host.focused = () => ({ space: "s1", tab: "t1", pane: "p1" });
  host.spaces = () => [{ id: "s1", active: true, tabs: [{ id: "t1", name }] }];
  host.panes = () => [{ pane: "p1", tab: "t1", mod: "kommand" }];
};

test("view: ⌘L, down to a kind and ↵ opens it like the ⌘K picker; Esc gives the keyboard back", () => {
  const self = view(); onTab("Resources"); setShared("kommand.res", { id: "v1/pods", kind: "Pod", namespaced: true });
  side.command(self, "sidebar");
  assert.equal(self.cur, "pin:/pods");
  press(self, "down"); press(self, "enter");
  assert.deepEqual(shared("kommand.res"), { id: "apps/v1/deployments", kind: "Deployment", namespaced: true });
  assert.deepEqual(host.runs, [["tab.select", { id: "t1" }], ["pane.focus", { pane: "p1" }]]);
  host.runs = [];
  press(self, "escape");
  assert.deepEqual(host.runs, [["pane.focus", { pane: "p1" }]]);
  assert.doesNotThrow(() => side.render(self, cx));
});

test("⌘L again gives the keyboard back; ⌥← → change the width, within the layout's bounds; gh says a cut name in full", () => {
  const self = view(); onTab("Triage"); host.runs = [];
  side.command(self, "sidebar"); side.command(self, "sidebar");
  assert.deepEqual(host.runs, [["pane.focus", { pane: "p1" }]]);
  self.width = 224; host.runs = [];
  const arrow = (d) => side.onKey(self, { key: d, keystroke: `alt-${d}`, modifiers: { alt: true } }, cx);
  arrow("left"); self.width = 355; arrow("right");
  assert.deepEqual(host.runs.map(([, a]) => a.px), [204, 360]);
  self.cur = "pin:/pods";
  assert.ok(side.about(self).some((l) => l.includes("v1/pods")));
});

test("view: folding and pinning are shared; the cursor follows an unpinned kind", () => {
  const self = view(); onTab("Triage");
  self.cur = "g:net"; press(self, "right");
  assert.deepEqual(shared("kommand.side").open, ["net"]);
  self.cur = "pin:/pods"; press(self, "*");
  assert.equal(self.cur, "recent:/pods");
  press(self, "*");
  assert.equal(self.cur, "pin:/pods");
  self.cur = "ctx:acme-cloud"; press(self, "enter");
  assert.equal(shared("kommand.ctx"), "acme-cloud");
});

test("view: a kind or namespace chosen elsewhere is remembered; nothing is written when nothing changed", () => {
  const self = view(); host.checking = () => false; onTab("Resources");
  setShared("kommand.res", api.ctx() && { id: ARGO.id, kind: ARGO.kind, namespaced: true });
  setShared("kommand.ns", "argocd");
  side.tick(self, cx);
  const s = shared("kommand.side");
  assert.equal(s.recent[0].id, ARGO.id);
  assert.deepEqual(s.ns.orbstack, ["argocd"]);
  side.tick(self, cx);
  assert.equal(shared("kommand.side"), s);
});

test("view: a recent drawn below one this cluster lacks keeps its place when opened", () => {
  const self = view(); host.checking = () => false; onTab("Resources");
  const lacking = res("example.org/v1/gones", "Gone");
  setShared("kommand.side", { recent: [lacking, CRDS[1], CRDS[2], CORE[4]] });
  setShared("kommand.res", { id: "v1/configmaps", kind: "ConfigMap", namespaced: true });
  side.tick(self, cx);
  assert.deepEqual(side.rowsOf(self).mid.filter((r) => r.recent).map((r) => r.label), ["AppProjects", "SealedSecrets", "ConfigMaps"]);
});

test("view: trouble comes from the bar's answer, only for the context and namespace shown", () => {
  const self = view();
  Object.assign(api.health, { key: api.healthKey(), data: INCIDENTS });
  assert.equal(row(side.rowsOf(self).mid, "pin:/pods").trouble.critical, 1);
  setShared("kommand.ns", "other");
  assert.equal(row(side.rowsOf(self).mid, "pin:/pods").trouble, null);
});

test("view: a key hint shows only when the key is bound", () => {
  assert.equal(side.boundKey("kommand.sidebar"), null);
  host.keys = [{ section: "global", keys: "cmd-l", action: "kommand.sidebar" }];
  assert.equal(side.boundKey("kommand.sidebar"), "⌘L");
});

test("view: a cursor whose row is gone only moves; the key acts on nothing", () => {
  const self = view(); onTab("Triage");
  self.cur = "in:/services"; // its group was folded with the mouse
  const before = shared("kommand.side");
  press(self, "*");
  assert.equal(shared("kommand.side"), before);
  assert.equal(self.cur, "v:triage");
  for (const key of ["enter", "right"]) { self.cur = "in:/services"; press(self, key); }
  assert.deepEqual([host.runs, shared("kommand.side")], [[], before]);
  self.cur = "in:/services"; press(self, "escape");
  assert.deepEqual(host.runs, [["pane.focus", { pane: "p1" }]], "leaving needs no row");
});

test("view: after a cluster switch, the previous cluster's kinds are gone at once", () => {
  const self = view();
  assert.ok(row(side.rowsOf(self).mid, "g:custom"));
  setShared("kommand.ctx", "acme-cloud");
  assert.equal(row(side.rowsOf(self).mid, "g:custom"), undefined);
  self.kinds.error = { message: "old" };
  assert.equal(row(side.rowsOf(self).mid, "n:failed"), undefined, "nor its failure");
});

/** Clicks the element `ids[0]` of a fresh drawing, then those around it until one stops the click, as the host does. */
function click(self, ...ids) {
  const el = side.render(self, cx);
  let stopped = false;
  for (const id of ids) {
    if (stopped) return;
    const on = find(el, id) && argsOf(find(el, id), "on_click")?.[0];
    assert.ok(on, `${id} takes clicks`);
    on({}, { ...cx, stop_propagation() { stopped = true; } });
  }
}

test("clicks: each kind of row does its own thing", () => {
  const self = view(); onTab("Resources");
  click(self, "side-pin:apps/deployments");
  assert.equal(shared("kommand.res").id, "apps/v1/deployments");
  assert.deepEqual(host.runs.at(-1), ["pane.focus", { pane: "p1" }]);
  host.runs = [];
  click(self, "side-v:triage");
  assert.deepEqual(host.runs, [["kommand.triage", undefined]]);
  click(self, "side-ns");
  assert.deepEqual(host.runs.at(-1), ["kommand.namespaces", undefined]);
  click(self, "side-g:net");
  assert.deepEqual(shared("kommand.side").open, ["net"]);
  setShared("kommand.side", { ...shared("kommand.side"), ns: { orbstack: ["shop"] } });
  click(self, "side-ns:shop");
  assert.equal(api.ns(), "shop");
  click(self, "side-ns:");
  assert.equal(api.ns(), "");
  click(self, "side-ctx:acme-cloud");
  assert.equal(api.ctx(), "acme-cloud");
});

test("clicks: the star pins without opening its row", () => {
  const self = view(); onTab("Triage");
  self.over = "pin:/pods";
  click(self, "side-pin-pin:/pods", "side-pin:/pods");
  assert.equal(shared("kommand.side").pins.some((p) => p.id === "v1/pods"), false);
  assert.equal(shared("kommand.res"), null);
  assert.deepEqual(host.runs, []);
});

test("view: says when the list goes on under what is on screen", () => {
  const self = view(); host.checking = () => false; onTab("Triage");
  side.tick(self, cx);
  assert.equal(textOf(find(side.render(self, cx), "side-more")), "");
  host.under = 90;
  side.tick(self, cx);
  assert.equal(textOf(find(side.render(self, cx), "side-more")), "▾ Extensions below");
  let to = null; self.scroll = { ...self.scroll, scroll_to_item: (i) => { to = i; } };
  click(self, "side-more");
  assert.equal(side.rowsOf(self).mid[to].key, "g:custom", "a click goes to the end");
});

test("⌘L with the sidebar hidden: the bar shows it, then it takes the keyboard", () => {
  const self = view(); onTab("Triage");
  let held = false, later;
  self.handle = { focus() { held = true; }, is_focused: () => held };
  bar.command({}, "sidebar", { timer: { after: (_ms, f) => { later = f; } } });
  assert.deepEqual(host.runs, [["layout.show", { id: "sidebar" }]]);
  later();
  assert.deepEqual([held, self.cur], [true, "v:triage"]);
});

test("Resources: choosing a kind drops the filter an opened object left, not one typed by hand", () => {
  host.checking = () => true;
  const pane = {}; res0.init(pane, cx);
  const [dep, kind] = [{ id: "apps/v1/deployments", kind: "Deployment", namespaced: true }, () => nav.openRes(dep)];
  let at = 1;
  const opened = () => { setShared("kommand.res", dep); setShared("kommand.find", { res: dep.id, name: "web", at: at++ }); res0.reconcile(pane); };
  opened();
  assert.equal(pane.q.filter, "^web$");
  kind(); res0.reconcile(pane);
  assert.equal(pane.q.filter, "");
  opened(); pane.q.filter = "api"; kind(); res0.reconcile(pane);
  assert.equal(pane.q.filter, "api");
});

// ---- the bar and the sidebar, on one scripted kommandd ---------------------------------------------

test("bar to sidebar: one answer, the same marks; a refusal, a failure and another cluster show in both", async () => {
  const answers = {
    "/v1/health": { version: "0.1.0" }, "/v1/clusters": [{ context: "orbstack" }, { context: "acme-cloud" }], "/v1/forwards": [], "/v1/custom": { actions: [] }, "/v1/plugins": { plugins: [{ id: "argocd", name: "Argo CD", about: "a", every: 15 }], bad: [] },
    "/v1/incidents": { ...INCIDENTS, sources: [] },
  };
  const asked = [];
  let down = false;
  globalThis.fetch = async (url) => {
    const u = new URL(url), c = u.searchParams.get("ctx");
    asked.push(`${u.pathname}${c ? ` ${c}` : ""}`);
    const bad = down && u.pathname === "/v1/incidents";
    const body = bad ? { message: "Cluster unreachable", raw: "dial tcp" } : u.pathname === "/v1/resources" ? (c === "orbstack" ? FULL : CORE) : answers[u.pathname];
    return { ok: !bad, status: bad ? 502 : 200, text: async () => JSON.stringify(body) };
  };
  host.exec = async () => ({ code: 0, stdout: "t\n", stderr: "" });
  onTab("Triage"); setShared("kommand.ctx", "orbstack");
  let now = 1e6; const realNow = Date.now; Date.now = () => now;
  try {
    const tasks = [], timers = [];
    const live = { ...cx, spawn(f) { tasks.push(f(live)); }, timer: { every: (_ms, f) => { timers.push(f); return { cancel() {} }; }, after() {} } };
    const step = async () => { now += 6000; for (const f of timers) f(live); while (tasks.length) await Promise.all(tasks.splice(0)); };
    const b = {}, s = { handle: { focus() {}, is_focused: () => false } };
    bar.init(b, live); side.init(s, live);
    while (tasks.length) await Promise.all(tasks.splice(0));
    const mark = (key) => { const r = row(side.rowsOf(s).mid, key); return [r.trouble?.critical ?? null, Boolean(r.doubt)]; };
    const barSays = () => { drawn.length = 0; bar.render(b, live); return drawn.filter((x) => /^([✕▲✓] |\?$)/.test(x)); };
    assert.deepEqual([mark("v:triage"), mark("pin:/pods")], [[1, false], [1, false]]);
    assert.deepEqual(barSays(), ["✕ 1", "▲ 2", "✓ 9"]);
    assert.ok(row(side.rowsOf(s).mid, "g:custom"));
    assert.equal(asked.filter((a) => a.startsWith("/v1/incidents")).length, 1, "the sidebar asks nothing itself");

    answers["/v1/incidents"].sources = [{ kind: "Pod", state: "error", message: "Pod: access denied" }];
    await step();
    assert.deepEqual([mark("v:triage"), mark("pin:/pods"), mark("pin:/nodes")], [[1, true], [1, true], [0, false]]);
    assert.match(bar.healthTip(b), /access denied/);
    assert.deepEqual(barSays(), ["✕ 1", "▲ 2", "✓ ?", "?"]);

    down = true;
    await step();
    assert.deepEqual([mark("v:triage"), mark("pin:/pods")], [[null, true], [null, true]]);
    assert.match(bar.healthTip(b), /Cluster unreachable\ndial tcp/);
    assert.deepEqual(barSays(), ["✕ ?", "▲ ?", "✓ ?"]);
    assert.doesNotThrow(() => side.render(s, live));

    down = false; setShared("kommand.ctx", "acme-cloud");
    assert.equal(row(side.rowsOf(s).mid, "g:custom"), undefined);
    await step();
    assert.ok(asked.includes("/v1/resources acme-cloud"));
    assert.ok(row(side.rowsOf(s).mid, "g:work"));
    assert.equal(row(side.rowsOf(s).mid, "g:custom"), undefined, "this cluster has no CRD");
  } finally { Date.now = realNow; }
});

test("keyOfKind: the version left out", () => {
  assert.equal(keyOfKind("v1/pods"), "/pods");
  assert.equal(keyOfKind("apps/v1/deployments"), "apps/deployments");
});

// ---- what a merge or a small change must not break -----------------------------------------------

test("views: every screen of the app opens from the real sidebar, by its own command", () => {
  const self = view(); onTab("Triage");
  const live = side.VIEWS.filter((v) => v.live).map((v) => v.id);
  assert.deepEqual(live, Object.keys(nav.TABS).filter((id) => !["resources", "tool"].includes(id)), "Resources opens through its kinds, Tools through each tool");
  for (const id of live) {
    host.runs = [];
    click(self, `side-v:${id}`);
    assert.deepEqual(host.runs, [[id === "terminal" ? "kommand.terminalpage" : `kommand.${id}`, undefined]]);
  }
});

test("clusters: the cursor's row is scrolled to before ↵ can switch to it; its full name is on hover", () => {
  const self = view(); onTab("Triage");
  self.data = Array.from({ length: 12 }, (_, i) => ({ context: `arn:aws:eks:eu-west-3:123456789012:cluster/c${i}`, policy: { prod: i === 11 } }));
  const to = { mid: [], foot: [] };
  self.scroll = { ...self.scroll, scroll_to_item: (i) => to.mid.push(i) }; self.footScroll = { ...self.footScroll, scroll_to_item: (i) => to.foot.push(i) };
  side.command(self, "sidebar");
  assert.equal(to.mid.length, 1);
  press(self, "end");
  assert.deepEqual([self.cur, to.foot], [`ctx:${self.data[11].context}`, [11]]);
  assert.match(side.tipOf(side.rowsOf(self).foot[11]), /^arn:aws:eks:eu-west-3:123456789012:cluster\/c11\nProduction/);
  setShared("kommand.ns", "a-very-long-namespace");
  assert.match(side.tipOf(side.rowsOf(self).top.find((r) => r.type === "scope")), /^a-very-long-namespace\n/);
});

test("extensions: a lone kind named like a built-in one says whose it is", () => {
  const { mid } = rows({ kinds: [...FULL, res("serving.knative.dev/v1/services", "Service")], raw: { open: ["custom", "net"] } });
  assert.equal(row(mid, "in:serving.knative.dev/services").parent, "g:custom");
  assert.match(row(mid, "in:serving.knative.dev/services").label, /knative.* Services$/i);
  assert.equal(row(mid, "in:bitnami.com/sealedsecrets").label, "SealedSecrets", "a name of its own needs nothing more");
});

test("kinds: an answer that comes after a cluster switch is never taken for the new cluster's; a new one redraws", async () => {
  onTab("Triage"); setShared("kommand.ctx", "orbstack");
  let free; const wait = new Promise((r) => { free = r; });
  globalThis.fetch = async (url) => { if (String(url).includes("/v1/resources")) await wait; return { ok: true, status: 200, text: async () => JSON.stringify(String(url).includes("/v1/resources") ? FULL : []) }; };
  host.exec = async () => ({ code: 0, stdout: "t\n", stderr: "" });
  const tasks = []; let drawn = 0;
  const live = { ...cx, notify() { drawn++; }, spawn(f) { tasks.push(f(live)); }, timer: { every: () => ({ cancel() {} }), after() {} } };
  const self = { handle: { focus() {}, is_focused: () => false } };
  side.init(self, live);
  await new Promise((r) => setTimeout(r, 5));
  setShared("kommand.ctx", "acme-cloud"); free();
  await Promise.all(tasks);
  assert.equal(row(side.rowsOf(self).mid, "g:custom"), undefined);
  side.tick(self, live); drawn = 0;
  side.tick(self, live); assert.equal(drawn, 0);
  self.kinds.data = FULL; self.kinds.of = "acme-cloud"; side.tick(self, live);
  assert.equal(drawn, 1);
});
