import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { linesOf, pathOf, expiry, restartOf, syncOf, appAction, rowsOf, shownApps, reasonOf, incidentIndex, fleetOf, usageOf, gitText, sinceOf, nextOf, mapOf, causeIn, unreadIn, filterApps, twinsOf } from "../logic/apps.js";

register("./stub-host.js", import.meta.url);
let ui, host, resetHost, setShared, shared, api, apps, bar, GREEN, MAUVE;
before(async () => {
  ui = await import("./stub-host.js");
  ({ host, resetHost, setShared, shared } = ui);
  api = await import("../api.js"); apps = await import("../views/apps.js"); bar = await import("../views/bar.js");
  ({ GREEN, MAUVE } = await import("../views/look.js"));
});

const o = (kind, res, name, extra = {}) => ({ kind, res, namespace: "shop", name, ...extra });
const DETAIL = {
  git: { app: { kind: "Application", res: "argoproj.io/v1alpha1/applications", namespace: "argocd", name: "shop" }, sync: "Synced", health: "Healthy", repo: "git@x:infra.git", path: "apps/shop", branch: "production", revision: "0123456789" },
  incidents: [{ id: "i1", severity: "critical", title: "web keeps crashing", cause: "exit 3" }],
  routes: [o("Ingress", "networking.k8s.io/v1/ingresses", "shop", { hosts: ["shop.la"], tls: true, services: ["shop/web"] })],
  services: [o("Service", "v1/services", "web", { ports: [80], workloads: ["Deployment/web"] }), o("Service", "v1/services", "lost", { ports: [80], workloads: [], dangling: true })],
  workloads: [o("Deployment", "apps/v1/deployments", "web", { ready: 1, desired: 2, images: ["img:1"] }), o("Deployment", "apps/v1/deployments", "jobs", { ready: 1, desired: 1, images: [] })],
  config: [o("Secret", "v1/secrets", "db", { workloads: ["Deployment/web", "Deployment/jobs"] }), o("ConfigMap", "v1/configmaps", "only-jobs", { workloads: ["Deployment/jobs"] })],
  certificates: [o("Certificate", "cert-manager.io/v1/certificates", "shop", { ready: true, not_after: "2027-01-31T00:00:00Z", routes: ["shop"] })],
  storage: [o("PersistentVolumeClaim", "v1/persistentvolumeclaims", "data", { phase: "Bound", capacity: "5Gi", workloads: ["Deployment/web"] })],
};
const APPS = [
  { id: "argo:argocd/shop", name: "shop", origin: "argo", level: "critical", reason: "web keeps crashing", namespaces: ["shop"], workloads: 2, ready: 1, hosts: ["shop.la"] },
  { id: "ns:kube-system", name: "kube-system", origin: "namespace", level: "ok", reason: null, namespaces: ["kube-system"], workloads: 3, ready: 3, hosts: [] },
  { id: "argo:argocd/shop-bootstrap", name: "shop-bootstrap", origin: "argo", level: "ok", reason: null, namespaces: ["shop"], workloads: 0, ready: 0, hosts: [] },
];

test("lines: layers in reading order, plain words, a service that reaches nothing stands out", () => {
  const l = linesOf(DETAIL, Date.parse("2027-01-01T00:00:00Z"));
  assert.deepEqual(l.filter((x) => x.head).map((x) => x.head), ["Problems", "Entry points", "Certificates", "Services", "Workloads", "Configuration", "Storage"]);
  const text = (name, kind) => l.find((x) => x.ref?.name === name && x.ref.kind === kind);
  assert.equal(text("shop", "Ingress").text, "https://shop.la");
  assert.equal(text("shop", "Certificate").text, "valid · expires in 30 d");
  assert.deepEqual([text("lost", "Service").text, text("lost", "Service").tone], ["no pod behind it", "warn"]);
  assert.deepEqual([text("web", "Deployment").text, text("web", "Deployment").tone], ["1/2 ready", "warn"]);
  assert.deepEqual(linesOf(null), []);
  assert.equal(expiry("2026-12-30T00:00:00Z", Date.parse("2027-01-01T00:00:00Z")), "expired 2 d ago");
});

test("path: from a secret, up to the hosts that depend on it and not to its siblings", () => {
  const l = linesOf(DETAIL);
  const names = (key) => [...pathOf(l, key)].map((k) => k.replace("/shop/", ":")).sort();
  assert.deepEqual(names("Secret/shop/db"), ["Deployment:jobs", "Deployment:web", "Ingress:shop", "Secret:db", "Service:web"]);
  assert.deepEqual(names("Deployment/shop/jobs"), ["ConfigMap:only-jobs", "Deployment:jobs", "Secret:db"]);
  assert.ok(names("Ingress/shop/shop").includes("PersistentVolumeClaim:data"));
});

// ---- the view ----------------------------------------------------------------------------------

