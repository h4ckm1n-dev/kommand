// The terminal window: what titles say, where kubectl points, the switcher's rows, and what is offered when a shell is cut
// (logic/term.js); then sessions kept, hidden, replaced (views/term.js).
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { saidBy, aimOf, groupsOf, podRows, firstIn, offerOf, urlsIn } from "../logic/term.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, shared, setShared, term, textOf;
before(async () => { ({ host, resetHost, shared, setShared, textOf } = await import("./stub-host.js")); term = await import("../views/term.js"); });
beforeEach(() => { term.hide(); resetHost(); setShared("kommand.terms", []); setShared("kommand.term", null); setShared("kommand.ctx", "orbstack"); setShared("kommand.ns", "shop"); });

test("a title speaks only to the holder of its key", () => {
  assert.deepEqual(saidBy("k1 in bash", "k1"), { inside: "bash" });
  assert.deepEqual(saidBy("k1 137 42", "k1"), { code: 137, enters: 42 });
  for (const [title, key] of [["k2 in bash", "k1"], ["k1 in bash now", "k1"], ["vim k1", "k1"], [" in bash", ""], [null, "k1"], ["k1", "k1"]]) assert.equal(saidBy(title, key), null, title);
});

test("where kubectl points, as kommandd writes it and as kubectl writes it again", () => {
  assert.deepEqual(aimOf("apiVersion: v1\ncontexts:\n- name: dev\n  context:\n    cluster: c\n    namespace: a\n- name: live\n  context:\n    cluster: d\n    namespace: shop\ncurrent-context: live\n"), { ctx: "live", ns: "shop" });
  assert.deepEqual(aimOf("contexts:\n- context:\n    cluster: c\n    user: namespace\n  name: dev\n- context:\n    cluster: d\n    namespace: \"8\"\n  name: live\ncurrent-context: 'dev'\n"), { ctx: "dev", ns: null });
  assert.equal(aimOf(null), null);
});

const POD = { terminal: "t2", kind: "pod", ctx: "dev", ns: "shop", name: "web-1", uid: "p1", container: "api", containers: ["api", "side"], owner: { res: "apps/v1/deployments", kind: "Deployment", name: "web" }, inside: "bash", key: "k" };
test("the switcher: open ones, this Mac, the selection, other containers, pods in trouble, then the rest; never a finished pod", () => {
  const rows = [["web-1", "Running"], ["db-0", "CrashLoopBackOff"], ["job-1", "Completed"], ["api-1", "Running"]].map(([name, s]) => ({ name, namespace: "shop", cells: [name, s] }));
  const pods = podRows({ columns: [{ name: "Name" }, { name: "Status" }], rows }, new Set(["shop/api-1"]), "dev");
  const of = (filter) => groupsOf({ open: [{ terminal: "t1", kind: "local" }, POD], shown: "t1", here: { kind: "Deployment", ctx: "dev", res: "apps/v1/deployments", ns: "shop", name: "web" }, pods }, filter);
  assert.deepEqual(of("").map((g) => [g.title, g.rows.map((r) => r.label)]), [["Open", ["This Mac", "web-1/api"]], ["New", ["This Mac", "web"]], ["With problems", ["db-0", "api-1"]], ["Pods", ["web-1"]]]);
  assert.equal(firstIn(of("").flatMap((g) => g.rows), ""), 1, "↵ goes to the other one open");
  assert.deepEqual(of("db").map((g) => g.id), ["ill"]);
  assert.ok(groupsOf({ open: [POD], shown: "t2", here: null, pods: [] }, "").some((g) => g.rows.some((r) => r.label === "web-1/side")));
  assert.equal(groupsOf({ open: [], shown: null, here: { kind: "Service", name: "x" }, pods: [] }, "")[0].rows.length, 1, "no pod behind a Service's row");
});

test("a shell cut: what is offered depends on what became of the pod", () => {
  const is = (more) => ({ ok: true, data: { pod: "web-1", uid: "p1", container: "api", containers: ["api"], ending: false, ...more } }), gone = { ok: false, status: 404 };
  assert.deepEqual([offerOf(POD, 137, is()).label, offerOf(POD, 137, is()).to.uid], ["Reconnect", "p1"]);
  assert.deepEqual([127, 1].map((code) => offerOf({ ...POD, inside: null }, code, is()).label), ["Debug container…", "Try again"]);
  assert.match(offerOf(POD, 137, is({ uid: "p2" })).text, /replaced/);
  const next = offerOf(POD, 137, gone, { ok: true, data: { pod: "web-9", uid: "p9" } });
  assert.deepEqual([next.label, next.to.uid], ["Go to web-9", "p9"]);
  assert.equal(offerOf(POD, 137, is({ ending: true }), { ok: true, data: { pod: "web-9" } }).label, "Go to web-9", "a pod that is ending is as good as gone");
  assert.deepEqual([offerOf(POD, 137, gone, { ok: false, status: 404 }).act, offerOf(POD, 137, gone, { ok: false, status: 404 }).wait], [null, true]);
  assert.deepEqual([offerOf({ ...POD, owner: null }, 137, gone).act, offerOf({ ...POD, owner: null }, 137, gone).wait], [null, undefined]);
  assert.equal(offerOf(POD, 137, { ok: false, status: 502, message: "Unreachable" }).text, "Unreachable");
});

