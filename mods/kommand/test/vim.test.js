// Vim's keys and the way out, the same in every view: logic/vim.js, views/frame.js, views/reader.js.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { readKey, waiting, moveTo, scrollTo, matchesOf, G_MS } from "../logic/vim.js";
import { columnsToShow, columnsLeft } from "../logic/table.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, textOf, click, div, frame, reader, views;
before(async () => {
  ({ host, resetHost, setShared, textOf, click, div } = await import("./stub-host.js"));
  frame = await import("../views/frame.js");
  reader = await import("../views/reader.js");
  views = Object.fromEntries(await Promise.all(["apps", "confirm", "detail", "drain", "edit", "forwards", "metrics", "picker", "resources", "triage"]
    .map(async (n) => [n, await import(`../views/${n}.js`)])));
});
let open = [];
beforeEach(() => {
  for (const s of open.splice(0)) frame.close(s);
  resetHost();
  setShared("kommand.ctx", "orbstack");
  globalThis.fetch = async () => ({ ok: true, status: 200, text: async () => "{}" });
});

const press = (k) => {
  const [mod, name] = /^ctrl-/.test(k) ? ["ctrl", k.slice(5)] : ["", k], up = name.length === 1 && name !== name.toLowerCase();
  return { key: name.toLowerCase(), keystroke: mod ? k : up ? `shift-${name.toLowerCase()}` : name, key_char: mod || name.length > 1 ? null : name, modifiers: { control: Boolean(mod), shift: up } };
};
const fakeCx = () => ({ afters: [], notify() {}, stop_propagation() {}, spawn() {}, bind_keys() {}, timer: { every() {}, after(_ms, f) { this.last = f; } } });
/** A copy of the mod showing `view`; over the page when `props.overlay`. */
function copy(name, view, props = {}, self = {}) {
  host.props = () => ({ view: name, ...props });
  const cx = fakeCx();
  Object.assign(self, { handle: { focus() {} } });
  frame.init(self, name, view, cx);
  self.area = { y: 0, offset() { return { y: this.y }; }, viewport_size: () => ({ height: 100 }), content_size: () => ({ height: 1000 }), scroll_to_item(i) { this.to = i; }, release() {} };
  open.push(self);
  return { self, cx, type: (...ks) => ks.forEach((k) => frame.onKey(self, view, press(k), cx)) };
}
/** A view that writes down what reaches it. */
const spy = (extra = {}) => { const got = []; return { got, onKey: (_s, e) => { got.push(e.key); return e.key !== "escape"; }, ...extra }; };

test("g waits for its second key, and any other key forgets it", () => {
  const s = {};
  assert.equal(readKey(s, press("g"), false, 0), null);
  assert.ok(waiting(s, G_MS - 1) && !waiting(s, G_MS));
  assert.equal(readKey(s, press("g"), false, 500), "home");
  assert.equal(readKey(s, press("g"), false, 600), null);
  assert.equal(readKey(s, press("d"), false, 700), "gd", "to the cause, not describe");
  readKey(s, press("g"), false, 800);
  assert.equal(readKey(s, press("e"), false, 900), "e");
  assert.equal(readKey(s, press("d"), false, 950), "d", "the g was forgotten");
  readKey(s, press("g"), false, 1000);
  assert.equal(readKey(s, press("d"), false, 1000 + G_MS), "d", "too late");
  assert.equal(readKey(s, press("G")), "end", "G is no sort");
});

test("go reaches the view, and ctrl-d deletes in a plan though the text before it is only read", () => {
  const v = spy();
  copy("a", v).type("g", "o", "g", "u");
  assert.deepEqual(v.got, ["go", "gu"]);
  const plan = spy({ reading: (s) => s.step !== "plan" }), c = copy("b", plan, { overlay: "o1" });
  c.type("ctrl-d"); c.self.step = "plan"; c.type("ctrl-d");
  assert.deepEqual(plan.got.slice(-2), ["halfdown", "d"]);
});