let calls;
/** `over`: what /v1/apps and /v1/incidents answer beyond the usual; a function gets the query. */
function script(clusters = [], over = {}) {
  calls = [];
  globalThis.fetch = async (url, init = {}) => {
    const u = new URL(url), q = Object.fromEntries(u.searchParams);
    calls.push({ path: u.pathname, q, method: init.method, body: init.body && JSON.parse(init.body) });
    const body = u.pathname === "/v1/apps" ? { rev: 5, complete: true, apps: APPS, detail: q.app === APPS[0].id ? DETAIL : q.app ? { workloads: [] } : null, sources: [], ...over.apps }
      : u.pathname === "/v1/incidents" ? (typeof over.incidents === "function" ? await over.incidents(q) : over.incidents ?? { rev: 1, complete: true, incidents: [] })
      : u.pathname === "/v1/clusters" ? clusters : { argv: ["kubectl"], title: "t" };
    const status = body === null ? 502 : 200;
    return { ok: status === 200, status, text: async () => JSON.stringify(body ?? { message: "refused" }) };
  };
}
function fakeCx() {
  const cx = { tasks: [], notify() {}, stop_propagation() {}, spawn(f) { cx.tasks.push(f(cx)); }, timer: { every() {}, after() {} } };
  cx.settle = async () => { while (cx.tasks.length) await Promise.all(cx.tasks.splice(0)); };
  return cx;
}
const key = (k) => ({ key: k, keystroke: k, key_char: k.length === 1 ? k : undefined, modifiers: {} });
const asked = () => calls.filter((c) => c.path === "/v1/apps").map((c) => [c.q.app, c.q.since]);
beforeEach(() => {
  resetHost(); api.forgetToken(); api.clearCache();
  setShared("kommand.ctx", "orbstack"); setShared("kommand.ns", "");
  host.focused = () => ({ space: "s1", tab: "t1" });
  host.spaces = () => [{ id: "s1", active: true, tabs: [{ id: "t1", name: "Applications" }, { id: "t2", name: "Resources" }] }];
  host.panes = () => [{ pane: "p1", tab: "t1", mod: "kommand" }];
});
async function opened(clusters, over) {
  script(clusters, over);
  const cx = fakeCx(), self = { handle: { focus() {} } };
  apps.init(self, cx);
  await cx.settle();
  self.next = 0; apps.tick(self, cx); await cx.settle();
  return { self, cx };
}

test("view: the first app is shown with its detail; another one asks again without since", async () => {
  const { self, cx } = await opened();
  assert.deepEqual(asked().slice(0, 2), [["", undefined], [APPS[0].id, undefined]], "its detail is asked at once, without since");
  assert.equal(apps.detailOf(self).workloads.length, 2);
  apps.onKey(self, key("down"), cx);
  assert.equal(apps.detailOf(self), null, "never the previous app's detail under the new name");
  assert.doesNotThrow(() => apps.render(self, cx));
  self.next = 0; apps.tick(self, cx); await cx.settle();
  assert.deepEqual(asked().at(-1), [APPS[1].id, undefined]);
});

test("view: → enters the detail; keys act on the object there; ↵ opens it in Resources; ← goes back", async () => {
  const { self, cx } = await opened([{ context: "orbstack", policy: { mode: "normal", confirm: "normal", prod: false } }]);
  apps.onKey(self, key("c"), cx);
  assert.equal(host.overlays.length, 0, "on the list, no object is selected");
  apps.onKey(self, key("right"), cx);
  while (apps.currentLine(self).ref?.kind !== "Deployment") apps.onKey(self, key("down"), cx);
  assert.doesNotThrow(() => apps.render(self, cx));
  apps.onKey(self, key("c"), cx);
  const p = host.overlays.at(-1).props;
  assert.deepEqual([p.action, p.res, p.ns, p.name, p.replicas, p.strict], ["scale", "apps/v1/deployments", "shop", "web", 2, false]);
  apps.onKey(self, key("l"), cx); await cx.settle();
  assert.deepEqual([host.overlays.at(-1).props.view, host.overlays.at(-1).props.kind, host.overlays.at(-1).props.name], ["logs", "Deployment", "web"]);
  apps.onKey(self, key("enter"), cx);
  assert.deepEqual([shared("kommand.res").id, shared("kommand.find").name], ["apps/v1/deployments", "web"]);
  apps.onKey(self, key("left"), cx);
  assert.equal(apps.currentLine(self), null);
});

test("app actions: what a restart and a sync touch, said before; keys only where they mean something", () => {
  const d = { ...DETAIL, workloads: [...DETAIL.workloads, o("Deployment", "x", "off", { desired: 0 }), o("Deployment", "x", "vault", { desired: 1, strategy: "Recreate" }), o("StatefulSet", "x", "agent", { desired: 1, strategy: "OnDelete" }), o("StatefulSet", "x", "pg", { desired: 1 }), o("CronJob", "x", "nightly", { desired: null })] };
  const r = restartOf(d);
  assert.deepEqual(r.workloads, ["Deployment/shop/web", "Deployment/shop/jobs", "Deployment/shop/vault", "StatefulSet/shop/pg"]);
  assert.deepEqual(r.lines.map((l) => [Boolean(l.warn), l.text]), [
    [true, "Deployment shop/vault: everything stops, then restarts"], [true, "StatefulSet shop/pg: possible outage"],
    [false, "Deployment shop/web"], [false, "Deployment shop/jobs"], [false, "StatefulSet shop/agent: not restarted (OnDelete, delete its pods)"]]);
  const s = syncOf({ git: { path: "p", branch: "b", drift: ["Service web"], prune: ["ConfigMap old"], hooks: ["Job migrate"] } });
  assert.deepEqual(s.map((l) => l.text), ["Source: p on b", "Also reruns: Job migrate", "To apply: Service web", "Gone from git, left in place: ConfigMap old"]);
  assert.equal(appAction("ctrl-s", APPS[1], DETAIL, false), null, "not an Argo CD app");
  assert.equal(appAction("l", APPS[2], DETAIL, false), null, "nothing runs");
  assert.equal(appAction("ctrl-s", APPS[2], DETAIL, false).cmd, "app-sync");
  assert.ok(appAction("ctrl-r", APPS[0], DETAIL, true).disabled);
  assert.equal(appAction("l", APPS[0], DETAIL, true).cmd, "logs", "reading is fine on a read-only cluster");
  assert.ok(appAction("ctrl-r", APPS[0], null, false).disabled, "what it touches isn't known yet");
});

