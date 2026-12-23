// ⌘K's sentences, the side that reads and runs (logic/language.js understands them). What it reads: GETs that exist
// already, one per kind and namespace, asked once the typing rests and kept a few seconds. What it runs: the function
// behind the shortcut, given one exact object, so every confirmation, strict name and refusal is the shortcut's own.
// It runs from the top bar (frame.js `bar`): a dialog's work stops with it, and ⌘K closes first.
import { setShared, notify, shared } from "herdr";
import { call, ctx, ns, setCtx, setNs, clusterOf, healthNow } from "../api.js";
import { verbsOf, parse, suggest, argsOf } from "../logic/language.js";
import { openAct } from "./acts.js";
import { actOn } from "./resources.js";
import * as helm from "./helm.js";
import * as apps from "./apps.js";
import * as custom from "./custom.js";
import * as nav from "./nav.js";
import { showIncident } from "./triage.js";
import { send, bar } from "./frame.js";

const KEPT_MS = 15000, REST_MS = 120, RETRY_MS = 1000;

// ---- reading -----------------------------------------------------------------------------------
const kept = new Map(); // path → {at, ms, data | error, partial}; module scope: shared by every ⌘K opened
const asked = new Set();
export const forget = () => { kept.clear(); asked.clear(); };
/** An answer got elsewhere. */
export const keep = (path, data) => kept.set(path, { at: Date.now(), ms: KEPT_MS, data });
const held = (path) => { const k = kept.get(path); return k && Date.now() - k.at < k.ms ? k : undefined; };

async function get(path) {
  asked.add(path);
  const r = await call("GET", path);
  asked.delete(path);
  const error = !r.ok ? r.message : r.data?.error?.message ?? null, partial = !error && path.startsWith("/v1/table") && r.data?.complete === false;
  kept.set(path, { at: Date.now(), ms: error || partial ? RETRY_MS * (error ? 5 : 1) : KEPT_MS, partial, ...(error ? { error } : { data: r.data }) });
  if (kept.size > 200) for (const [k, v] of kept) if (Date.now() - v.at > v.ms) kept.delete(k);
}

export const verbs = () => verbsOf(Array.isArray(shared("kommand.actions")) ? shared("kommand.actions") : []);

/** What the line in `self.filter` means now: suggest()'s answer with `verb`, or null: a search. What it lacks is read, then `again()` runs. */
export function understand(self, entries, cx, again) {
  const p = parse(self.filter.replace(/^:/, ""), self.verbs);
  if (!p) return null;
  const wanted = new Set(), read = (path) => { const k = held(path); if (!k) wanted.add(path); return k; };
  const env = { ctx: ctx(), ns: ns(), clusters: self.clusters, target: self.here?.target ?? null, entries, incidents: healthNow().data?.incidents ?? null };
  const s = p.verb?.special === "help" ? { rows: [], at: -1, note: null } : suggest(p, env, read, self.verbs);
  const seq = self.seq;
  if (wanted.size) {
    cx.timer.after(REST_MS, (cx) => {
      if (seq !== self.seq) return; // typed on: the next line says what it needs
      cx.spawn(async (cx) => {
        await Promise.all([...wanted].filter((x) => !asked.has(x) && !held(x)).map(get));
        if (self.seq === seq) again(cx);
      });
    });
  } else if (s.reading) cx.timer.after(RETRY_MS, (cx) => { if (seq === self.seq) again(cx); }); // a list still filling up
  return { ...s, verb: p.verb };
}

// ---- running -----------------------------------------------------------------------------------
const tell = (level, body) => notify({ level, title: "Kommand", body });
/** What the pages' functions write their messages on: here there is no page, so a notice says them. */
const teller = () => ({ set flash(f) { if (f) tell(f.tone === "bad" ? "error" : "warning", f.text); }, get flash() { return null; }, set error(m) { if (m) tell("error", m); } });

/** Runs one row of suggest() on its exact object. A cluster other than the one shown is shown first, and nothing runs on another. */
export function run(row, clusters) {
  const go = (cx) => {
    const { act, target: t, args } = row;
    if (t.ctx !== ctx()) setCtx(t.ctx);
    if (ctx() !== t.ctx) { tell("error", `Could not switch to ${t.ctx}: nothing was done.`); return; }
    const self = teller(), c = clusterOf(clusters, t.ctx), of = { ctx: t.ctx, res: t.res, kind: t.kind, ns: t.ns, name: t.name };
    if (act.cmd === "events" && t.res === "v1/namespaces") { setNs(t.name); nav.openRes({ id: "v1/events", kind: "Event", namespaced: true }); } // all of them, not those about the namespace itself
    else if (act.domain === "object") {
      actOn(self, act.cmd, args[0] == null ? of : { ...of, value: args[0] }, c, cx, t.now ?? null);
      if (act.cmd === "events") nav.show("resources");
    } else if (act.domain === "release") helm.perform({ policy: { data: clusters } }, t.helm, t.release);
    else if (act.domain === "app") {
      if (act.cmd !== "logs" && !t.detail) tell("warning", `${t.name} is not read yet: nothing was done.`);
      else apps.onApp({ clusters }, act.cmd, t.app, cx, t.detail);
    } else if (act.domain === "custom") custom.choose(self, act.custom, cx, { ...of, strict: t.strict, prod: t.prod });
  };
  const to = bar();
  if (to) send(to, { run: go }); else tell("error", "The top bar is hidden: nothing was done.");
}

/** Runs one of acts.js, from ⌘K itself: it reads the cluster first, and `close` is called just before anything opens. */
export const act = ({ act, target, args }, cx, close) => openAct(act.act, target, argsOf(act, args), cx, { before: () => { if (target.ctx !== ctx()) setCtx(target.ctx); close(); } });

/** Where a sentence only leads: an incident, a question. */
export function lead(go) {
  if (go.do === "incident") showIncident(go.id);
  else if (go.do === "rights") { setShared("kommand.security", { tab: "rights", question: go.question, ctx: ctx(), at: Date.now() }); nav.show("security"); }
}
