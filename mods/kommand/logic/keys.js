// One key, one action, in every Kommand view (spec §1b): l logs, p previous logs, s shell, y YAML,
// d describe, e edit, h rollout history, c replicas, ctrl-r restart, u undo the rollout, f port-forward,
// n YAML in nvim, ctrl-e edit in nvim, ctrl-l logs in nvim, v events, m metrics, b debug (kubectl debug), ctrl-s Argo CD sync
// (Applications), on a node o cordon or uncordon, t taints, ctrl-o drain; i rights (ServiceAccount), ctrl-t scan its images, ctrl-n renew (Certificate),
// ctrl-g refresh and = differences (Argo CD app), ctrl-k seal (Secret), ! the actions of kommandd.toml; ctrl-d delete, ↵ open (YAML), / filter, : resources,
// a attach to the main process; in the Resources table x marks a row, ctrl-x all those up to here (then ctrl-d, ctrl-r, c or o act on them all),
// ctrl-z keeps only what is wrong, ctrl-y creates from YAML; w wide, [ ] page, shift-<letter> sort.
// Helm's screen gives them the same meaning on a release (↵ y manifest, e upgrade, h revisions, u roll back, = differences,
// ctrl-d uninstall) and adds ctrl-v values; ctrl-g reads the screen again (Helm, Security). j, k and g stay free for moving, as in Vim.
// Which kinds each acts on lives here too. Pure (test/keys.test.js).

const MAP = {
  l: { cmd: "logs", label: "logs" },
  p: { cmd: "previous", label: "prev. logs" },
  s: { cmd: "shell", label: "shell" },
  y: { cmd: "yaml", label: "YAML" },
  enter: { cmd: "yaml", label: "YAML" }, // in Resources, `into` for a kind that leads somewhere (LEADS)
  d: { cmd: "describe", label: "describe" },
  e: { cmd: "edit", label: "edit" },
  h: { cmd: "history", label: "history" },
  c: { cmd: "scale", label: "replicas" },
  "ctrl-r": { cmd: "restart", label: "restart" },
  "ctrl-s": { cmd: "sync", label: "sync" },
  n: { cmd: "nvim", label: "nvim" },
  "ctrl-e": { cmd: "nvim-edit", label: "edit in nvim" },
  "ctrl-l": { cmd: "nvim-logs", label: "logs in nvim" },
  u: { cmd: "undo", label: "undo rollout" },
  f: { cmd: "forward", label: "forward" },
  v: { cmd: "events", label: "events" },
  m: { cmd: "metrics", label: "CPU/mem" },
  b: { cmd: "debug", label: "debug" },
  o: { cmd: "cordon", label: "cordon/uncordon" },
  t: { cmd: "taint", label: "taints" },
  "ctrl-o": { cmd: "drain", label: "drain" },
  i: { cmd: "access", label: "rights" },
  "ctrl-t": { cmd: "scan", label: "scan" },
  "ctrl-n": { cmd: "renew", label: "renew" },
  "ctrl-g": { cmd: "refresh", label: "refresh" },
  "=": { cmd: "differences", label: "diff" },
  "ctrl-k": { cmd: "seal", label: "seal" },
  "!": { cmd: "custom", label: "actions" },
  "ctrl-d": { cmd: "delete", label: "delete" },
  "/": { cmd: "filter", label: "filter" },
  ":": { cmd: "resources", label: "resources" },
  w: { cmd: "wide", label: "columns" },
  a: { cmd: "attach", label: "attach" },
  x: { cmd: "mark", label: "mark" },
  "ctrl-x": { cmd: "marks", label: "mark up to here" },
  "ctrl-z": { cmd: "faults", label: "only faults" },
  "ctrl-y": { cmd: "create", label: "from YAML" },
  "cmd-s": { cmd: "save", label: "save as CSV" },
  "[": { cmd: "page", dir: -1, label: "page" },
  "]": { cmd: "page", dir: 1, label: "page" },
};