test("view: on the list, l opens the app's logs; ctrl-r and ctrl-s ask first, strict while the cluster is unknown", async () => {
  const { self, cx } = await opened();
  apps.onKey(self, key("l"), cx); await cx.settle();
  assert.deepEqual(host.overlays.at(-1).props, { view: "logs", ctx: "orbstack", app: APPS[0].id, name: APPS[0].name, prod: false });
  apps.onKey(self, { ...key("r"), keystroke: "ctrl-r", key_char: undefined, modifiers: { control: true } }, cx);
  const p = host.overlays.at(-1).props;
  assert.deepEqual([p.action, p.app, p.name, p.strict, p.workloads], ["app-restart", APPS[0].id, "shop", true, ["Deployment/shop/web", "Deployment/shop/jobs"]]);
  const { requestOf } = await import("../views/confirm.js");
  assert.deepEqual(requestOf(p, "shop"), ["/v1/actions/app-restart", { ctx: "orbstack", app: APPS[0].id, workloads: p.workloads, confirm: { confirmed: true, typed: "shop" } }]);
  apps.onKey(self, { ...key("s"), keystroke: "ctrl-s", key_char: undefined, modifiers: { control: true } }, cx);
  assert.equal(host.overlays.at(-1).props.action, "app-sync");
  assert.ok(!("workloads" in requestOf(host.overlays.at(-1).props, "")[1]));
});

test("view: every state draws (no context, loading, error, empty, a refused source)", () => {
  host.checking = () => true;
  const cx = fakeCx(), self = {};
  apps.init(self, cx);
  assert.doesNotThrow(() => apps.render(self, cx));
  for (const st of [{ error: { message: "x", raw: "y" } }, { error: null, data: { apps: [], sources: [{ state: "error", kind: "Service", message: "Service: access denied" }] } }]) {
    Object.assign(self, st);
    assert.doesNotThrow(() => apps.render(self, cx));
  }
  setShared("kommand.ctx", null);
  assert.doesNotThrow(() => apps.render(self, cx));
});

test("view: the cluster being read again keeps the selection", async () => {
  const { self, cx } = await opened();
  apps.onKey(self, key("down"), cx);
  self.next = 0; apps.tick(self, cx); await cx.settle();
  globalThis.fetch = async () => ({ ok: true, status: 200, text: async () => JSON.stringify({ rev: 9, complete: false, apps: [], detail: null, sources: [] }) });
  self.next = 0; apps.tick(self, cx); await cx.settle();
  assert.equal(self.data.complete, false);
  assert.equal(self.appId, APPS[1].id);
});

test("lines: a route to a service the cluster doesn't have says so", () => {
  const [, l] = linesOf({ routes: [o("Ingress", "x", "in", { hosts: ["a.la"], services: [], missing: ["shop/wbe"] })] });
  assert.deepEqual([l.text, l.tone], ["service not found: shop/wbe · http://a.la", "warn"]);
});

test("view: while loading, it says what is still being read", () => {
  assert.equal(apps.loadingText({ sources: [{ kind: "Pod", state: "error", settled: false }, { kind: "Node", state: "ok", settled: true }] }), "reading the cluster… remaining: Pod");
  assert.equal(apps.loadingText(null), "loading…");
});

test("bar: kommand.apps shows the tab", () => {
  bar.command({}, "apps");
  assert.deepEqual(host.runs[0], ["tab.select", { id: "t1" }]);
});

// ---- the inventory and the drawing ---------------------------------------------------------------

const SYNC = (name, severity) => ({ id: `argo_sync:Application:argocd/${name}`, rule: "argo_sync", severity, subject: { kind: "Application", namespace: "argocd", name } });

test("list: what needs a look, what runs, what runs nothing; the reason without the name", () => {
  assert.deepEqual(rowsOf(APPS).map((r) => r.head ?? r.app.name), ["Look at first", "shop", "Running", "kube-system", "Nothing running", "shop-bootstrap"]);
  assert.deepEqual(rowsOf(null), []);
  assert.deepEqual(["shop is degraded · jobs: 0/1 ready", "shop: sync failed", "shop-worker keeps crashing", null].map((reason) => reasonOf({ name: "shop", reason })),
    ["degraded · jobs: 0/1 ready", "sync failed", "shop-worker keeps crashing", ""]);
});

