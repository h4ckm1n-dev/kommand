// Opens an act of logic/acts.js: the dialog that asks, the view that answers or the command's window. Most read the cluster
// first, so openAct is awaited: {ok: true} once it is open, {ok: false, message, raw} when it can't be, with nothing opened.
// `before()` runs just before anything opens or shows: the window it is asked from closes itself there, not sooner, since
// its work stops with it. Nothing is changed from here: a change is only sent by the dialogs, once confirmed.
import { openOverlay, setShared, notify } from "herdr";
import { call, setNs } from "../api.js";
import { confirmSpec } from "./confirm.js";
import { editSpec } from "./edit.js";
import { textSpec } from "./text.js";
import { openRun } from "./run.js";
import * as nav from "./nav.js";

const OK = { ok: true };
const no = (message, raw = null) => ({ ok: false, message, raw });
const query = (o) => new URLSearchParams(Object.entries(o).map(([k, v]) => [k, v ?? ""]));

/** A field to change, as kommandd takes it (/v1/propose). */
const CHANGES = {
  image: (r) => ({ do: "image", ...r }),
  pause: () => ({ do: "pause", on: true }),
  resume: (_r, t) => ({ do: t.kind === "Deployment" ? "pause" : "suspend", on: false }),
  suspend: () => ({ do: "suspend", on: true }),
  env: (r) => ({ do: "env", ...r }),
  limits: (r) => ({ do: "resources", ...r }),
  requests: (r) => ({ do: "resources", ...r }),
  hpa: (r) => ({ do: "hpa", ...r }),
  label: (r) => ({ do: "meta", ...r }),
  annotate: (r) => ({ do: "meta", ...r }),
  resize: (r) => ({ do: "storage", ...r }),
};
async function propose(change, t, before) {
  const r = await call("POST", "/v1/propose", { ctx: t.ctx, res: t.res, ns: t.ns ?? "", name: t.name, uid: t.uid ?? null, change });
  if (!r.ok) return no(r.message, r.raw);
  if (typeof r.data?.yaml !== "string" || typeof r.data.base !== "string") return no("Unexpected answer from kommandd");
  before();
  openOverlay(editSpec({ ...t, base: r.data.base, proposed: r.data.yaml, note: r.data.note ?? null }));
  return OK;
}

/** What the confirm dialog says of each. */
const WORDS = {
  run: { verb: "Run", button: "Run now", sending: "Starting…", note: "A Job is made now from its template; the schedule doesn't change." },
  evict: { verb: "Evict", button: "Evict", sending: "Evicting…", note: "Refused when a disruption budget forbids it." },
  restart: { verb: "Restart", button: "Restart", sending: "Restarting…", note: "The pod is deleted, and its controller makes another." },
  kill: { verb: "Force the end of", button: "Force the end", sending: "Forcing…" },
  approve: { verb: "Approve", button: "Approve", sending: "Approving…" },
  deny: { verb: "Deny", button: "Deny", sending: "Denying…" },
  clean: { verb: "Clean", button: "Delete these", sending: "Deleting…" },
  create: { verb: "Create", button: "Create", sending: "Creating…" },
  rollback: { verb: "Roll back", button: "Roll back", sending: "Rolling back…" },
  exec: { verb: "Run a command in", button: "Run", sending: "Starting…" },
  download: { verb: "Copy a file from", button: "Copy", sending: "Starting…" },
  upload: { verb: "Copy a file to", button: "Copy", sending: "Starting…", note: "A file already there is replaced." },
};
const ask = (verb, t, send, more = {}) => openOverlay(confirmSpec({ ...t, action: verb, words: WORDS[verb], send, ...more }));

/** Read first: what it will do, and on which very object. */
async function planned(verb, t, before) {
  const r = await call("GET", `/v1/acts/${verb}?${query({ ctx: t.ctx, ns: t.ns, name: t.name })}`);
  if (!r.ok) return no(r.message, r.raw);
  if (!r.data?.uid || (t.uid && t.uid !== r.data.uid)) return no("This object was replaced meanwhile: look at it again");
  before();
  ask(verb, t, { path: `/v1/acts/${verb}`, body: { uid: r.data.uid } }, { lines: r.data.lines ?? [] });
  return OK;
}

async function clean(t, before) {
  const r = await call("GET", `/v1/cleanup?${query({ ctx: t.ctx, name: t.name })}`);
  if (!r.ok) return no(r.message, r.raw);
  const { items = [], more = 0, left = 0 } = r.data ?? {};
  const kept = left ? `${left} finished ${left === 1 ? "object is" : "objects are"} kept: another controller counts on ${left === 1 ? "it" : "them"}.` : null;
  if (!items.length) return no(["Nothing finished to delete here.", kept].filter(Boolean).join(" "));
  before();
  ask("clean", t, { path: "/v1/cleanup", body: { items: items.map((i) => i.id) } }, {
    what: `${items.length} to delete, and nothing else:`,
    lines: [...items.map((i) => ({ text: i.text })), more && { text: `${more} more after these: clean again.`, warn: true }, kept && { text: kept }].filter(Boolean),
  });
  return OK;
}

