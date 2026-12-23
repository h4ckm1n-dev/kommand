// api.js against a scripted host: fetch (global) and exec (stub-host.js) answer what each test says.
import { test, before, beforeEach, afterEach, mock } from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";

register("./stub-host.js", import.meta.url);
// imported once the hook is in place (and no top-level await: `herdr-app check` loads this folder too)
let host, resetHost, setShared, shared, api;
before(async () => {
  ({ host, resetHost, setShared, shared } = await import("./stub-host.js"));
  api = await import("../api.js");
});

const SECURITY = ["/usr/bin/security", ["find-generic-password", "-s", "Kommand", "-a", "kommandd-token", "-w"]];

/** fetch answers each request with the next of `answers`: an Error rejects, else {status, body}. */
function scriptFetch(answers) {
  const calls = [];
  globalThis.fetch = async (url, init = {}) => {
    calls.push({ url, ...init });
    const a = answers.length > 1 ? answers.shift() : answers[0];
    if (a instanceof Error) throw a;
    const text = typeof a.body === "string" ? a.body : JSON.stringify(a.body ?? null);
    return { ok: a.status >= 200 && a.status < 300, status: a.status, text: async () => text };
  };
  return calls;
}

/** exec answers each Keychain read with the next of `tokens`; records its arguments. */
function scriptTokens(tokens) {
  const calls = [];
  host.exec = async (cmd, args) => {
    calls.push([cmd, args]);
    const t = tokens.length > 1 ? tokens.shift() : tokens[0];
    return t == null ? { code: 44, stdout: "", stderr: "item not found" } : { code: 0, stdout: `${t}\n`, stderr: "" };
  };
  return calls;
}

/** A `cx` whose timers are driven by the test: `step(ms)` moves the clock and runs every timer once. */
function fakeCx() {
  const cx = {
    notified: 0, everies: [], tasks: [],
    notify() { cx.notified++; },
    spawn(f) { const p = f(cx); cx.tasks.push(p); return p; },
    timer: { every(_ms, f) { cx.everies.push(f); }, after() {} },
  };
  cx.settle = async () => { while (cx.tasks.length) await Promise.all(cx.tasks.splice(0)); };
  cx.step = async (ms) => { mock.timers.tick(ms); for (const f of cx.everies) f(cx); await cx.settle(); };
  return cx;
}

beforeEach(() => {
  resetHost();
  api.forgetToken();
  api.clearCache();
  mock.timers.enable({ apis: ["Date"], now: 1_000_000 });
});
afterEach(() => mock.timers.reset());

// ---- call -------------------------------------------------------------------------------------

test("call: fetch rejecting is 'kommandd is not answering', never a throw", async () => {
  scriptTokens(["tok"]);
  scriptFetch([new TypeError("connection refused")]);
  const r = await api.call("GET", "/v1/health");
  assert.equal(r.ok, false);
  assert.equal(r.status, 0);
  assert.equal(r.message, "kommandd is not answering");
  assert.match(r.raw, /connection refused/);
});

test("call: 200 gives the parsed body, with the Keychain token as bearer", async () => {
  const reads = scriptTokens(["s3cret"]);
  const calls = scriptFetch([{ status: 200, body: { ok: true, version: "0.1.0" } }]);
  const r = await api.call("GET", "/v1/health");
  assert.deepEqual(r, { ok: true, status: 200, data: { ok: true, version: "0.1.0" }, message: null, raw: null });
  assert.equal(calls[0].url, "http://127.0.0.1:47390/v1/health");
  assert.equal(calls[0].method, "GET");
  assert.equal(calls[0].headers.Authorization, "Bearer s3cret");
  assert.deepEqual(reads, [SECURITY]);
});

test("call: a POST sends JSON", async () => {
  scriptTokens(["t"]);
  const calls = scriptFetch([{ status: 200, body: {} }]);
  await api.call("POST", "/v1/actions/delete", { ctx: "orbstack" });
  assert.equal(calls[0].body, JSON.stringify({ ctx: "orbstack" }));
  assert.equal(calls[0].headers["Content-Type"], "application/json");
});

