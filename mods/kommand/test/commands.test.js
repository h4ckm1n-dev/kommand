// ⌘K: what it offers and how it ranks (logic/commands.js), and that an action is the page's own key, pressed on what was
// shown, never more (views/picker.js, views/frame.js).
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { readFileSync } from "node:fs";
import { FIXED, withKeys, chordText, actionEntries, otherKeys, scopeOf, rankOf, sectionsOf, remember, recentOf, firstOf } from "../logic/commands.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, textOf, find, click, frame, picker, resources, logs, confirm, security, sentence;
before(async () => {
  ({ host, resetHost, setShared, shared, textOf, find, click } = await import("./stub-host.js"));
  [frame, picker, resources, logs, confirm, security, sentence] = await Promise.all(["frame", "picker", "resources", "logs", "confirm", "security", "sentence"].map((n) => import(`../views/${n}.js`)));
});
let open = [];
beforeEach(() => {
  for (const s of open.splice(0)) frame.close(s);
  resetHost();
  picker.close({});
  setShared("kommand.ctx", "orbstack");
  globalThis.fetch = async () => ({ ok: true, status: 200, text: async () => "[]" });
});

const ROWS = [{ glyph: "l", label: "logs" }, { glyph: "ctrl-r", label: "restart", why: "Read-only on prod" }, { glyph: "n N", label: "next, previous match" }, { glyph: "[ ]", label: "page" },
  { glyph: "← →", label: "columns" }, { glyph: ":w", label: "seal" }, { glyph: "D", label: "differences" }, { glyph: "↵", label: "YAML" }];
const titles = (sections) => sections.map((s) => s.title);

test("a page's keys become entries: one a key, its own label, the reason kept; what can't be pressed is left out", () => {
  assert.deepEqual(actionEntries(ROWS).map((e) => [e.label, e.cap, e.go.key, e.why]), [
    ["Logs", "l", "l", null], ["Restart", "ctrl-r", "ctrl-r", "Read-only on prod"], ["Next", "n", "n", null], ["Previous match", "N", "shift-n", null],
    ["Previous page", "[", "[", null], ["Next page", "]", "]", null], ["Differences", "D", "shift-d", null], ["YAML", "↵", "enter", null]]);
  const other = otherKeys(actionEntries(ROWS));
  assert.ok(!other.some((e) => e.label === "Logs"), "the page has it");
  assert.equal(other.find((e) => e.label === "Drain").why, "Only a node");
  assert.ok(other.every((e) => e.why && !e.go));
});

test("every command of mod.json is there", () => {
  const has = new Set(FIXED.map((e) => e.action ?? `kommand.${e.go.view}`));
  for (const { command } of JSON.parse(readFileSync(new URL("../mod.json", import.meta.url))).palette) assert.ok(command === "kommand.resources" || has.has(command), command);
});

test("keys are written as macOS does, and found as typed", () => {
  assert.deepEqual(["cmd-shift-l", "cmd--", "cmd-,", "f2"].map(chordText), ["⌘⇧L", "⌘-", "⌘,", "F2"]);
  const zoom = withKeys(FIXED, [{ action: "app.zoom_out", keys: "cmd--" }]).find((e) => e.cap);
  assert.deepEqual([zoom.label, rankOf(zoom, "⌘-"), rankOf(zoom, "cmd--"), rankOf(zoom, "font size")], ["Smaller text and controls", 0, 0, 4]);
  const acts = actionEntries(ROWS);
  assert.deepEqual(acts.filter((e) => rankOf(e, "N") === 0).map((e) => e.label), ["Previous match"]);
  assert.equal(rankOf({ label: "Pod", hint: "core/v1", group: "res" }, "/"), -1, "a sign is only a key");
});