test("list: what runs nothing is left out until asked for, searched for, or selected", () => {
  const names = (o) => shownApps(APPS, o).map((a) => a.name);
  assert.deepEqual(names(), ["shop", "kube-system"]);
  assert.deepEqual(names({ idle: true }).length, 3);
  assert.deepEqual(names({ query: "boot" }), ["shop-bootstrap"]);
  assert.deepEqual(names({ id: APPS[2].id }).length, 3);
});

const argo = (name, git, extra = {}) => ({ ...APPS[0], id: `argo:argocd/${name}`, name, level: "ok", reason: null, ready: 2, git, ...extra });
const SAME = { sync: "Synced", health: "Healthy", failed: false };

test("fleet: health of what runs; against git, what isn't known is never counted as identical", () => {
  const f = fleetOf(APPS, incidentIndex([SYNC("shop", "critical")]).sync);
  assert.deepEqual([f.total, f.live, f.idle, f.hurt, f.ready, f.workloads, f.hosts], [3, 2, 1, 1, 4, 5, 1]);
  assert.deepEqual(f.health.map((p) => p.n), [1, 0, 0, 1]);
  const git = (l, sync) => Object.fromEntries(fleetOf(l, sync).git.parts.map((p) => [p.tone ?? "unknown", p.n]));
  assert.deepEqual(git(APPS, incidentIndex([SYNC("shop", "critical")]).sync), { bad: 1, warn: 0, unknown: 1, ok: 0 }, "an older kommandd: only what an incident says");
  assert.deepEqual(git(APPS), { bad: 0, warn: 0, unknown: 2, ok: 0 }, "nothing read: unknown, not healthy and not hidden");
  const all = [argo("a", SAME), argo("b", { ...SAME, sync: "OutOfSync" }), argo("c", { ...SAME, failed: true }), argo("d", { ...SAME, sync: "Unknown" }), argo("e", { ...SAME, sync: null }), argo("f", { sync: "Synced", health: "Healthy" })];
  assert.deepEqual(git(all, new Map()), { bad: 1, warn: 1, unknown: 3, ok: 1 });
  assert.equal(fleetOf([APPS[1]], new Map()).git, null, "no Argo CD");
  assert.deepEqual(fleetOf([argo("a", SAME), argo("b", { ...SAME, health: "Progressing" }), argo("c", { ...SAME, health: null })]).health.map((p) => p.n), [0, 0, 2, 1], "being deployed isn't healthy yet");
});

test("usage: added up; no share of a limit one workload doesn't have", () => {
  const u = (now, limit) => ({ cpu: { now, request: 1, limit }, mem: { now, request: null, limit } });
  assert.deepEqual(usageOf({ workloads: [{ usage: u(1, 4) }, { usage: u(2, 4) }] }).cpu, { used: 3, request: 2, limit: 8 });
  const part = usageOf({ workloads: [{ usage: u(1, 4), desired: 1 }, { desired: 2 }, { desired: 1 }, { desired: 0 }, { desired: null, schedule: "0 3 * * *" }] });
  assert.deepEqual([part.measured, part.of], [1, 3], "one stopped and a CronJob have nothing to measure");
  assert.equal(usageOf({ workloads: [{ usage: u(1, 4) }, { usage: u(2, null) }] }).cpu.limit, null);
  assert.equal(usageOf({ workloads: [{}] }), null);
});

test("next step: the cause, else what git has, else the logs; never what is forbidden", () => {
  const step = (d, ro) => nextOf(APPS[0], { ...DETAIL, ...d }, ro)?.key;
  const drift = { incidents: [{ ...SYNC("shop", "warning") }] };
  assert.deepEqual([step({}), step({ incidents: [] }), step(drift), step(drift, true)], ["gd", "l", "ctrl-s", "gd"]);
  const gone = { git: { sync: "OutOfSync", drift: [], prune: ["ConfigMap old"] } };
  assert.deepEqual([step({ ...gone, incidents: [] }), step({ ...gone, ...drift })], ["l", "gd"], "a sync never prunes");
  assert.equal(step({ git: { ...gone.git, drift: ["Service web"] }, incidents: [] }), "ctrl-s");
  assert.equal(nextOf(APPS[2], { git: null, incidents: [], workloads: [] }), null);
  assert.deepEqual(gitText({ git: SAME }), { tone: null, text: "Same as git" });
  assert.deepEqual(gitText({ git: { ...SAME, failed: true } }), { tone: "bad", text: "The last sync failed · Same as git" });
  assert.match(gitText({ git: { ...SAME, failed: true, sync: "OutOfSync", drift: ["a"] } }).text, /failed · Different from git: a/);
  assert.match(gitText({ git: { sync: "Synced" } }).text, /not read/, "an older kommandd says nothing of the last sync");
  assert.equal(gitText({ git: { sync: "Synced" }, incidents: [SYNC("shop", "critical")] }).tone, "bad");
  assert.deepEqual([gitText({ git: { sync: "Unknown", failed: false } }), gitText({ git: { failed: false } })].map((x) => [x.tone, x.text]), Array(2).fill(["warn", "Difference from git unknown"]));
  assert.equal(gitText({ git: { sync: "OutOfSync", drift: ["a", "b", "c", "d"], prune: ["e"] } }).text, "Different from git: a, b, c and 1 more · Gone from git: e");
  assert.equal(gitText({}), null);
  assert.equal(sinceOf(DETAIL, new Map([["i1", { rule: "crash_loop", since: 1000 }]]), 1000e3 + 7200e3), "for 2 h");
  assert.equal(sinceOf(DETAIL, null), "");
});

