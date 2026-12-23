import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { gaps, inGap, whenText, byText, sumMarks, join, atCursor, driftText, timeText, comparedText, recordText, kindsText } from "../logic/history.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, api, view, bar, edit, editors;
before(async () => {
  ({ host, resetHost, setShared, shared, editors } = await import("./stub-host.js"));
  api = await import("../api.js"); view = await import("../views/history.js"); bar = await import("../views/bar.js"); edit = await import("../views/edit.js");
});

const T = 1_800_000_000;
const noon = new Date(2026, 11, 22, 12, 0).getTime(), s = (h, m = 0, day = 22) => new Date(2026, 11, day, h, m).getTime() / 1000;

test("gaps: before, between and after what was recorded; the clock's minute is not one", () => {
  assert.deepEqual(gaps([[200, 500], [530, 900]], 0, 1000), [[0, 200]]);
  assert.deepEqual(gaps([[0, 100], [400, 500]], 0, 1000), [[100, 400], [500, 1000]]);
  assert.deepEqual(gaps([], 0, 1000), [[0, 1000]]);
  assert.deepEqual(gaps([[0, 900], [100, 200]], 0, 1000), [], "a range inside another");
  assert.equal(inGap([[200, 500]], 0, 1000, 100), true);
  assert.equal(inGap([[200, 1000]], 0, 1000, 300), false);
});

test("words: when, by whom, what differs from git", () => {
  assert.equal(timeText(s(9, 5), noon), "09:05");
  assert.equal(whenText({ at: s(8, 30), after: s(22, 10, 21) }, noon), "between 21/12 22:10 and 08:30");
  assert.equal(byText({ actor: "kubectl-edit", by: "person" }), "by hand (kubectl-edit)");
  assert.equal(byText({ actor: "kommandd", by: "person" }), "by hand (Kommand)");
  assert.equal(byText({ actor: "argocd-controller", by: "argo" }), "Argo CD");
  assert.equal(byText({ actor: "admin (Argo CD)", by: "argo" }), "admin (Argo CD)");
  assert.equal(byText({ actor: null, what: "deleted" }), "unknown author");
  assert.equal(byText({ actor: null, what: "event" }), "");
  assert.equal(byText({ actor: null, what: "created" }), "unknown author");
  assert.match(driftText({ not_compared: true }), /^not compared/);
  assert.equal(driftText({ out_of_sync: true }), "different from the repository, says Argo CD");
  assert.equal(driftText({ manual: { by: "kubectl-patch", at: s(9), fields: ["spec.replicas"] } }, noon), "changed by hand (kubectl-patch) 09:00: spec.replicas");
});

test("a comparison claims only what was recorded", () => {
  const d = { since: s(9), to: s(10), sure_from: true, sure_to: true };
  assert.match(comparedText(d, noon).note, /^Compared: the changes recorded from 09:00 to 10:00\. Failures/);
  assert.match(comparedText({ ...d, sure_from: false }, noon).note, /only certain from 09:00/);
  assert.match(comparedText({ ...d, sure_to: false }, noon).note, /may be missing/);
  for (const x of [d, { ...d, sure_from: false }]) assert.doesNotMatch(comparedText(x, noon).none, /as before/);
  const cut = comparedText({ ...d, sure_from: false, cut: true }, noon);
  assert.match(cut.note, /^Too many changes .* after 09:00/);
  assert.match(cut.none, /part compared/);
  assert.deepEqual(comparedText({ since: null, to: 1 }).none, "", "nothing compared: no 'no difference'");
});

test("the view says that recording goes on without a window, how to stop it, and which kinds it leaves out", () => {
  const t = recordText({ record: "always", days: 14 });
  assert.match(t, /even with no window open/);
  assert.match(t, /while-open.*kommandd\.toml/);
  assert.match(kindsText(["Pod", "Secret"]), /Pod \(restarts\), Secret\. The others are not/);
});

test("keys: none of this view's means something else elsewhere", async () => {
  const { actionFor, labelOf } = await import("../logic/keys.js");
  const taken = new Set("ctrl-g l p s y d e h c u f v w x r n b t o m g / [ ] j k G q ? a ctrl-f ctrl-b".split(" "));
  view.init({}, fakeCx());
  for (const st of [{ drift: null, mark: null }, { drift: {}, mark: null }, { drift: null, mark: 1 }]) {
    for (const [glyph] of view.hints({ ...st })) for (const k of glyph.split(" ")) {
      assert.ok(!taken.has(k), k);
      if (k === "=") assert.equal(labelOf(k), "diff"); // the same idea: what differs
      else if (k !== "↵") assert.equal(actionFor(k), null, k);
    }
  }
});

