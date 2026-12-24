// Triage: the pure parts (ago, keys, counts), the view against a scripted kommandd (long poll, keys,
// opening an object in Resources), the top bar's counts and the sidebar's live entry.
import { test, before, beforeEach, afterEach, mock } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { actionFor } from "../logic/keys.js";

register("./stub-host.js", import.meta.url);
let GREEN, ui, host, resetHost, setShared, shared, api, tri, logic, bar, side, res, Main;
before(async () => {
  ui = await import("./stub-host.js");
  ({ host, resetHost, setShared, shared } = ui);
  api = await import("../api.js");
  tri = await import("../views/triage.js");
  logic = await import("../logic/triage.js");
  ({ GREEN } = await import("../views/look.js"));
  bar = await import("../views/bar.js");
  side = await import("../views/side.js");
  res = await import("../views/resources.js");
  Main = (await import("../main.js")).default;
});

const NOW = 1_765_000_000_000;
const CLUSTERS = [{ context: "orbstack", current: true, policy: { mode: "normal", confirm: "normal", prod: false }, status: { reachable: true } }];
const POD_INC = {
  id: "config:Deployment:shop/web", rule: "config", severity: "critical", title: "web does not start: missing configuration",
  cause: "The Secret \"db\" has no key \"url\".", count: 2, since: NOW / 1000 - 720, raw: "couldn't find key url in Secret shop/db",
  subject: { kind: "Deployment", res: "apps/v1/deployments", namespace: "shop", name: "web" },
  target: { kind: "Pod", res: "v1/pods", namespace: "shop", name: "web-1" },
  chain: [
    { kind: "Pod", res: "v1/pods", namespace: "shop", name: "web-1", note: null },
    { kind: "Deployment", res: "apps/v1/deployments", namespace: "shop", name: "web", note: null },
    { kind: "Secret", res: "v1/secrets", namespace: "shop", name: "db", note: "key \"url\" missing" },
    { kind: "Git", res: null, namespace: null, name: "https://github.com/acme/infra", note: "apps/shop on production @ 0123456" },
  ],
  namespaces: ["shop"],
};
const NODE_INC = {
  id: "node_not_ready:Node:/node-1", rule: "node_not_ready", severity: "critical", title: "node-1 is not ready", cause: "…", count: 1,
  since: null, raw: "", subject: { kind: "Node", res: "v1/nodes", namespace: null, name: "node-1" }, target: null, chain: [], namespaces: [],
};
const answer = (rev, incidents, extra = {}) => ({ rev, complete: true, incidents, counts: { critical: incidents.length, warning: 0, ok: 7 }, sources: [], ...extra });

function scriptFetch(routes) {
  const calls = [];
  globalThis.fetch = async (url, init = {}) => {
    const u = new URL(url);
    calls.push({ path: u.pathname, q: Object.fromEntries(u.searchParams), method: init.method, body: init.body ? JSON.parse(init.body) : undefined });
    let a = routes[u.pathname] ?? { status: 404, body: { message: "no route" } };
    if (typeof a === "function") a = a(calls.at(-1));
    const text = JSON.stringify(a.body ?? null);
    return { ok: a.status >= 200 && a.status < 300, status: a.status, text: async () => text };
  };
  return calls;
}

function fakeCx() {
  const cx = {
    tasks: [],
    notify() {},
    spawn(f) { const p = f(cx); cx.tasks.push(p); return p; },
    stop_propagation() {},
    timer: { every() {}, after() {} },
  };
  cx.settle = async () => { for (let i = 0; i < 20 && cx.tasks.length; i++) await Promise.all(cx.tasks.splice(0)); };
  return cx;
}
const key = (keystroke, key_char = keystroke) => ({ keystroke, key: keystroke, key_char, modifiers: {} });

beforeEach(() => {
  resetHost();
  api.forgetToken();
  api.clearCache();
  setShared("kommand.ctx", "orbstack");
  setShared("kommand.ns", "");
  host.focused = () => ({ space: "s1", tab: "t0" });
  host.spaces = () => [{ id: "s1", active: true, tabs: [{ id: "t0", name: "Triage" }, { id: "t1", name: "Resources" }] }];
  host.panes = () => [{ pane: "p0", tab: "t0", mod: "kommand" }, { pane: "p1", tab: "t1", mod: "kommand" }];
  mock.timers.enable({ apis: ["Date"], now: NOW });
});
afterEach(() => mock.timers.reset());

// ---- pure ----------------------------------------------------------------------------------------

test("ago: seconds, minutes, hours, days", () => {
  const s = NOW / 1000;
  assert.deepEqual([s - 5, s - 720, s - 3 * 3600, s - 2 * 86400, null].map((x) => logic.ago(x, NOW)), ["< 1 min", "12 min", "3 h", "2 d", ""]);
});

test("keys: l s on the incident's pod, y d ↵ on its subject, no delete, read-only blocks the shell", () => {
  assert.deepEqual(logic.triageAction("enter", POD_INC), { cmd: "open", label: "open" });
  assert.equal(logic.triageAction("l", POD_INC).cmd, "logs");
  assert.equal(logic.triageAction("s", POD_INC).cmd, "shell");
  assert.equal(logic.triageAction("p", POD_INC, true).cmd, "previous", "the crashed container's logs, a read");
  assert.equal(logic.triageAction("d", NODE_INC).cmd, "describe");
  assert.match(logic.triageAction("l", NODE_INC).disabled, /Logs: pod/);
  for (const k of ["e", "ctrl-r", "u", "h", "f", "v"]) for (const ro of [false, true]) assert.equal(logic.triageAction(k, POD_INC, ro), null, k);
  assert.equal(logic.triageAction(":", POD_INC).cmd, "resources");
  assert.match(logic.triageAction("ctrl-d", POD_INC).disabled, /Resources/);
  assert.match(logic.triageAction("s", POD_INC, true, "prod").disabled, /Read-only on prod/);
  assert.equal(logic.triageAction("l", POD_INC, true).cmd, "logs", "logs are reads");
  assert.match(logic.triageAction("y", { ...POD_INC, subject: { kind: "Widget", res: null, name: "w" } }).disabled, /no known API/);
  assert.equal(logic.triageAction("w", POD_INC), null, "table keys mean nothing here");
  assert.match(logic.triageAction("d", null).disabled, /No row/);
  assert.equal(logic.triageAction("c", POD_INC, true).cmd, "brief", "the prompt is a read");
  assert.match(logic.triageAction("c", null).disabled, /No problem/);
});