test("token: read once, then cached", async () => {
  const reads = scriptTokens(["t"]);
  scriptFetch([{ status: 200, body: [] }]);
  await api.call("GET", "/v1/clusters");
  await api.call("GET", "/v1/clusters");
  assert.equal(reads.length, 1);
});

test("call: a 401 forgets the cached token and reads it again, once", async () => {
  const reads = scriptTokens(["old", "new"]);
  const calls = scriptFetch([{ status: 401, body: { error: "missing or invalid token" } }, { status: 200, body: { ok: true } }]);
  const r = await api.call("GET", "/v1/health");
  assert.equal(r.ok, true);
  assert.equal(reads.length, 2);
  assert.deepEqual(calls.map((c) => c.headers.Authorization), ["Bearer old", "Bearer new"]);
  // the new token is the cached one now
  await api.call("GET", "/v1/health");
  assert.equal(reads.length, 2);
});

test("call: a 401 that persists stops after one re-read and says kommandd is not answering", async () => {
  const reads = scriptTokens(["bad"]);
  const calls = scriptFetch([{ status: 401, body: { error: "missing or invalid token" } }]);
  const r = await api.call("GET", "/v1/health");
  assert.equal(r.ok, false);
  assert.equal(r.status, 401);
  assert.equal(r.message, "kommandd is not answering");
  assert.match(r.raw, /401/);
  assert.equal(reads.length, 2);
  assert.equal(calls.length, 2);
});

test("call: no token in the Keychain still asks, and the raw says the token is missing", async () => {
  scriptTokens([null]);
  const calls = scriptFetch([{ status: 401, body: { error: "missing or invalid token" } }]);
  const r = await api.call("GET", "/v1/health");
  assert.equal(calls[0].headers.Authorization, undefined);
  assert.equal(r.status, 401);
  assert.match(r.raw, /keychain/);
});

test("call: kommandd's own error passes through, message and raw", async () => {
  scriptTokens(["t"]);
  scriptFetch([{ status: 502, body: { message: "Cluster unreachable", raw: "dial tcp: i/o timeout" } }]);
  const r = await api.call("GET", "/v1/resources?ctx=node-1");
  assert.deepEqual(r, { ok: false, status: 502, data: { message: "Cluster unreachable", raw: "dial tcp: i/o timeout" }, message: "Cluster unreachable", raw: "dial tcp: i/o timeout" });
});

test("call: a 502 in the table shape (unreachable before the table exists) reads as text, raw kept", async () => {
  // what kommandd answers on a first /v1/table to a cluster it can't reach: no top-level message
  scriptTokens(["t"]);
  const body = { rev: 0, total: 0, columns: [], rows: [], complete: false, error: { kind: "unreachable", message: "Cluster unreachable", raw: "timed out while discovering the API" } };
  scriptFetch([{ status: 502, body }]);
  const r = await api.call("GET", "/v1/table?ctx=dead&res=v1/pods");
  assert.equal(r.ok, false);
  assert.equal(r.status, 502);
  assert.equal(r.message, "Cluster unreachable");
  assert.equal(r.raw, "timed out while discovering the API");
});

test("call: a policy refusal {error: code, message} shows its message; an error string alone is the message", async () => {
  scriptTokens(["t"]);
  scriptFetch([{ status: 403, body: { error: "read_only", message: "Read-only: this cluster refuses any change." } }, { status: 401, body: {} }]);
  let r = await api.call("POST", "/v1/actions/delete", {});
  assert.equal(r.message, "Read-only: this cluster refuses any change.");
  assert.equal(r.raw, null);
  scriptFetch([{ status: 500, body: { error: "boom" } }]);
  r = await api.call("GET", "/v1/x");
  assert.equal(r.message, "boom");
  scriptFetch([{ status: 500, body: { error: { kind: "x" } } }]);
  r = await api.call("GET", "/v1/x");
  assert.equal(r.message, "kommandd answered 500"); // never an object
});

