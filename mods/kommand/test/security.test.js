// Helm, Security and the dialogs they open, against a scripted host and kommandd: what each key asks for, what
// each request carries. Drawing is only checked not to throw.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { helmAction, chartOf, previousGood, sortReleases } from "../logic/helm.js";
import { parseQuestion, imageItems, rightsItems, hygieneItems } from "../logic/security.js";
import { actionFor, labelOf } from "../logic/keys.js";
import { diffLines } from "../logic/ops.js";

register("./stub-host.js", import.meta.url);
let host, resetHost, setShared, shared, api, helm, upgrade, security, seal, custom, text, confirm;
before(async () => {
  ({ host, resetHost, setShared, shared } = await import("./stub-host.js"));
  api = await import("../api.js");
  [helm, upgrade, security, seal, custom, text, confirm] = await Promise.all(["helm", "upgrade", "security", "seal", "custom", "text", "confirm"].map((v) => import(`../views/${v}.js`)));
});
beforeEach(() => {
  resetHost(); api.clearCache(); api.forgetToken();
  host.exec = async () => ({ code: 0, stdout: "tok\n", stderr: "" });
  setShared("kommand.ctx", "orbstack");
});

function script(routes) {
  const calls = [];
  globalThis.fetch = async (url, init = {}) => {
    const u = new URL(url);
    const c = { path: u.pathname, q: Object.fromEntries(u.searchParams), method: init.method, body: init.body ? JSON.parse(init.body) : undefined };
    calls.push(c);
    let a = routes[u.pathname] ?? { status: 404, body: { message: "no route" } };
    if (typeof a === "function") a = a(c);
    return { ok: a.status < 300, status: a.status, text: async () => JSON.stringify(a.body ?? null) };
  };
  return calls;
}
const ok = (body) => ({ status: 200, body });
function fakeCx() {
  const cx = {
    tasks: [], notify() {}, spawn(f) { cx.tasks.push(f(cx)); }, stop_propagation() { cx.stopped = true; }, clip: null, write_to_clipboard(t) { cx.clip = t; },
    timer: { every() {}, after() {} },
  };
  // the top bar runs the releases' changes: its timer, by hand
  cx.settle = async () => { api.runChanges(cx); while (cx.tasks.length) { await Promise.all(cx.tasks.splice(0)); api.runChanges(cx); } };
  return cx;
}
const key = (k) => ({ keystroke: k, key: k.split("-").at(-1), key_char: k.length === 1 ? k : undefined, modifiers: { control: k.startsWith("ctrl-") } });
const REL = { name: "web", namespace: "shop", revision: "3", status: "deployed", chart: "nginx-1.2.0", app_version: "1" };
const REVS = [{ revision: 1, status: "superseded" }, { revision: 2, status: "failed" }, { revision: 3, status: "deployed" }];
const POLICY = (p = {}) => ok([{ context: "orbstack", policy: { mode: "normal", confirm: "normal", prod: false, ...p } }]);

test("helm: charts, order, and the revision a rollback goes to", () => {
  assert.deepEqual(chartOf("ingress-nginx-4.11.3"), { name: "ingress-nginx", version: "4.11.3" });
  assert.deepEqual(chartOf("k8s-2-app-v0.1.0-rc.1"), { name: "k8s-2-app", version: "v0.1.0-rc.1" });
  assert.equal(chartOf("odd").version, "");
  assert.deepEqual(sortReleases([REL, { ...REL, name: "a" }, { ...REL, name: "z", status: "failed" }]).map((r) => r.name), ["z", "a", "web"]);
  assert.equal(previousGood(REVS).revision, 1, "a failed revision is skipped");
  assert.equal(previousGood([{ revision: 1, status: "deployed" }]), null);
});

test("helm: what each key does on a release, on a revision, and read-only", () => {
  const on = (k, more) => helmAction(k, { rel: REL, revs: REVS, ...more });
  assert.deepEqual(on("="), { cmd: "diff", revision: 1, to: 3 });
  assert.deepEqual(on("u", { rev: REVS[1] }), { cmd: "rollback", revision: 2, failed: true }, "one picked on purpose is taken, and told as failed");
  // the current one failed: compared with the one in service, not with what the attempt wanted
  const failed = { rel: { ...REL, revision: "4", status: "failed" }, revs: [...REVS, { revision: 4, status: "failed" }] };
  assert.deepEqual(on("=", { ...failed, rev: REVS[0] }), { cmd: "diff", revision: 1, to: 3 });
  assert.deepEqual(on("=", failed), { cmd: "diff", revision: 3, to: 4 });
  assert.equal(previousGood([{ revision: 1, status: "superseded" }, { revision: 2, status: "superseded", description: 'Upgrade "web" failed: x' }, { revision: 3, status: "failed" }]).revision, 1);
  assert.match(on("u", { rev: REVS[2] }).disabled, /current/);
  assert.match(on("u", { revs: null }).disabled, /reading/);
  assert.deepEqual(on("ctrl-v", { rev: REVS[0] }), { cmd: "values", revision: 1 });
  for (const k of ["e", "u", "ctrl-d"]) assert.match(on(k, { readOnly: true, ctx: "x" }).disabled, /Read-only on x/);
  assert.equal(on("ctrl-v", { readOnly: true }).cmd, "values");
  assert.match(helmAction("e", {}).disabled, /No release/);
  assert.equal(on("q"), null);
});