test("counts: unknown until complete; tone only when non-zero", () => {
  assert.deepEqual(logic.countsOf(null).map((c) => c.n), [null, null, null]);
  assert.deepEqual(logic.countsOf({ complete: false, counts: { critical: 1, warning: 0, ok: 3 } }).map((c) => c.n), [null, null, null]);
  const c = logic.countsOf({ complete: true, counts: { critical: 2, warning: 0, ok: 3 } });
  assert.deepEqual(c.map((x) => [x.glyph, x.n, x.tone]), [["✕", 2, "bad"], ["▲", 0, null], ["✓", 3, "ok"]]);
});

test("chain as one line", () => {
  assert.equal(logic.chainText(POD_INC.chain.slice(1, 3)), "Deployment web → Secret db (key \"url\" missing)");
});

const inc = (rule, name, o = {}) => ({ ...POD_INC, id: `${rule}:Deployment:${o.ns ?? "shop"}/${name}`, rule, count: 1, raw: "", cause: "…", chain: [], title: `${name} x`, ...o,
  subject: { kind: "Deployment", res: "apps/v1/deployments", namespace: o.ns ?? "shop", name }, target: { kind: "Pod", namespace: o.ns ?? "shop", name: `${name}-1` } });
const APP = (name) => ({ kind: "Application", res: "argoproj.io/v1alpha1/applications", namespace: "argocd", name, note: "application Argo CD" });
const health = (name, o = {}) => ({ id: `argo_health:Application:argocd/${name}`, rule: "argo_health", severity: "critical", title: `${name} is degraded`, count: 1, since: null, raw: "",
  cause: "Argo CD does not name the resource at fault", subject: APP(name), target: null, chain: [APP(name)], namespaces: [name], ...o });
const blames = (name, what) => health(name, { cause: `The Argo CD application ${name} is degraded: at fault: ${what}.` });
const ids = (list) => logic.problemsOf(list).map((p) => [p.members.length, p.effects.length, p.severity]);

test("problems: one symptom once, with the Argo CD app it brings down; its severity is the worst", () => {
  const jobs = (ns) => inc("not_ready", "jobs", { ns, severity: "warning", cause: "The container \"jobs\" is running.", chain: [APP(ns)] });
  const [p, ...rest] = logic.problemsOf([blames("main", "Deployment jobs"), blames("test", "Deployment jobs"), jobs("main"), jobs("test")]);
  assert.equal(rest.length, 0);
  assert.deepEqual([p.members.length, p.effects.length, p.severity, p.lead.rule], [2, 2, "critical", "not_ready"]);
  assert.deepEqual(logic.placesOf(p), ["main", "test"]);
  assert.equal(logic.impactOf(p), "2 workloads, same symptom · degrades 2 applications");
  assert.deepEqual(p.members.map((m) => logic.effectsOf(p, m).map((h) => h.subject.name)), [["main"], ["test"]], "each degrades its own app");
  assert.equal(logic.chainOf(p.lead, p.effects)[0].state, "degraded");
});

test("problems: no cause is made up", () => {
  const crash = (name, n) => inc("crash_loop", name, { cause: `The container \"app\" stops (code 1) and restarts in a loop: ${n} restarts.` });
  assert.equal(ids([crash("a", 3), crash("b", 3)]).length, 2, "the same exit code in two workloads is no common cause");
  assert.equal(ids([crash("a", 3), { ...crash("a", 9), id: "other", subject: { ...crash("a", 9).subject, namespace: "dev" } }]).length, 1, "restarts don't tell two copies apart");
  const chained = inc("crash_loop", "web", { chain: [APP("main")] });
  assert.equal(ids([health("main", { cause: "degraded: at fault: Deployment other." }), chained]).length, 2, "Argo CD names another resource");
  assert.equal(ids([health("main", { cause: "degraded: at fault: Deployment web." }), chained]).length, 1);
  assert.equal(ids([health("main", { severity: "warning" }), chained]).length, 2, "missing objects aren't a failing pod's doing");
  const sync = (name, raw) => ({ ...health(name), id: `s${name}`, rule: "argo_sync", raw });
  assert.equal(ids([sync("a", "one or more synchronization tasks completed unsuccessfully"), sync("b", "one or more synchronization tasks completed unsuccessfully")]).length, 2);
  assert.equal(ids([sync("a", "repo unreachable"), sync("b", "repo unreachable")]).length, 1);
  assert.deepEqual(logic.problemsOf(null), []);
});

test("problems: an app is folded only when every object Argo CD blames has its incident", () => {
  const web = inc("crash_loop", "web", { chain: [APP("shop")] }), db = inc("oom_killed", "db", { chain: [APP("shop")] });
  const n = (cause, ...list) => logic.problemsOf([blames("shop", cause), ...list]).length;
  assert.equal(n("Deployment web, PersistentVolumeClaim data, StatefulSet db", web), 2, "two culprits would be hidden");
  assert.equal(n("Deployment web-api", web), 2, "web is not web-api");
  assert.equal(n("StatefulSet web", web), 2, "nor is it another kind");
  assert.equal(n("Deployment web and 3 more", web), 2);
  assert.equal(n("Deployment web, Deployment web", web), 2, "two objects of one name");
  assert.equal(logic.problemsOf([health("shop"), web]).length, 2, "Argo CD names nothing");
  const job = { ...inc("job_failed", "dump", { chain: [APP("shop")], severity: "warning" }), subject: { kind: "Job", namespace: "shop", name: "dump" }, target: null };
  assert.deepEqual(logic.problemsOf([health("shop"), blames("other", "Job dump"), job]).map((p) => p.effects.length), [0, 0, 0]);
  assert.equal(n("Job dump", job), 2, "a failed job degrades nothing");
  const both = logic.problemsOf([blames("shop", "Deployment web, Deployment db"), web, db]);
  assert.deepEqual(both.map((p) => p.effects.length), [1, 1], "each culprit says what it degrades");
});

