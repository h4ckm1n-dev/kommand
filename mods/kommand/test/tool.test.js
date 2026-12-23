// The tools' pages: what their logic turns an answer into, then the view against a scripted kommandd: what each key asks for,
// and that no change leaves without its confirmation.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { cellText, fitColumns, filterLines, cardText, toolAction, startOf, missing, sentOf, lineKey } from "../logic/tool.js";
import { sideRows, stateOf, toggleGroup } from "../logic/side.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, textOf, api, tool, choose, security, confirm;
before(async () => {
  ({ host, resetHost, setShared, shared, textOf } = await import("./stub-host.js"));
  api = await import("../api.js");
  [tool, choose, security, confirm] = await Promise.all(["tool", "choose", "security", "confirm"].map((v) => import(`../views/${v}.js`)));
});
beforeEach(() => { resetHost(); api.clearCache(); api.forgetToken(); host.exec = async () => ({ code: 0, stdout: "tok\n", stderr: "" }); setShared("kommand.ctx", "orbstack"); });

const c = (text, more) => ({ text, ...more });
const NOW = Date.parse("2025-12-20T00:00:00Z");

test("cells: a date is an age, past or to come", () => {
  assert.equal(cellText({ text: "", at: NOW / 1000 - 3 * 86400 }, NOW), "3d");
  assert.equal(cellText({ text: "", at: NOW / 1000 + 43 * 86400 }, NOW), "in 43d");
  assert.equal(cellText(undefined), "");
});

test("columns: those that fit, from the left; an empty one is skipped, one takes what is left", () => {
  const lines = [{ cells: [c("shop"), c(""), c("Healthy"), c("a rather long sentence about what went wrong here")] }];
  const cols = fitColumns(["NAME", "X", "HEALTH", "WHY"], lines, 600);
  assert.deepEqual(cols.map((x) => x.i), [0, 2, 3]);
  assert.deepEqual(cols.filter((x) => x.w === null).map((x) => x.i), [3]);
  const few = fitColumns(["NAME", "X", "HEALTH", "WHY"], lines, 150);
  assert.ok(few.length < 3 && few.some((x) => x.w === null));
  assert.equal(fitColumns(["NAME"], [], 10).length, 1, "never none");
});

test("cards: a zero is good news only when everything was looked at", () => {
  const card = (more) => cardText({ rows: 6, parts: [{ label: "critical", n: 0, tone: "bad" }], ...more }, true, NOW);
  assert.deepEqual([card().says, card().tone], ["Nothing found", "ok"]);
  assert.equal(card({ covers: [6, 98] }).tone, null);
  assert.deepEqual(card({ covers: [6, 98] }).notes, [{ text: "6 of 98 workloads checked", tone: "warn" }]);
  assert.equal(card({ uncounted: true }).tone, null);
  assert.equal(card({ latest: NOW / 1000 - 9 * 86400, stale: true }).tone, null);
  assert.equal(cardText({ rows: 0, parts: [] }).says, "Nothing to count");
  assert.equal(cardText({ rows: 6, parts: [] }, false, NOW).tone, null, "the page has something it could not read");
  const ok = { parts: [{ label: "opened", n: 6, tone: "ok" }] };
  assert.equal(card({ ...ok, stale: true, latest: 0 }).parts[0].tone, null, "an old reading is not green");
});

const SYNC = { name: "Sync", key: "s", tag: "write", does: "Applies git.", disabled: null, options: [
  { name: "prune", label: "Also delete", on: false, pick: false, many: false, items: [] }, { name: "resources", label: "Objects", on: false, pick: true, many: true, items: ["Service web", "Deployment web"] }] };
const HARD = { name: "Hard refresh", key: "R", tag: "write", does: "Builds again.", disabled: null, options: [] };
const STOP = { name: "Stop", key: "x", tag: "write", does: "Stops.", disabled: "No operation is running.", options: [] };

