// A page squeezed by terminals: the list first, and terminals that take no more than their half.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { readable, contrast } from "../logic/contrast.js";

register("./stub-host.js", import.meta.url);
let ui, host, setShared, views, frame, nav;
before(async () => {
  ui = await import("./stub-host.js"); ({ host, setShared } = ui);
  frame = await import("../views/frame.js"); nav = await import("../views/nav.js");
  views = Object.fromEntries(await Promise.all(["triage", "apps", "resources"].map(async (n) => [n, await import(`../views/${n}.js`)])));
});
beforeEach(() => { ui.resetHost(); setShared("kommand.ctx", "orbstack"); globalThis.fetch = async () => ({ ok: true, status: 200, text: async () => "{}" }); });

const cx = { notify() {}, stop_propagation() {}, spawn() {}, focus_handle: () => ({ focus() {} }), timer: { every() {}, after() {} } };
const inc = (name) => ({ id: name, rule: "not_ready", severity: "critical", title: `${name} is not ready`, cause: "Cause.", count: 1, since: 1, raw: "", chain: [], subject: { kind: "Deployment", res: "apps/v1/deployments", namespace: "shop", name } });
const page = (name, height, over) => { const self = {}; views[name].init(self, cx); Object.assign(self, { height, handle: { focus() {} } }, over); return self; };
const triage = (height, incidents = [inc("web"), inc("api")]) => page("triage", height, { data: { rev: 1, complete: true, incidents, counts: { critical: incidents.length, warning: 0, ok: 7 }, sources: [{ kind: "Pod", state: "ok" }] } });
const rowH = (el, id) => ui.argsOf(ui.find(el, id), "h")[0];

test("triage: under a terminal the header is one line, then gives its place to the list", () => {
  const draw = (h) => views.triage.render(triage(h), cx);
  assert.equal(rowH(draw(700), "tri-pulse"), 60);
  assert.ok(ui.find(draw(700), "tri-pods"));
  const line = ui.find(draw(300), "tri-pulse");
  assert.equal(ui.argsOf(line, "h")[0], 32);
  assert.match(ui.textOf(line), /problems? to fix.*2 critical/);
  assert.equal(ui.find(draw(300), "tri-pods"), null);
  assert.equal(ui.find(draw(170), "tri-pulse"), null);
  assert.ok(ui.find(draw(170), "tri-list"));
});

test("triage, calm and short: the ring's figure is said in words, and unread pods stay unread", () => {
  const text = (h) => ui.textOf(views.triage.render(triage(h, []), cx));
  assert.match(text(170), /7 pods with no incident/);
  assert.ok(ui.find(views.triage.render(triage(700, []), cx), "tri-calm-pods"));
  const blind = triage(170, []); blind.data.sources = [{ kind: "Pod", state: "error" }];
  const said = ui.textOf(views.triage.render(blind, cx));
  assert.match(said, /pods not read/); assert.doesNotMatch(said, /pods with no incident/);
});

// ---- terminals ---------------------------------------------------------------------------------
const LOGS = "Logs · shop/web · orbstack";
/** A tab with the page and these terminals; what opens is listed on the next turn, as the host does. */
function tab(...names) {
  const list = [{ pane: "page", mod: "kommand", tab: "t", terminal: null }, ...names.map((name, i) => ({ pane: `p${i}`, tab: "t", terminal: `x${i}`, name }))];
  host.panes = () => list; host.focused = () => ({ tab: "t" });
  return { list, add: (pane, name = null, at = "t") => list.push({ pane, tab: at, terminal: pane, name }) };
}

test("a second terminal goes beside the last one: the page is cut once", () => {
  const t = tab();
  nav.openTerminal(["a"], LOGS);
  assert.deepEqual(host.runs.at(-1), ["terminal.open", { argv: ["a"], place: "down", name: LOGS }]);
  t.add("p0"); nav.settle();
  assert.deepEqual(host.runs.at(-1), ["pane.rename", { pane: "p0", name: LOGS }]);
  t.list.at(-1).name = LOGS;
  nav.openTerminal(["b"], "Shell · shop/web · orbstack");
  assert.deepEqual(host.runs.at(-1), ["pane.split", { direction: "right", pane: "p0", argv: ["b"] }]);
  t.add("p1"); nav.settle();
});

test("the same logs again replace the old ones once the new ones are there; a shell is never replaced", () => {
  const t = tab(LOGS, "Shell · a");
  nav.openTerminal(["a"], LOGS); nav.settle();
  assert.ok(!host.runs.some(([n]) => n === "pane.close"), "not before");
  t.add("new"); nav.settle();
  assert.deepEqual(host.runs.at(-1), ["pane.close", { pane: "p0" }]);
  host.runs.length = 0;
  nav.openTerminal(["b"], "Shell · a"); t.add("new2"); nav.settle();
  assert.ok(!host.runs.some(([n]) => n === "pane.close"));
});