test("map: every object once, from left to right, none over another; the workload not ready first", () => {
  const lines = linesOf(DETAIL), m = mapOf(lines, 740);
  assert.deepEqual(new Set(m.nodes.map((n) => n.line.key)), new Set(lines.filter((l) => l.key && !l.incident).map((l) => l.key)));
  for (const a of m.nodes) for (const b of m.nodes) if (a !== b && a.x === b.x) assert.ok(a.y + a.h <= b.y || b.y + b.h <= a.y);
  assert.ok(m.edges.length >= 5 && m.edges.every((e) => (e.side ? e.d[0] === e.d[2] : e.d[0] < e.d[2])));
  assert.ok(m.width <= 740 && m.nodes.every((n) => n.y + n.h <= m.height));
  assert.equal(m.nodes.find((n) => n.head === "Workloads").line.ref.name, "web");
  const link = (a, b, m) => m.edges.some((e) => e.from === a && e.to === b);
  assert.ok(link("Ingress/shop/shop", "Certificate/shop/shop", m), "a certificate hangs on its address");
  for (const w of [300, 450, 679, 680, 1200]) { const n = mapOf(lines, w); assert.ok(n.width <= w && n.nodes.every((x) => x.x + x.w <= w), `all of it in ${w} px`); assert.ok(n.edges.length >= m.edges.length); }
  assert.ok(mapOf(lines, 450).nodes.every((n) => n.w > 150), "narrow: fewer columns, still readable");
  assert.deepEqual(mapOf([], 740), { nodes: [], heads: [], edges: [], width: 0, height: 0 });
});

test("view: a click on an app or an object selects it; gd shows the cause in Triage", async () => {
  const { self, cx } = await opened();
  const see = () => apps.render(self);
  assert.match(ui.textOf(ui.find(see(), "app-next")), /See the cause in Triage g/);
  const node = linesOf(DETAIL).find((l) => l.ref?.kind === "Deployment" && l.ref.name === "web").key;
  assert.equal(apps.currentLine(self), null);
  ui.click(see(), `obj-${node}`, cx);
  assert.equal(apps.currentLine(self).ref.name, "web");
  const scroll = ui.textOf(ui.find(see(), "app-scroll"));
  assert.match(scroll, /web keeps crashing.*Workloads/s, "one scroll for the problems and the drawing: a short window left it no height");
  assert.match(ui.textOf(ui.find(see(), "app-object")), /Deployment shop\/web/);
  ui.click(see(), "app-next", cx);
  assert.equal(shared("kommand.incident").id, "i1");
  assert.match(JSON.stringify(host.runs), /Triage/);
  ui.clickRow(see(), "app-rows", APPS[1].id, cx);
  assert.deepEqual([self.appId, self.inside], [APPS[1].id, false]);
  ui.clickRow(see(), "app-rows", "head-Running", cx);
  assert.equal(self.appId, APPS[1].id, "a title is no app");
});

test("view: an app that is gone leaves none selected, so ctrl-r can't restart its neighbour", async () => {
  const { self, cx } = await opened();
  globalThis.fetch = async () => ({ ok: true, status: 200, text: async () => JSON.stringify({ rev: 9, complete: true, apps: APPS.slice(1), detail: null, sources: [] }) });
  self.next = 0; apps.tick(self, cx); await cx.settle();
  assert.equal(self.appId, APPS[0].id);
  assert.match(ui.textOf(apps.render(self)), /is no longer there/);
  apps.onKey(self, { ...key("ctrl-r"), key: "r", modifiers: { control: true } }, cx);
  assert.equal(host.overlays.length, 0);
  apps.onKey(self, key("down"), cx);
  assert.equal(self.appId, APPS[1].id);
});

test("view: no healthy share from a source that can't be read", async () => {
  const { self } = await opened();
  self.index = incidentIndex([]);
  self.data = { ...self.data, sources: [{ kind: "Deployment", state: "error", message: "refused" }] };
  assert.match(ui.textOf(ui.find(apps.render(self), "app-fleet")), /– Health not read .*In sync with git/);
});

// ---- what the review found -----------------------------------------------------------------------

const FINE = [argo("alpha", SAME), APPS[1]];
const fleetText = (self) => ui.textOf(ui.find(apps.render(self), "app-fleet"));