test("helm view: reads the history of the release at rest; keys open the right dialog", async () => {
  const calls = script({ "/v1/helm/releases": ok({ releases: [REL] }), "/v1/helm/history": ok({ revisions: REVS }), "/v1/clusters": POLICY({ prod: true }) });
  const self = {}, cx = fakeCx();
  helm.init(self, cx); await cx.settle();
  assert.equal(calls.filter((c) => c.path === "/v1/helm/history").length, 0);
  helm.tick(self, cx, () => true); helm.tick(self, cx, () => true); helm.tick(self, cx, () => true); await cx.settle();
  assert.deepEqual(calls.filter((c) => c.path === "/v1/helm/history").map((c) => c.q), [{ ctx: "orbstack", ns: "shop", name: "web" }]);
  helm.render(self);
  helm.onKey(self, key("ctrl-d"), cx);
  let p = host.overlays.at(-1).props;
  assert.deepEqual([p.view, p.action, p.name, p.strict, p.current], ["confirm", "uninstall", "web", true, 3]);
  helm.onKey(self, key("right"), cx); helm.onKey(self, key("down"), cx); helm.onKey(self, key("down"), cx);
  helm.onKey(self, key("u"), cx);
  p = host.overlays.at(-1).props;
  assert.deepEqual([p.action, p.revision, p.current], ["rollback", 1, 3]);
  helm.onKey(self, key("ctrl-v"), cx);
  p = host.overlays.at(-1).props;
  assert.deepEqual([p.view, p.path, p.query.revision, p.reveal], ["text", "/v1/helm/values", 1, true]);
  helm.render(self);
  setShared("kommand.ctx", "other");
  assert.equal(helm.revisionsOf(self, REL), null, "another context's history is not this one's");
});

test("helm view: until the policy is known, a change is strict; renders empty and in error", async () => {
  script({ "/v1/helm/releases": ok({ releases: [REL] }) });
  const self = {}, cx = fakeCx();
  helm.render(Object.assign(self, { data: null })); 
  helm.init(self, cx); await cx.settle();
  helm.onKey(self, key("ctrl-d"), cx);
  assert.equal(host.overlays.at(-1).props.strict, true);
  self.data = { releases: [] }; helm.render(self);
  self.error = { message: "x", raw: "y" }; self.showRaw = true; helm.render(self);
});

test("confirm: the requests of the new actions", () => {
  const p = { ctx: "c", res: "r/v1/x", ns: "n", name: "a", kind: "K" };
  assert.deepEqual(confirm.requestOf({ ...p, action: "rollback", revision: 2, current: 3 }, ""), ["/v1/helm/rollback", { ctx: "c", res: "r/v1/x", ns: "n", name: "a", confirm: { confirmed: true, typed: null }, revision: 2, current: 3 }]);
  const u = confirm.requestOf({ ...p, action: "uninstall", strict: true, current: 3 }, "a")[1];
  assert.deepEqual([u.confirm.typed, u.current], ["a", 3]);
  assert.equal(confirm.requestOf({ ...p, action: "refresh" }, "")[0], "/v1/argo/refresh");
  assert.equal(confirm.requestOf({ ...p, action: "renew" }, "")[0], "/v1/certs/renew");
  assert.equal(confirm.requestOf({ ...p, action: "custom", custom: "top" }, "")[1].action, "top");
});

const input = (v = "") => ({ v, value() { return this.v; }, set_value(x) { this.v = x; }, focus() {}, release() {}, on() {} });

test("upgrade: the dry run first, then exactly what it showed", async () => {
  host.props = () => ({ ctx: "orbstack", ns: "shop", name: "web", chart: "nginx-1.2.0", revision: 3, overlay: "ov" });
  let asks = 0;
  const calls = script({
    "/v1/helm/values": ok({ text: "a: <masked 12>\n" }), "/v1/helm/charts": ok({ charts: [] }), "/v1/helm/repos": ok({ repos: [{ name: "a", url: "https://a" }] }),
    "/v1/helm/upgrade": (c) => (c.body.dry_run ? ok({ objects: "=== Deployment shop/web\n@@ -1 +1 @@\n-a\n+b\n", values: "", version: "1.3.0", from: "nginx-1.2.0", revision: 3, prints: { "Deployment shop/web": "x" }, runs: ["Hook Job j (pre-upgrade)"], crds: ["crds/x.yaml"] }) : { status: 202, body: { running: true, job: "7", message: "running" } }),
    "/v1/helm/jobs/7": () => (++asks < 3 ? { status: 202, body: { running: true, job: "7", message: "running" } } : ok({ message: "fini" })),
  });
  const self = {}, cx = fakeCx();
  upgrade.init(self, cx); await cx.settle();
  assert.equal(self.step, "edit");
  self.editor = input("a: 2\n"); self.chart = input(); self.version = input(); self.input = input();
  upgrade.check(self, cx);
  assert.match(self.note, /Where does the chart come from/);
  self.chart.v = "repo/nginx";
  upgrade.apply(self, cx);
  assert.equal(calls.filter((c) => c.method === "POST").length, 0, "nothing applies before the diff");
  upgrade.check(self, cx); await cx.settle();
  assert.equal(self.step, "diff");
  const shown = self.lines.map((l) => l.text).join("\n");
  assert.match(shown, /Hook Job j \(pre-upgrade\)/);
  assert.match(shown, /never upgrades the types \(CRD\).*crds\/x\.yaml/);
  upgrade.render(self);
  self.chart.v = "evil/other"; // no matter: what was checked is what goes
  upgrade.apply(self, cx); await cx.settle();
  const [dry, real] = calls.filter((c) => c.method === "POST").map((c) => c.body);
  assert.deepEqual([dry.dry_run, dry.version, dry.revision], [true, "", 3]);
  assert.deepEqual(real.prints, { "Deployment shop/web": "x" });
  assert.deepEqual([real.dry_run, real.chart, real.version, real.values, real.revision, real.confirm.confirmed], [undefined, "repo/nginx", "1.3.0", "a: 2\n", 3, true]);
  assert.deepEqual([asks, host.notes.at(-1).level, host.notes.at(-1).body], [3, "success", "fini"], "followed to its real end");
  assert.ok(shared("kommand.helm"));
});

