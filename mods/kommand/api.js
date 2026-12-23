// kommandd, as every view of this mod calls it: 127.0.0.1 only, a bearer token from the Keychain.
// Module scope is shared by every copy of the mod, so the token and the GET cache exist once.
// Nothing here throws: a request answers {ok, status, data, message, raw}, where `message` is the
// plain line a view shows and `raw` the technical detail kept one key (or a hover) away.
import { exec, shared, setShared, checking, notify, window as hostWindow } from "herdr";

export const BASE = "http://127.0.0.1:47390";
export const LAYOUT = "kommand"; // layouts/kommand.json
export const DOWN = "kommandd is not answering";
export const RETRY_MS = 5000; // a failing poll tries again this often, whatever its own pace
export const HUNG_MS = 60000; // a read with no answer by then is given up and made again

// ---- token -------------------------------------------------------------------------------------
// One Keychain read, kept. An empty read (no item yet, prompt refused) is not kept: the next request
// reads again, so a token written after the app started is picked up without a restart.
let tok = null;
export function token() {
  if (!tok) {
    const promise = exec("/usr/bin/security", ["find-generic-password", "-s", "Kommand", "-a", "kommandd-token", "-w"])
      .then((r) => (r?.code === 0 ? r.stdout.trim() : ""), () => "");
    tok = { promise };
    promise.then((v) => { if (!v && tok?.promise === promise) tok = null; });
  }
  return tok.promise;
}
/** The next request reads the Keychain again (after a 401: kommandd may have a new token). */
export function forgetToken() { tok = null; }

// ---- requests ----------------------------------------------------------------------------------
const fail = (status, data, message, raw) => ({ ok: false, status, data, message, raw: raw ?? null });
const str = (v) => (typeof v === "string" && v ? v : null);

/**
 * The plain line and raw detail of a failed answer, as text whatever its shape: {message, raw} (most
 * routes), {error: "code", message} (policy refusals), or the table shape {…, error: {kind, message, raw}}
 * (a 502 on a cluster that can't be reached before its table exists).
 */
export function errorOf(data, status) {
  const obj = data && typeof data === "object" ? data : {};
  const nested = obj.error && typeof obj.error === "object" ? obj.error : {};
  return {
    message: str(obj.message) ?? str(nested.message) ?? str(obj.error) ?? `kommandd answered ${status}`,
    raw: str(obj.raw) ?? str(nested.raw) ?? (typeof data === "string" ? data : null),
  };
}