test("a search: the best group first, what means nothing here last; prefixes keep one kind of answer", () => {
  const pod = { id: "res:v1/pods", group: "res", label: "Pod", exact: ["pod", "pods", "po"], words: "pod pods po", go: {} };
  const ns = { id: "ns:restart-lab", group: "ns", label: "restart-lab", go: {} }, ctx = { id: "ctx:prod", group: "ctx", label: "prod", go: {} };
  const acts = actionEntries(ROWS), all = [...acts, ...FIXED, pod, ns, ctx, ...otherKeys(acts)];
  assert.equal(sectionsOf(all, "po")[0].rows[0], pod);
  assert.deepEqual(titles(sectionsOf(all, "restart")).slice(0, 2), ["Actions", "Namespaces"]);
  assert.equal(sectionsOf(all, "cordon").at(-1).title, "Other shortcuts");
  assert.deepEqual(titles(sectionsOf(all, "@")), ["Namespaces"]);
  assert.deepEqual(titles(sectionsOf(all, "#pro")), ["Clusters"]);
  assert.ok(sectionsOf(all, ">").every((s) => ["Actions", "Settings", "Kommand", "Other shortcuts"].includes(s.title)));
  assert.deepEqual([scopeOf(":pods").text, scopeOf("> logs")], ["pods", { mark: ">", groups: ["actions", "commands", "settings", "app", "keys"], text: "logs" }]);
  const empty = sectionsOf(all, "", [pod]);
  assert.deepEqual(titles(empty), ["Recent", "Actions", "Go to"]);
  assert.ok(empty[1].rows.every((e) => !e.why), "what can act comes first");
});

test("recent: the last first, once; not an action, not another cluster's namespace, not the place shown", () => {
  const ns = { id: "ns:a", group: "ns", label: "a", ctx: "x", go: { do: "ns", ns: "a" } }, view = FIXED[0];
  let list = remember(remember(remember(null, view), ns), view);
  assert.deepEqual(list.map((e) => e.id), ["view:triage", "ns:a"]);
  assert.equal(remember(list, actionEntries(ROWS)[0]), list);
  assert.deepEqual(recentOf(list, "x", "").map((e) => e.id), ["view:triage", "ns:a"]);
  assert.deepEqual(recentOf(list, "y", "", "view:triage"), []);
  assert.deepEqual(recentOf(list, "x", "a").map((e) => e.id), ["view:triage"]);
});

// ---- on a page ---------------------------------------------------------------------------------
const fakeCx = () => { const cx = { notify() {}, stop_propagation() {}, spawn: (f) => f(cx), bind_keys() {}, timer: { every() {}, after(_ms, f) { (cx.later ??= []).push(f); } } }; return cx; };
const INPUT = { value: () => "", set_value(v) { this.v = v; }, focus() {}, blur() {}, release() {} };
/** A copy of `view` on screen, then ⌘K over it once the page has answered. */
function palette(name, view, self, props = {}) {
  host.focused = () => ({ space: "s", tab: "t", pane: "p" });
  host.spaces = () => [{ id: "s", active: true, tabs: [{ id: "t", name: { resources: "Resources", security: "Security" }[name] ?? "x" }] }];
  const mine = () => ({ view: name, ...props });
  host.props = mine;
  Object.assign(self, { handle: { focus() {} } });
  const cx = fakeCx();
  frame.init(self, name, view, cx); open.push(self);
  const mail = () => { host.props = mine; frame.receive(self, cx); host.props = () => ({ view: "picker", kind: "res", overlay: "k" }); };
  host.checking = () => true; // no reading: the lists are given
  host.props = () => ({ view: "picker", kind: "res", overlay: "k" });
  const p = {};
  picker.init(p, cx);
  p.input = INPUT;
  mail();
  return { p, cx, mail, pick: (label) => (picker.typed(p, label, cx), picker.choose(p, picker.shown(p).find((e) => e.label === label), cx)) };
}
const table = (policy, res = { id: "apps/v1/deployments", kind: "Deployment", namespaced: true }) => {
  setShared("kommand.res", res);
  const q = { filter: "", sort: null, desc: false, offset: 0, limit: 200 };
  return { q, resId: res.id, findAt: null, table: { columns: [{ name: "Name" }, { name: "Ready" }], rows: [{ uid: "1", name: "web", namespace: "shop", cells: ["web", "2/2"] }, { uid: "2", name: "api", namespace: "shop", cells: ["api", "1/1"] }] },
    tkey: JSON.stringify(["orbstack", res.id, ""]), at: 0, selUid: "1", hidden: new Map(), error: null, input: INPUT, vscroll: { scroll_to_item() {} }, clusters: [{ context: "orbstack", policy }], width: 900 };
};

