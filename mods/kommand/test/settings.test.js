// The settings: what is offered, how a key moves a value, what is written where, and what is asked before a protection goes.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { settingsOf, fontsFor, step, said, matching, withKey, settingEntries, SECTIONS } from "../logic/settings.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, view, textOf, setShared, shared;
before(async () => { ({ host, resetHost, textOf, setShared, shared } = await import("./stub-host.js")); view = await import("../views/settings.js"); });
beforeEach(() => resetHost());

const DAEMON = { path: "/k.toml", edited: false, broken: null, history: { record: "always", days: 14, max_mb: 256, git: true }, history_default: { record: "always", days: 14, max_mb: 256, git: true },
  clusters: [{ context: "dev", by_name: false, policy: { mode: "normal", confirm: "normal", prod: false }, set: {} },
    { context: "live", by_name: false, policy: { mode: "normal", confirm: "strict", prod: true }, set: { prod: true } }] };
const all = (o = {}) => settingsOf({ person: {}, opacity: 0.8, daemon: DAEMON, ctx: "live", theme: "Mocha", keys: [{ label: "Triage", cap: "⌘1" }], ...o });
const of = (id, o) => all(o).find((s) => s.id === id);

test("the settings: the cluster in use first, only what is known, what is not the default is marked", () => {
  assert.deepEqual([...new Set(all().map((s) => s.section))], SECTIONS.map((s) => s.id));
  assert.equal(all()[0].id, "prod@live");
  assert.deepEqual(all().filter((s) => s.set).map((s) => s.id), ["prod@live", "font"]);
  assert.match(of("confirm@live").fixed, /Production/);
  assert.equal(settingsOf({}).length, 1, "nothing read yet: no value is made up");
  assert.equal(new Set(all().map((s) => s.id)).size, all().length);
});

test("a step goes along the values and stops at the ends; ↵ turns; a value set by hand keeps its place", () => {
  assert.equal(step(of("window_opacity"), 1), 0.85);
  assert.equal(step(of("history.days"), -1), 7);
  assert.equal(step(of("history.git"), 1), undefined);
  assert.equal(step(of("history.git"), 1, true), false);
  assert.equal(step(of("confirm@live"), -1), undefined);
  const odd = of("window_opacity", { opacity: 0.83 });
  assert.deepEqual([said(odd), step(odd, -1), step(odd, 1)], ["83 %", 0.8, 0.85]);
  for (const s of all()) if (s.kind === "choice") assert.ok(s.values.some(([v]) => v === s.value), s.id);
});

test("what the host wrote back as a 32-bit number reads as it was set", () => {
  const z = of("zoom", { person: { zoom: 1.100000023841858 } });
  assert.deepEqual([said(z), step(z, -1)], ["110 %", 1]);
  assert.equal(of("window_opacity", { opacity: 0.800000011920929 }).set, false);
});

test("found by any word, in ⌘K too, before anything is read", () => {
  assert.deepEqual(matching(all(), "read-only live").map((s) => s.id), ["mode@live"]);
  assert.equal(matching(all(), "transparent")[0].id, "window_opacity");
  const e = settingEntries("live");
  assert.ok(e.some((x) => x.go.on === "mode@live") && e.every((x) => x.deep && x.group === "settings"));
  assert.ok(!settingEntries(null).some((x) => x.go.on.includes("@")));
});

test("fonts: those a terminal can use first, the others only when asked for", () => {
  const all = ["Bodoni Ornaments", "Helvetica", "JetBrainsMono Nerd Font", "Menlo"];
  assert.deepEqual(fontsFor(all, ""), ["JetBrainsMono Nerd Font", "Menlo"]);
  assert.deepEqual(fontsFor(all, "men"), ["Menlo", "Bodoni Ornaments"]);
});

test("a file keeps what the page doesn't know", () => {
  const t = JSON.stringify({ zoom: 1, sounds: { done: "Glass" }, other: { a: 1 } });
  assert.deepEqual(JSON.parse(withKey(t, "sounds.enabled", false)), { zoom: 1, sounds: { done: "Glass", enabled: false }, other: { a: 1 } });
  assert.deepEqual(JSON.parse(withKey(t, "zoom", undefined)), { sounds: { done: "Glass" }, other: { a: 1 } });
  assert.throws(() => withKey("[]", "zoom", 1)); assert.throws(() => withKey("{", "zoom", 1));
});

const cx = { notify() {}, stop_propagation() {}, spawn: (f) => f(cx), timer: { after() {}, every() {} } };
const settled = () => new Promise((r) => setTimeout(r, 5));
/** The page, with kommandd's answers scripted; `sent`: what it was asked to change. */
async function page(answers = [], on = null) {
  const sent = [], reply = (status, b) => ({ status, ok: status < 400, text: async () => JSON.stringify(b), json: async () => b });
  host.exec = async () => ({ code: 0, stdout: "t\n", stderr: "" });
  host.disk = { "/app/settings.json": '{"zoom":1.2}', "/app/layouts/kommand.json": '{"id":"root","window_opacity":0.8}' };
  host.props = () => ({ overlay: "o1", on });
  setShared("kommand.ctx", "dev");
  globalThis.fetch = async (url, o = {}) => {
    if (o.method === "POST") { sent.push(JSON.parse(o.body)); const [s, b] = answers.shift(); return reply(s, b); }
    return reply(200, DAEMON);
  };
  const self = { copy: { over: true } };
  view.init(self, cx); await settled();
  const key = async (k) => { view.onKey(self, { key: k, keystroke: k, modifiers: {} }, cx); await settled(); };
  return { self, sent, key, text: () => textOf(view.render(self)) };
}