const cx = () => { const all = []; const c = { notify() {}, timer: { every: () => ({ cancel() {} }), after() {} }, spawn: (f) => { all.push(f(c)); }, done: async () => { while (all.length) await all.shift(); } }; return c; };
/** kommandd's answers by path, and terminals that start one after the other. */
function script(answers) {
  const calls = []; let n = 0;
  globalThis.fetch = async (url, init) => { const u = new URL(url), a = answers[u.pathname], r = typeof a === "function" ? a(u, init) : a; calls.push([u.pathname, init?.body ? JSON.parse(init.body) : null]); return { ok: (r?.status ?? 200) < 400, status: r?.status ?? 200, text: async () => JSON.stringify(r?.body ?? {}) }; };
  host.exec = async (p, args) => { if (p !== "hc") return { code: 0, stdout: "token", stderr: "" }; calls.push(["hc", args]); return { code: 0, stdout: JSON.stringify({ address: `t${++n}` }), stderr: "" }; };
  return calls;
}
const TARGET = { body: { pod: "web-1", uid: "p1", container: "api", containers: ["api"], owner: null, prod: false, ending: false } };

test("⌘J: a local shell on the cluster shown, hidden without being stopped, shown again as it was", async () => {
  const calls = script({ "/v1/shell/local": { body: { argv: ["zsh", "-l"], kubeconfig: "/x.yaml" } } }), c = cx();
  term.toggle(c); await c.done();
  assert.deepEqual(calls[0], ["/v1/shell/local", { ctx: "orbstack", ns: "shop" }]);
  assert.equal(host.overlays.at(-1).layout.children[1].content.terminal, "t1");
  term.toggle(c);
  assert.equal(term.onScreen(), null);
  assert.deepEqual(host.runs.filter(([n]) => n === "terminal.kill"), []);
  term.toggle(c); await c.done();
  assert.equal(calls.filter(([p]) => p === "hc").length, 1, "the same one");
  const n = host.overlays.length;
  term.refocus(); await null;
  assert.deepEqual([host.overlays.length, term.onScreen()], [n + 1, "t1"], "a new window: the host gives the keyboard only to a new one");
  term.hide(); term.refocus(); await null;
  assert.equal(host.overlays.length, n + 1);
});

test("a pod's shell: the exact pod found; a strict cluster asks for its name first and starts nothing", async () => {
  let calls = script({ "/v1/shell/target": TARGET, "/v1/shell/pod": { body: { argv: ["sh"], key: "k", container: "api" } } });
  assert.equal(await term.openShell({ ctx: "orbstack", res: "apps/v1/deployments", ns: "shop", name: "web" }), true);
  assert.deepEqual([calls[1][1].name, calls[1][1].uid], ["web-1", "p1"]);
  assert.deepEqual(term.sessions().map((s) => [s.name, s.key]), [["web-1", "k"]]);
  calls = script({ "/v1/shell/target": TARGET, "/v1/shell/pod": { status: 412, body: { message: "type", expect: "web-1" } } });
  await term.openShell({ ctx: "live", res: "v1/pods", ns: "shop", name: "web-1" });
  const p = host.overlays.at(-1).props;
  assert.deepEqual([p.view, p.action, p.strict, p.name, p.shell.uid], ["confirm", "shell", true, "web-1", "p1"]);
  assert.equal(calls.some(([n]) => n === "hc"), false);
});

test("a session ended: its tab goes, the one before shows; one that takes over keeps its place", async () => {
  script({ "/v1/shell/local": { body: { argv: ["zsh"] } } });
  await term.openLocal(); await term.openLocal();
  await term.launch({ argv: ["sh"], key: "k2" }, { kind: "pod", name: "web-2", replaces: "t1" });
  assert.deepEqual(term.sessions().map((s) => s.terminal), ["t3", "t2"]);
  assert.deepEqual(host.runs.at(-1), ["terminal.kill", { terminal: "t1" }]);
  term.end("t3");
  assert.deepEqual([term.onScreen(), term.sessions().length], ["t2", 1]);
  setShared("kommand.terms", term.sessions().map((s) => ({ ...s, at: 0 }))); // no longer young, and the host doesn't know it
  term.watch();
  assert.deepEqual([term.onScreen(), term.sessions()], [null, []]);
});

test("the header says production, the pod and the shell, then what to do once cut", () => {
  setShared("kommand.terms", [{ ...POD, prod: true, at: Date.now() }]);
  host.props = () => ({ view: "term", terminal: "t2", overlay: "o" });
  const self = {}; term.init(self, cx());
  assert.match(textOf(term.render(self)), /dev · prod.*shop.*web-1\/api.*bash/);
  self.end = { code: 137, enters: 0 }; self.offer = offerOf(POD, 137, { ok: false, status: 404 }, { ok: true, data: { pod: "web-9" } });
  assert.match(textOf(term.render(self)), /web-1 is gone.*Go to web-9/);
});