test("upgrade: a change that outlives kommandd is unknown, not failed; Esc leaves while it goes on", async () => {
  const calls = script({});
  const real = globalThis.fetch;
  globalThis.fetch = async (u, i) => { if (String(u).includes("/jobs/")) throw new Error("refused"); return real(u, i); };
  let going = null;
  const r = await api.settle({ ok: true, status: 202, data: { job: "9", message: "running" } }, (m) => { going = m; });
  assert.deepEqual([r.ok, r.unknown, going, calls.length], [false, true, "running", 0]);
  assert.match(r.message, /how this ended is unknown/);
  const self = { step: "diff", busy: true, going: null, input: input() };
  upgrade.back(self, fakeCx());
  assert.equal(host.closed.length, 0, "just sent: its answer decides");
  self.going = "running";
  upgrade.back(self, fakeCx());
  assert.equal(host.closed.length, 1);
});

const cut = () => { const f = globalThis.fetch; globalThis.fetch = async (u, i) => { if (i.method === "POST") throw new Error("cut"); return f(u, i); }; };
const onDiff = (more) => ({ step: "diff", busy: false, strict: false, revision: 3, checked: { chart: "a/b", version: "1", values: "x: 1\n", prints: {} }, lines: [], repos: [], editor: input("x: 1\n"), chart: input("a/b"), version: input(), input: input(), base: "", ...more });

test("upgrade: an unknown end is not a failure, and nothing goes again before the release is read", async () => {
  host.props = () => ({ ctx: "c", ns: "shop", name: "web", chart: "nginx-1.2.0", revision: 3, overlay: "ov" });
  let revisions = null;
  const calls = script({ "/v1/helm/history": () => (revisions ? ok({ revisions }) : { status: 502, body: { message: "unreachable" } }), "/v1/helm/values": ok({ text: "a: 1\n" }) });
  const posts = []; cut(); const f = globalThis.fetch; globalThis.fetch = (u, i) => { if (i.method === "POST") posts.push(u); return f(u, i); };
  const self = onDiff(), cx = fakeCx();
  upgrade.apply(self, cx); await cx.settle();
  assert.deepEqual([self.unknown, posts.length, upgrade.canApply(self, { name: "web" })], [true, 1, false]);
  assert.doesNotMatch(self.error.message, /failed|not upgraded|refus/i);
  upgrade.apply(self, cx); await cx.settle(); upgrade.render(self);
  assert.equal(posts.length, 1);
  upgrade.reread(self, cx); await cx.settle();
  assert.deepEqual([self.unknown, self.step], [true, "diff"], "not read: still unknown");
  revisions = REVS;
  upgrade.reread(self, cx); await cx.settle();
  assert.deepEqual([self.unknown, self.step, self.editor.value()], [false, "edit", "x: 1\n"], "the edit is kept, to be checked again");
  // it did change
  const moved = onDiff({ unknown: true });
  revisions = [...REVS, { revision: 4, status: "failed" }];
  upgrade.reread(moved, cx); await cx.settle(); upgrade.render(moved);
  assert.deepEqual([moved.unknown, moved.error.conflict], [true, true]);
  assert.match(moved.error.message, /revision 4 \(failed\)/);
  revisions = null;
  upgrade.load(moved, cx, true); await cx.settle();
  assert.deepEqual([moved.step, moved.unknown], ["loading", true], "an old revision is never taken for the new one");
  assert.ok(calls.length);
});

test("settle: a job kommandd forgot is unknown; a release not found is a refusal", async () => {
  const end = async (body) => { script({ "/v1/helm/jobs/1": { status: 404, body } }); return api.settle({ ok: true, status: 202, data: { job: "1" } }); };
  assert.equal((await end({ message: "kommandd restarted", lost: true })).unknown, true);
  const r = await end({ message: "Release not found" });
  assert.deepEqual([r.unknown, r.message], [undefined, "Release not found"]);
});

test("upgrade: compared to the last revision in service, it says so first", async () => {
  host.props = () => ({ ctx: "c", ns: "shop", name: "web", chart: "nginx-1.2.0", revision: 3 });
  script({ "/v1/helm/upgrade": ok({ note: "Revision 3 is not live", objects: "", values: "", version: "1", from: "nginx-1.1.0" }) });
  const self = onDiff({ step: "edit" }), cx = fakeCx();
  upgrade.check(self, cx); await cx.settle();
  assert.deepEqual([self.lines[0].tone, self.lines[0].text], ["warn", "Revision 3 is not live"]);
  assert.ok(self.lines.some((l) => /compared with this revision/.test(l.text)));
});