/** Only in the Resources table: from an object to the table of what it holds, of what made it, of its node. */
/** What several marked objects can go through together. */
export const MANY = new Set(["delete", "restart", "scale", "cordon"]);
const TRAVEL = { enter: "into", gu: "up", go: "node" };
const TRAVELS = { up: { cmd: "up", label: "what made it" }, node: { cmd: "node", label: "its node" } };
/** What ↵ shows, by resource without its version (kommandd's `leads_to` finds which ones). */
const LEADS = { ...Object.fromEntries(["apps/deployments", "apps/statefulsets", "apps/daemonsets", "apps/replicasets", "batch/jobs", "services", "replicationcontrollers", "nodes", "namespaces"].map((k) => [k, "pods"])),
  "batch/cronjobs": "jobs", "autoscaling/horizontalpodautoscalers": "what it scales", "cert-manager.io/certificates": "its Secret", "bitnami.com/sealedsecrets": "its Secret" };
/** "apps/v1/deployments" → "apps/deployments", "v1/nodes" → "nodes". */
const unversioned = (res) => { const p = String(res ?? "").split("/"); return p.length > 2 ? `${p[0]}/${p[2]}` : p[1]; };
function travel(key, ctx) {
  const cmd = ctx.table && TRAVEL[key], leads = LEADS[unversioned(ctx.res)];
  if (cmd === "into" && ctx.jumps?.includes(ctx.res)) return ctx.hasRow === false ? { disabled: "No row selected", label: "your jump" } : { cmd, label: "your jump" }; // [[jumps]] of kommandd.toml
  if (cmd === "into" && ctx.res === "v1/pods") return ctx.hasRow === false ? { disabled: "No row selected", label: "containers" } : { cmd: "containers", label: "containers" };
  if (!cmd || (cmd === "into" && !leads)) return null;
  if (cmd === "node" && ctx.res !== "v1/pods") return { disabled: "Its node: only a pod has one", na: true };
  const a = cmd === "into" ? { cmd, label: leads } : { ...TRAVELS[cmd] };
  return ctx.hasRow === false ? { disabled: "No row selected", label: a.label } : a;
}