test("actions: their key as heard, why not, and what is sent of their options", () => {
  const all = [SYNC, HARD, STOP];
  assert.equal(toolAction("shift-r", all, false).action, HARD);
  assert.match(toolAction("x", all, false).disabled, /No operation/);
  assert.match(toolAction("s", all, true).disabled, /Read-only/);
  assert.equal(toolAction("z", all, false), null);
  const chosen = startOf(SYNC);
  assert.deepEqual(sentOf(SYNC, chosen), { prune: false }, "everything: said by saying nothing");
  assert.deepEqual(sentOf(SYNC, { ...chosen, resources: ["Service web"] }), { prune: false, resources: ["Service web"] });
  assert.match(missing(SYNC, { ...chosen, resources: [] }), /at least one/);
  const back = { options: [{ name: "to", label: "Deployment", pick: true, many: false, items: ["#1"] }] };
  assert.match(missing(back, startOf(back)), /choose one/, "nothing is chosen for you");
});

test("sidebar: only the tools found, in a group that opens by itself and folds", () => {
  const rows = (tools, state = stateOf(null)) => sideRows({ state, tools, tool: "argocd", view: "tool" }).mid.filter((r) => r.key === "g:tools" || r.type === "tool");
  assert.deepEqual(rows([]), []);
  const l = rows([{ id: "argocd", name: "Argo CD", about: "a" }]);
  assert.deepEqual(l.map((r) => [r.label, r.on ?? null]), [["Tools", null], ["Argo CD", true]]);
  assert.equal(rows([{ id: "argocd", name: "Argo CD" }], toggleGroup(stateOf(null), l[0].act.id)).length, 1);
});

// ---- the view ------------------------------------------------------------------------------------

const APP = { kind: "Application", res: "argoproj.io/v1alpha1/applications", namespace: "argocd", name: "shop" };
const PAGE = { id: "argocd", name: "Argo CD", about: "a", notes: [], cards: [{ title: "Health", rows: 2, opens: "Applications", parts: [{ label: "Healthy", n: 2, tone: "ok" }] }], tables: [
  { title: "Applications", columns: ["NAME", "HEALTH"], total: 2, grouped: false, empty: "", lines: [{ cells: [c("shop"), c("Healthy", { tone: "ok" })], object: APP }, { cells: [c("blog"), c("Healthy")], object: { ...APP, name: "blog" } }] },
  { title: "Repositories", columns: ["REPOSITORY"], total: 1, grouped: true, empty: "", lines: [{ cells: [c("infra")], sections: [{ title: "Its applications", list: true, columns: ["NAME"], total: 1, lines: [{ cells: [c("shop")], object: APP }] }] }] }] };
const DETAIL = { sections: [{ title: "Deploys", list: false, columns: ["Path"], total: 1, lines: [{ cells: [c("apps/shop")] }] },
  { title: "Objects", list: true, columns: ["KIND", "NAME"], total: 1, lines: [{ cells: [c("Deployment"), c("web")], object: { kind: "Deployment", res: "apps/v1/deployments", namespace: "shop", name: "web" } }] }], actions: [SYNC, HARD, STOP] };
const ok = (body) => ({ status: 200, body });

async function open({ policy = {}, act = ok({ sends: ["Changes Application shop: {}"], warning: null }) } = {}) {
  const calls = [];
  const routes = { "/v1/plugins": ok({ plugins: [{ id: "argocd", name: "Argo CD", about: "a", every: 15, area: null }], bad: [] }), "/v1/clusters": ok([{ context: "orbstack", policy: { mode: "normal", confirm: "normal", prod: false, ...policy } }]),
    "/v1/plugins/page": ok(PAGE), "/v1/plugins/detail": ok(DETAIL), "/v1/plugins/act": act };
  globalThis.fetch = async (url, init = {}) => {
    const u = new URL(url); calls.push({ path: u.pathname, q: Object.fromEntries(u.searchParams), body: init.body && JSON.parse(init.body) });
    const a = routes[u.pathname] ?? { status: 404, body: { message: "no route" } };
    return { ok: a.status < 300, status: a.status, text: async () => JSON.stringify(a.body) };
  };
  const tasks = [], timers = [];
  const cx = { notify() {}, stop_propagation() {}, spawn(f) { tasks.push(f(cx)); }, timer: { every(_ms, f) { timers.push(f); }, after() {} } };
  const flush = async () => { while (tasks.length) await Promise.all(tasks.splice(0)); };
  const self = { handle: { focus() {}, is_focused: () => true } };
  const realNow = Date.now; let now = realNow();
  Date.now = () => now;
  const step = async (n = 3) => { for (let i = 0; i < n; i++) { now += 6000; for (const f of timers) f(cx); await flush(); } };
  tool.init(self, cx);
  await flush(); await step();
  const press = async (k) => { tool.onKey(self, { key: k, keystroke: k, modifiers: {}, key_char: k.length === 1 ? k : undefined }, cx); await flush(); };
  return { self, calls, step, press, cx, flush, done: () => { Date.now = realNow; } };
}