test("confirm: a change that ends after the dialog closed is said, whatever its end", async () => {
  for (const [action, answer, level] of [["rollback", { status: 502, body: { message: "helm refused" } }, "error"], ["uninstall", null, "warning"], ["rollback", ok({ message: "fini" }), "success"]]) {
    resetHost(); setShared("kommand.ctx", "c");
    host.exec = async () => ({ code: 0, stdout: "tok\n" });
    host.props = () => ({ action, ctx: "c", ns: "n", name: "web", kind: "release", current: 3, revision: 1, overlay: "ov" });
    script({ "/v1/helm/leftovers": ok({}), [`/v1/helm/${action}`]: answer ?? ok({}) });
    if (!answer) cut();
    const self = {}, cx = fakeCx();
    confirm.init(self, cx); await cx.settle();
    assert.match(confirm.cancelWord(self), /Cancel/);
    confirm.send(self, cx);
    assert.match(confirm.cancelWord(self), /Close/, "sent: leaving cancels nothing");
    confirm.close(self);
    assert.match(host.notes.shift().body, /goes on/, "closing says that it goes on");
    await cx.settle();
    assert.deepEqual([host.notes.length, host.notes[0].level], [1, level], action);
    if (level === "error") assert.match(host.notes[0].body, /web.*failed.*helm refused/);
    if (level === "warning") assert.match(host.notes[0].body, /outcome unknown/);
  }
  // still open: said in place, and not sent twice
  script({}); cut();
  const self = {}, cx = fakeCx();
  host.props = () => ({ action: "rollback", ctx: "c", ns: "n", name: "web", current: 3, revision: 1 });
  confirm.init(self, cx); confirm.send(self, cx); await cx.settle(); confirm.render(self);
  assert.deepEqual([self.unknown, confirm.canSend(self, { action: "rollback", name: "web" })], [true, false]);
});

test("confirm: an uninstall says what stays and what goes with it before it can be sent", async () => {
  host.props = () => ({ action: "uninstall", ctx: "c", ns: "n", name: "web", kind: "release", current: 3 });
  const calls = script({ "/v1/helm/leftovers": ok({ stays: ["PVC data-db-*"], takes: ["CustomResourceDefinition x: ALL its objects"] }), "/v1/helm/uninstall": { status: 409, body: { message: "has changed" } } });
  const self = {}, cx = fakeCx();
  confirm.init(self, cx);
  confirm.send(self, cx);
  assert.equal(calls.filter((c) => c.method === "POST").length, 0);
  await cx.settle();
  assert.deepEqual(self.lines.map((l) => l.tone), ["bad", null, null]);
  confirm.render(self);
  confirm.send(self, cx); await cx.settle();
  assert.match(self.error.message, /has changed/);
  assert.ok(shared("kommand.helm"), "the list is read again");
  const other = {};
  script({}); confirm.init(other, cx); await cx.settle();
  assert.match(other.lines[0].text, /Could not read/);
});

test("upgrade: q and :q keep an edit, :q! drops it; :w checks, and never applies", () => {
  const same = { value: () => "" }, self = { step: "edit", base: "a: 1", editor: { value: () => "a: 2", focus() {} }, chart: same, version: same, chartFound: "", versionNow: "" }, cx = fakeCx();
  assert.equal(upgrade.quit(self, cx, false), true); assert.match(self.note, /:q!/);
  assert.equal(upgrade.quit(self, cx, true), false, "the frame closes");
  const calls = script({}), diff = { step: "diff", diffAt: 0, busy: false };
  upgrade.save(diff, cx);
  assert.match(diff.note, /Nothing has changed yet/);
  assert.equal(calls.length, 0);
});

test("confirm: q waits for the cluster's answer, :q! leaves and says that the end is not known; a held ↵ sends nothing", async () => {
  host.exec = async () => ({ code: 0, stdout: "tok\n" });
  host.props = () => ({ action: "restart", ctx: "c", res: "apps/v1/deployments", ns: "n", name: "web", kind: "Deployment", overlay: "ov" });
  const calls = script({ "/v1/managed": ok({}), "/v1/actions/restart": ok({}) }), self = {}, cx = fakeCx();
  confirm.init(self, cx); await cx.settle();
  confirm.onKey(self, { ...key("enter"), is_held: true }, cx); await cx.settle();
  assert.equal(calls.filter((c) => c.method === "POST").length, 0);
  assert.equal(confirm.quit(self, cx), false, "nothing sent: q closes");
  confirm.onKey(self, key("enter"), cx);
  assert.equal(confirm.quit(self, cx), true);
  assert.equal(confirm.onKey(self, key("escape"), cx), true);
  assert.equal(confirm.quit(self, cx, true), false);
  confirm.close(self);
  assert.match(host.notes.at(-1).body, /may have gone through/);
  await cx.settle();
});