test("unread: one source in error and nothing is called healthy: headline, ring, row, pane; Application included", async () => {
  for (const kind of ["Pod", "Application", "Ingress", "Job"]) {
    const { self } = await opened([], { apps: { apps: FINE, detail: { workloads: [], incidents: [] } } });
    assert.match(fleetText(self), /Nothing to look at/);
    assert.match(ui.textOf(ui.find(apps.render(self), "app-about")), /Healthy/);
    self.data = { ...self.data, sources: [{ kind, state: "error", message: "refused" }] };
    const all = apps.render(self);
    assert.doesNotMatch(ui.textOf(all), /Nothing to look at|Healthy|healthy|Running/, kind);
    assert.match(fleetText(self), /Health not read/);
    assert.match(ui.textOf(ui.find(all, "app-about")), /Not checked/);
    assert.ok(!ui.inksOf(ui.find(all, `app-${FINE[0].id}`)).includes(GREEN), "no green glyph on the row");
    assert.ok(!ui.colorsOf(ui.find(all, "app-health")).includes(GREEN));
    if (kind === "Application") assert.match(fleetText(self), /In sync with git not read/);
  }
  assert.equal(unreadIn([{ kind: "PersistentVolumeClaim", state: "error" }, { kind: "HTTPRoute", state: "absent" }]), false, "neither says how an app is doing");
});

test("unread: Argo CD's applications never read: said, not left out", async () => {
  const { self } = await opened([], { apps: { apps: [APPS[1]], sources: [{ kind: "Application", state: "error", message: "refused" }] } });
  assert.match(fleetText(self), /In sync with git not read/);
  self.data = { ...self.data, apps: [] };
  assert.doesNotMatch(ui.textOf(apps.render(self)), /No application$/);
});

test("git: /v1/incidents refused, or for another context, turns nothing green and dates nothing", async () => {
  const { self } = await opened([], { apps: { apps: [argo("shop", undefined)] }, incidents: () => null });
  assert.match(fleetText(self), /– In sync with git 1 unknown/);
  assert.ok(!ui.colorsOf(ui.find(apps.render(self), "app-git")).includes(GREEN));
});

test("git: what /v1/incidents says is used; an answer for a context left meanwhile is dropped; one request at a time", async () => {
  const drift = { rev: 1, complete: true, incidents: [{ ...SYNC("shop", "warning"), since: 1 }] };
  const { self } = await opened([], { incidents: drift });
  assert.match(fleetText(self), /– In sync with git 1 different from git 1 unknown/, "no \"0 %\" while some are unknown");
  const cx0 = fakeCx();
  script([], { incidents: () => null });
  self.next = 0; apps.tick(self, cx0); await cx0.settle();
  assert.match(fleetText(self), /2 unknown/, "refused now: the last good answer no longer counts");
  const held = [];
  script([], { incidents: () => new Promise((ok) => held.push(ok)) });
  const cx = fakeCx(), v = { handle: { focus() {} } };
  apps.init(v, cx);
  const turn = () => new Promise((ok) => setTimeout(ok, 5));
  await turn();
  for (let i = 0; i < 3; i++) { v.next = 0; apps.tick(v, cx); await turn(); }
  assert.equal(held.length, 1, "the first is still unanswered");
  setShared("kommand.ctx", "acme-cloud");
  held[0](drift); await turn();
  assert.equal(v.index, null, "orbstack's incidents say nothing of acme-cloud");
  apps.close(v);
});

test("twins: two apps of one name are told apart in the list and the pane", async () => {
  const web = (ns) => ({ ...APPS[1], id: `helm:${ns}/web`, name: "web", origin: "helm", namespaces: [ns] });
  const { self } = await opened([], { apps: { apps: [web("prod"), web("staging"), APPS[1]], detail: { workloads: [] } } });
  const row = (id) => ui.textOf(ui.find(apps.render(self), `app-${id}`));
  assert.match(row("helm:prod/web"), /web prod/); assert.match(row("helm:staging/web"), /web staging/);
  assert.doesNotMatch(row(APPS[1].id), /kube-system kube-system/, "only when the name repeats");
  assert.match(ui.textOf(ui.find(apps.render(self), "app-about")), /web .*prod/);
  assert.match(ui.argsOf(ui.find(apps.render(self), "app-helm:staging/web"), "tooltip")[0], /staging/);
});

test("Argo CD's health shows whenever it isn't Healthy", async () => {
  for (const [health, word] of [["Progressing", "rolling out"], ["Suspended", "paused"], ["Unknown", "unknown"], ["Degraded", "degraded"], [null, "unknown"]]) {
    const git = { ...SAME, health };
    const { self } = await opened([], { apps: { apps: [argo("shop", git)], detail: { ...DETAIL, incidents: [], git: { ...DETAIL.git, ...git } } } });
    const pane = ui.textOf(ui.find(apps.render(self), "app-about"));
    assert.match(pane, new RegExp(`Health according to Argo CD: ${word}`));
    assert.doesNotMatch(pane, /Healthy/);
  }
  const { self } = await opened([], { apps: { apps: [argo("shop", SAME)], detail: { ...DETAIL, incidents: [], git: { ...DETAIL.git, ...SAME } } } });
  assert.doesNotMatch(ui.textOf(ui.find(apps.render(self), "app-about")), /according to Argo CD/);
});

