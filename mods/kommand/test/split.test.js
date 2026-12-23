// The sections of a page: their sizes, by drag and by key, and the enlarged one.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { sizeIn, nextZoom, HANDLE } from "../logic/split.js";

register("./stub-host.js", import.meta.url);
let ui, S, frame;
before(async () => { ui = await import("./stub-host.js"); S = await import("../views/split.js"); frame = await import("../views/frame.js"); });
beforeEach(() => ui.resetHost());

const cx = { notify() {}, stop_propagation() {}, timer: { after() {}, every() {} } };
const key = (k, alt = false) => ({ key: k, keystroke: alt ? `alt-${k}` : k, key_char: null, modifiers: alt ? { alt: true } : {} });
const view = { sections: () => [["detail", "Detail"], ["list", "List"]], onKey: (self, e) => { self.got = e.key; return e.key !== "escape" && e.key !== "x"; } };
const SPEC = { id: "list", axis: "x", room: 1000, at: 0.4, min: [200, 300] };
const page = () => { const self = { copy: { name: "helm", view, mail: [] }, handle: { focus() {} } }; const draw = () => { const el = S.split(self, ui.theme(), SPEC, { ids: ["list"], el: () => ui.div().child("LIST") }, { ids: ["detail"], el: () => ui.div().child("DETAIL") }); S.settle(self); return el; }; return { self, draw }; };
const px = (self) => S.sizeOf(self, SPEC);

test("a size: the usual one, the one chosen, never under the least of either side; a small room is shared", () => {
  assert.equal(sizeIn(1000, null, 0.4, [200, 300]), 400);
  assert.equal(sizeIn(1000, undefined, 250, [200, 300]), 250);
  assert.equal(sizeIn(1000, 0.05, 0.4, [200, 300]), 200);
  assert.equal(sizeIn(1000, 0.95, 0.4, [200, 300]), 1000 - HANDLE - 300);
  assert.equal(sizeIn(307, 0.9, 0.4, [200, 300]), 120);
  assert.deepEqual([nextZoom(["a", "b"], null), nextZoom(["a", "b"], "a"), nextZoom(["a", "b"], "b")], ["a", "b", null]);
});

test("a drag follows the pointer and is kept when released; a click keeps nothing; a double click gives the usual size back", () => {
  const { self, draw } = page(), press = (n) => ui.argsOf(ui.find(draw(), "split-list"), "on_mouse_down")[1]({ click_count: n }, cx);
  const move = (x, button = "left") => ui.argsOf(ui.find(draw(), "split-in-list"), "on_window_mouse_move")[0]({ pressed_button: button, local_position: { x, y: 0 }, bounds: { width: 1000, height: 500 } }, cx);
  const up = () => ui.argsOf(ui.find(draw(), "split-in-list"), "on_window_mouse_up")[1]({}, cx);
  press(1); up();
  assert.equal(ui.shared("kommand.layout"), null, "a click alone");
  press(1); move(620);
  assert.equal(px(self), 620);
  assert.equal(ui.shared("kommand.layout"), null, "not while it moves");
  up();
  assert.deepEqual(ui.shared("kommand.layout"), { "helm.list": 0.62 });
  assert.equal(ui.argsOf(ui.find(draw(), "split-in-list"), "on_window_mouse_move"), undefined, "over: the pointer moves nothing");
  press(1); move(300); move(310, null);
  assert.equal(self.drag, null, "released outside the window");
  press(2);
  assert.equal(px(self), 400);
});

test("keys: ⌥ and an arrow move the divider and are kept, ⌥⌫ resets this page only, space enlarges one after the other, Esc shows all", () => {
  const { self, draw } = page(), press = (...k) => { frame.onKey(self, view, key(...k), cx); return ui.textOf(draw()); };
  ui.setShared("kommand.layout", { "apps.list": 0.3 });
  draw();
  press("right", true); assert.equal(px(self), 440);
  press("left", true); press("left", true); assert.equal(px(self), 360);
  press("up", true); assert.match(self.told, /No height/);
  press("backspace", true); assert.equal(px(self), 400);
  assert.deepEqual(ui.shared("kommand.layout"), { "apps.list": 0.3 });
  assert.match(press("space"), /^Detail 1 of 2 .*DETAIL$/);
  press("right", true); assert.match(self.told, /Esc shows them all/);
  assert.match(press("space"), /^List 2 of 2 .*LIST$/);
  self.inside = true; press("right"); assert.equal(self.zoom, "detail", "what the key moved into is shown"); self.inside = false;
  assert.equal(press("escape"), "LIST DETAIL");
  press("space"); press("space"); assert.equal(press("space"), "LIST DETAIL");
  self.zoom = "gone"; assert.equal(ui.textOf(draw()), "LIST DETAIL", "a section no longer drawn");
});

test("a page without sections leaves these keys alone", () => {
  const plain = { onKey: view.onKey }, self = { copy: { name: "x", view: plain, mail: [] } };
  frame.onKey(self, plain, key("space"), cx);
  assert.equal(self.got, "space");
  assert.deepEqual(S.keys(self), []);
});

test("a room too small for both sides: the size chosen in a larger one stays; a damaged one is not used", () => {
  const { self, draw } = page();
  ui.setShared("kommand.layout", { "helm.list": 0.7 });
  self.rooms = { list: 400 }; draw();
  frame.onKey(self, view, key("right", true), cx);
  assert.match(self.told, /too small/);
  ui.argsOf(ui.find(draw(), "split-list"), "on_mouse_down")[1]({ click_count: 1 }, cx);
  assert.equal(self.drag ?? null, null);
  assert.deepEqual(ui.shared("kommand.layout"), { "helm.list": 0.7 });
  assert.equal(sizeIn(1000, "abc", 0.4, [200, 300]), 400);
  assert.equal(sizeIn(3, null, 0.4, [200, 300]), 0);
});

test("Logs opened on one object: ⌥↓ sizes the graph, though the divider is its tab's and the window is drawn around it", async () => {
  const T = await import("../views/logtabs.js"), c = { ...cx, spawn() {}, bind_keys() {} };
  ui.host.props = () => ({ view: "logs", ctx: "c", res: "apps/v1/deployments", kind: "Deployment", ns: "shop", name: "web", overlay: "ov1" });
  const self = { handle: { focus() {} } };
  frame.init(self, "logs", T, c); T.init(self, c);
  for (let i = 0; i < 3; i++) frame.around(self, T, T.render(self));
  T.onKey(self, key("down", true), c);
  assert.ok(ui.shared("kommand.layout")?.["logs.chart"] > 0);
  assert.equal(self.tabs[0].splits.length, 0, "nothing piles up");
});