test("view: the page, its detail, and a key that moves", async () => {
  const v = await open();
  try {
    const text = textOf(tool.render(v.self));
    for (const w of ["Argo CD", "Applications", "Repositories", "shop", "Sync", "Deploys", "apps/shop", "Deployment"]) assert.ok(text.includes(w), w);
    await v.press("down");
    assert.equal(tool.selected(v.self).cells[0].text, "blog");
    await v.press("2");
    assert.equal(tool.tableOf(v.self).title, "Repositories");
    assert.ok(textOf(tool.render(v.self)).includes("Its applications"));
    await v.press("enter"); await v.press("enter");
    assert.deepEqual([shared("kommand.res").id, shared("kommand.find").name], [APP.res, "shop"], "↵ on a line opens its object");
  } finally { v.done(); }
});

test("view: an action without options asks what it would send, then the usual confirmation; nothing is sent before", async () => {
  const v = await open({ policy: { prod: true } });
  try {
    await v.press("R");
    const acts = v.calls.filter((x) => x.path === "/v1/plugins/act");
    assert.deepEqual(acts.map((x) => x.body.dry), [true]);
    const p = host.overlays.at(-1).props;
    assert.deepEqual([p.view, p.strict, p.prod, p.name, p.what], ["confirm", true, true, "shop", "Builds again."]);
    assert.match(p.lines[0].text, /^Changes Application/);
    const [path, sent] = confirm.requestOf(p, "shop");
    assert.equal(path, "/v1/plugins/act");
    const { shown, ...body } = sent;
    assert.ok(shown.length);
    assert.equal(shown.join("\n"), p.lines.filter((l) => !l.warn).map((l) => l.text).join("\n"), "what was read is what may be sent");
    assert.deepEqual(body, { ctx: "orbstack", ns: "argocd", name: "shop", id: "argocd", action: "Hard refresh", res: APP.res, options: {}, confirm: { confirmed: true, typed: "shop" } });
    await v.press("x");
    assert.equal(host.overlays.length, 1, "not possible now: nothing opens");
    assert.match(v.self.flash.text, /No operation/);
  } finally { v.done(); }
});

test("view: an action with options asks them first; read-only refuses before anything", async () => {
  const v = await open();
  try {
    await v.press("s");
    const spec = host.overlays.at(-1);
    assert.equal(spec.props.view, "choose");
    host.props = () => ({ ...spec.props, overlay: "ov1" });
    const self = { handle: { focus() {} } }, press = async (k) => { choose.onKey(self, { key: k, keystroke: k, modifiers: {}, key_char: k.length === 1 ? k : undefined }, v.cx); await v.flush(); };
    choose.init(self, v.cx); choose.render(self);
    await press("x"); await press("down"); await press("x"); await press("enter");
    assert.deepEqual(v.calls.at(-1).body.options, { prune: true, resources: ["Deployment web"] });
    assert.equal(v.calls.at(-1).body.dry, true);
    assert.equal(host.overlays.at(-1).props.view, "confirm");
    assert.deepEqual(host.closed, ["ov1"]);
  } finally { v.done(); }
  api.clearCache();
  const ro = await open({ policy: { mode: "read-only" } });
  try {
    const n = host.overlays.length;
    await ro.press("s");
    assert.equal(host.overlays.length, n);
    assert.match(ro.self.flash.text, /Read-only/);
  } finally { ro.done(); }
});

test("view: a refusal of kommandd is said, and no confirmation opens", async () => {
  const v = await open({ act: { status: 409, body: { message: "An operation is already running" } } });
  try {
    await v.press("R");
    assert.equal(host.overlays.length, 0);
    assert.match(v.self.flash.text, /already running/);
  } finally { v.done(); }
});

test("a row is the same one when the page is read again in another order", () => {
  const [a, b] = PAGE.tables[0].lines;
  assert.notEqual(lineKey(a), lineKey(b));
  assert.equal(lineKey(a), lineKey({ ...a, cells: [c("shop"), c("Degraded")] }));
  assert.equal(filterLines([a, b], "blo").length, 1);
});