test("gd: the selected object's incident, else the first that says something", async () => {
  const vague = { id: "argo_health:Application:argocd/shop", severity: "critical", title: "shop is degraded", cause: "…" }, jobs = { id: "crash_loop:Deployment:shop/jobs", severity: "critical", title: "jobs", cause: "" }, web = { id: "not_ready:Deployment:shop/web", severity: "warning", title: "web", cause: "" };
  const d = { ...DETAIL, incidents: [vague, web, jobs] }, ref = (name) => ({ kind: "Deployment", namespace: "shop", name });
  assert.deepEqual([causeIn(d), causeIn(d, ref("jobs")), causeIn(d, ref("other")), causeIn({ incidents: [vague] }), causeIn(null)], [web, jobs, web, vague, null]);
  const { self, cx } = await opened([], { apps: { detail: d } });
  apps.onKey(self, key("gd", ""), cx);
  assert.equal(shared("kommand.incident").id, web.id);
  ui.click(apps.render(self), "obj-Deployment/shop/jobs", cx);
  apps.onKey(self, key("gd", ""), cx);
  assert.equal(shared("kommand.incident").id, jobs.id);
  ui.click(apps.render(self), `obj-incident/${vague.id}`, cx);
  apps.onKey(self, key("gd", ""), cx);
  assert.equal(shared("kommand.incident").id, vague.id, "on a problem's own line, that one");
});

test("usage: a part is said to be a part", async () => {
  const a = (now, request, limit) => ({ now, request, limit, allocatable: null, pct_request: null, pct_limit: null, pct_allocatable: null, spark: [] });
  const w = (name, usage) => o("Deployment", "apps/v1/deployments", name, { ready: 1, desired: 1, images: [], ...(usage && { usage }) });
  const pane = async (workloads) => { const { self } = await opened([], { apps: { detail: { workloads }, metrics: { state: "ok", message: null } } }); return ui.textOf(ui.find(apps.render(self), "app-about")); };
  const full = { cpu: a(1, 1, 2), mem: a(1048576, 1048576, 2097152) }, open = { cpu: a(1, 1, null), mem: a(1048576, null, null) };
  assert.match(await pane([w("a", full), w("b"), w("c")]), /1 of 3 workloads measured/);
  const half = await pane([w("a", full), w("b", open)]);
  assert.match(half, /incomplete limits/); assert.doesNotMatch(half, /no limit|measured/);
  assert.match(await pane([w("a"), w("b")]), /CPU and memory not measured/);
  assert.doesNotMatch(await pane([]), /measured/);
});

test("links that leave the app, or lead to nothing known, are said; a configuration counts its users", () => {
  const route = (x) => linesOf({ routes: [o("Ingress", "x", "in", { hosts: ["a.la"], services: [], missing: [], ...x })] })[1];
  assert.match(route({}).text, /^no service of this application/);
  assert.doesNotMatch(route({ missing: ["shop/x"] }).text, /no service/);
  assert.match(linesOf({ routes: [o("Ingress", "x", "in", { hosts: [], services: [] })] }, Date.now(), true)[1].text, /^service not read/);
  const svc = (x) => linesOf({ services: [o("Service", "v1/services", "s", { ports: [80], workloads: [], dangling: false, ...x })] })[1].text;
  assert.equal(svc({}), ":80 · no workload of this application");
  assert.equal(svc({ dangling: true }), "no pod behind it");
  const l = linesOf(DETAIL).find((x) => x.ref?.name === "db");
  assert.deepEqual([l.users, l.text], [2, "used by 2 workloads"]);
});

test("path: only what hangs together stays lit, and the path's lines are drawn", async () => {
  const { self, cx } = await opened(), dim = (key) => ui.argsOf(ui.find(apps.render(self), `obj-${key}`), "opacity") !== undefined;
  assert.ok(!dim("Service/shop/lost"), "nothing selected: all lit");
  ui.click(apps.render(self), "obj-Secret/shop/db", cx);
  assert.deepEqual(["Service/shop/lost", "ConfigMap/shop/only-jobs", "Deployment/shop/web", "Ingress/shop/shop"].map(dim), [true, true, false, false]);
  const marked = () => ui.colorsOf(ui.find(apps.render(self), "app-map")).filter((c) => c === MAUVE).length;
  assert.equal(marked(), 2, "the object's border, and its path's lines");
  ui.click(apps.render(self), "obj-Service/shop/lost", cx);
  assert.deepEqual([dim("Service/shop/lost"), dim("Secret/shop/db"), marked()], [false, true, 1], "another object, another path");
});

test("500 workloads: a bounded drawing, what is wrong first, the rest said and one key away; quick paths", async () => {
  const w = Array.from({ length: 500 }, (_, i) => o("Deployment", "apps/v1/deployments", `w${i}`, { ready: i === 400 ? 0 : 1, desired: 1, images: [] }));
  const d = { workloads: w, services: w.map((x) => o("Service", "v1/services", x.name, { ports: [80], workloads: [`Deployment/${x.name}`] })), config: w.map((x) => o("Secret", "v1/secrets", x.name, { workloads: [`Deployment/${x.name}`] })), incidents: [] };
  const lines = linesOf(d), m = mapOf(lines, 900);
  assert.ok(m.nodes.length < 120, `${m.nodes.length} boxes`);
  assert.ok(m.nodes.some((n) => n.line.ref?.name === "w400"), "the one that is down is drawn");
  assert.deepEqual(m.nodes.filter((n) => n.line.more).map((n) => n.line.text), ["and 470 more", "and 470 more", "and 470 more"]);
  const t0 = performance.now(); for (const x of m.nodes) pathOf(lines, x.line.key);
  assert.ok((performance.now() - t0) / m.nodes.length < 5);
  const { self, cx } = await opened([], { apps: { detail: d } });
  ui.click(apps.render(self), "obj-more/Workloads", cx);
  assert.match(ui.textOf(ui.find(apps.render(self), "app-object")), /470 more/);
  apps.onKey(self, key("enter"), cx);
  assert.deepEqual([shared("kommand.res").id, shared("kommand.find").filter], ["apps/v1/deployments", "^shop$"]);
});