test("problems: what only looks alike stays apart, or says it is a symptom", () => {
  const n = (...l) => logic.problemsOf(l).length, two = (rule, name, o) => ["a", "b"].map((ns, i) => inc(rule, name, { ns, ...o(ns, i) }));
  assert.equal(n(...two("crash_loop", "web", (ns, i) => ({ raw: `back-off 5m0s restarting pod=web_${ns}\n${i ? "no such table" : "port in use"}` }))), 2, "different last words");
  const [p] = logic.problemsOf(two("crash_loop", "web", (ns) => ({ raw: `back-off 5m0s restarting pod=web_${ns}` })));
  assert.deepEqual([p.members.length, logic.sameCause(p)], [2, false]);
  assert.equal(n(...two("config", "api", (ns) => ({ cause: "The Secret \"db\" was not found.", chain: [{ kind: "Secret", namespace: ns, name: "db", note: "not found" }] }))), 2, "two Secrets, two fixes");
  assert.equal(n(...["x", "y"].map((name) => inc("unschedulable", name, { cause: "No node can take the pod: pod has unbound immediate PersistentVolumeClaims." }))), 2);
  const cert = (name, by) => inc("cert_not_ready", name, { raw: "Issuing certificate", chain: [{ kind: "Secret", namespace: "shop", name: "tls", note: "holds the certificate" }, { kind: "Issuer", namespace: "shop", name: by, note: "issuer" }] });
  assert.equal(n(cert("a", "le"), cert("b", "internal")), 2);
  assert.equal(n(cert("a", "le"), cert("b", "le")), 1);
  assert.equal(logic.titleOf(logic.problemsOf([POD_INC])[0]), "web: Secret db, key \"url\" missing");
  assert.equal(logic.blamed(cert("a", "le")), null, "a certificate doesn't accuse its own Secret");
  assert.match(logic.triageAction("gd", cert("a", "le")).disabled, /at fault/);
});

test("problems: since is the oldest of what the problem holds", () => {
  const s = NOW / 1000, [p] = logic.problemsOf([inc("not_ready", "web", { since: s - 60 }), inc("not_ready", "web", { ns: "dev", since: s - 7200 })]);
  assert.equal(p.since, s - 7200);
});

test("pods: one with two incidents counts once; as kommandd counts them; nothing known until all is read", () => {
  const web = inc("not_ready", "web", { severity: "warning", count: 2 }), oom = inc("oom_killed", "web", { count: 2 });
  const old = logic.podShares({ incidents: [web, oom], counts: { ok: 6 } });
  assert.deepEqual([old.parts, old.ok, old.total], [[], 6, null], "an older kommandd takes one off per incident: at least 6, no shares");
  assert.deepEqual(logic.podShares({ incidents: [web, oom], counts: { ok: 6, pods: { critical: 1, warning: 1, ok: 8 } } }).parts.map((p) => p.n), [1, 1, 8]);
  const read = (o) => logic.podsRead({ complete: true, sources: [{ kind: "Pod", state: "ok" }], ...o });
  assert.deepEqual([read({}), read({ complete: false }), read({ sources: [{ kind: "Pod", state: "error" }] }), logic.podsRead(null)], [true, false, false, false]);
  assert.equal(logic.countsOf({ ...answer(1, []), sources: [{ kind: "Pod", state: "error" }] })[2].n, null);
});

test("problems: a node first, then what stops the most pods, warnings last; 5,000 stay quick", () => {
  const image = (name, count) => inc("image_pull", name, { count, cause: `Could not pull the image \"r.io/${name}:1\": the image or its tag does not exist.` });
  const job = { ...inc("job_failed", "dump"), severity: "warning", target: null };
  assert.deepEqual(logic.problemsOf([job, image("a", 1), health("z"), image("b", 5), NODE_INC]).map((p) => p.lead.subject.name), ["node-1", "b", "a", "z", "dump"]);
  const same = ["a", "b"].map((n) => inc("image_pull", n, { cause: "Could not pull the image \"r.io/base:1\": the image or its tag does not exist." }));
  assert.equal(logic.titleOf(logic.problemsOf(same)[0]), "Image base:1 not found");
  const t = performance.now();
  logic.problemsOf(Array.from({ length: 5000 }, (_, i) => inc("crash_loop", `w${i}`, { chain: [APP(`a${i % 50}`)] })).concat(Array.from({ length: 50 }, (_, i) => health(`a${i}`))));
  assert.ok(performance.now() - t < 500);
});

test("next step: the key that answers the cause, or one that can be pressed", () => {
  const key = (rule, o) => { const s = logic.nextStep({ ...POD_INC, rule, ...o }); return [s.key, s.cmd]; };
  assert.deepEqual(key("config"), ["gd", "blamed"]);
  assert.equal(logic.nextStep(POD_INC).label, "Open the Secret db");
  assert.deepEqual(key("config", { chain: [{ kind: "Secret", res: "v1/secrets", name: "db", note: "not found" }] }), ["y", "yaml"], "a missing Secret can't be opened");
  assert.deepEqual(key("crash_loop"), ["p", "previous"]);
  assert.deepEqual(key("not_ready"), ["l", "logs"]);
  assert.deepEqual(key("a rule of tomorrow"), ["enter", "open"]);
  assert.equal(logic.nextStep({ ...NODE_INC, subject: { kind: "Widget", res: null, name: "w" } }), null);
  assert.equal(logic.nextStep(null), null);
  assert.match(logic.triageAction("gd", NODE_INC).disabled, /at fault/);
});

test("g is no other action's key elsewhere, and o, which closes a node, does nothing here", () => {
  assert.equal(actionFor("g", { kind: "Node" }), null);
  assert.equal(logic.triageAction("o", POD_INC), null);
});

test("words: cause split, duration when the start isn't known, pods add up, what was checked", () => {
  assert.deepEqual(logic.causeParts("The container \"a.b\" is running. See its logs."), ["The container \"a.b\" is running.", "See its logs."]);
  assert.deepEqual(logic.causeParts("failed (retried 10 times).."), ["failed (retried 10 times).", ""]);
  assert.equal(logic.lasting({ rule: "argo_sync", since: NOW / 1000 - 360 }, NOW), "for at least 6 min");
  assert.equal(logic.lasting({ rule: "argo_sync", since: NOW / 1000 - 5 }, NOW), "just seen");
  assert.deepEqual([logic.ageOf({ rule: "argo_sync" }, NOW / 1000 - 360, NOW), logic.ageOf({ rule: "config", seen_only: true }, NOW / 1000 - 360, NOW), logic.ageOf({ rule: "not_ready" }, NOW / 1000 - 5, NOW)], ["≥ 6 min", "≥ 6 min", "< 1 min"]);
  assert.equal(logic.lasting({ rule: "not_ready", since: NOW / 1000 - 360 }, NOW), "for 6 min");
  const pods = logic.podShares(answer(1, [POD_INC, NODE_INC], { counts: { critical: 2, warning: 0, ok: 6, pods: { critical: 2, warning: 0, ok: 7 } } }));
  assert.deepEqual([pods.parts.map((p) => p.n), pods.total], [[2, 0, 7], 9]);
  assert.deepEqual(logic.checkedOf([{ kind: "Pod", state: "ok" }, { kind: "Certificate", state: "error" }, { kind: "Application", state: "absent" }]),
    { read: ["pods"], absent: ["Argo CD applications"], failed: ["certificates"], loading: [] });
  assert.equal(logic.chainOf(POD_INC)[3].name, "acme/infra");
  assert.deepEqual(logic.chainOf(POD_INC).map((l) => l.blame), [false, false, true, false]);
});