test("seal: values typed, or a YAML not copied, are asked about once; :w says what is missing", () => {
  const field = (v) => ({ value: () => v, focus() {} }), cx = fakeCx();
  const s = { values: {}, key: field(""), value: field(""), name: field("db"), who: { trusted: false }, accepted: false };
  assert.equal(seal.quit(s, cx), false, "nothing typed");
  s.values = { url: "x" };
  assert.deepEqual([seal.quit(s, cx), seal.quit(s, cx)], [true, false]);
  assert.equal(seal.quit({ ...s, leaving: false }, cx, true), false);
  assert.equal(seal.quit({ values: {}, yaml: "a", key: field(""), value: field("") }, cx), true, "not copied");
  assert.equal(seal.quit({ values: {}, yaml: "a", said: "Copied.", key: field(""), value: field("") }, cx), false);
  seal.save(s, cx);
  assert.match(s.error.message, /accept/);
  assert.equal(seal.onKey({ ...s, typing: {} }, key("i"), cx), false, "letters of a field");
});

test("upgrade: chart and version count as typed; the keys of a field stay its own; a ↵ meant for the editor applies nothing", async () => {
  const calls = script({}), cx = fakeCx(), field = (v) => ({ value: () => v, focus() {} });
  const at = (o) => ({ step: "edit", base: "a", editor: field("a"), chart: field("r/web"), chartFound: "r/web", version: field("1.0"), versionNow: "1.0", ...o });
  assert.equal(upgrade.quit(at(), cx), false);
  assert.equal(upgrade.quit(at({ version: field("9.9.9") }), cx), true);
  assert.equal(upgrade.quit(at({ chart: field("o/web") }), cx), true);
  assert.equal(upgrade.onKey(at({ typing: {} }), key("i"), cx), false);
  const diff = at({ step: "diff", diffAt: Date.now(), checked: {}, strict: false, note: "Nothing has changed yet", input: field("") });
  upgrade.onKey(diff, key("enter"), cx); await cx.settle();
  assert.equal(calls.length, 0);
  diff.diffAt = 0;
  upgrade.onKey(diff, { ...key("enter"), is_held: true }, cx);
  assert.ok(!diff.busy, "a ↵ still down");
  upgrade.onKey(diff, key("enter"), cx);
  assert.deepEqual([diff.busy, diff.note], [true, null]);
  await cx.settle();
});

test("upgrade: on prod the name is typed; Esc warns before dropping an edit", async () => {
  const p = { name: "web" }, self = { step: "diff", busy: false, strict: true, typed: "we" };
  assert.equal(upgrade.canApply(self, p), false);
  self.typed = "web";
  assert.equal(upgrade.canApply(self, p), true);
  const e = { step: "edit", editor: input("b"), base: "a", leaving: false };
  upgrade.back(e, fakeCx());
  assert.deepEqual([e.leaving, host.closed.length], [true, 0]);
  upgrade.back(e, fakeCx());
  assert.equal(host.closed.length, 1);
});

test("text: x asks for the clear values, x again masks them; a late answer is dropped", async () => {
  host.props = () => ({ ctx: "c", path: "/v1/helm/values", query: { ns: "n", name: "r" }, reveal: true });
  const calls = script({ "/v1/helm/values": (c) => ok({ text: c.q.reveal ? "p: hunter22" : "p: <masked>" }) });
  const { editors } = await import("./stub-host.js");
  const self = {}, cx = fakeCx();
  text.init(self, cx); await cx.settle();
  assert.equal(calls[0].q.reveal, undefined);
  text.onKey(self, key("x"), cx); text.onKey(self, key("x"), cx); await cx.settle();
  assert.equal(calls[1].q.reveal, "true");
  assert.ok(!editors.includes("p: hunter22"), "hidden again before it came: never shown");
  text.render(self);
});

test("diffLines: `=== ` heads each object", () => {
  assert.deepEqual(diffLines("=== Service a/b (created)\n+x\n").map((l) => [l.text, l.tone]), [["Service a/b (created)", "head"], ["+x", "add"]]);
});

test("security: questions about rights", () => {
  assert.deepEqual(parseQuestion(" get  secrets db "), { verb: "get", res: "secrets", name: "db" });
  assert.deepEqual(parseQuestion("account shop/api"), { account: { ns: "shop", name: "api" } });
  assert.equal(parseQuestion(""), null);
  for (const q of ["get", "a b c d", "account shop", "account a/b/c"]) assert.ok(parseQuestion(q).error, q);
});

test("security: an image's last scan speaks for it; a dead system is never 'ok'", () => {
  const rep = (counts, more = {}) => ({ analysed: true, system: true, counts, fixable: 0, end_of_life: false, vulns: [], ...more });
  const it = imageItems(["a", "b", "c"], [
    { id: 1, image: "a", state: "done", report: rep([1, 0, 0, 0, 0]) }, { id: 2, image: "a", state: "running", progress: "50%" },
    { id: 3, image: "b", state: "done", report: rep([0, 0, 0, 0, 0], { end_of_life: true }) }, { id: 4, image: "z", state: "done", report: rep([0, 0, 0, 0, 0]) }]);
  assert.deepEqual(it.map((i) => [i.id, i.note, i.tone]), [["a", "running", null], ["b", "system no longer maintained", "warn"], ["c", "to scan", null], ["z", "nothing found", "ok"]]);
});

test("security: an image that could not be analysed is never green", () => {
  const one = (report) => imageItems([], [{ id: 1, image: "a", tool: "trivy", state: "done", report: { counts: [0, 0, 0, 0, 0], fixable: 0, vulns: [], ...report } }])[0];
  const none = one({ analysed: false, system: false });
  assert.deepEqual([none.tone, none.note], ["warn", "not analysed"]);
  assert.match(none.points[0].lines[0].text, /not an image without flaws/);
  assert.equal(one({ analysed: true, system: false }).tone, "warn");
  assert.equal(one({ analysed: true, system: true }).tone, "ok");
});