test("two terminals listed at once: which is which isn't known, so none takes the logs' name", () => {
  const t = tab("Shell · a");
  nav.openTerminal(["a"], "Shell · b"); nav.openTerminal(["b"], LOGS);
  t.add("n1"); t.add("n2"); nav.settle(); nav.settle();
  assert.ok(!host.runs.some(([n]) => n === "pane.rename"));
  nav.openTerminal(["a"], "Shell · c"); nav.openTerminal(["b"], LOGS);
  t.list.at(-1).name = t.list.at(-2).name = "x"; t.add("n3"); nav.settle();
  t.add("n4"); nav.settle();
  assert.deepEqual(host.runs.filter(([n]) => n === "pane.rename").map(([, a]) => [a.pane, a.name]), [["n3", "Shell · c"], ["n4", LOGS]]);
});

test("a page closed by mistake comes back beside its terminals", () => {
  host.spaces = () => [{ id: "s", active: true, tabs: [{ id: "t", name: "Triage" }] }];
  host.panes = () => [{ pane: "p0", tab: "t", terminal: "x" }];
  nav.show("triage");
  assert.deepEqual(host.runs.at(-1), ["pane.split", { direction: "down", pane: "p0", mod: "kommand", props: { view: "triage" } }]);
});

test("many kinds unread: one line where the page is short", () => {
  const sources = ["Pod", "Node", "Job"].map((kind) => ({ kind, state: "error", message: `${kind} can't be read` }));
  const lines = (h) => { const p = triage(h); p.data.sources = sources; const el = views.triage.render(p, cx); return [0, 1, 2].map((i) => ui.find(el, `tri-src-${i}`)).filter(Boolean).map(ui.textOf); };
  assert.equal(lines(700).length, 3);
  assert.deepEqual(lines(170), ["3 reads failed: Pod, Node, Job"]);
});

test("a terminal that never opened doesn't name one made by hand, here later or in another tab", (c) => {
  const t = tab();
  c.mock.timers.enable({ apis: ["Date"], now: 1000 });
  nav.openTerminal(["a"], LOGS);
  t.add("other", null, "t2"); nav.settle();
  c.mock.timers.tick(6000);
  t.add("hand"); nav.settle();
  assert.ok(!host.runs.some(([n]) => n === "pane.rename"));
});

test("q on a page closes its logs one by one, never a shell, an editor or an unnamed terminal; Esc closes none", () => {
  const t = tab(LOGS, "Shell · a", `nvim · ${LOGS}`, null, "Logs before restart · b"), self = { handle: { focus() {} } };
  host.props = () => ({ view: "triage" });
  frame.init(self, "triage", { onKey: () => false }, cx);
  const press = (key) => frame.onKey(self, { onKey: () => false }, { key, keystroke: key, modifiers: {} }, cx), closed = () => host.runs.filter(([n]) => n === "pane.close").map(([, a]) => a.pane);
  press("escape");
  assert.deepEqual(closed(), []);
  assert.deepEqual(nav.closeHints().map(([k]) => k), ["q"], "⌘⇧W would close the page, which has the keyboard");
  host.focused = () => ({ tab: "t", terminal: "x0" });
  assert.deepEqual(nav.closeHints().map(([k]) => k), ["q", "⌘⇧W"]);
  press("q"); t.list.splice(t.list.findIndex((p) => p.pane === "p4"), 1);
  press("q"); t.list.splice(t.list.findIndex((p) => p.pane === "p0"), 1);
  press("q");
  assert.deepEqual(closed(), ["p4", "p0"]);
  assert.equal(self.told, "Nothing to close here");
  assert.deepEqual(nav.closeHints().map(([k]) => k), ["⌘⇧W"]);
  frame.close(self);
});

test("dim text is lifted just enough to read in ink, and left alone where it reads", () => {
  const ink = readable("#65696f", "#131720", "#eeeeef");
  assert.ok(contrast("#65696f", "#131720") < 4.5 && contrast(ink, "#131720") >= 4.5 && contrast(ink, "#131720") < 5.3, ink);
  assert.equal(readable("#a6adc8", "#1e1e2e", "#cdd6f4"), "#a6adc8");
  assert.equal(readable("rgba(1,2,3,.4)", "#1e1e2e", "#cdd6f4"), "rgba(1,2,3,.4)");
});

test("a dialog is never higher than the window", async () => {
  const { fit } = await import("../views/look.js");
  assert.equal(fit(600), 600, "size unknown: as asked");
  globalThis.window.viewport_size = () => ({ height: 400 });
  try { assert.equal(fit(600), 376); assert.equal(fit(300), 300); } finally { delete globalThis.window.viewport_size; }
});