test("ctrl-d never reaches a view that is only read, and stays delete in a table", () => {
  const read = spy({ reading: true }), list = spy();
  copy("a", read, { overlay: "o1" }).type("ctrl-d", "ctrl-u");
  copy("b", list).type("ctrl-d");
  assert.deepEqual([read.got, list.got], [["halfdown", "halfup"], ["d"]]);
  for (const n of ["detail", "metrics", "edit"]) assert.equal(views[n].reading, true, n);
  assert.ok(!views.resources.reading && !views.apps.reading);
});

test("in a field letters stay text; Esc leaves the field, then the window", () => {
  const v = spy(), { self, type } = copy("a", v, { overlay: "o1" });
  let blurred = 0;
  self.typing = { blur() { blurred++; } };
  type("j", "q", "g", ":", "?");
  assert.deepEqual([v.got, host.closed, host.overlays, host.runs], [["j", "q", "g", ":", "?"], [], [], []]);
  type("escape");
  assert.deepEqual([blurred, self.typing, host.closed], [1, null, []]);
  type("escape");
  assert.deepEqual(host.closed, ["o1"]);
});

test("q, Esc and ✕ go one level back, else close; a page says there is nothing to close", () => {
  let inside = true;
  const v = { onKey: (_s, e) => (e.key === "escape" && inside ? !(inside = false) : false) };
  const { self, cx, type } = copy("a", v, { overlay: "o1" });
  type("q");
  assert.deepEqual([inside, host.closed], [false, []]);
  click(frame.around(self, v, div), "k-close", cx);
  assert.deepEqual(host.closed, ["o1"]);
  const page = copy("triage", spy());
  page.type("q");
  assert.equal(page.self.told, "Nothing to close here");
  assert.equal(host.closed.length, 1);
});

test("what the palette sends is run by the copy it is for, with its own props", () => {
  const v = spy({ quit: () => { seen.push(host.props().overlay); return true; } }), seen = [];
  const { self, cx } = copy("edit", v, { overlay: "o1" });
  host.props = () => ({ view: "picker", overlay: "o2" }); // the palette runs now
  frame.send(frame.under(), "q");
  assert.deepEqual(seen, [], "not here: its props are the palette's");
  assert.deepEqual(host.runs.map(([n]) => n), ["kommand.mail"]);
  host.props = () => ({ view: "edit", overlay: "o1" });
  frame.receive(self, cx);
  frame.receive(self, cx);
  assert.deepEqual(seen, ["o1"], "once");
});

test("the palette offers :q, :q! and, where something is saved, :w; a resource picked over a window asks it to close", () => {
  const { self } = copy("edit", { save() {}, onKey() {} }, { overlay: "o1" });
  const labels = (filter) => views.picker.shown({ kind: "res", items: [], filter }).map((i) => i.label);
  assert.deepEqual([labels("q"), labels("q!"), labels("w"), labels("x")], [[":q"], [":q!"], [":w"], []]);
  views.picker.choose({ kind: "res" }, { value: { id: "v1/pods", kind: "Pod", namespaced: true } });
  assert.deepEqual(self.copy.mail, ["q"]);
  frame.close(open.pop());
  host.focused = () => null;
  assert.deepEqual(labels("w"), [], "nothing under it");
  copy("detail", spy(), { overlay: "o1" });
  assert.deepEqual([labels("w"), labels("q")], [[], [":q"]], "nothing to save there");
});

test("the editor: :q refuses an edit and says how out, :q! drops it, :w checks", async () => {
  const e = views.edit, { self, cx } = copy("edit", e, { overlay: "o1", res: "apps/v1/deployments", kind: "Deployment", name: "web" }, { step: "edit", base: "a", editor: { value: () => "b", focus() {} } });
  frame.command(self, "q", cx);
  assert.match(self.note, /:w.*:q!/);
  assert.deepEqual(host.closed, []);
  const calls = [];
  globalThis.fetch = async (_u, i) => { calls.push(JSON.parse(i.body)); return { ok: true, status: 200, text: async () => "{}" }; };
  cx.spawn = (f) => f(cx);
  frame.command(self, "w", cx);
  await new Promise((r) => setTimeout(r, 5));
  assert.deepEqual(calls.map((c) => c.dry_run), [true], "a dry run, never a change");
  self.step = "edit"; self.busy = null;
  frame.command(self, "q!", cx);
  assert.deepEqual(host.closed, ["o1"]);
});