test("security: nothing checked is never 'nothing found'", () => {
  const say = (section, data) => security.summary({ section, data, scans: {} }, []);
  assert.match(say("policies", { installed: true, rules: [], passed: 0 }), /No result/);
  assert.match(say("policies", { installed: true, rules: [], passed: 4 }), /No violation reported · 4/);
  assert.match(say("hygiene", { checked: 0, apps: [], notes: [] }), /nothing was checked/);
  assert.match(say("hygiene", { checked: 2, apps: [], notes: [] }), /^Nothing to report/);
  assert.match(say("rights", { holders: [], asked: "pods", known: true, verb: "gte", known_verb: false, me: {} }), /"gte" is not a Kubernetes verb/);
});

test("security: lists of who can, of an account's roles, of an app's points", () => {
  assert.deepEqual(rightsItems({ holders: [{ scope: null, who: { kind: "ServiceAccount", namespace: "a", name: "b" }, role: "r", binding: "x", only: ["db"] }] }).map((i) => [i.text, i.note]), [["Account a/b", "whole cluster"]]);
  assert.equal(rightsItems({ grants: [{ scope: "a", role: "r", binding: "x", through: null, rules: [{ verbs: ["*"], what: ["*"], only: [], sensitive: "everything" }] }] })[0].tone, "warn");
  const [h] = hygieneItems({ apps: [{ id: "i", name: "web", counts: [1, 0, 2], points: [{ risk: "high", title: "T", fix: "F", where: [{ name: "o" }] }] }] });
  assert.deepEqual([h.tone, h.note, h.points[0].objects.length], ["bad", "1 severe · 2 minor", 1]);
});

test("security view: i on a ServiceAccount asks its rights; ctrl-t lists images and ↵ scans one", async () => {
  const calls = script({
    "/v1/rbac/account": ok({ grants: [] }), "/v1/images": ok({ images: ["alpine:3"], tool: "trivy" }), "/v1/clusters": POLICY(),
    "/v1/scans": (c) => (c.method === "POST" ? { status: 409, body: { message: "A scan is already running: x" } } : ok({ tool: "trivy", scans: [] })),
  });
  setShared("kommand.security", { tab: "rights", ctx: "orbstack", ns: "shop", name: "api", at: Date.now() });
  let self = {}, cx = fakeCx();
  security.init(self, cx); await cx.settle();
  assert.deepEqual(calls.find((c) => c.path === "/v1/rbac/account").q, { ctx: "orbstack", ns: "shop", name: "api" });
  assert.match(security.summary(self, []), /No role/);
  setShared("kommand.security", { tab: "images", ctx: "orbstack", res: "v1/pods", kind: "Pod", ns: "shop", name: "p", at: Date.now() + 1 });
  self = {}; cx = fakeCx();
  security.init(self, cx); await cx.settle();
  self.scans.data = { tool: "trivy", scans: [] };
  assert.ok(!calls.some((c) => c.method === "POST"), "never scans by itself");
  security.render(self);
  security.onKey(self, key("enter"), cx); await cx.settle();
  assert.deepEqual(calls.find((c) => c.method === "POST").body, { image: "alpine:3" });
  assert.match(self.flash.text, /already running/);
  for (const k of ["1", "2", "3", "4", "5"]) { security.onKey(self, key(k), cx); self.data = null; security.render(self); }
});

test("security view: one asked for long ago, or on another context, is not taken", () => {
  const self = {};
  setShared("kommand.security", { tab: "images", ctx: "orbstack", at: Date.now() - 3600e3 });
  assert.equal(security.take(self), false);
  setShared("kommand.security", { tab: "images", ctx: "other", at: Date.now() });
  assert.equal(security.take(self), false);
});

test("seal: the controller and its certificate are accepted before anything is sealed for it", async () => {
  host.props = () => ({ ctx: "c", ns: "n", name: "db" });
  let who = { controller: "sealed/ctl", fingerprint: "AA", trusted: false, previous: null };
  let answer = ok({ yaml: "kind: SealedSecret", by: { controller: "sealed/ctl", fingerprint: "AA" } });
  const calls = script({ "/v1/seal/controller": () => ok(who), "/v1/seal": () => answer });
  const posts = () => calls.filter((c) => c.method === "POST");
  const open = async () => {
    const self = {}, cx = fakeCx();
    seal.init(self, cx);
    Object.assign(self, { name: input("db"), key: input("url"), value: input("hunter22") });
    seal.seal(self, cx);
    assert.equal(self.values.url, undefined, "not known yet: nothing leaves");
    await cx.settle(); seal.render(self);
    return [self, cx];
  };
  let [self, cx] = await open();
  seal.seal(self, cx); await cx.settle();
  assert.equal(posts().length, 0, "shown, not accepted");
  self.accepted = true;
  seal.seal(self, cx); await cx.settle();
  assert.deepEqual(posts()[0].body, { ctx: "c", ns: "n", name: "db", values: { url: "hunter22" }, scope: "strict", accept: { controller: "sealed/ctl", fingerprint: "AA" } });
  assert.deepEqual([self.values, self.value.value(), self.by.controller], [{}, "", "sealed/ctl"]);
  seal.onKey(self, key("c"), cx);
  assert.equal(cx.clip, "kind: SealedSecret");
  seal.render(self);

  // the certificate changed between the look and the seal
  who = { ...who, trusted: true };
  answer = { status: 409, body: { message: "Check", controller: "sealed/ctl", fingerprint: "BB", trusted: false, previous: { controller: "sealed/ctl", fingerprint: "AA" } } };
  [self, cx] = await open();
  seal.seal(self, cx); await cx.settle();
  assert.deepEqual([self.yaml, self.who.fingerprint, seal.canSeal(self)], [null, "BB", false]);
  seal.render(self);
});