test("the page: → protects at once; the way back asks for the name, and Esc changes nothing", async () => {
  const safe = { ...DAEMON, clusters: [{ ...DAEMON.clusters[0], policy: { mode: "read-only", confirm: "normal", prod: false }, set: { mode: "read-only" } }, DAEMON.clusters[1]] };
  const ask = [409, { error: "needs_confirm", message: "dev will be less protected.", expect: "dev" }];
  const { self, sent, key, text } = await page([[200, safe], ask, ask, [200, DAEMON]], "mode@dev");
  await key("right");
  assert.deepEqual(sent[0], { ctx: "dev", key: "mode", value: "read-only" });
  await key("left");
  assert.match(text(), /dev will be less protected/);
  assert.equal(self.mode, "ask");
  view.leftField(self);
  assert.ok(!/less protected/.test(text()));
  assert.equal(self.daemon.clusters[0].policy.mode, "read-only");
  await key("backspace");
  assert.equal(sent[2].value, null, "the default");
  await view.put(self, self.ask.s, self.ask.value, cx, { typed: "dev" }); await settled();
  assert.equal(sent[3].typed, "dev");
  assert.equal(self.ask, null);
});

test("the page: what deletes history wants ↵, and moving away drops the question", async () => {
  const ask = [409, { error: "needs_confirm", message: "Changes older than 7 days will be deleted within the hour.", expect: null }];
  const { self, sent, key, text } = await page([ask, ask, [200, DAEMON]], "history.days");
  await key("enter"); assert.equal(sent.length, 0, "↵ never asks for less: the next one would confirm it");
  await key("left"); assert.match(text(), /will be deleted/);
  await key("down"); assert.equal(self.ask, null);
  await key("up"); await key("left"); await key("enter");
  assert.deepEqual(sent.at(-1), { key: "days", value: 7, confirmed: true });
});

test("the page: the app's own settings go to their file, expected as it was read; u gives the old value back", async () => {
  const { self, key } = await page([], "zoom");
  await key("right");
  assert.deepEqual([host.files[0][0], JSON.parse(host.files[0][1]).zoom, host.files[0][2]], ["/app/settings.json", 1.3, '{"zoom":1.2}']);
  await key("u");
  assert.equal(JSON.parse(host.files[1][1]).zoom, 1.2);
  await key("backspace"); assert.ok(!("zoom" in JSON.parse(host.files[2][1])));
  self.on = "window_opacity"; self.section = "appearance";
  await key("left");
  assert.deepEqual([host.files[3][0], JSON.parse(host.files[3][1])], ["/app/layouts/kommand.json", { id: "root", window_opacity: 0.75 }]);
});

test("the page: an undo left at its question can still be done", async () => {
  const safe = { ...DAEMON, clusters: [{ ...DAEMON.clusters[0], policy: { mode: "read-only", confirm: "normal", prod: false }, set: { mode: "read-only" } }, DAEMON.clusters[1]] };
  const { self, sent, key } = await page([[200, safe], [409, { error: "needs_confirm", message: "less", expect: "dev" }], [200, DAEMON]], "mode@dev");
  await key("right"); await key("u"); view.leftField(self);
  assert.equal(self.undo.length, 1);
  await view.put(self, view.listOf(self).find((s) => s.id === "mode@dev"), undefined, cx, { typed: "dev", undo: true });
  assert.equal(sent.at(-1).typed, "dev");
  assert.equal(self.undo.length, 0);
});

test("the page: a key pressed three times fast counts three times", async () => {
  const { self } = await page([], "zoom");
  const write = host.files.push.bind(host.files);
  host.files.push = (f) => { host.disk[f[0]] = f[1]; return write(f); };
  for (let i = 0; i < 3; i++) view.onKey(self, { key: "right", keystroke: "right", modifiers: {} }, cx);
  await settled();
  assert.equal(JSON.parse(host.disk["/app/settings.json"]).zoom, 1.5);
});

test("the page draws in every state", async () => {
  const { self, key, text } = await page();
  for (let i = 0; i < 9; i++) { assert.ok(text().length > 50); await key("tab"); }
  self.filter = "nothing like this"; assert.match(text(), /No setting by that name/);
  self.filter = ""; self.mode = "pick"; self.typed = "men"; assert.match(text(), /Menlo/);
  self.mode = null; self.daemon = null; self.error = "kommandd isn't running"; assert.match(text(), /isn't running/);
});