/** A command in a pod: at once where a shell opens at once, else the name is typed first. */
async function inPod(act, typed, r, t, before) {
  const { verb } = act, exec = verb === "exec";
  const send = exec ? { path: "/v1/actions/exec", body: { uid: t.uid ?? null, ...r } } : { path: "/v1/actions/copy", body: { uid: t.uid ?? null, way: verb, ...r } };
  const title = exec ? r.command.join(" ") : verb === "download" ? `copy ${r.remote} → ${r.local ?? "Downloads"}` : `copy ${r.local} → ${r.remote}`;
  const run = { title, ctx: t.ctx, ns: t.ns, name: t.name, prod: t.prod, again: { verb, target: t, typed } };
  const strict = () => { before(); ask(verb, t, send, { what: title, strict: true, run }); return OK; };
  if (t.strict) return strict();
  const a = await call("POST", send.path, { ctx: t.ctx, ns: t.ns ?? "", name: t.name, ...send.body, confirm: { confirmed: true, typed: null } });
  if (a.status === 412) return strict();
  return a.ok ? openRun(a.data, run, before) : no(a.message, a.raw);
}

/** The Resources table on `res`, in `ns`, sorted. */
function table(res, kind, namespace, find = {}) {
  if (namespace !== null) setNs(namespace);
  setShared("kommand.res", { id: res, kind, namespaced: namespace !== null });
  setShared("kommand.find", { res, filter: "", ...find, at: Date.now() });
  nav.show("resources");
}

async function browse(t, cx, before) {
  const r = await call("GET", `/v1/relations?${query({ ask: "urls", ctx: t.ctx, res: t.res, ns: t.ns, name: t.name })}`);
  if (!r.ok) return no(r.message, r.raw);
  const urls = r.data?.urls ?? [];
  if (!urls.length) return no("No address to open: this Ingress names no exact host");
  cx.open_url(urls[0]);
  before();
  if (urls.length > 1) notify({ level: "info", title: "Kommand", body: `Opened ${urls[0]}. Also: ${urls.slice(1, 6).join(", ")}${urls.length > 6 ? "…" : ""}` });
  return OK;
}

/** `target` {ctx, res, kind, ns, name, uid?, readOnly, prod, strict}; `typed`: what was typed, by argument name. */
export async function openAct(act, target, typed, cx, { before = () => {} } = {}) {
  const wrong = act.why(target, typed);
  if (wrong) return no(wrong);
  const r = act.read(typed), { verb } = act;
  const t = { ctx: target.ctx, res: target.res, kind: target.kind, ns: target.ns ?? "", name: target.name, uid: target.uid, prod: Boolean(target.prod), strict: target.strict !== false };
  if (Object.hasOwn(CHANGES, verb)) return propose(CHANGES[verb](r, t), t, before);
  switch (verb) {
    case "run": case "evict": case "restart": case "kill": case "approve": case "deny": return planned(verb, t, before);
    case "clean": return clean(t, before);
    case "exec": case "download": case "upload": return inPod(act, typed, r, t, before);
    case "browse": return browse(t, cx, before);
    case "create":
      before();
      ask(verb, { ...t, res: "v1/namespaces", kind: "Namespace", ns: "", name: r.name }, { path: "/v1/namespaces", body: {} });
      return OK;
    case "rollback": // the key's own request (`undo`), with a revision
      before();
      ask(verb, t, { path: "/v1/actions/undo", body: { res: t.res, to_revision: r.revision } }, { action: "undo", what: r.revision ? `To revision ${r.revision}.` : "To the revision before this one." });
      return OK;
    case "uses": case "owner":
      before();
      openOverlay(textSpec({ ctx: t.ctx, prod: t.prod, title: `${verb === "uses" ? "Who uses" : "What made"} ${t.kind} ${t.name}`, path: "/v1/relations", query: { ask: verb, res: t.res, ns: t.ns, name: t.name }, empty: "Nothing in this namespace uses it." }));
      return OK;
    case "quota":
      before();
      table("v1/resourcequotas", "ResourceQuota", t.name);
      return OK;
    case "top":
      before();
      table(`v1/${r.what}`, r.what === "pods" ? "Pod" : "Node", r.what === "pods" ? "" : null, { sort: r.by === "cpu" ? "CPU" : "MEM", desc: true });
      return OK;
  }
  return no(`${verb}: not built`);
}