export const WORKLOADS = new Set(["Deployment", "StatefulSet", "DaemonSet", "ReplicaSet", "Job"]);
export const ROLLABLE = new Set(["Deployment", "StatefulSet", "DaemonSet"]);
const SCALABLE = new Set(["Deployment", "StatefulSet", "ReplicaSet"]);
const isNode = (k) => k === "Node";
/** A resource's kind when it is Kubernetes' own; null for a CRD that shares its name (a Knative Service). */
export const coreKind = (res) => (/^(v1|apps\/v1|batch\/v1)\//.test(res?.id ?? "") ? res.kind : null);
const HAS_IMAGES = new Set(["Pod", "CronJob", ...WORKLOADS]);
/** An operator's own kind, by its API group: another group may use the same name. */
const isCrd = (res, group, plural) => typeof res === "string" && res.startsWith(`${group}/`) && res.endsWith(`/${plural}`);
/** cmd → [kinds it acts on (core kind, resource id, context), why not elsewhere]. */
const ONLY = {
  logs: [(k) => k === "Pod" || WORKLOADS.has(k), "Logs: pod or workload"],
  "nvim-logs": [(k) => k === "Pod" || WORKLOADS.has(k), "Logs: pod or workload"],
  previous: [(k) => k === "Pod", "Previous logs: only on a pod"],
  shell: [(k) => k === "Pod" || ROLLABLE.has(k), "Shell: pod or workload"],
  history: [(k) => ROLLABLE.has(k), "History: Deployment, StatefulSet or DaemonSet"],
  undo: [(k) => ROLLABLE.has(k), "Undo the rollout: Deployment, StatefulSet or DaemonSet"],
  sync: [() => false, "Sync: in Applications, on an Argo CD application"],
  restart: [(k) => ROLLABLE.has(k), "Restart: Deployment, StatefulSet or DaemonSet"],
  scale: [(k, _res, ctx) => SCALABLE.has(k) || Boolean(ctx.scalable), "Replicas: a kind that has some to change"],
  attach: [(k) => k === "Pod", "Attach: only to a pod"],
  mark: [(_k, _res, ctx) => Boolean(ctx.table), "Marks: in Resources"],
  marks: [(_k, _res, ctx) => Boolean(ctx.table), "Marks: in Resources"],
  faults: [(_k, _res, ctx) => Boolean(ctx.table), "Only faults: in Resources"],
  create: [(_k, _res, ctx) => Boolean(ctx.table), "From YAML: in Resources"],
  save: [(_k, _res, ctx) => Boolean(ctx.table), "Save a table: in Resources"],
  forward: [(k) => k === "Pod" || k === "Service" || ROLLABLE.has(k), "Forward: pod, service or workload"],
  events: [(k) => k !== "Event", "Events: already shown"],
  metrics: [(k) => k === "Pod" || isNode(k) || ROLLABLE.has(k), "CPU and memory: pod, node or workload"],
  debug: [(k) => k === "Pod" || isNode(k), "Debug: pod or node"],
  cordon: [isNode, "Cordon or uncordon: only a node"],
  taint: [isNode, "Taints: only on a node"],
  drain: [isNode, "Drain: only a node"],
  access: [(k) => k === "ServiceAccount", "Rights: only on a ServiceAccount"],
  scan: [(k) => HAS_IMAGES.has(k), "Scan: pod or workload"],
  seal: [(k) => k === "Secret", "Seal: only on a Secret"],
  renew: [(_k, res) => isCrd(res, "cert-manager.io", "certificates"), "Renew: only on a Certificate"],
  refresh: [(_k, res) => isCrd(res, "argoproj.io", "applications"), "Refresh: only on an Argo CD application"],
  differences: [(_k, res) => isCrd(res, "argoproj.io", "applications"), "Diff: only on an Argo CD application"],
  custom: [(_k, _res, ctx) => Boolean(ctx.custom), "No action for this kind in kommandd.toml"],
};
// refused on a read-only cluster (logs, YAML, describe, history are reads)
const WRITES = new Set(["attach", "shell", "delete", "edit", "nvim-edit", "scale", "restart", "undo", "forward", "debug", "cordon", "taint", "drain", "renew", "refresh"]);
const ON_ROW = new Set(["attach", "nvim", "nvim-edit", "nvim-logs", "logs", "previous", "shell", "yaml", "describe", "edit", "history", "scale", "restart", "undo", "forward", "events", "delete", "metrics", "debug", "cordon", "taint", "drain", "access", "scan", "seal", "renew", "refresh", "differences", "custom"]);

/**
 * What `key` does here. `ctx`: {table (true: the Resources table, where ↵ goes down), res (its resource id), custom (kommandd.toml has actions for it), kind (the row's kind; `hasPod: true` stands for "Pod"), readOnly, ctx
 * (the context's name), hasRow (false: no row selected)}. Answers {cmd, label, …}, {disabled: why, na}
 * (`na`: never for this kind, so no hint is shown), or null when the key means nothing in Kommand.
 */
export function actionFor(key, ctx = {}) {
  const sort = /^shift-([a-z])$/.exec(key ?? "");
  if (sort) return { cmd: "sort", letter: sort[1], label: "sort" };
  const go = travel(key, ctx);
  if (go) return go;
  const a = MAP[key];
  if (!a) return null;
  const kind = ctx.kind ?? (ctx.hasPod ? "Pod" : null);
  const only = ONLY[a.cmd];
  if (only && !only[0](kind, ctx.res, ctx)) return { disabled: only[1], na: true };
  if (WRITES.has(a.cmd) && ctx.readOnly) return { disabled: `Read-only on ${ctx.ctx ?? "this cluster"}` };
  if (ON_ROW.has(a.cmd) && ctx.hasRow === false) return { disabled: "No row selected" };
  return { ...a };
}

/** Every action on an object, for the sentences of ⌘K (logic/language.js): {cmd, key, label, write, fits(core kind, resource id, ctx)}. */
export const OBJECT_ACTIONS = Object.entries(MAP).filter(([, a]) => ON_ROW.has(a.cmd))
  .map(([key, { cmd, label }]) => ({ cmd, key, label, write: WRITES.has(cmd), fits: ONLY[cmd]?.[0] ?? (() => true) }));

/** What a key is called, whatever is selected. */
export const labelOf = (key) => MAP[key]?.label ?? TRAVELS[TRAVEL[key]]?.label ?? (key.startsWith("shift-") ? "sort" : "");

/** The hints under the table, in this order (key, what the key cap shows): on the selected object… */
export const HINTS = [
  { key: "enter", glyph: "↵" },
  { key: "gu", glyph: "gu" },
  { key: "go", glyph: "go" },
  { key: "d", glyph: "d" },
  { key: "e", glyph: "e" },
  { key: "n", glyph: "n" },
  { key: "ctrl-e", glyph: "ctrl-e" },
  { key: "l", glyph: "l" },
  { key: "ctrl-l", glyph: "ctrl-l" },
  { key: "p", glyph: "p" },
  { key: "s", glyph: "s" },
  { key: "a", glyph: "a" },
  { key: "f", glyph: "f" },
  { key: "c", glyph: "c" },
  { key: "ctrl-r", glyph: "ctrl-r" },
  { key: "h", glyph: "h" },
  { key: "u", glyph: "u" },
  { key: "v", glyph: "v" },
  { key: "m", glyph: "m" },
  { key: "b", glyph: "b" },
  { key: "o", glyph: "o" },
  { key: "t", glyph: "t" },
  { key: "ctrl-o", glyph: "ctrl-o" },
  { key: "i", glyph: "i" },
  { key: "ctrl-t", glyph: "ctrl-t" },
  { key: "ctrl-n", glyph: "ctrl-n" },
  { key: "ctrl-g", glyph: "ctrl-g" },
  { key: "=", glyph: "=" },
  { key: "ctrl-k", glyph: "ctrl-k" },
  { key: "!", glyph: "!" },
  { key: "ctrl-d", glyph: "ctrl-d" },
];
/** …and on the table itself. */
export const TABLE_HINTS = [
  { key: "/", glyph: "/" },
  { key: "ctrl-z", glyph: "ctrl-z" },
  { key: "x", glyph: "x" },
  { key: "ctrl-y", glyph: "ctrl-y" },
  { key: "cmd-s", glyph: "⌘S" },
  { key: ":", glyph: ":" },
  { key: "w", glyph: "w" },
  { key: "]", glyph: "[ ]" },
  { key: "shift-a", glyph: "⇧+letter" },
];

const NAMED = new Set(["enter", "escape", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "tab", "backspace", "delete", "space"]);

/**
 * A key event → the name `actionFor` takes. With ctrl/cmd/alt, or a named key, the chord as GPUI spells
 * it ("ctrl-d", "enter"); else the character typed, so `:` and `/` work on any keyboard layout (US
 * `shift-;`, AZERTY `:`), and a capital letter is "shift-<letter>".
 */
export function keyOf(e) {
  const m = e?.modifiers ?? {}, ch = e?.key_char;
  if (m.alt && !m.control && !m.platform && /^[[\]{}|\\@#~]$/.test(ch ?? "")) return ch; // a French keyboard types these with ⌥
  if (m.control || m.platform || m.alt || NAMED.has(e?.key)) return e?.keystroke ?? e?.key ?? "";
  if (typeof ch === "string" && ch.length === 1 && ch.trim()) return /[A-Z]/.test(ch) ? `shift-${ch.toLowerCase()}` : ch;
  return e?.keystroke ?? "";
}