test("? opens the keys of the view, and what moves", () => {
  const { type } = copy("a", spy({ reading: true, keys: () => [{ glyph: "x", label: "do", why: "no" }] }), { overlay: "o1" });
  type("?");
  const { view, groups } = host.overlays[0].props;
  assert.equal(view, "help");
  assert.deepEqual(groups[0], ["Here", [["x", "do", "no"]]]);
  assert.ok(groups.find(([t]) => t === "Move")[1].some(([k]) => k.includes("ctrl-d")));
});

test("moves stay in the list; a scrolled text stops at its end", () => {
  assert.deepEqual(["down", "up", "end", "home", "pagedown", "l"].map((k) => moveTo(k, 3, 5, 15)), [4, 2, 4, 0, 4, undefined]);
  assert.deepEqual(["end", "halfdown", "up", "x"].map((k) => scrollTo(k, 0, 100, 1000)), [900, 50, 0, undefined]);
  const { self, cx } = copy("a", spy());
  assert.equal(frame.scrollKey(self, "end", cx), true);
  assert.deepEqual([self.areaTo.y, self.area.to], [900, 0], "child 0, put there");
});

test("search: matches, n and N turn round, a capital counts", () => {
  assert.deepEqual(matchesOf("Pod pod", "pod"), [[0, 3], [4, 7]]);
  assert.deepEqual(matchesOf("Pod pod", "Pod"), [[0, 3]]);
  const ed = { sel: 0, value: () => "a\nerr 1\nb\nerr 2", selected_range() { return { start: this.sel, end: this.end }; }, set_selected_range({ start, end }) { this.sel = start; this.end = end; } };
  const self = {};
  reader.init(self, () => ed);
  const go = (k) => reader.onKey(self, { key: k, keystroke: k, modifiers: {} });
  assert.equal(go("n"), false, "n is the view's until something is searched");
  reader.hunt(self, "err");
  assert.equal(self.reader.at, 1);
  go("n"); assert.equal(self.reader.at, 3);
  go("n"); assert.equal(self.reader.at, 1);
  go("shift-n"); assert.equal(self.reader.at, 3);
  assert.match(textOf(reader.render(self, {}, ed)), /2 \/ 2: err 2/);
  const copied = [], cx = { write_to_clipboard: (s) => copied.push(s) }, key = (k) => reader.onKey(self, { key: k, keystroke: k, modifiers: {} }, cx);
  const all = ed.value().split("\n");
  key("c"); assert.equal(copied.at(-1), all[3]);
  key("shift-v"); go("up"); key("c"); assert.equal(copied.at(-1), all.slice(2, 4).join("\n"));
  go("down"); ed.focus = () => {}; reader.type(self);
  assert.equal(ed.selected_range().start, ed.selected_range().end, "a selected line would be replaced by the first key");
  assert.equal(self.typing, ed); self.typing = null;
  go("home"); assert.equal(self.reader.at, 0);
  go("end"); assert.equal(self.reader.at, 3);
});

test("columns without room are reached one by one, the name staying", () => {
  const cols = ["Name", "Status", "Age", "A", "B", "C", "D"].map((name) => ({ name, type: "string", priority: 0 }));
  const all = columnsToShow(cols, 400, false), next = columnsToShow(cols, 400, false, 1);
  assert.ok(all.length < cols.length);
  assert.ok(columnsLeft(cols, false, 0, all) > 0);
  assert.deepEqual([all[0].name, all[1].name, next[0].name, next[1].name], ["Name", "Status", "Name", "Age"]);
});