/** One request to kommandd. Never throws. A 401 re-reads the token once and tries again. */
export async function call(method, path, body) {
  for (let attempt = 0; ; attempt++) {
    const t = await token();
    const headers = {};
    if (t) headers.Authorization = `Bearer ${t}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    let r;
    try {
      r = await fetch(BASE + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
    } catch (e) {
      return fail(0, null, DOWN, `${method} ${path}: ${e?.message ?? e}`);
    }
    const text = await r.text().catch(() => "");
    let data = null;
    if (text.trim()) { try { data = JSON.parse(text); } catch { data = text; } }
    if (r.status === 401) {
      if (attempt === 0) { forgetToken(); continue; }
      return fail(401, data, DOWN, t
        ? "kommandd refuses the keychain's token (401): restart kommandd or reinstall Kommand"
        : "no token in the keychain (service Kommand, account kommandd-token): is kommandd installed? (401)");
    }
    if (!r.ok) {
      const { message, raw } = errorOf(data, r.status);
      return fail(r.status, data, message, raw);
    }
    return { ok: true, status: r.status, data, message: null, raw: null };
  }
}

const lost = (raw) => ({ ...fail(0, null, "kommandd stopped answering: how this ended is unknown", raw), unknown: true });

/**
 * The end of work kommandd may answer 202 to: asks for its job until it is over (kommandd holds each
 * request up to 25 s). `going(message)` runs once, when the wait starts. No answer, or a job kommandd no longer
 * knows, is `unknown`: neither done nor refused, and only the release can tell.
 */
export async function settle(r, going = () => {}) {
  if (r.status === 0) return lost(r.raw);
  if (r.status === 202) going(r.data?.message ?? "Still running…");
  while (r.status === 202 && r.data?.job) {
    r = await call("GET", `/v1/helm/jobs/${r.data.job}`);
    if (r.status === 0 || r.status === 401 || r.data?.lost) return lost(r.raw ?? r.message);
  }
  return r;
}

// Changes to a release run from the top bar, which is never closed: a dialog's own work stops with it, and nobody
// would say how the change ended. The queue lives in this module, so what is sent stays in memory.
const changes = [];
/**
 * Asks for a change; answers as `settle`. `title` names it ("Upgrade of web") in the notice shown when
 * `closed()` says that the dialog is gone.
 */
export const change = (path, body, { title, closed = () => false, going = () => {} }) =>
  new Promise((done) => { changes.push({ path, body, title, closed, going, done }); });

/** The bar's part, on its timer. The Helm screen reads the list again when a change starts to last and at its end. */
export function runChanges(cx) {
  for (const c of changes.splice(0)) {
    cx.spawn(async () => {
      const r = await settle(await call("POST", c.path, c.body), (m) => { setShared("kommand.helm", Date.now()); if (!c.closed()) c.going(m); });
      setShared("kommand.helm", Date.now());
      if (c.closed()) {
        notify(r.ok ? { level: "success", title: "Kommand", body: r.data?.message ?? `${c.title}: done` }
          : r.unknown ? { level: "warning", title: "Kommand", body: `${c.title}: outcome unknown, kommandd stopped answering. Re-read the release before trying again.` }
            : { level: "error", title: "Kommand", body: `${c.title}: failed. ${r.message}` });
      }
      c.done(r);
    });
  }
}

// GET through a short-lived cache: copies asking for the same path within `maxAgeMs` share one
// request (the sidebar and the top bar both read /v1/clusters). A failed answer is not kept.
const cache = new Map();
export function get(path, maxAgeMs = 4000) {
  const hit = cache.get(path);
  if (hit && Date.now() - hit.at < maxAgeMs) return hit.promise;
  const promise = call("GET", path);
  cache.set(path, { at: Date.now(), promise });
  promise.then((r) => { if (!r.ok && cache.get(path)?.promise === promise) cache.delete(path); });
  return promise;
}
export function clearCache() { cache.clear(); }

// ---- shared state: the context and namespace every view works in ------------------------------
/** The kube context chosen (shared "kommand.ctx"), or null before the first /v1/clusters. */
export const ctx = () => shared("kommand.ctx") ?? null;
/** The namespace chosen (shared "kommand.ns"); "" is every namespace. */
export const ns = () => shared("kommand.ns") ?? "";
/** Another context starts on every namespace: the old one's namespaces may not exist there. */
export function setCtx(c) {
  if (c === ctx()) return;
  setShared("kommand.ctx", c);
  setShared("kommand.ns", "");
}
export function setNs(n) { setShared("kommand.ns", n ?? ""); }
/** After /v1/clusters: no context chosen, or one gone from the kubeconfig → kubeconfig's current. */
export function adoptCtx(clusters) {
  if (!Array.isArray(clusters) || !clusters.length || clusters.some((c) => c.context === ctx())) return;
  setCtx((clusters.find((c) => c.current) ?? clusters[0]).context);
}

export const clusterOf = (clusters, name = ctx()) => (Array.isArray(clusters) ? clusters.find((c) => c.context === name) ?? null : null);
export const isProd = (c) => Boolean(c?.policy?.prod);
// prod is strict (kommandd reports and enforces it so); read it here too, should an older kommandd say otherwise
export const isStrict = (c) => Boolean(c?.policy?.prod || c?.policy?.confirm === "strict");
export const isReadOnly = (c) => c?.policy?.mode === "read-only";

// ---- health --------------------------------------------------------------------------------------
/** The bar's last /v1/incidents answer, or why it failed, and what it is for: the bar and the sidebar both read it here. */
export const health = { key: null, data: null, error: null };
export const healthKey = () => JSON.stringify([ctx(), ns()]);
const NO_HEALTH = { data: null, error: null };
/** `health` for the context and namespace shown; nothing known when it is about others. */
export const healthNow = () => (health.key === healthKey() ? health : NO_HEALTH);

// ---- polling -----------------------------------------------------------------------------------
/** Whether polling is worth it: the kommand layout shows and the window is on screen. */
export function visible() {
  return shared("layout") === LAYOUT && hostWindow()?.visible !== false;
}

/**
 * Keeps `self.data` fresh while the view is visible: `load()` at once, then every `everyMs`, every
 * RETRY_MS while it fails, and by itself again once kommandd answers (no reload of the view).
 * `load()` answers like `call` ({ok, data, message, raw}); a throw counts as a failure.
 * Sets `self.data` (the last good data, kept while an error shows), `self.error` ({message, raw,
 * status} or null) and `self.loading`, and redraws after each load.
 * `key()`: what the data belongs to (the context…): when it changes, the old data goes, a load
 * starts at once, and a late reply for the old key is dropped, like that of a read given up after HUNG_MS.
 * `isVisible` replaces `visible()`.
 * Returns `{ refresh() }`, which makes the next tick load.
 */
export function poll(self, cx, everyMs, load, { key = () => "", isVisible = visible } = {}) {
  self.data = null; self.error = null; self.loading = false;
  let last = -Infinity, inflight = null, from = key(); // inflight: {k, at}, the only read whose reply counts
  const tick = (cx) => {
    if (checking()) return; // `herdr-app check` runs init for real: no Keychain, no network there
    const k = key();
    if (k !== from) { from = k; self.data = null; self.error = null; last = -Infinity; }
    const waits = inflight?.k === k, hung = waits && Date.now() - inflight.at >= HUNG_MS;
    if ((waits && !hung) || !isVisible()) return;
    if (!hung && Date.now() - last < (self.error ? RETRY_MS : everyMs)) return;
    const me = inflight = { k, at: Date.now() };
    last = me.at; self.loading = true;
    cx.spawn(async (cx) => {
      let r;
      try { r = await load(); } catch (e) { r = fail(0, null, e?.message ?? String(e), e?.stack ?? null); }
      if (inflight !== me) return; // a newer read took over
      inflight = null;
      if (key() !== k) { last = -Infinity; return; } // switched meanwhile: someone else's reply, and nothing was read for this key
      self.loading = false;
      if (r?.ok) { self.data = r.data; self.error = null; }
      else self.error = { message: r?.message ?? DOWN, raw: r?.raw ?? null, status: r?.status ?? 0 };
      cx.notify();
    });
  };
  tick(cx);
  cx.timer.every(1000, tick); // cheap: does nothing (and draws nothing) until a load is due
  return { refresh() { last = -Infinity; } };
}