test("lanes and cursor: marks add up, pages join, the cursor keeps its time in another lane", () => {
  assert.deepEqual(sumMarks([{ marks: [[1, 2, "sync"], [5, 1, "change"]] }, { marks: [[1, 1, "warn"]] }]), [[1, 3, "warn"], [5, 1, "change"]]);
  const l = [{ id: "c", at: 30 }, { id: "b", at: 20 }, { id: "a", at: 10 }];
  assert.deepEqual(join(l.slice(0, 2), l.slice(1)).map((e) => e.id), ["c", "b", "a"]);
  assert.equal(atCursor(l, "a", 30).id, "a");
  assert.equal(atCursor(l, "gone", 25).id, "b");
  assert.equal(atCursor(l, null, 5).id, "a", "nothing that old: the oldest");
  assert.equal(atCursor(l, null, null).id, "c");
  assert.equal(atCursor([], null, 5), null);
});

// ---- the view ----------------------------------------------------------------------------------

const E = (id, at, o = {}) => ({ id, at, after: null, what: "changed", kind: "Deployment", res: "apps/v1/deployments", ns: "shop", name: "web", app: "ns:shop", actor: "kubectl-edit", by: "person", tone: "person", summary: "replicas 1 → 2", n: 1, rebuilt: false, ...o });
const ENTRIES = [E("c3", T - 60), E("c2", T - 600, { kind: "Secret", res: "v1/secrets", name: "db", summary: "key changed: url" }), E("c1", T - 6000, { app: "ns:blog", ns: "blog", after: T - 9000 })];
const DATA = { rev: 7, from: T - 86400, to: T, buckets: 120, ranges: [[T - 3600, T]], record: "always", days: 14, kinds: ["Pod", "Secret"], recording: true, rebuilding: false, notes: ["Secret: access denied, not recorded"], next: null, total: 3,
  lanes: [{ id: "ns:blog", name: "blog", n: 1, marks: [[111, 1, "person"]] }, { id: "ns:shop", name: "shop", n: 2, marks: [[119, 2, "warn"]] }] };
const RW = [{ context: "orbstack", policy: { mode: "normal", confirm: "normal", prod: false } }];
let calls;
function script(clusters = RW, extra = {}) {
  calls = [];
  globalThis.fetch = async (url, init = {}) => {
    const u = new URL(url), q = Object.fromEntries(u.searchParams);
    calls.push({ path: u.pathname, q, body: init.body && JSON.parse(init.body) });
    const body = { "/v1/clusters": clusters, "/v1/history": { ...DATA, entries: q.cursor ? [E("c0", T - 7000)] : ENTRIES.filter((e) => !q.app || e.app === q.app), ...(q.cursor ? { next: null } : extra) },
      "/v1/history/change": { id: q.id, diff: "--- before\n+++ after\n@@ -1 +1 @@\n-  replicas: 1\n+  replicas: 2\n", commits: [], restorable: q.id !== "c2", why: q.id === "c2" ? "A Secret can't be put back" : null },
      "/v1/history/compare": { from: 0, to: 1, objects: [{ kind: "Deployment", ns: "shop", name: "web", summary: "replicas 1 → 3", diff: "@@ -1 +1 @@\n-a\n+b\n" }], more: 0, since: 0, sure_from: true, sure_to: true },
      "/v1/history/drift": { items: [{ app: "argo:argocd/shop", app_name: "shop", kind: "Deployment", res: "apps/v1/deployments", ns: "shop", name: "web", out_of_sync: true }], argo: true },
      "/v1/history/restore": { yaml: "replicas: 1\n", base: "replicas: 2\n", warning: "Replicas left at 7" },
      "/v1/actions/apply": { diff: "@@ -1 +1 @@\n-replicas: 2\n+replicas: 1\n", changed: true, warning: "Argo will undo this change" } }[u.pathname];
    return { ok: true, status: 200, text: async () => JSON.stringify(body) };
  };
}
function fakeCx() {
  const cx = { tasks: [], notify() {}, stop_propagation() {}, bind_keys() {}, spawn(f) { cx.tasks.push(f(cx)); }, timer: { every() {}, after(ms, f) { if (ms > 0 && ms < 1000) f(cx); } } };
  cx.settle = async () => { while (cx.tasks.length) await Promise.all(cx.tasks.splice(0)); };
  return cx;
}
const key = (k) => ({ key: k, keystroke: k, key_char: k.length === 1 ? k : undefined, modifiers: {} });
beforeEach(() => {
  resetHost(); api.forgetToken(); api.clearCache();
  setShared("kommand.ctx", "orbstack"); setShared("kommand.ns", "");
  host.focused = () => ({ space: "s1", tab: "t1" });
  host.spaces = () => [{ id: "s1", active: true, tabs: [{ id: "t1", name: "Chronologie" }, { id: "t2", name: "Resources" }] }];
  host.panes = () => [{ pane: "p1", tab: "t1", mod: "kommand" }];
});
async function opened(clusters, extra) {
  script(clusters, extra);
  const cx = fakeCx(), self = { handle: { focus() {} } };
  view.init(self, cx);
  await cx.settle();
  const press = async (...ks) => { for (const k of ks) { view.onKey(self, key(k), cx); self.next = 0; view.tick(self, cx); await cx.settle(); } };
  return { self, cx, press };
}
const last = (path) => calls.filter((c) => c.path === path).at(-1)?.q;