test("an action goes through the page's own confirmation, strict on prod", () => {
  const { p, mail, pick } = palette("resources", resources, table({ prod: true }));
  assert.equal(p.here.subject, "Deployment shop/web");
  pick("Restart");
  assert.deepEqual([host.closed, host.overlays], [["k"], []], "nothing yet: the page does it");
  mail();
  const { action, name, strict, prod, view } = host.overlays[0].props;
  assert.deepEqual([view, action, name, strict, prod], ["confirm", "restart", "web", true, true]);
});

test("read-only: greyed with the reason, and choosing it only says why", () => {
  const { p, cx, mail, pick } = palette("resources", resources, table({ mode: "read-only" }));
  pick("Delete");
  mail();
  assert.deepEqual([host.closed, host.overlays, p.note], [[], [], "Read-only on orbstack"]);
  assert.match(textOf(picker.render(p, cx)), /Read-only on orbstack/);
});

test("another object selected meanwhile: nothing is done, and the page says so", () => {
  const self = table({}), { pick, mail } = palette("resources", resources, self);
  self.selUid = "2";
  pick("Delete");
  mail();
  assert.deepEqual(host.overlays, []);
  assert.match(self.told, /nothing was done/);
});

test("over a confirmation, ⌘K offers none of its keys", () => {
  const { p } = palette("confirm", confirm, { strict: false }, { overlay: "o1", action: "delete" });
  assert.deepEqual(p.here.rows, []);
  assert.ok(!picker.shown(p).some((e) => e.go?.do === "key"));
});

test("a view open in two tabs: the copy that answers is the one that acts", () => {
  const hidden = { handle: { focus() {} } };
  frame.init(hidden, "resources", resources, fakeCx()); open.push(hidden);
  const { p, pick, mail } = palette("resources", resources, table({}));
  assert.equal(p.page.name, "resources");
  assert.notEqual(p.page, hidden.copy);
  pick("Restart"); mail();
  assert.equal(host.overlays[0].props.action, "restart");
});

test("Logs: its keys are offered, two letters pressed one after the other; none while a field has the keyboard", () => {
  assert.deepEqual(logs.keys({ mode: "find" }), []);
  const got = [], view = { own: true, keys: logs.keys, onKey: (_s, e) => got.push(e.keystroke) };
  const { pick, mail } = palette("logs", view, {}, { overlay: "o1" });
  pick("Fold or unfold traces and repeats"); mail();
  assert.deepEqual(got, ["z", "z"]);
});

test("a click runs an entry: a Security tab, a cluster, a namespace; a window under it is asked to close", () => {
  const { p, cx } = palette("security", security, { section: "hygiene", data: null, policy: {}, scans: {}, input: INPUT });
  const press = (text) => { picker.typed(p, text, cx); click(picker.render(p, cx), "pk-0", cx); };
  press("security: images");
  assert.equal(shared("kommand.security").tab, "images");
  const s = { askedAt: null, of: null, input: INPUT };
  assert.equal(security.take(s), true);
  assert.deepEqual([s.section, s.of], ["images", null], "the tab, of no object");
  p.lists.ctx = picker.entriesOf("ctx", [{ label: "staging", value: "staging", hint: "", words: "staging" }]);
  press("@team-b");
  assert.equal(shared("kommand.ns"), "team-b", "typed, though not listed");
  press("#stag");
  assert.equal(shared("kommand.ctx"), "staging");
  press("switch namespace");
  assert.equal(p.filter, "@", "the same field, narrowed");
});