test("every window leaves the ✕ its room, and no view listens to keys by itself", async () => {
  const { readdirSync, readFileSync } = await import("node:fs");
  const dir = new URL("../views/", import.meta.url);
  for (const f of readdirSync(dir).filter((x) => x.endsWith(".js") && !["frame.js", "logs.js"].includes(x)))
    assert.doesNotMatch(readFileSync(new URL(f, dir), "utf8"), /\.on_key_down\(/, f);
});

test("Logs alone has a keyboard of its own", async () => {
  const { readdirSync } = await import("node:fs"), own = [], el = {};
  for (const f of readdirSync(new URL("../views/", import.meta.url)).filter((x) => x.endsWith(".js"))) if ((await import(`../views/${f}`)).own) own.push(f);
  assert.deepEqual(own, ["logs.js", "logtabs.js"], "the dialog and its tabs");
  assert.equal(frame.around({ copy: { over: true } }, await import("../views/logs.js"), el), el);
});

test("Triage's selected line is itself asked into view, not a row above it", () => {
  const asked = [], inc = (i) => ({ id: `i${i}`, rule: "crash", severity: "critical", title: `t${i}`, cause: `c${i}`, since: null, subject: { kind: "Job", res: "batch/v1/jobs", namespace: "a", name: `n${i}` }, pods: [], chain: [] });
  const { self, type } = copy("triage", views.triage, {}, { data: { error: null, ctx: "orbstack", incidents: Array.from({ length: 12 }, (_, i) => inc(i)) }, at: 0, key: JSON.stringify(["orbstack", ""]) });
  self.vscroll = { offset: () => ({ y: 0 }), viewport_size: () => ({ height: 411 }), scroll_to_item: (i) => asked.push(i) };
  type("G", "g", "g");
  assert.deepEqual(asked, [11, 0]);
});

test("Helm and Security: the row chosen is asked into view, an object by its own line", async () => {
  const helm = await import("../views/helm.js"), security = await import("../views/security.js");
  const asked = [], scroll = (name) => ({ scroll_to_item: (i) => asked.push([name, i]), release() {} });
  const press = (view, self, k) => view.onKey(self, { key: k, keystroke: k, modifiers: {} }, fakeCx());
  const h = { data: { releases: ["a", "b", "c"].map((name) => ({ name, namespace: "n", revision: 1, status: "deployed", chart: "x-1" })) }, scroll: scroll("releases"), revScroll: scroll("revisions") };
  assert.equal(press(helm, h, "end"), true);
  assert.equal(press(helm, h, "escape"), false, "nothing to go back from: the frame says so");
  const where = ["p", "q", "r"].map((name) => ({ kind: "Pod", res: "v1/pods", namespace: "n", name }));
  const s = { section: "hygiene", sel: null, inside: false, objAt: 0, scroll: scroll("items"), objScroll: scroll("objects"),
    data: { apps: ["a", "b"].map((id) => ({ id, name: id, counts: [1, 0, 0], points: [{ title: "t", fix: "f", risk: "high", where: where.slice(0, 1) }, { title: "u", fix: "g", risk: "high", where: where.slice(1) }] })) } };
  press(security, s, "end");
  security.render(s);
  press(security, s, "right"); press(security, s, "end");
  assert.equal(press(security, s, "escape"), true, "back to the list");
  // lines 0 1, object 2, space 3; lines 4 5, objects 6 7
  assert.deepEqual(asked, [["releases", 2], ["items", 1], ["objects", 0], ["objects", 7]]);
});

test("the newer views: read-only ones say so, headers leave the ✕ its room, lists follow, a new text takes the keys back", async () => {
  const { readFileSync } = await import("node:fs"), load = (n) => import(`../views/${n}.js`);
  const [upgrade, text, seal, security, history, custom] = await Promise.all(["upgrade", "text", "seal", "security", "history", "custom"].map(load));
  for (const v of [upgrade, text, seal]) assert.equal(v.reading, true, "ctrl-d is half a page");
  for (const f of ["upgrade", "text", "seal", "edit", "detail"]) assert.match(readFileSync(new URL(`../views/${f}.js`, import.meta.url), "utf8"), /\.pr\(48\)/, f);
  let shownQuestion = "get sec";
  security.leftField({ question: "create pods/exec", input: { set_value: (v) => { shownQuestion = v; } } });
  assert.equal(shownQuestion, "create pods/exec", "the question answered");
  let back = 0; const input = { set_value() {}, blur() {} };
  const s = { typing: input, reader: { input }, handle: { focus: () => back++ } };
  reader.forget(s);
  assert.deepEqual([s.typing, back], [null, 1]);
  let to = null; const scroll = { scroll_to_item: (i) => { to = i; }, release() {} };
  const h = { drift: { items: [{}, {}, {}], error: null }, driftAt: 0, driftScroll: scroll };
  history.onKey(h, { key: "end", keystroke: "end", modifiers: {} }, fakeCx());
  // reconcile() drops a list of another place first: set it again, now that the place is known
  h.drift = { items: [{}, {}, {}], error: null }; h.driftAt = 0;
  history.onKey(h, { key: "end", keystroke: "end", modifiers: {} }, fakeCx());
  assert.deepEqual([h.driftAt, to], [2, 3], "after its title");
  assert.ok(custom.keys().length);
});

test("? in the help opens no second one", async () => {
  const help = await import("../views/help.js");
  const { type } = copy("help", help, { overlay: "o9" });
  const n = host.overlays.length;
  type("?");
  assert.equal(host.overlays.length, n);
});

test("g and ctrl-w: pages and panels; what ctrl-w doesn't know is dropped, never an action on the object", () => {
  const s = {}, two = (a, b) => (readKey(s, press(a), false, 0), readKey(s, press(b), false, 1));
  assert.deepEqual([["g", "l"], ["g", "T"], ["g", "f"], ["ctrl-w", "h"], ["ctrl-w", "ctrl-w"], ["ctrl-w", ">"], ["ctrl-w", "d"], ["g", "escape"]].map(([a, b]) => two(a, b)),
    ["go:logs", "go:prev", "links", "win:left", "win:next", "size:alt-right", "", ""]);
  const list = spy();
  host.spaces = () => [{ id: "s", active: true, tabs: [{ id: "t1", name: "Triage" }, { id: "t2", name: "Logs" }] }];
  host.focused = () => ({ space: "s", tab: "t1", pane: "p1" });
  const page = copy("triage", list);
  page.type("ctrl-w", "h", "g", "l", "ctrl-w", "d");
  assert.deepEqual(host.runs, [["pane.go", { direction: "left" }], ["tab.select", { id: "t2" }]]);
  assert.deepEqual(list.got, []);
  host.runs = []; host.focused = () => ({ space: "s", tab: "t2", pane: "p2" });
  page.type("g", "b");
  assert.deepEqual(host.runs, [["tab.select", { id: "t1" }]], "the page before");
  host.runs = [];
  copy("detail", spy(), { overlay: "o1" }).type("g", "l", "ctrl-w", "h");
  assert.deepEqual(host.runs, [], "nothing moves behind a window");
});

test("gf: a letter on each thing only a click reaches; it does what the click does, once", async () => {
  const links = await import("../views/links.js"), did = [], view = spy(), { self, type } = copy("a", view);
  const draw = () => links.draw(self, () => div().children(["x", "y"].map((n) => links.link(div().id(n), () => did.push(n)))));
  type("g", "f", "b"); // nothing drawn: no letters, and b stays the view's key
  assert.deepEqual(view.got, ["b"]);
  click(draw(), "x", {});
  type("g", "f");
  assert.equal(textOf(draw()).replace(/\s+/g, ""), "ab");
  type("b", "b");
  assert.deepEqual([did, view.got], [["x", "y"], ["b", "b"]]);
  type("g", "f", "escape", "a");
  assert.deepEqual([did, view.got], [["x", "y"], ["b", "b", "a"]], "Esc takes the letters away, no more");
});

test("gh: what the selection cuts, in full", () => {
  copy("a", spy({ about: () => ["a very long name", null] })).type("g", "h");
  assert.deepEqual(host.overlays[0].props.groups, [[null, ["a very long name"]]]);
});

test("a prefix typed before ⌘K never captures the key chosen there", async () => {
  const links = await import("../views/links.js"), did = [];
  for (const before of [["g"], ["g", "f"]]) {
    const view = spy({ keys: () => [] }), { self, cx, type } = copy("a", view);
    links.draw(self, () => links.link(div(), () => did.push("link")));
    type(...before);
    frame.send(self.copy, { key: "a", on: frame.here(self).on }); frame.receive(self, cx);
    assert.deepEqual([view.got, did], [["a"], []], before.join(" "));
  }
});