// ---- view ----------------------------------------------------------------------------------------

test("long poll: first request at once, the next waits on rev; another namespace starts over", async () => {
  const calls = scriptFetch({ "/v1/incidents": { status: 200, body: answer(5, [POD_INC, NODE_INC]) }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = {};
  tri.init(self, cx);
  await cx.settle();
  const inc = () => calls.filter((c) => c.path === "/v1/incidents").map((c) => [c.q.ns, c.q.since, c.q.wait]);
  assert.deepEqual(inc(), [["", undefined, undefined]]);
  assert.equal(tri.incidentsOf(self).length, 2);
  mock.timers.tick(1000);
  tri.tick(self, cx); await cx.settle();
  assert.deepEqual(inc()[1], ["", "5", "20"]);
  setShared("kommand.ns", "shop");
  mock.timers.tick(1000);
  tri.tick(self, cx); await cx.settle();
  assert.deepEqual(inc()[2], ["shop", undefined, undefined]);
  tri.close(self);
});

test("nothing while the Triage tab isn't the one on screen", async () => {
  const calls = scriptFetch({ "/v1/incidents": { status: 200, body: answer(1, []) } });
  host.focused = () => ({ space: "s1", tab: "t1" }); // Resources
  const cx = fakeCx();
  tri.init({}, cx);
  await cx.settle();
  assert.equal(calls.length, 0);
});

test("an error replaces the list in plain words; it renders in every state", async () => {
  scriptFetch({ "/v1/incidents": { status: 502, body: { message: "Invalid kubeconfig", raw: "boom" } } });
  const cx = fakeCx();
  const self = {};
  tri.init(self, cx);
  await cx.settle();
  assert.equal(self.error.message, "Invalid kubeconfig");
  assert.deepEqual(tri.incidentsOf(self), []);
  for (const st of [{ data: null, error: null }, { data: answer(1, []), error: null }, { data: answer(1, [], { complete: false }), error: null },
    { data: answer(1, [POD_INC, NODE_INC], { sources: [{ kind: "Certificate", state: "error", message: "Certificate: access denied", raw: "403" }] }), error: null },
    { data: null, error: { message: "x", raw: "y" } }]) {
    Object.assign(self, st, { key: JSON.stringify([api.ctx(), api.ns()]) });
    for (const raw of [false, true]) { self.showRaw = raw; assert.doesNotThrow(() => tri.render(self, cx)); }
  }
  setShared("kommand.ctx", null);
  assert.doesNotThrow(() => tri.render(self, cx));
});

test("keys: ↓ selects the next; ↵ opens the subject in Resources filtered to its name", async () => {
  scriptFetch({ "/v1/incidents": { status: 200, body: answer(5, [NODE_INC, POD_INC]) }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = {};
  tri.init(self, cx);
  await cx.settle();
  assert.equal(tri.selected(self).id, NODE_INC.id);
  tri.onKey(self, key("down", ""), cx);
  assert.equal(tri.selected(self).id, POD_INC.id);
  tri.onKey(self, key("enter", ""), cx);
  assert.deepEqual(shared("kommand.res"), { id: "apps/v1/deployments", kind: "Deployment", namespaced: true });
  assert.equal(shared("kommand.find").name, "web");
  assert.equal(api.ns(), "", "every namespace stays every namespace");
  assert.deepEqual(host.runs.at(-2), ["tab.select", { id: "t1" }]);

  // the Resources view picks the name up as an exact filter, once
  const r = { q: { filter: "", sort: null, desc: false, offset: 0, limit: 200 }, resId: "apps/v1/deployments", findAt: null };
  res.reconcile(r);
  assert.equal(r.q.filter, "^web$");
  r.q.filter = "";
  res.reconcile(r);
  assert.equal(r.q.filter, "", "not again");
  tri.close(self);
});

test("keys: ← → go through what one cause hits, l acts on the one chosen; gd opens the Secret at fault", async () => {
  const other = { ...POD_INC, id: "config:Deployment:pay/api", subject: { ...POD_INC.subject, namespace: "pay", name: "api" }, target: { ...POD_INC.target, namespace: "pay", name: "api-1" } };
  const calls = scriptFetch({ "/v1/incidents": { status: 200, body: answer(5, [POD_INC, other]) }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  const cx = fakeCx();
  const self = {};
  tri.init(self, cx);
  await cx.settle();
  assert.equal(tri.problemsIn(self).length, 1);
  tri.onKey(self, key("right", ""), cx);
  assert.equal(tri.selected(self).id, other.id);
  tri.onKey(self, key("right", ""), cx);
  assert.equal(tri.selected(self).id, other.id, "stays on the last");
  tri.onKey(self, key("l"), cx);
  await cx.settle();
  assert.equal(host.overlays.at(-1).props.name, "api-1");
  tri.onKey(self, key("gd", ""), cx);
  assert.deepEqual(shared("kommand.res"), { id: "v1/secrets", kind: "Secret", namespaced: true });
  assert.equal(shared("kommand.find").name, "db");
  tri.close(self);
});

test("prompt: asked for the whole problem, what explains the chosen incident first", () => {
  const app = { id: "argo_health:Application:argocd/shop", rule: "argo_health" }, x = { id: "x" }, near = { id: "n" };
  const p = { members: [POD_INC, x], effects: [app], causes: new Map([[app.id, [x]]]), near: [near] };
  assert.deepEqual(logic.briefQuery(p, POD_INC), { id: POD_INC.id, also: `x,${app.id},n` });
  assert.deepEqual(logic.briefQuery(p, app), { id: app.id, also: `x,${POD_INC.id},n` });
});

test("opening an object of another namespace switches the namespace when one is chosen", () => {
  setShared("kommand.ns", "other");
  const self = { flash: null };
  tri.openIn(self, fakeCx(), POD_INC.chain[2]);
  assert.equal(api.ns(), "shop");
  assert.deepEqual(shared("kommand.res"), { id: "v1/secrets", kind: "Secret", namespaced: true });
  tri.openIn(self, fakeCx(), POD_INC.chain[3]);
  assert.match(self.flash.text, /no known API/, "a git repo isn't an API object");
});

test("l opens the logs of the incident's pod", async () => {
  const calls = scriptFetch({
    "/v1/incidents": { status: 200, body: answer(5, [POD_INC]) },
    "/v1/clusters": { status: 200, body: CLUSTERS },
  });
  const cx = fakeCx();
  const self = {};
  tri.init(self, cx);
  await cx.settle();
  tri.onKey(self, key("l"), cx);
  await cx.settle();
  const { view, ctx, ns, name, kind } = host.overlays.at(-1).props;
  assert.deepEqual({ view, ctx, ns, name, kind }, { view: "logs", ctx: "orbstack", ns: "shop", name: "web-1", kind: "Pod" });
  tri.close(self);
});

/** The view with one answer on screen: `see()` draws it, `next(answer)` is the following one. */
function shown(first) {
  scriptFetch({});
  const cx = fakeCx(), self = {}, set = (data) => Object.assign(self, { data, error: null, key: JSON.stringify([api.ctx(), api.ns()]) });
  host.checking = () => true; // no poll of its own
  tri.init(self, cx);
  host.checking = () => false;
  set(first);
  return { self, cx, set, see: () => tri.render(self, cx) };
}
const OK = [{ kind: "Pod", state: "ok" }, { kind: "Certificate", state: "ok" }];
const unready = (name, o) => inc("not_ready", name, { severity: "warning", ...o });

test("draws: all well, in green and with the orbit turning, only when all was read", () => {
  const counts = { critical: 0, warning: 0, ok: 7, pods: { critical: 0, warning: 0, ok: 7 } };
  const { see, set } = shown(answer(1, [], { sources: OK, counts })), green = (id) => { const e = ui.find(see(), id); return [...ui.colorsOf(e), ...ui.inksOf(e)].some((c) => String(c).startsWith(GREEN)); };
  assert.ok(green("tri-calm-title"));
  assert.match(ui.textOf(see()), /All clear 7 pods with no incident/);
  assert.doesNotMatch(ui.textOf(see()), /incomplete/);
  set(answer(1, [], { sources: [OK[0], { kind: "Certificate", state: "error", message: "refused" }] }));
  assert.match(ui.textOf(see()), /incomplete.*Not read: certificates/);
  set(answer(1, [], { counts, sources: [...OK, { kind: "Tools", state: "loading" }] }));
  assert.match(ui.textOf(see()), /Nothing found so far.*Still reading: backup/);
  assert.ok(!green("tri-calm-title") && !green("tri-calm-logo"), "not all is read yet");
  set(answer(1, [], { complete: false, sources: OK }));
  assert.match(ui.textOf(see()), /reading the cluster…/);
  assert.doesNotMatch(ui.textOf(see()), /All clear/);
  set(answer(1, [], { sources: [{ kind: "Pod", state: "error", message: "cut" }] }));
  assert.match(ui.textOf(see()), /State of the pods unknown pods not read/);
  assert.ok(!green("tri-calm-title") && !green("tri-calm-logo"), "nothing healthy from an old reading");
  assert.doesNotMatch(ui.textOf(see()), /All clear/);
  for (const o of [{ complete: false, sources: OK }, { sources: [{ kind: "Pod", state: "error" }] }]) {
    set(answer(1, [POD_INC], o));
    assert.equal(ui.textOf(ui.find(see(), "tri-pods")), "–");
    assert.ok(!green("tri-pods"));
    assert.match(ui.textOf(ui.find(see(), "tri-pulse")), /pods not read/);
  }
});

test("draws: the main button does what its label says, whatever the incident", () => {
  const { self, cx, see, set } = shown(answer(1, [POD_INC], { sources: OK }));
  assert.match(ui.textOf(ui.find(see(), "tri-next")), /Open the Secret db g/);
  ui.click(see(), "tri-next", cx);
  assert.equal(shared("kommand.find").name, "db");
  set(answer(2, [NODE_INC], { sources: OK }));
  self.selId = null;
  ui.click(see(), "tri-next", cx);
  assert.equal(host.overlays.at(-1).props.mode, "describe");
});

test("draws: a click on a row, a chip, a row of the long list or an effect selects just that one", () => {
  const { self, cx, see, set } = shown(answer(1, [unready("web", { ns: "a", chain: [APP("shop")] }), unready("web", { ns: "b" }), blames("shop", "Deployment web"), NODE_INC], { sources: OK }));
  ui.clickRow(see(), "tri-rows", "not_ready:Deployment:a/web", cx);
  assert.equal(tri.selected(self).subject.namespace, "a");
  ui.click(see(), "tri-hit-not_ready:Deployment:b/web", cx);
  assert.equal(tri.selected(self).subject.namespace, "b");
  ui.clickRow(see(), "tri-rows", NODE_INC.id, cx);
  assert.equal(tri.selected(self).id, NODE_INC.id);
  ui.clickRow(see(), "tri-rows", "not_ready:Deployment:a/web", cx);
  assert.match(ui.textOf(see()), /at fault: Deployment web/, "Argo CD's own words are there");
  ui.click(see(), "tri-effect-argo_health:Application:argocd/shop", cx);
  assert.equal(tri.selected(self).subject.kind, "Application");
  set(answer(2, Array.from({ length: 89 }, (_, i) => unready("web", { ns: `n${i}` })), { sources: OK }));
  self.selId = null;
  assert.match(ui.textOf(see()), /Same symptom for 89.*n88\/web/);
  ui.clickRow(see(), "tri-members", "not_ready:Deployment:n88/web", cx);
  assert.equal(tri.selected(self).subject.namespace, "n88");
});

test("draws: an app whose culprit Argo CD doesn't name points at its other incidents, without a claim", () => {
  const { self, cx, see } = shown(answer(1, [health("shop"), unready("web", { chain: [APP("shop")] })], { sources: OK }));
  assert.match(ui.textOf(see()), /2 problems to fix/);
  assert.match(ui.textOf(ui.find(see(), "tri-detail")), /no link established ▲ web x/);
  ui.click(see(), "tri-near-not_ready:Deployment:shop/web", cx);
  assert.equal(tri.selected(self).subject.name, "web");
});

test("draws: the selected incident's own severity and age, and why its problem is critical", () => {
  const s = NOW / 1000, { self, cx, see } = shown(answer(1, [unready("web", { ns: "a", since: s - 7200, chain: [APP("shop")] }), unready("web", { ns: "b", since: s - 120 }), blames("shop", "Deployment web")], { sources: OK }));
  assert.match(ui.textOf(ui.find(see(), "tri-detail")), /^✕ Critical, degrades shop for 2 h/);
  tri.onKey(self, key("right", ""), cx);
  assert.match(ui.textOf(ui.find(see(), "tri-detail")), /^▲ Warning for 2 min/);
});

test("a new answer never moves the selection: a gone incident leaves none, one now folded stays selected", () => {
  const yak = inc("crash_loop", "yak"), zed = inc("crash_loop", "zed"), app = health("shop");
  const { self, cx, see, set } = shown(answer(1, [yak, zed], { sources: OK }));
  see();
  assert.equal(tri.selected(self).id, yak.id);
  set(answer(2, [inc("crash_loop", "abc", { count: 9 }), yak, zed], { sources: OK }));
  assert.equal(tri.selected(self).id, yak.id, "a worse one arriving above doesn't take its place");
  set(answer(3, [zed], { sources: OK }));
  assert.equal(tri.selected(self), null);
  assert.match(ui.textOf(see()), /is no longer reported/);
  tri.onKey(self, key("l"), cx);
  assert.equal(host.runs.length, 0);
  tri.onKey(self, key("down", ""), cx);
  assert.equal(tri.selected(self).id, zed.id);
  set(answer(4, [app], { sources: OK }));
  tri.onKey(self, key("down", ""), cx);
  assert.equal(tri.selected(self).id, app.id);
  set(answer(5, [blames("shop", "Deployment web"), inc("crash_loop", "web", { chain: [APP("shop")] })], { sources: OK }));
  assert.equal(tri.selected(self).id, app.id, "under its cause now, still what the keys act on");
});

test(": works with nothing wrong", () => {
  const { self, cx } = shown(answer(2, [], { sources: OK }));
  assert.doesNotThrow(() => tri.onKey(self, key(":"), cx));
  assert.deepEqual(host.runs.at(-2), ["tab.select", { id: "t1" }]);
});

const change = (id, at, o = {}) => ({ id, at, after: null, what: "changed", kind: "Deployment", ns: "shop", name: "web", app: "app:shop/web", actor: "kubectl-edit", by: "person", tone: "person", summary: `${id} changed`, n: 1, ...o });

test("none before: only said of a week that was read", () => {
  const s = NOW / 1000, web = inc("crash_loop", "web", { since: s - 7200 }), all = { from: s - 200 * 3600, to: s, ranges: [[0, s]], record: "all", notes: [] };
  const said = (o, i = web) => logic.noneBefore({ ...all, ...o }, i);
  assert.equal(said({}), "None in the week before.");
  assert.match(said({ record: "off" }), /not being recorded/);
  assert.match(said({ rebuilding: true }), /Still reading/);
  assert.match(said({}, { ...web, since: s - 30 * 86400 }), /before what the history keeps/);
  assert.match(said({ ranges: [[s - 60, s]] }), /Nobody was recording/);
  for (const o of [{ ranges: [[s - 3 * 3600, s]] }, { from: s - 4 * 86400 }, { notes: ["Secret: access denied, not recorded"] }]) assert.match(said(o), /only partly read/);
  assert.equal(said({}, null), "None in the last 24 h.");
  for (const o of [{ rebuilding: true }, { ranges: [[s - 3600, s]] }, { notes: ["x, not recorded"] }]) assert.notEqual(logic.unread({ ...all, ...o }, null), null, "the calm page too");
  const run = { ...web, subject: { kind: "Job", namespace: "shop", name: "dump-1" }, chain: [{ kind: "Job", namespace: "shop", name: "dump-1" }, { kind: "CronJob", namespace: "shop", name: "dump" }] };
  assert.equal(logic.changesQuery(run, NOW).object, "CronJob/shop/dump", "its Jobs are not recorded");
  assert.equal(logic.beforeText({ at: s - 7200 + 110 }, web, NOW), "just after");
});

test("changes before: the application's, up to the start; which are close; the start unknown says so", () => {
  const s = NOW / 1000, web = inc("crash_loop", "web", { since: s - 7200, chain: [{ kind: "Deployment", namespace: "shop", name: "web" }] });
  const q = logic.changesQuery(web, NOW);
  assert.deepEqual([q.object, q.app, q.cursor, q.made], ["Deployment/shop/web", undefined, `${s - 7200 + 120}@`, "true"]);
  assert.equal(Number(q.hours), 2 + 168);
  assert.equal(logic.changesQuery(NODE_INC, NOW).object, "Node//node-1");
  assert.deepEqual([logic.changesQuery({ ...web, chain: [...web.chain, APP("main")] }, NOW)].map((q) => [q.object, q.app])[0], [undefined, "argo:argocd/main"]);
  const list = logic.changesBefore([change("a", s - 7300), change("config", s - 7400, { kind: "ConfigMap", name: "env" }), change("old", s - 90000)], web);
  assert.deepEqual(list.map((x) => [x.e.id, x.own, x.near]), [["a", true, true], ["config", false, true], ["old", true, false]]);
  const blind = change("x", s - 7260, { after: s - 7200 - 9 * 3600 });
  assert.equal(logic.beforeText(blind, web, NOW), "in the 9 h before", "nobody was recording: no precise time");
  assert.equal(logic.changesBefore([blind], web)[0].near, false);
  assert.deepEqual([s - 7300, s - 7210, s - 7190].map((at) => logic.beforeText({ at }, web, NOW)), ["1 min before", "as it began", "as it began"]);
  const sync = { ...web, rule: "argo_sync" };
  assert.equal(logic.beforeText({ at: s - 7300 }, sync, NOW), "2 h ago", "when Kommand first saw it is no start");
  assert.ok(logic.changesBefore([change("a", s - 60)], sync).every((x) => !x.near));
  assert.deepEqual(logic.changesBefore(null, web), []);
});

test("changes: read for the selected incident, once; h shows the closest in Timeline; unread or unrecorded is said", async () => {
  const s = NOW / 1000, web = { ...POD_INC, since: s - 7200 };
  let body = { status: 200, body: { entries: [change("a", s - 7300)], ranges: [[0, s]], from: s - 90000, to: s, record: "all" } };
  const { self, see } = shown(answer(1, [web], { sources: OK })), cx = fakeCx();
  const calls = scriptFetch({ "/v1/history": () => body, "/v1/clusters": { status: 200, body: CLUSTERS } }), asked = () => calls.filter((c) => c.path === "/v1/history").length;
  self.next = Infinity;
  const step = async () => { tri.tick(self, cx, () => true); await cx.settle(); };
  tri.onKey(self, key("h"), cx);
  assert.match(self.flash.text, /Still reading/, "not read yet is not none");
  await step(); await step();
  assert.equal(asked(), 1);
  assert.match(ui.textOf(ui.find(see(), "tri-changes")), /Changed before it began.*a changed.*by hand \(kubectl-edit\).*1 min before/);
  tri.onKey(self, key("h"), cx);
  assert.deepEqual([shared("kommand.change").id, shared("kommand.change").app], ["a", "app:shop/web"]);
  for (const [answer, said] of [[{ status: 500, body: { message: "History unavailable" } }, /not read: History unavailable/], [{ status: 200, body: { entries: [], ranges: [[s - 60, s]], from: s - 90000, to: s, record: "all" } }, /Nobody was recording/],
    [{ status: 200, body: { entries: [], ranges: [[0, s]], from: s - 200 * 3600, to: s, record: "all" } }, /None in the week before/]]) {
    self.changes.clear(); body = answer; await step();
    assert.match(ui.textOf(ui.find(see(), "tri-changes")), said);
  }
});

test("calm: the latest changes are there, h opens the last; with the incident gone but others left, h opens none", async () => {
  const s = NOW / 1000, { self, see, set } = shown(answer(1, [], { sources: OK })), cx = fakeCx();
  const calls = scriptFetch({ "/v1/history": { status: 200, body: { entries: [change("a", s - 60)], ranges: [], from: 0, to: s } }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  self.next = Infinity;
  tri.tick(self, cx, () => true); await cx.settle();
  assert.equal(calls.find((c) => c.path === "/v1/history").q.cursor, undefined);
  assert.match(ui.textOf(ui.find(see(), "tri-latest")), /a changed.*1 min ago/);
  assert.equal(calls.find((c) => c.path === "/v1/history").q.made, "true");
  tri.onKey(self, key("h"), cx);
  assert.equal(shared("kommand.change").id, "a");
  setShared("kommand.change", null);
  set(answer(2, [NODE_INC], { sources: OK })); self.selId = "gone";
  tri.onKey(self, key("h"), cx);
  assert.equal(shared("kommand.change"), null);
  scriptFetch({ "/v1/history": { status: 500, body: { message: "History unavailable" } }, "/v1/clusters": { status: 200, body: CLUSTERS } });
  set(answer(3, [], { sources: OK })); self.changes.clear();
  tri.tick(self, cx, () => true); await cx.settle();
  assert.match(ui.textOf(see()), /All clear.*History not read: History unavailable/);
});

test("rows: the time of each problem on one axis; none in a low or narrow window", () => {
  const s = NOW / 1000, { self, see } = shown(answer(1, [inc("crash_loop", "a", { since: s - 7200 }), inc("crash_loop", "b", { since: null })], { sources: OK }));
  assert.match(ui.textOf(see()), /1 wk|1 d/);
  for (const o of [{ width: 700 }, { width: 1100, height: 400 }]) { Object.assign(self, o); assert.doesNotMatch(ui.textOf(see()), /10 min/); assert.ok(ui.find(see(), "tri-detail")); }
});

test("showIncident: another screen's incident is selected once, then the person moves freely", () => {
  const { self, cx } = shown(answer(1, [inc("crash_loop", "a"), inc("crash_loop", "b")], { sources: OK }));
  assert.equal(tri.selected(self).subject.name, "a");
  tri.showIncident("crash_loop:Deployment:shop/b");
  assert.equal(tri.selected(self).subject.name, "b");
  tri.onKey(self, key("up", ""), cx);
  assert.equal(tri.selected(self).subject.name, "a");
});

test("showIncident: one that isn't in the list is said, nothing is selected, and it never jumps in later", () => {
  const a = inc("crash_loop", "a"), b = inc("crash_loop", "b"), c = inc("crash_loop", "c");
  for (const act of ["key", "click", "other key"]) {
    const { self, cx, see, set } = shown(answer(1, [a, b], { sources: OK }));
    see();
    tri.showIncident(c.id);
    assert.equal(tri.selected(self), null, "not the first, silently");
    assert.match(ui.textOf(see()), /The requested incident is not in the list/);
    host.runs = [];
    if (act !== "click") tri.onKey(self, key(act === "other key" ? "d" : "l"), cx);
    assert.equal(host.runs.length + host.overlays.length, 0);
    if (act === "click") ui.clickRow(see(), "tri-rows", b.id, cx);
    if (act === "key") tri.onKey(self, key("down", ""), cx);
    const before = tri.selected(self)?.id ?? null;
    set(answer(2, [a, b, c], { sources: OK }));
    assert.equal(tri.selected(self)?.id ?? null, before, `after a ${act}, it stays where the person put it`);
  }
  const { self, see, set } = shown(answer(1, [a], { sources: OK }));
  tri.showIncident(c.id); see();
  set(answer(2, [a, c], { sources: OK }));
  assert.equal(tri.selected(self).id, c.id, "nothing pressed meanwhile: it is shown when it comes");
  const calm = shown(answer(1, [], { sources: OK }));
  tri.showIncident(c.id);
  assert.match(ui.textOf(calm.see()), /The requested incident is no longer reported/);
});

test("pods: the top bar and the page give one figure", () => {
  const two = [inc("not_ready", "web", { severity: "warning", count: 2 }), inc("oom_killed", "web", { count: 2 })];
  for (const counts of [{ critical: 1, warning: 1, ok: 6, pods: { critical: 2, warning: 0, ok: 8 } }, { critical: 1, warning: 1, ok: 6 }]) {
    const { see } = shown(answer(1, two, { sources: OK, counts })), ok = counts.pods?.ok ?? 6;
    assert.equal(logic.countsOf(answer(1, two, { sources: OK, counts }))[2].n, ok);
    assert.match(ui.textOf(ui.find(see(), "tri-pulse")), new RegExp(`(^|\\D)${ok}( of \\d+)? pods with no incident`));
    if (!counts.pods) { assert.match(ui.textOf(see()), /at least 6 pods/); assert.ok(!ui.colorsOf(ui.find(see(), "tri-pods")).includes(GREEN)); }
  }
});

// ---- chrome --------------------------------------------------------------------------------------

test("bar: counts from /v1/incidents for the context and namespace; kommand.triage shows the tab", async () => {
  const calls = scriptFetch({
    "/v1/health": { status: 200, body: { ok: true, version: "0.1.0" } },
    "/v1/clusters": { status: 200, body: CLUSTERS },
    "/v1/incidents": { status: 200, body: answer(3, [POD_INC]) },
  });
  setShared("kommand.ns", "shop");
  const cx = fakeCx();
  const self = {};
  bar.init(self, cx);
  await cx.settle();
  assert.deepEqual(calls.filter((c) => c.path === "/v1/incidents").map((c) => c.q), [{ ctx: "orbstack", ns: "shop" }]);
  assert.deepEqual(logic.countsOf(self.counts.data).map((c) => c.n), [1, 0, 7]);
  assert.match(bar.healthTip(self), /orbstack · shop/);
  assert.doesNotThrow(() => bar.render(self, cx));
  bar.command(self, "triage");
  assert.deepEqual(host.runs.slice(-2), [["tab.select", { id: "t0" }], ["pane.focus", { pane: "p0" }]]);
});

test("bar: with no Triage tab yet, kommand.triage opens one", () => {
  host.spaces = () => [{ id: "s1", active: true, tabs: [{ id: "t1", name: "Resources" }] }];
  bar.command({}, "triage");
  assert.deepEqual(host.runs, [["tab.new", { name: "Triage", mod: "kommand", props: { view: "triage" } }]]);
});

test("side and main: Triage is live and routed", () => {
  host.checking = () => true;
  assert.doesNotThrow(() => side.render({ data: CLUSTERS }));
  host.props = () => ({ view: "triage" });
  const cx = { ...fakeCx(), focus_handle: () => ({ focus() {} }) };
  const m = new Main();
  m.init({}, cx);
  assert.doesNotThrow(() => m.render(cx));
});

test("the cluster's vitals: used and asked for, in words; nothing drawn when there is no room or no answer", async () => {
  const { textOf } = await import("./stub-host.js"), { vitals } = await import("../views/triage.js"), { theme } = await import("../views/look.js");
  const data = { nodes: { ready: 1, total: 2, cordoned: 1 }, cpu: { allocatable: 4, requested: 2, now: 1, spark: [1, 1] }, mem: { allocatable: 100, requested: null, now: null, spark: [] }, warnings: { slices: [0, 3], more: false } };
  const said = textOf(vitals({ vitals: { data }, width: 1200, height: 800 }, theme()));
  assert.match(said, /Whole cluster.*1 of 2 nodes ready, 1 cordoned.*CPU 25% used, 50% requested.*memory 0% requested.*3 warning events in the last hour/);
  assert.equal(vitals({ vitals: { data }, width: 500, height: 800 }, theme()), null);
  assert.equal(vitals({ vitals: {}, width: 1200, height: 800 }, theme()), null);
});

test("what broke with a node leads, and says since what; alone, the node says when", () => {
  const { problemsOf, titleOf, impactOf, lasting, nextStep } = logic;
  const now = 1_765_000_000_000, node = { id: "node_agent_restarted:Node:/server-1", rule: "node_agent_restarted", severity: "warning", title: "k3s restarted on server-1",
    cause: "k3s started again on server-1.", count: 1, target: null, since: now / 1000 - 6 * 3600, raw: "", subject: { kind: "Node", res: "v1/nodes", namespace: null, name: "server-1" }, chain: [] };
  const crash = (name, due_to) => ({ id: `crash_loop:Deployment:shop/${name}`, rule: "crash_loop", severity: "critical", title: `${name} keeps crashing`, cause: "It stops.", count: 1,
    target: { kind: "Pod", name: `${name}-1`, namespace: "shop" }, since: now / 1000 - 6 * 3600 + 30, raw: "", subject: { kind: "Deployment", name, namespace: "shop" }, chain: [], due_to });
  const [p, other] = problemsOf([crash("api", node.id), crash("web", node.id), crash("old", null), node]);
  assert.deepEqual(p.members.map((i) => i.id), ["crash_loop:Deployment:shop/api", "crash_loop:Deployment:shop/web", node.id]);
  assert.equal(p.severity, "critical");
  assert.equal(titleOf(p), "2 workloads broken since k3s restarted on server-1");
  assert.equal(titleOf(problemsOf([node, crash("api", node.id)])[0]), "api keeps crashing since k3s restarted on server-1");
  assert.match(impactOf(p), /^2 workloads/);
  assert.equal(nextStep(p.lead).key, "p");
  assert.equal(other.lead.subject.name, "old");
  assert.equal(lasting(node, now), "6 h ago");
  assert.equal(nextStep(node).key, "d");
  const out = (n) => ({ ...node, id: `node_dropped_out:Node:/a${n}`, rule: "node_dropped_out", title: `a${n} dropped out and came back`, subject: { ...node.subject, name: `a${n}` }, due_to: node.id });
  const [fleet, ...none] = problemsOf([out(1), out(2), node]);
  assert.equal(none.length, 0);
  assert.equal(titleOf(fleet), "k3s restarted on server-1");
  assert.equal(impactOf(fleet), "node, 2 others dropped out around then");
  const both = problemsOf([out(1), crash("api", node.id), node])[0];
  assert.equal(titleOf(both), "api keeps crashing since k3s restarted on server-1");
  // the node's own line went after a day: its crashes stand by themselves
  assert.equal(problemsOf([crash("api", node.id)])[0].lead.subject.name, "api");
  assert.equal(impactOf(problemsOf([node])[0]), "node");
});

test("late probes stand under the CPU of their node: two signs, one problem", () => {
  const { problemsOf, titleOf, impactOf, nextStep } = logic;
  const of = (rule, title, due_to) => ({ id: `${rule}:Node:/n1`, rule, severity: "warning", title, cause: "It waits.", count: 1, target: null, since: 1, raw: "", subject: { kind: "Node", res: "v1/nodes", namespace: null, name: "n1" }, chain: [], due_to });
  const [p, ...rest] = problemsOf([of("probes_late", "Probes time out on n1", "node_cpu:Node:/n1"), of("node_cpu", "n1 is short of CPU", null)]);
  assert.equal(rest.length, 0);
  assert.equal(titleOf(p), "n1 is short of CPU");
  assert.equal(impactOf(p), "node");
  assert.equal(nextStep(p.lead).key, "enter");
});