test("objects: asked for once the typing rests, across namespaces, by name only; opening one filters its table", async () => {
  const { p, cx } = palette("resources", resources, table({}));
  const asked = [];
  globalThis.fetch = async (url) => { asked.push(new URL(url).searchParams); return { ok: true, status: 200, text: async () => JSON.stringify({ rows: [{ uid: "9", name: "checkout-1", namespace: "shop" }, { uid: "8", name: "other", namespace: "checkout" }] }) }; };
  for (const text of ["ch", "che", "chec"]) picker.typed(p, text, cx);
  assert.equal(asked.length, 0);
  for (const f of cx.later.splice(0)) f(cx);
  await new Promise((r) => setTimeout(r, 5));
  assert.equal(asked.length, 4, "the last text only, one request a kind");
  assert.ok(asked.every((q) => q.get("filter") === "chec" && !q.get("ns")));
  const found = picker.shown(p).filter((e) => e.group === "objects");
  assert.deepEqual([...new Set(found.map((e) => e.label))], ["checkout-1"]);
  picker.choose(p, found[0], cx);
  assert.equal(shared("kommand.find").name, "checkout-1");
});

test("rows that arrive above the chosen one leave it chosen", () => {
  const { p, cx } = palette("resources", resources, table({}));
  picker.typed(p, "de", cx);
  picker.render(p, cx);
  picker.onKey(p, { key: "down", keystroke: "down" }, cx);
  picker.render(p, cx);
  const was = picker.shown(p)[p.at].label;
  p.fixed = [{ id: "x", group: "actions", label: "De", icon: "key", go: { do: "run" } }, ...p.fixed];
  picker.render(p, cx);
  assert.equal(picker.shown(p)[p.at].label, was);
  assert.ok(find(picker.render(p, cx), `pk-${p.at}`));
});

// ---- sentences ----------------------------------------------------------------------------------
/** ⌘K over the Deployments of orbstack, kommandd answering `tables`; what it was asked, by method and path. */
function speaking(policy = {}, tables = { "apps/v1/deployments": [["shop", "web"], ["shop", "api"]] }) {
  const all = palette("resources", resources, table(policy)), asked = [], { p, cx } = all;
  const top = { handle: { focus() {} } };
  frame.init(top, "bar", {}, cx); open.push(top);
  sentence.forget();
  p.clusters = [{ context: "orbstack", policy }, { context: "live", policy: { prod: true } }];
  globalThis.fetch = async (url, init) => {
    const u = new URL(url), res = u.searchParams.get("res");
    asked.push([init?.method ?? "GET", u.pathname, u.searchParams.get("ctx")]);
    const rows = (tables[res] ?? []).map(([namespace, name], i) => ({ uid: `${i}`, name, namespace, cells: [name, "2/2"] }));
    const data = u.pathname === "/v1/table" ? { columns: [{ name: "Name" }, { name: "Ready" }], rows, total: rows.length, complete: true } : u.pathname === "/v1/clusters" ? p.clusters : null;
    return { ok: Boolean(data), status: data ? 200 : 404, text: async () => JSON.stringify(data ?? { message: "no" }) };
  };
  /** Types, then lets every timer and answer come. */
  const type = async (text) => { picker.typed(p, text, cx); p.input.v = text; for (let n = 0; n < 4; n++) { for (const f of (cx.later ?? []).splice(0)) f(cx); await new Promise((r) => setTimeout(r, 3)); } picker.render(p, cx); };
  const says = () => textOf(picker.render(p, cx));
  return { ...all, asked, type, says, bar: () => frame.receive(top, cx) };
}