test("view: opens on the last change with its diff; ← goes back in time, → comes forward", async () => {
  const { self, cx, press } = await opened();
  assert.equal(view.current(self).id, "c3");
  assert.equal(last("/v1/history/change").id, "c3");
  assert.doesNotThrow(() => view.render(self, cx));
  await press("left", "left");
  assert.equal(view.current(self).id, "c1");
  assert.equal(last("/v1/history/change").id, "c1");
  await press("left");
  assert.equal(view.current(self).id, "c1", "stays on the oldest");
  await press("right");
  assert.equal(view.current(self).id, "c2");
});

test("view: a change Triage shows: its application, a period that holds it, the cursor on it; once", async () => {
  const { self, cx } = await opened(), go = async () => { self.next = 0; view.tick(self, cx); await cx.settle(); };
  setShared("kommand.change", { id: "c2", at: Date.now() / 1000 - 40 * 3600, app: "ns:shop", when: Date.now() });
  await go();
  assert.deepEqual([self.lane, view.current(self).id, self.hours, last("/v1/history").app], ["ns:shop", "c2", 72, "ns:shop"]);
  assert.equal(last("/v1/history/change").id, "c2");
  self.lane = ""; await go();
  assert.equal(self.lane, "");
});

test("view: a change asked for beyond the first page is read on; one that isn't there is said, never its neighbour", async () => {
  const { self, cx } = await opened(RW, { next: "1@c1" });
  const ask = async (id) => { setShared("kommand.change", { id, at: Date.now() / 1000 - 60, app: "ns:shop", when: Date.now() + (self.goneTo ? 1 : 0) }); self.next = 0; view.tick(self, cx); await cx.settle(); };
  await ask("c0");
  assert.equal(view.current(self).id, "c0");
  self.lane = ""; await ask("gone");
  assert.equal(view.current(self), null);
  assert.match(view.whyNot(self), /No change selected/, "z acts on nothing");
  assert.doesNotThrow(() => view.render(self, cx));
  view.onKey(self, key("left"), cx);
  assert.ok(view.current(self), "a key chooses again");
});

test("view: another lane keeps the cursor's time and asks for that app without since", async () => {
  const { self, press } = await opened();
  await press("left", "left", "down", "down");
  assert.equal(self.lane, "ns:shop");
  assert.equal(calls.filter((c) => c.path === "/v1/history" && c.q.app === "ns:shop")[0].q.since, undefined);
  assert.equal(view.current(self).id, "c2", "nothing that old there: its oldest");
  await press("up");
  assert.equal(view.current(self).id, "c1");
});

test("view: = compares from the marked moment to the cursor, Esc ends it", async () => {
  const { self, cx, press } = await opened();
  await press("left", "=", "right");
  const q = last("/v1/history/compare");
  assert.deepEqual([q.from, q.to, q.app], [String(T - 600), String(T - 60), ""]);
  assert.equal(self.detail.lines[0].text, "Deployment web (shop): replicas 1 → 3");
  assert.doesNotThrow(() => view.render(self, cx));
  assert.match(view.whyNot(self), /comparison/);
  await press("escape");
  assert.equal(self.mark, null);
  assert.equal(self.detail.id, "c3");
});