test("the Terminal page: the same shells, drawn in its pane and never in a window at once; ⌘J only gives the keyboard back", async () => {
  script({ "/v1/shell/local": { body: { argv: ["zsh"], kubeconfig: "/x.yaml" } } }); const c = cx(), shown = () => host.runs.filter(([n]) => n === "terminal.show").map(([, a]) => a);
  term.toggle(c); await c.done(); // a window, over Triage
  const windows = host.overlays.length;
  host.spaces = () => [{ id: "s", active: true, tabs: [{ id: "t9", name: "Terminal" }] }]; host.focused = () => ({ space: "s", tab: "t9" });
  host.panes = () => [{ pane: "p9", tab: "t9", mod: "kommand" }];
  term.show("t1");
  assert.deepEqual(shown(), [{ pane: "p9", terminal: "t1" }]);
  assert.ok(host.closed.length, "the window has gone");
  term.toggle(c); assert.equal(shown().length, 2); assert.equal(host.overlays.length, windows);
  host.focused = () => ({ space: "s", tab: "other" }); term.watch();
  assert.equal(term.onScreen(), null, "another page");
  host.focused = () => ({ space: "s", tab: "t9" }); term.watch();
  assert.equal(shown().length, 3, "back on the page: its terminal too");
  host.focused = () => ({ space: "s", tab: "t9", pane: "p9", shown: null }); host.terminals = () => [{ address: "t1" }]; term.watch();
  assert.equal(shown().length, 4, "asked again once the host knows it");
  host.focused = () => ({ space: "s", tab: "t9", pane: "p9", shown: "t1" }); term.watch(); assert.equal(shown().length, 4);
});

test("the addresses of a screen: the last first, without the sentence's punctuation, http only", () => {
  assert.deepEqual(urlsIn('see https://a.io/x?y=1, then (http://b.io/).\n"https://a.io/x?y=1" file:///etc/passwd javascript:alert(1)'), ["https://a.io/x?y=1", "http://b.io/"]);
});

test("⌘W ends no shell, ⌘⇧W ends the one shown, ⌃⇥ goes to the next; on a bare page neither closes the page", async () => {
  const bar = await import("../views/bar.js"), key = (c) => { host.runs = []; bar.command({}, c, { spawn() {}, timer: { after() {} } }); return host.runs.map(([n, a]) => [n, a?.terminal ?? a?.pane ?? null]); };
  host.terminals = () => [{ address: "t1" }, { address: "t2" }];
  setShared("kommand.terms", [{ terminal: "t1", kind: "local", at: 0 }, { terminal: "t2", kind: "local", at: 0 }]);
  term.show("t1");
  key("next"); assert.equal(term.onScreen(), "t2");
  assert.deepEqual(key("close"), []); assert.equal(term.inWindow(), false, "hidden");
  term.show("t2");
  assert.deepEqual(key("end"), [["terminal.kill", "t2"]]);
  term.hide();
  host.focused = () => ({ space: "s", tab: "x", pane: "p1" });
  assert.deepEqual([key("close"), key("end")], [[], []]);
  host.focused = () => ({ space: "s", tab: "x", pane: "p2", terminal: "t9" });
  assert.deepEqual([key("close"), key("end")], [[], [["pane.close", "p2"]]]);
  assert.deepEqual(key("next"), [["tab.next", null]]);
});

test("⌘W, ⌘⇧W and ⌃⇥ act on what is on top or has the keyboard, never on the shell behind", async () => {
  const bar = await import("../views/bar.js"), frame = await import("../views/frame.js");
  const key = (c) => { host.runs = []; bar.command({}, c, { spawn() {}, timer: { after() {} } }); return host.runs.map(([n, a]) => [n, a?.terminal ?? a?.pane ?? null]); };
  host.spaces = () => [{ id: "s", active: true, tabs: [{ id: "x", name: "Terminal" }] }];
  host.panes = () => [{ pane: "p1", tab: "x", mod: "kommand" }];
  host.focused = () => ({ space: "s", tab: "x", pane: "p1", shown: "t1" });
  host.terminals = () => [{ address: "t1" }, { address: "t2" }];
  setShared("kommand.terms", [{ terminal: "t1", kind: "local", at: 0 }, { terminal: "t2", kind: "local", at: 0 }]);
  term.show("t1");
  for (const name of ["logs", "run"]) { // over the page
    host.props = () => ({ view: name, overlay: "o9" }); const self = {}; frame.init(self, name, {}, {});
    assert.deepEqual([key("end"), key("close"), key("next")], [[["overlay.close", null]], [["overlay.close", null]], []], name);
    frame.close(self);
  }
  host.focused = () => ({ space: "s", tab: "x", pane: "p2", terminal: "t9" }); // one under the page
  assert.deepEqual(key("end"), [["pane.close", "p2"]]);
  assert.equal(term.sessions().length, 2, "both shells still there");
  host.focused = () => ({ space: "s", tab: "x", pane: "p1", shown: "t1" });
  assert.deepEqual(key("end").at(-1), ["terminal.kill", "t1"]);
});