test("a sentence opens the confirmation of its key, prefilled, on that exact object and cluster; nothing is sent", async () => {
  const { p, cx, asked, type, says, bar } = speaking();
  await type("scale api 3 on live");
  assert.match(says(), /live · prod/);
  assert.match(says(), /--replicas=3/);
  picker.enter(p, cx);
  assert.equal(shared("kommand.ctx"), "orbstack", "not before the bar runs it");
  bar();
  const o = host.overlays[0].props;
  assert.deepEqual([o.view, o.action, o.ctx, o.ns, o.name, o.value, o.strict, o.prod], ["confirm", "scale", "live", "shop", "api", 3, true, true]);
  assert.equal(shared("kommand.ctx"), "live", "switched in sight");
  assert.ok(asked.every(([m, , c]) => m === "GET" && (c === null || c === "live")), JSON.stringify(asked));
});

test("read-only, incomplete, ambiguous: ↵ opens nothing and says why; Tab completes", async () => {
  const locked = speaking({ mode: "read-only" });
  await locked.type("restart web");
  picker.enter(locked.p, locked.cx);
  assert.deepEqual([host.closed, host.overlays, locked.p.note], [[], [], "Read-only on orbstack"]);
  assert.match(locked.says(), /Read-only on orbstack/);
  const { p, cx, type, says } = speaking({}, { "apps/v1/deployments": [["shop", "web"], ["blog", "web"], ["shop", "api"]] });
  await type("restart web");
  picker.enter(p, cx);
  assert.match(p.note, /2 objects are called web/);
  assert.deepEqual(host.overlays, []);
  picker.onKey(p, { key: "down", keystroke: "down" }, cx);
  picker.complete(p, cx);
  assert.equal(p.filter, "restart web in shop");
  await type("image api ");
  picker.enter(p, cx);
  assert.match(says(), /Missing: .*image:tag/);
  assert.deepEqual(host.overlays, []);
});

test("an act that can't be opened says so in place, and a second ↵ runs nothing twice", async () => {
  const { p, cx, type } = speaking();
  await type("image api nginx:1");
  picker.enter(p, cx);
  assert.equal(p.running, true);
  picker.enter(p, cx);
  await new Promise((r) => setTimeout(r, 5));
  assert.equal(p.running, false);
  assert.ok(p.note && host.closed.length === 0);
});

test("? lists every command; a verb chosen fills the field; what deletes isn't chosen from the start of its name", async () => {
  const { p, cx, type, says } = speaking();
  await type("?");
  for (const s of ["Incident", "Rollout", "Nodes", "Helm"]) assert.match(says(), new RegExp(s));
  await type("del");
  assert.ok(!picker.shown(p)[p.at]?.danger);
  await type("cordo");
  picker.enter(p, cx);
  assert.equal(p.filter, "cordon ");
});

test("every letter is text in ⌘K: q, ? and : close and open nothing; Esc closes", () => {
  const { p, cx } = palette("resources", resources, table({}));
  p.copy = { name: "picker", view: picker, over: true, mail: [] };
  for (const k of ["q", "?", ":", "j", "g"]) frame.onKey(p, picker, { key: k, keystroke: k, modifiers: {} }, cx);
  assert.deepEqual([host.closed, host.overlays, host.runs.filter(([name]) => name !== "kommand.mail")], [[], [], []]);
  frame.onKey(p, picker, { key: "escape", keystroke: "escape", modifiers: {} }, cx);
  assert.deepEqual(host.closed, ["k"]);
});

test("ending a terminal is never offered first nor kept among the recent ones", () => {
  const end = FIXED.find((e) => e.action === "kommand.end");
  assert.deepEqual([firstOf([end], "kill"), remember([], end)], [-1, []]);
});

test("an alias of kommandd.toml is found by its name", async () => {
  const { aliasEntries } = await import("../logic/commands.js");
  const [e] = aliasEntries([{ name: "broken", res: "v1/pods", ns: "shop", filter: "", faults: true, key: "alt-b" }]);
  assert.deepEqual([e.exact, e.hint, e.cap, e.go.do], [["broken"], "pods · shop · only faults", "⌥B", "alias"]);
});