test("view: z opens the editor on the state of before; refused for a Secret and on a read-only cluster", async () => {
  const { self, press } = await opened();
  await press("z");
  const p = host.overlays.at(-1).props;
  assert.deepEqual([p.view, p.restore, p.res, p.ns, p.name, p.strict], ["edit", "c3", "apps/v1/deployments", "shop", "web", false]);
  await press("left", "z");
  assert.equal(host.overlays.length, 1);
  assert.match(self.flash.text, /Secret can't be put back/);
  api.clearCache();
  const ro = await opened([{ context: "orbstack", policy: { mode: "read-only", confirm: "normal", prod: false } }]);
  await ro.press("z");
  assert.equal(host.overlays.length, 1);
  assert.match(ro.self.flash.text, /Read-only/);
});

test("edit: going back shows the cluster's diff at once and applies only on ↵, strict name asked", async () => {
  script();
  host.props = () => ({ view: "edit", ctx: "orbstack", res: "apps/v1/deployments", kind: "Deployment", ns: "shop", name: "web", restore: "c3", strict: true });
  const cx = fakeCx(), self = { handle: { focus() {} } };
  const { EditorState } = await import("./stub-host.js"), make = EditorState.new;
  EditorState.new = (o) => { editors.push(o.value); return { value: () => o.value, on() {}, focus() {}, release() {} }; };
  edit.init(self, cx); await cx.settle();
  EditorState.new = make;
  assert.equal(last("/v1/history/restore").id, "c3");
  assert.equal(self.step, "diff");
  assert.equal(self.warning, "Replicas left at 7 Argo will undo this change");
  const sent = calls.filter((c) => c.path === "/v1/actions/apply");
  assert.deepEqual(sent.map((c) => [c.body.yaml, c.body.base, c.body.dry_run]), [["replicas: 1\n", "replicas: 2\n", true]]);
  assert.equal(edit.canApply(self, host.props()), false, "the name first");
});

test("view: D lists what differs from git, ↵ opens it; - widens the period", async () => {
  const { self, cx, press } = await opened();
  await press("shift-d");
  assert.equal(self.drift.items.length, 1);
  assert.doesNotThrow(() => view.render(self, cx));
  await press("enter");
  assert.equal(shared("kommand.find").name, "web");
  await press("shift-d", "-");
  assert.equal(last("/v1/history").hours, "72");
  await press("+", "+");
  assert.equal(last("/v1/history").hours, "6");
});

test("view: the end of a page reads the next one, once", async () => {
  const { self, press } = await opened(RW, { next: "9@c1" });
  await press("left");
  assert.equal(last("/v1/history") && calls.filter((c) => c.q.cursor === "9@c1").length, 1);
  await press("left", "left");
  assert.equal(view.current(self).id, "c0");
  assert.equal(calls.filter((c) => c.q.cursor).length, 1);
});

test("view: every state draws (no context, loading, error, empty, not recording)", async () => {
  host.checking = () => true;
  const cx = fakeCx(), self = {};
  view.init(self, cx);
  assert.doesNotThrow(() => view.render(self, cx));
  view.tick(self, cx);
  self.where = JSON.stringify(["orbstack", ""]);
  for (const st of [{ error: { message: "x", raw: "y" } }, { error: null, data: { ...DATA, lanes: [], entries: [], lane: "", recording: false, record: "off" } }]) {
    Object.assign(self, st);
    assert.doesNotThrow(() => view.render(self, cx));
  }
  setShared("kommand.ctx", null);
  assert.doesNotThrow(() => view.render(self, cx));
});

test("bar: kommand.history shows the tab", () => {
  bar.command({}, "history");
  assert.deepEqual(host.runs[0], ["tab.select", { id: "t1" }]);
});

test("view: new changes push none out of the list; a page that can't be read is tried again, not called missing", async () => {
  const { self, cx } = await opened(RW);
  const ids = () => view.entriesOf(self).map((e) => e.id), first = view.entriesOf(self), last = first.at(-1);
  self.data = { ...self.data, next: `${last.at}@${last.id}` };
  self.sel = last.id; self.at = last.at;
  const fresh = [{ ...first[0], id: "c900", at: first[0].at + 5 }, ...first.slice(0, -1)];
  view.keep(self, { entries: fresh, next: "1@x" }); self.data = { ...self.data, entries: fresh, next: "1@x" };
  assert.deepEqual(ids(), ["c900", ...first.map((e) => e.id)]);
  assert.equal(view.current(self).id, last.id);
  self.want = { id: "far", pages: 0 }; self.olderNext = "1@x"; self.olderBusy = false;
  globalThis.fetch = async () => ({ ok: false, status: 502, headers: { get: () => null }, text: async () => JSON.stringify({ message: "away" }), json: async () => ({ message: "away" }) });
  view.seek(self, cx); await cx.settle();
  assert.deepEqual([self.want.missing, self.want.pages, self.want.error], [undefined, 0, "away"]);
});
