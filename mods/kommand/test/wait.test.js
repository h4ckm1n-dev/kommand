// What is still being read shows Kommand's figure turning, with its words; an error takes its place.
import { test, before } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";

register("./stub-host.js", import.meta.url);
let host, textOf, find, emblem, detail;
before(async () => {
  ({ host, textOf, find } = await import("./stub-host.js"));
  emblem = await import("../views/emblem.js");
  detail = await import("../views/detail.js");
  host.checking = () => true;
});
const t = { dim: "#888888" }, cx = { notify() {}, spawn() {}, timer: { every() {}, after() {} }, focus_handle: () => ({ focus() {}, is_focused: () => false }) };

test("a page that waits shows the figure and what it waits for; one with no room, a line", () => {
  const page = emblem.waitPage(t, "reading the cluster…");
  assert.ok(find(page, "wait"));
  assert.match(textOf(page), /reading the cluster…/);
  const tiny = emblem.waitPage(t, "reading the cluster…", true);
  assert.ok(!find(tiny, "wait"));
  assert.match(textOf(tiny), /reading the cluster…/);
});

test("an error takes the figure's place", () => {
  const self = {};
  detail.init(self, cx);
  self.state = { [self.mode]: { loading: true } };
  assert.ok(find(detail.render(self, cx), "wait"));
  self.state = { [self.mode]: { error: { message: "Forbidden" } } };
  const el = detail.render(self, cx);
  assert.ok(!find(el, "wait"));
  assert.match(textOf(el), /Forbidden/);
});

test("what gpui-base exports is not asked of gpui-kit: the stub answers for both, the app does not", async () => {
  const { readdirSync, readFileSync } = await import("node:fs");
  const base = new Set(), kit = new Map(), views = new URL("../views/", import.meta.url);
  for (const f of readdirSync(views).filter((x) => x.endsWith(".js"))) {
    for (const [, names, from] of readFileSync(new URL(f, views), "utf8").matchAll(/^import \{([^}]*)\} from "gpui-(kit|base)";/gm)) {
      for (const n of names.split(",").map((x) => x.trim().split(" ")[0]).filter(Boolean)) from === "base" ? base.add(n) : kit.set(n, f);
    }
  }
  assert.deepEqual([...kit].filter(([n]) => base.has(n)), []);
});