test("the table of what the drawing leaves out opens in the objects' namespace", async () => {
  const w = Array.from({ length: 40 }, (_, i) => o("Deployment", "apps/v1/deployments", `w${i}`, { ready: 1, desired: 1, images: [] }));
  setShared("kommand.ns", "shop-db");
  const { self, cx } = await opened([], { apps: { detail: { workloads: w, incidents: [] } } });
  ui.click(apps.render(self), "obj-more/Workloads", cx);
  apps.onKey(self, key("enter"), cx);
  assert.deepEqual([shared("kommand.ns"), shared("kommand.find").filter], ["shop", "^shop$"]);
});

test("two Argo CD apps of one name, deployed to one place, still differ", () => {
  const t = twinsOf(["team-a", "team-b"].map((n) => ({ id: `argo:${n}/web`, name: "web", origin: "argo", namespaces: ["prod"] })));
  assert.deepEqual([...t.values()], ["prod (Argo CD, team-a)", "prod (Argo CD, team-b)"]);
});

test("a click on a button acts while the filter has the keyboard", async () => {
  const { self, cx } = await opened([], { apps: { detail: { ...DETAIL, incidents: [] } } });
  apps.onKey(self, key("/"), cx);
  ui.click(apps.render(self), "app-next", cx); await cx.settle();
  assert.deepEqual([host.overlays.at(-1).props.view, self.filtering], ["logs", false]);
});

test("y opens the YAML of an object of the drawing, and says so", async () => {
  const { self, cx } = await opened();
  ui.click(apps.render(self), "obj-Deployment/shop/web", cx);
  assert.match(ui.textOf(ui.find(apps.render(self), "app-object")), /y YAML/);
  apps.onKey(self, key("y"), cx);
  assert.deepEqual([host.overlays.at(-1).props.mode, host.overlays.at(-1).props.name], ["yaml", "web"]);
});

test("the main button acts on the app, even from inside an object", async () => {
  const { self, cx } = await opened([], { apps: { detail: { ...DETAIL, incidents: [] } } });
  ui.click(apps.render(self), "obj-Deployment/shop/web", cx);
  ui.click(apps.render(self), "app-next", cx); await cx.settle();
  assert.deepEqual([host.overlays.at(-1).props.app, self.inside], [APPS[0].id, false]);
});

test("/ filters the list by name, namespace, address or reason; the selection stays", async () => {
  assert.deepEqual(filterApps(APPS, "KUBE").map((a) => a.name), ["kube-system"]);
  assert.deepEqual([filterApps(APPS, "shop.la").length, filterApps(APPS, "shop keeps crashing").length, filterApps(APPS, " ").length, filterApps(APPS, "zzz").length], [1, 1, 3, 0]);
  const { self, cx } = await opened();
  apps.onKey(self, key("/"), cx);
  assert.equal(self.filtering, true);
  apps.onKey(self, key("l"), cx);
  assert.equal(host.runs.length, 0, "the field has the keyboard");
  self.query = "kube";
  assert.doesNotMatch(ui.textOf(ui.find(apps.render(self), "app-list")), /shop/);
  assert.equal(self.appId, APPS[0].id);
  apps.onKey(self, key("escape"), cx);
  apps.onKey(self, key("escape"), cx);
  assert.equal(self.query, "");
});

test("view: under a terminal the fleet is one line, then only the apps, a line each", async () => {
  const { self } = await opened(), draw = (h) => { self.height = h; return apps.render(self); };
  const rows = (h) => ui.argsOf(ui.find(draw(h), "app-list"), "id") && self.listScroll && ui.textOf(ui.find(draw(h), "app-list"));
  assert.ok(ui.find(draw(700), "app-health"));
  assert.equal(ui.argsOf(ui.find(draw(300), "app-fleet"), "h")[0], 32);
  assert.match(ui.textOf(ui.find(draw(300), "app-fleet")), /applications?.*(to look at|Nothing to look at)/);
  assert.equal(ui.find(draw(170), "app-fleet"), null);
  assert.match(rows(300), /\(\d+\)/); assert.doesNotMatch(rows(170), /\(\d+\)/, "no titles");
});

test("gh: the application with each problem's cause, or the object chosen in full", async () => {
  const { self } = await opened([]);
  assert.ok(apps.about(self).includes("web keeps crashing. exit 3"));
  self.inside = true;
  const said = linesOf(DETAIL).filter((l) => l.key).map((l) => { self.objKey = l.key; return apps.about(self).filter(Boolean); });
  assert.ok(said.length > 3 && said.every((x) => x.length), "never empty");
  assert.ok(said.some((x) => x.some((s) => /^CPU: /.test(s))) || !DETAIL.workloads.some((w) => w.usage));
});