test("seal: a value without its key is not dropped", () => {
  const self = { who: { trusted: true }, values: {}, key: input("k"), value: input("") };
  seal.seal(self, fakeCx());
  assert.match(self.error.message, /value/);
});

test("custom: a read runs at once, the rest is confirmed with its command shown", async () => {
  const calls = script({ "/v1/actions/custom": ok({ argv: ["kubectl"], title: "t" }) });
  setShared("kommand.actions", [{ name: "see", kinds: ["Pod"], argv: ["a"], tag: "read" }, { name: "kill", kinds: [], argv: ["b", "{name}"], tag: "danger", cluster: false }]);
  assert.deepEqual([custom.hasCustom("Pod"), custom.hasCustom("Node")], [true, true]);
  host.props = () => ({ ctx: "c", res: "v1/pods", kind: "Pod", ns: "n", name: "p", strict: true });
  const self = {}, cx = fakeCx();
  custom.init(self, cx); custom.render(self);
  custom.onKey(self, key("enter"), cx); await cx.settle();
  assert.deepEqual([calls.length, host.runs[0][0]], [1, "terminal.open"]);
  custom.onKey(self, key("down"), cx); custom.onKey(self, key("enter"), cx);
  const p = host.overlays.at(-1).props;
  assert.deepEqual([calls.length, p.action, p.custom, p.strict, p.what], [1, "custom", "kill", true, `kill: b {name}. ${custom.NO_CLUSTER}`]);
});

test("custom: what an action asks for is typed first, then goes along with the row and the container", async () => {
  const calls = script({ "/v1/actions/custom": ok({ message: "Done: tag · p · c" }) });
  setShared("kommand.actions", [{ name: "tag", kinds: [], argv: ["x", "{branch}", "{by}"], tag: "read", ask: ["branch", "by"], key: "alt-t" }]);
  host.props = () => ({ ctx: "c", res: "v1/pods", kind: "Pod", ns: "n", name: "p", cells: { Status: "Up" }, container: "api" });
  const self = {}, cx = fakeCx();
  custom.init(self, cx);
  let submit;
  self.input = { set_value() {}, focus() {}, blur() {}, value: () => "" };
  custom.onKey(self, key("enter"), cx); await cx.settle();
  assert.deepEqual([calls.length, self.asking.i], [0, 0], "nothing runs before");
  submit = custom.answered; submit(self, "main", cx); submit(self, "", cx); submit(self, "me", cx); await cx.settle();
  assert.deepEqual(calls[0].body, { action: "tag", ctx: "c", res: "v1/pods", ns: "n", name: "p", values: { branch: "main", by: "me" }, cells: { Status: "Up" }, container: "api" });
  assert.match(custom.press("alt-t", null, {}, cx), /select an object/);
  assert.equal(custom.press("alt-z", null, {}, cx), null, "a key nobody has");
});

test("an alias opens its table, with its namespace, filter and faults", async () => {
  script({ "/v1/resources": ok([{ id: "v1/pods", kind: "Pod", namespaced: true, verbs: ["list"] }]) });
  await custom.openAlias({ name: "bad", res: "v1/pods", ns: "shop", filter: "!web", faults: true });
  const f = shared("kommand.find");
  assert.deepEqual([shared("kommand.ns"), f.res, f.filter, f.faults, shared("kommand.res").kind], ["shop", "v1/pods", "!web", true, "Pod"]);
});

test("a cluster's own theme comes with it and goes with it; one chosen by hand meanwhile stays", async () => {
  const bar = await import("../views/bar.js"), list = [{ name: "ember" }, { name: "snow", light: true }, { name: "graphite" }];
  const st = { dark: true, theme_dark: "graphite" }, on = (c) => { setShared("kommand.ctx", c); host.runs.length = 0; bar.dress(st, list); for (const [, a] of host.runs) st.theme_dark = a.name; return st.theme_dark; };
  setShared("kommand.dressed", null); setShared("kommand.custom", { themes: { prod: "ember", lit: "snow" } });
  assert.deepEqual(["dev", "prod", "prod", "dev", "lit"].map(on), ["graphite", "ember", "ember", "graphite", "graphite"]);
  on("prod"); st.theme_dark = "mine"; // from the gallery
  assert.deepEqual([on("prod"), on("dev"), shared("kommand.dressed")], ["mine", "mine", null]);
  setShared("kommand.custom", null);
});

