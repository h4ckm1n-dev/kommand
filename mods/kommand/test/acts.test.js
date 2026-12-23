// The acts of ⌘K's sentences: what is typed, what each asks kommandd, what is refused with nothing opened, and the window
// of a command running in a pod, from its start to its end. No cluster, no terminal: both are scripted.
import { test, before, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { ACTS, split } from "../logic/acts.js";

register("./stub-host.js", import.meta.url);
let stub, host, openAct, confirm, runs;
before(async () => {
  stub = await import("./stub-host.js");
  ({ host } = stub);
  ({ openAct } = await import("../views/acts.js"));
  confirm = await import("../views/confirm.js");
  runs = await import("../views/run.js");
});

let sent, answers, hcs;
const rest = async () => { for (let i = 0; i < 40; i++) await null; await new Promise((r) => setImmediate(r)); };
const makeCx = () => ({ urls: [], clip: null, notify() {}, stop_propagation() {}, spawn(f) { f(this); }, open_url(u) { this.urls.push(u); }, write_to_clipboard(x) { this.clip = x; }, timer: { every: () => ({ cancel() {} }), after() {} } });
beforeEach(() => {
  stub.resetHost();
  sent = []; answers = {}; hcs = [];
  globalThis.fetch = async (url, o) => {
    const path = url.replace(/^http:\/\/[^/]+/, ""), body = o.body && JSON.parse(o.body);
    sent.push([o.method, path, body]);
    const [status, data] = answers[path.split("?")[0]] ?? [404, { message: `not scripted: ${path}` }];
    return { ok: status < 300, status, text: async () => JSON.stringify(data) };
  };
  host.exec = async (cmd, args) => {
    if (cmd !== "hc") return { code: 0, stdout: "token", stderr: "" };
    hcs.push(args);
    return { code: 0, stdout: args[0] === "run" ? '{"address":"t9"}' : args[0] === "read" ? JSON.stringify({ text: "a\nb\n[exit code 3 after 2 s · Esc or q closes]", complete: false }) : "{}", stderr: "" };
  };
});
const act = (verb) => ACTS.find((a) => a.verb === verb);
const of = (kind, res, more) => ({ ctx: "c", res, kind, ns: "shop", name: "web", readOnly: false, prod: false, strict: false, ...more });
const pod = (more) => of("Pod", "v1/pods", more), deploy = (more) => of("Deployment", "apps/v1/deployments", more);
async function open(verb, target, typed = {}) {
  let at = null;
  const cx = makeCx(), r = await openAct(act(verb), target, typed, cx, { before: () => { at = host.overlays.length; } });
  return { r, at, cx, props: host.overlays.at(-1)?.props };
}

test("split: quotes keep words together, nothing is expanded", () => {
  assert.deepEqual(split(`a "b c" d='e $F'  ""`), ["a", "b c", "d=e $F", ""]);
  assert.equal(split(`a "b`), null);
});

test("what is typed: understood, or refused in a sentence", () => {
  const why = (verb, target, typed) => act(verb).why(target, typed);
  assert.equal(why("image", deploy(), { image: "api=nginx:1.28" }), null);
  assert.match(why("env", deploy(), { values: "DB_PASSWORD=x" }), /Secret, sealed/);
  assert.match(why("env", deploy(), { values: "URL=postgres://me:pw@db" }), /looks like a secret/);
  assert.match(why("limits", deploy(), { values: "memory=128m" }), /thousandths/);
  assert.match(why("hpa", of("HorizontalPodAutoscaler", "autoscaling/v2/horizontalpodautoscalers"), { bounds: "min=5 max=2" }), /above/);
  assert.match(why("exec", pod(), { command: "--" }), /after --/);
  assert.match(why("evict", deploy(), {}), /Pod only/);
  assert.match(why("evict", pod({ readOnly: true }), {}), /Read-only/);
  assert.equal(why("owner", pod({ readOnly: true }), {}), null);
  assert.match(why("pause", of("Deployment", "example.com/v1/deployments"), {}), /only/, "a CRD of the same name");
  assert.deepEqual(act("exec").read({ command: `-c app -- sh -c "echo a; ls"` }), { container: "app", command: ["sh", "-c", "echo a; ls"] });
});

test("a field: proposed by kommandd, then the edit dialog; refused: nothing opens", async () => {
  answers["/v1/propose"] = [200, { base: "a: 1", yaml: "a: 2", note: "mind" }];
  const { r, at, props } = await open("resume", of("CronJob", "batch/v1/cronjobs", { strict: true, prod: true }));
  assert.deepEqual([r, at], [{ ok: true }, 0]);
  assert.deepEqual(sent[0][2].change, { do: "suspend", on: false });
  assert.deepEqual([props.view, props.base, props.proposed, props.note, props.strict, props.prod], ["edit", "a: 1", "a: 2", "mind", true, true]);
  answers["/v1/propose"] = [400, { message: "This is already so" }];
  host.overlays = [];
  const no = await open("pause", deploy());
  assert.deepEqual([no.r.ok, no.r.message, no.at, host.overlays.length], [false, "This is already so", null, 0]);
});

test("every act opens something, or says why not", async () => {
  const typed = { image: { image: "a:1" }, env: { values: "A=1" }, limits: { values: "cpu=1" }, requests: { values: "cpu=1" }, hpa: { bounds: "max=3" }, label: { values: "a=b" }, annotate: { values: "a=b" }, resize: { size: "2Gi" }, exec: { command: "ls" }, download: { path: "/a" }, upload: { path: "/a", to: "/b" }, create: { what: "namespace", name: "new" }, top: { what: "pods" } };
  Object.assign(answers, { "/v1/propose": [200, { base: "a", yaml: "b" }], "/v1/cleanup": [200, { items: [{ id: "Pod/a/b", text: "Pod a" }], more: 0, left: 0 }], "/v1/relations": [200, { urls: ["https://a/"] }], "/v1/actions/exec": [200, { argv: ["x"], key: "k" }], "/v1/actions/copy": [200, { argv: ["x"], key: "k" }] });
  for (const a of ACTS) {
    answers[`/v1/acts/${a.verb}`] = [200, { uid: "u1", lines: [] }];
    host.overlays = []; host.runs = [];
    const t = a.on === "cluster" ? { ctx: "c", strict: false } : { ...of(a.kinds?.[0] ?? "Pod", null) };
    const { r } = await open(a.verb, t, typed[a.verb] ?? {});
    assert.deepEqual(r, { ok: true }, a.verb);
    if (!["top", "quota", "browse"].includes(a.verb)) assert.equal(host.overlays.length, 1, a.verb);
  }
});

test("an operation: read first, then the confirm dialog sends that very object", async () => {
  answers["/v1/acts/kill"] = [200, { uid: "u7", lines: [{ text: "risk", warn: true }] }];
  const { props } = await open("kill", pod({ strict: true, prod: true }));
  assert.equal(props.lines[0].text, "risk");
  assert.deepEqual(confirm.requestOf(props, "web"), ["/v1/acts/kill", { ctx: "c", ns: "shop", name: "web", uid: "u7", confirm: { confirmed: true, typed: "web" } }]);
  assert.ok(!sent.some(([m]) => m === "POST"), "nothing sent before the button");
  host.overlays = [];
  assert.equal((await open("kill", pod({ uid: "other" }))).r.ok, false);
  assert.equal(host.overlays.length, 0);
});

test("clean: the exact list, or a word that nothing is finished", async () => {
  answers["/v1/cleanup"] = [200, { items: [], more: 0, left: 2 }];
  const t = of("Namespace", "v1/namespaces", { ns: "", name: "shop" });
  assert.match((await open("clean", t)).r.message, /Nothing finished.*2 finished objects are kept/);
  answers["/v1/cleanup"] = [200, { items: [{ id: "Pod/a/1", text: "Pod a" }], more: 3, left: 0 }];
  const { props } = await open("clean", t);
  assert.deepEqual(confirm.requestOf(props, "")[1].items, ["Pod/a/1"]);
  assert.match(props.lines[1].text, /3 more/);
});

test("rollback: the undo request, with its revision", async () => {
  const { props } = await open("rollback", deploy(), { revision: "4" });
  assert.deepEqual(confirm.requestOf(props, ""), ["/v1/actions/undo", { ctx: "c", ns: "shop", name: "web", res: "apps/v1/deployments", to_revision: 4, confirm: { confirmed: true, typed: null } }]);
  assert.equal(props.action, "undo", "Argo CD is asked about it");
});

test("top and quota: the table, sorted, in the namespace", async () => {
  await open("top", { ctx: "c", strict: false }, { what: "pods", by: "memory" });
  assert.deepEqual([stub.shared("kommand.res").id, stub.shared("kommand.find").sort, stub.shared("kommand.find").desc], ["v1/pods", "MEM", true]);
  await open("quota", of("Namespace", "v1/namespaces", { ns: "", name: "shop" }));
  assert.deepEqual([stub.shared("kommand.res").id, stub.shared("kommand.ns")], ["v1/resourcequotas", "shop"]);
});

// ---- a command in a pod --------------------------------------------------------------------------
const ARGV = ["sh", "-c", "…", "sh", "k1", "kubectl", "exec"];
test("exec: at once on a normal cluster, the name typed first on a strict one, a refusal opens nothing", async () => {
  answers["/v1/actions/exec"] = [200, { argv: ARGV, key: "k1", container: "app" }];
  await open("exec", pod(), { command: "-- ls -l" });
  assert.deepEqual(sent[0][2].command, ["ls", "-l"]);
  assert.deepEqual(hcs[0].slice(-ARGV.length), ARGV, "kommandd's argv, untouched");
  assert.ok(hcs[0].includes("--rm"), "nothing kept once it is closed");
  const [head, body] = host.overlays[0].layout.children;
  assert.deepEqual([head.size.px, body.content.terminal, head.content.props.title, head.content.props.container], [52, "t9", "ls -l", "app"]);

  sent = []; hcs = [];
  const { props } = await open("exec", pod({ strict: true, prod: true }), { command: "-- ls -l" });
  assert.deepEqual([props.view, props.strict, sent.length, hcs.length], ["confirm", true, 0, 0]);
  answers["/v1/actions/exec"] = [412, { message: "type it", expect: "web" }];
  assert.equal((await open("exec", pod(), { command: "ls" })).props.strict, true, "kommandd is stricter than what is shown");
  answers["/v1/actions/exec"] = [403, { message: "Read-only" }];
  host.overlays = []; hcs = [];
  assert.deepEqual([(await open("exec", pod(), { command: "ls" })).r.message, host.overlays.length, hcs.length], ["Read-only", 0, 0]);
});

test("exec: a terminal that can't start says so", async () => {
  answers["/v1/actions/exec"] = [200, { argv: ARGV, key: "k1" }];
  host.exec = async (cmd) => (cmd === "hc" ? { code: 1, stdout: "", stderr: "no core" } : { code: 0, stdout: "token", stderr: "" });
  const { r } = await open("exec", pod(), { command: "ls" });
  assert.deepEqual([r.ok, r.raw, host.overlays.length], [false, "no core", 0]);
});

test("the confirm dialog of a strict cluster starts the command, and closes only then", async () => {
  answers["/v1/actions/exec"] = [200, { argv: ARGV, key: "k1", container: "app" }];
  const { props } = await open("exec", pod({ strict: true }), { command: "ls" });
  host.props = () => ({ ...props, overlay: "ov1" });
  const self = {}, cx = makeCx();
  confirm.init(self, cx);
  confirm.send(self, cx); await rest();
  assert.equal(sent.length, 0, "not without the name");
  self.typed = "web";
  confirm.send(self, cx); await rest();
  assert.deepEqual([sent[0][2].confirm.typed, host.closed, host.overlays.at(-1).layout.children[1].content.terminal], ["web", ["ov1"], "t9"]);
});

test("its window: running, stopped, ended with its code, copied, run again; never closed by itself", async () => {
  const props = { view: "run", overlay: "ov1", terminal: "t9", key: "k1", title: "ls -l", ctx: "c", ns: "shop", name: "web", container: "app", again: { verb: "exec", target: pod(), typed: { command: "ls -l" } } };
  host.props = () => props;
  let title = "root@web: ~";
  host.terminals = () => [{ address: "t8", title: "k1 0 1" }, { address: "t9", title }];
  const self = {}, cx = makeCx();
  runs.init(self, cx);
  runs.tick(self, cx);
  assert.match(stub.textOf(runs.render(self)), /ls -l .*web · app · shop.*running · 0 s.*Stop/);
  runs.stop(self, cx); await rest();
  assert.deepEqual(hcs, [["keys", "t9", "ctrl+c"]]);
  assert.match(stub.textOf(runs.render(self)), /stopping/);
  title = "other 0 1"; runs.tick(self, cx);
  assert.equal(self.end, null, "a title of the program's own is not the end");
  title = "k1 3 62"; runs.tick(self, cx); await rest();
  const shown = stub.textOf(runs.render(self));
  assert.match(shown, /oldest lines were dropped.*exit code 3 · 1 min 2 s.*Copy all.*Run again/);
  assert.doesNotMatch(shown, /Stop/);
  assert.deepEqual(host.closed, []);
  runs.copy(self, cx); await rest();
  assert.equal(cx.clip, "a\nb", "without our own last line");
  answers["/v1/actions/exec"] = [403, { message: "Read-only" }];
  runs.again(self, cx); await rest();
  assert.deepEqual([self.said, host.closed], ["Read-only", []], "the policy is asked again");
  answers["/v1/actions/exec"] = [200, { argv: ARGV, key: "k2" }];
  runs.again(self, cx); await rest();
  assert.deepEqual([host.closed, host.overlays.at(-1).layout.children[0].content.props.key], [["ov1"], "k2"]);
  runs.close(self);
  assert.deepEqual(host.notes, [], "it had ended");
});

test("its window closed while it runs: ended here, and what may remain in the pod is said", () => {
  host.props = () => ({ terminal: "t9", key: "k1", title: "sleep 60", name: "web" });
  const self = {};
  runs.init(self, makeCx());
  runs.close(self);
  assert.deepEqual(host.runs.at(-1), ["terminal.kill", { terminal: "t9" }]);
  assert.match(host.notes[0].body, /In web, its process may still be running/);
});