test("get: copies asking within maxAge share one request; a failure is not kept", async () => {
  scriptTokens(["t"]);
  const calls = scriptFetch([new Error("down"), { status: 200, body: [] }]);
  assert.equal((await api.get("/v1/clusters", 5000)).ok, false);
  assert.equal((await api.get("/v1/clusters", 5000)).ok, true); // the failure was not cached
  await api.get("/v1/clusters", 5000);
  assert.equal(calls.length, 2);
  mock.timers.tick(6000);
  await api.get("/v1/clusters", 5000);
  assert.equal(calls.length, 3);
});

// ---- poll -------------------------------------------------------------------------------------

test("poll (Review Focus 5): kommandd down twice, then back: error → data, no reload", async () => {
  scriptTokens(["t"]);
  const calls = scriptFetch([new TypeError("refused"), new TypeError("refused"), { status: 200, body: { ok: true, version: "1" } }]);
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 2000, () => api.call("GET", "/v1/health"));
  await cx.settle();
  assert.equal(calls.length, 1);
  assert.equal(self.data, null);
  assert.equal(self.error.message, "kommandd is not answering");

  await cx.step(2000); // failing: the next try waits 5 s, not 2
  assert.equal(calls.length, 1);
  await cx.step(3000);
  assert.equal(calls.length, 2);
  assert.equal(self.error.message, "kommandd is not answering");

  await cx.step(5000);
  assert.equal(calls.length, 3);
  assert.deepEqual(self.data, { ok: true, version: "1" });
  assert.equal(self.error, null);
  assert.ok(cx.notified >= 3);

  await cx.step(2000); // healthy again: back to every 2 s
  assert.equal(calls.length, 4);
});

test("poll: keeps the last data while an error shows", async () => {
  scriptTokens(["t"]);
  scriptFetch([{ status: 200, body: [1] }, new Error("down")]);
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 1000, () => api.call("GET", "/v1/clusters"));
  await cx.settle();
  await cx.step(1000);
  assert.deepEqual(self.data, [1]);
  assert.equal(self.error.message, "kommandd is not answering");
});

test("poll: a load that throws is an error, not a crash", async () => {
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 1000, async () => { throw new Error("boom"); });
  await cx.settle();
  assert.equal(self.error.message, "boom");
});

test("poll: a key that changes and comes back between two ticks reads again", async () => {
  const self = {}, cx = fakeCx(); let k = "a", n = 0;
  api.poll(self, cx, 300000, async () => { k = n++ ? "a" : "b"; return { ok: true, data: n }; }, { key: () => k });
  await cx.settle();
  assert.equal(self.data, null); // answered while the key was another one: dropped
  k = "a";
  await cx.step(1000);
  assert.equal(self.data, 2);
});

test("poll: a read that never answers is given up, and its late answer dropped", async () => {
  const self = {}, cx = fakeCx(), answers = [];
  cx.spawn = (f) => { f(cx); }; // settle() would wait for it for ever
  api.poll(self, cx, 300000, () => new Promise((r) => answers.push(r)));
  await cx.step(api.HUNG_MS - 1000);
  assert.equal(answers.length, 1);
  await cx.step(1000);
  assert.equal(answers.length, 2);
  answers[1]({ ok: true, data: "new" }); await new Promise(setImmediate);
  answers[0]({ ok: true, data: "old" }); await new Promise(setImmediate);
  assert.equal(self.data, "new");
});

test("poll: nothing while hidden, resumes by itself when shown", async () => {
  scriptTokens(["t"]);
  const calls = scriptFetch([{ status: 200, body: {} }]);
  let shown = false;
  host.window = () => ({ visible: shown });
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 1000, () => api.call("GET", "/v1/health"));
  await cx.settle();
  await cx.step(5000);
  assert.equal(calls.length, 0);
  shown = true;
  await cx.step(1000);
  assert.equal(calls.length, 1);
});