test("keys: one key, one action, in Resources and in Helm", () => {
  const taken = ["l", "p", "s", "y", "enter", "d", "e", "h", "c", "ctrl-r", "u", "f", "v", "ctrl-d", "/", ":", "w", "[", "]", "x", "r", "ctrl-s", "n", "ctrl-e", "ctrl-l", "m", "b", "o", "t", "ctrl-o", "space", "shift-h", "a", "j", "k", "g", "shift-g", "q", "?"];
  const mine = { access: "i", scan: "ctrl-t", renew: "ctrl-n", refresh: "ctrl-g", differences: "=", seal: "ctrl-k", custom: "!" };
  const label = { access: "rights", scan: "scan", renew: "renew", refresh: "refresh", differences: "diff", seal: "seal", custom: "actions" };
  for (const [cmd, k] of Object.entries(mine)) {
    assert.ok(!taken.includes(k), k);
    assert.equal(labelOf(k), label[cmd]);
  }
  const same = { yaml: ["manifest"], edit: ["upgrade"], undo: ["rollback"], delete: ["uninstall"], differences: ["diff"] };
  for (const k of ["enter", "y", "ctrl-v", "=", "e", "u", "ctrl-d", ...Object.values(mine), ...taken]) {
    const h = helmAction(k, { rel: REL, revs: REVS });
    const main = actionFor(k, { kind: "Deployment", res: k === "=" ? "argoproj.io/v1alpha1/applications" : "apps/v1/deployments" });
    if (h && main) assert.ok(same[main.cmd]?.includes(h.cmd), `${k}: ${main.cmd} / ${h.cmd}`);
  }
});

test("keys: the operators' own kinds only, by API group", () => {
  const on = (k, res, kind = null, more = {}) => actionFor(k, { res, kind, ...more });
  assert.equal(on("ctrl-n", "cert-manager.io/v1/certificates").cmd, "renew");
  assert.ok(on("ctrl-n", "networking.internal.knative.dev/v1alpha1/certificates").na);
  assert.equal(on("ctrl-g", "argoproj.io/v1alpha1/applications").cmd, "refresh");
  assert.ok(on("=", "app.k8s.io/v1beta1/applications").na);
  assert.match(on("ctrl-n", "cert-manager.io/v1/certificates", null, { readOnly: true }).disabled, /Read-only/);
  assert.equal(on("=", "argoproj.io/v1alpha1/applications", null, { readOnly: true }).cmd, "differences");
  assert.equal(on("i", "v1/serviceaccounts", "ServiceAccount").cmd, "access");
  assert.equal(on("ctrl-k", "v1/secrets", "Secret").cmd, "seal");
  assert.equal(on("ctrl-t", "batch/v1/cronjobs", "CronJob").cmd, "scan");
  assert.ok(on("!", "v1/pods", "Pod").na && on("!", "v1/pods", "Pod", { custom: true }).cmd);
});

test("images: what isn't listed is counted; unknown severities are no green", () => {
  const vuln = { id: "CVE-1", package: "p", installed: "1", fixed: null, title: "t", severity: "CRITICAL" };
  const one = (counts, n) => imageItems([], [{ id: 1, image: "a", tool: "trivy", state: "done", report: { counts, fixable: 0, vulns: Array(n).fill(vuln), analysed: true, system: "debian", end_of_life: false } }])[0];
  assert.match(JSON.stringify(one([250, 0, 0, 0, 0], 200).points), /… 50 more, not shown/);
  assert.doesNotMatch(JSON.stringify(one([2, 0, 0, 0, 0], 2).points), /more/);
  assert.deepEqual([one([0, 0, 0, 0, 3], 3).tone, one([0, 0, 0, 0, 0], 0).tone], ["warn", "ok"]);
});

test("rollback to a revision that failed says so", () => {
  const to = (rev) => helmAction("u", { rel: { ...REL, revision: 9 }, rev, revs: [rev] });
  assert.equal(to({ revision: 3, status: "failed", description: 'Upgrade "web" failed: reason hidden' }).failed, true);
  assert.equal(to({ revision: 3, status: "superseded", description: 'Upgrade "web" failed: reason hidden' }).failed, true);
  assert.equal(to({ revision: 3, status: "superseded", description: "Upgrade complete" }).failed, undefined);
});

test("text: one to take away is copied whole by c, or only the lines taken", async () => {
  script({ "/v1/brief": ok({ text: "one\ntwo\nthree", warnings: ["Read it first"] }) });
  host.props = () => ({ view: "text", ctx: "orbstack", path: "/v1/brief", query: { id: "i" }, copy: "Copied: paste it" });
  const self = { handle: { focus() {} } }, cx = fakeCx();
  text.init(self, cx); await cx.settle();
  text.load(self, cx); await cx.settle();
  self.editor = { value: () => "one\ntwo\nthree", selected_range: () => ({ start: 0 }), focus() {}, set_selected_range() {}, release() {} };
  assert.equal(text.keys(self).filter((h) => h.glyph === "c").length, 1);
  text.onKey(self, key("c"), cx);
  assert.equal(cx.clip, "one\ntwo\nthree");
  assert.equal(self.copied, true);
  text.render(self);
  text.onKey(self, key("shift-v"), cx); text.onKey(self, key("c"), cx);
  assert.equal(cx.clip, "one");
});

test("rights of a user or a group, their names with spaces", async () => {
  const { parseQuestion } = await import("../logic/security.js");
  assert.deepEqual([parseQuestion("user alice"), parseQuestion("group my team")], [{ account: { kind: "user", name: "alice" } }, { account: { kind: "group", name: "my team" } }]);
  assert.ok(parseQuestion("user").error);
});