test("poll: nothing while another layout shows", async () => {
  scriptTokens(["t"]);
  const calls = scriptFetch([{ status: 200, body: {} }]);
  setShared("layout", "main");
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 1000, () => api.call("GET", "/v1/health"));
  await cx.settle();
  assert.equal(calls.length, 0);
});

test("poll: nothing at all during herdr-app check", async () => {
  host.checking = () => true;
  let loads = 0;
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 1000, async () => { loads++; return { ok: true, data: 1 }; });
  await cx.settle();
  await cx.step(1000);
  assert.equal(loads, 0);
  assert.equal(self.data, null);
});

test("poll: a key change (another context) drops the old data and reloads at once", async () => {
  let k = "a";
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 60000, async () => ({ ok: true, data: `rows of ${k}` }), { key: () => k });
  await cx.settle();
  assert.equal(self.data, "rows of a");
  k = "b";
  await cx.step(1000);
  assert.equal(self.data, "rows of b");
});

test("poll: a reply for a context switched away from is dropped", async () => {
  let k = "a", release;
  const self = {}, cx = fakeCx();
  api.poll(self, cx, 60000, () => (k === "a" ? new Promise((r) => { release = r; }) : Promise.resolve({ ok: true, data: "b" })), { key: () => k });
  k = "b";
  mock.timers.tick(1000);
  for (const f of cx.everies) f(cx); // b's load starts while a's still waits
  release({ ok: true, data: "a" });
  await cx.settle();
  assert.equal(self.data, "b");
});

// ---- shared state ------------------------------------------------------------------------------

test("context and namespace: shared, a new context starts on all namespaces", () => {
  api.setCtx("orbstack");
  api.setNs("kube-system");
  assert.equal(shared("kommand.ctx"), "orbstack");
  assert.equal(api.ns(), "kube-system");
  api.setCtx("acme-cloud");
  assert.equal(api.ctx(), "acme-cloud");
  assert.equal(api.ns(), "");
  api.setNs("default");
  api.setCtx("acme-cloud"); // the same one: the namespace stays
  assert.equal(api.ns(), "default");
});

const CLUSTERS = [
  { context: "orbstack", current: true, policy: { mode: "normal", confirm: "normal", prod: false }, status: { reachable: true } },
  { context: "acme-cloud", current: false, policy: { mode: "normal", confirm: "normal", prod: true }, status: { reachable: false, message: "Cluster unreachable" } },
  { context: "staging", current: false, policy: { mode: "read-only", confirm: "strict", prod: false }, status: { reachable: true } },
];

test("adoptCtx: none chosen → kubeconfig's current; a chosen one that's gone → current", () => {
  api.adoptCtx(CLUSTERS);
  assert.equal(api.ctx(), "orbstack");
  api.setCtx("acme-cloud");
  api.adoptCtx(CLUSTERS);
  assert.equal(api.ctx(), "acme-cloud");
  api.setCtx("deleted");
  api.adoptCtx(CLUSTERS);
  assert.equal(api.ctx(), "orbstack");
  api.adoptCtx([]); // nothing to adopt: left alone
  assert.equal(api.ctx(), "orbstack");
});

test("policy reading: prod, strict when prod or confirm strict, read-only", () => {
  const [orb, acme, staging] = CLUSTERS;
  assert.deepEqual([api.isProd(orb), api.isProd(acme), api.isProd(staging)], [false, true, false]);
  assert.deepEqual([api.isStrict(orb), api.isStrict(acme), api.isStrict(staging)], [false, true, true]);
  assert.deepEqual([api.isReadOnly(orb), api.isReadOnly(staging)], [false, true]);
  assert.equal(api.clusterOf(CLUSTERS, "staging"), staging);
  assert.equal(api.clusterOf(null, "staging"), null);
});
