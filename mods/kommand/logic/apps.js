// Applications, the pure parts (test/apps.test.js): the lines of an app's detail, layer by layer, which of
// them hang together (a host → its service → the workload → its config, certificate and storage), and where
// each goes on the drawing; the list's sections, the fleet's shares, what to do next.
import { lasting } from "./triage.js";
import { gaugeText, percent } from "./charts.js";

const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;

/** "expires in 43 d", "expired 2 d ago", or "" without a date. */
export function expiry(notAfter, now = Date.now()) {
  const t = Date.parse(notAfter ?? "");
  if (Number.isNaN(t)) return "";
  const d = Math.floor((t - now) / 86400000);
  return d < 0 ? `expired ${-d} d ago` : `expires in ${d} d`;
}

function workloadText(w) {
  if (w.schedule) return { text: w.suspended ? `${w.schedule} · suspended` : w.schedule, tone: w.suspended ? "warn" : null };
  if (w.desired === 0) return { text: "stopped (0 replicas)", tone: null };
  return { text: `${w.ready}/${w.desired} ready`, tone: w.ready < w.desired ? "warn" : "ok" };
}

const AWAY = "no service of this application";
const loads = (n) => plural(n, "workload", "workloads");
const ref = (o) => ({ kind: o.kind, res: o.res, namespace: o.namespace, name: o.name });
const id = (kind, ns, name) => `${kind}/${ns ?? ""}/${name}`;
const keyOf = (o) => id(o.kind, o.namespace, o.name);

/**
 * The detail as lines, in reading order: {head} titles, and objects {key, ref, text, tone, to} where `to`
 * are the keys of the lines it leads to. Empty layers give no title. An address or a service that reaches
 * nothing of this app says so (`blind`: the services could not be read).
 */
export function linesOf(d, now = Date.now(), blind = false) {
  if (!d) return [];
  const out = [];
  const layer = (head, list, line) => {
    if (!Array.isArray(list) || !list.length) return;
    out.push({ head }, ...list.map((o) => ({ key: keyOf(o), ref: ref(o), to: [], tone: null, ...line(o) })));
  };
  const inNs = (o, slugs) => (slugs ?? []).map((s) => id(s.split("/")[0], o.namespace, s.split("/")[1]));
  const services = d.services ?? [];
  if (d.incidents?.length) out.push({ head: "Problems" }, ...d.incidents.map((i) => ({ key: `incident/${i.id}`, incident: i, text: i.cause, tone: i.severity === "critical" ? "bad" : "warn", to: [] })));
  layer("Entry points", d.routes, (r) => ({
    hosts: r.hosts ?? [],
    tone: r.missing?.length ? "warn" : null,
    text: (r.missing?.length ? `service not found: ${r.missing.join(", ")} · ` : r.services?.length ? "" : `${blind ? "service not read" : AWAY} · `) + ((r.hosts ?? []).map((h) => `${r.tls ? "https" : "http"}://${h}`).join("  ") || "all addresses"),
    to: services.filter((s) => r.services?.includes(`${s.namespace}/${s.name}`)).map(keyOf),
  }));
  layer("Certificates", d.certificates, (c) => ({
    until: Date.parse(c.not_after ?? "") / 1000 || null,
    text: [c.ready ? "valid" : "not ready", expiry(c.not_after, now)].filter(Boolean).join(" · "), tone: c.ready ? "ok" : "bad", from: (d.routes ?? []).filter((r) => r.namespace === c.namespace && c.routes?.includes(r.name)).map(keyOf),
  }));
  layer("Services", services, (s) => ({
    text: s.dangling ? "no pod behind it" : [(s.ports ?? []).map((p) => `:${p}`).join(" "), !s.workloads?.length && "no workload of this application"].filter(Boolean).join(" · "), tone: s.dangling ? "warn" : null, to: inNs(s, s.workloads),
  }));
  layer("Workloads", d.workloads, (w) => ({ ...workloadText(w), images: w.images ?? [], usage: w.usage ?? null, ready: w.ready ?? null, desired: w.desired ?? null }));
  layer("Configuration", d.config, (c) => ({ users: c.workloads?.length ?? 0, text: `used by ${loads(c.workloads?.length ?? 0)}`, from: inNs(c, c.workloads) }));
  layer("Storage", d.storage, (c) => ({ text: [c.phase, c.capacity, c.class].filter(Boolean).join(" · "), tone: c.phase === "Bound" ? "ok" : "warn", from: inNs(c, c.workloads) }));
  // every edge read from its source: `from` turned into the other line's `to`
  const at = new Map(out.filter((l) => l.key).map((l) => [l.key, l]));
  for (const l of out) for (const k of l.from ?? []) at.get(k)?.to.push(l.key);
  return out;
}

/** The keys on the same path as `key`: all it leads to, and all that leads to it (itself included). */
export function pathOf(lines, key) {
  const seen = new Set([key]), to = new Map(), from = new Map();
  for (const l of lines) if (l.key) { to.set(l.key, l.to ?? []); for (const k of l.to ?? []) from.set(k, [...(from.get(k) ?? []), l.key]); }
  const walk = (next) => {
    const todo = [key], done = new Set(todo);
    while (todo.length) for (const k of next(todo.pop())) if (!done.has(k)) { done.add(k); seen.add(k); todo.push(k); }
  };
  walk((k) => to.get(k) ?? []);
  walk((k) => from.get(k) ?? []);
  return seen;
}

const RESTARTABLE = new Set(["Deployment", "StatefulSet", "DaemonSet"]);
const named = (w) => `${w.kind} ${w.namespace}/${w.name}`;

/** What a restart of the whole app touches (kommandd has the same rule): {workloads: ids, lines} for the dialog. */
export function restartOf(d) {
  const up = (d?.workloads ?? []).filter((w) => RESTARTABLE.has(w.kind) && w.desired !== 0);
  const of = up.filter((w) => w.strategy !== "OnDelete"), byHand = up.filter((w) => w.strategy === "OnDelete");
  // rolling keeps a Deployment served; Recreate stops every pod first, the two others replace theirs in place
  const cuts = (w) => w.kind !== "Deployment" || w.strategy === "Recreate";
  const first = [...of.filter(cuts), ...of.filter((w) => !cuts(w))];
  return {
    workloads: of.map((w) => id(w.kind, w.namespace, w.name)),
    lines: [
      ...first.map((w) => ({ warn: cuts(w), text: named(w) + (w.strategy === "Recreate" ? ": everything stops, then restarts" : cuts(w) ? ": possible outage" : "") })),
      ...byHand.map((w) => ({ text: `${named(w)}: not restarted (OnDelete, delete its pods)` })),
    ],
  };
}

/** What a sync would do, as Argo CD last compared it. */
export function syncOf(d) {
  const g = d?.git ?? {}, drift = g.drift ?? [], prune = g.prune ?? [], hooks = g.hooks ?? [];
  return [
    { text: `Source: ${[g.path, g.branch].filter(Boolean).join(" on ")}` },
    ...(hooks.length ? [{ warn: true, text: `Also reruns: ${hooks.join(", ")}` }] : []),
    { text: drift.length ? `To apply: ${drift.join(", ")}` : "No difference known to Argo CD: everything is applied again." },
    ...(prune.length ? [{ warn: true, text: `Gone from git, left in place: ${prune.join(", ")}` }] : []),
  ];
}

/** The keys that act on the app selected in the list. */
export const APP_KEYS = [
  { key: "l", glyph: "l", cmd: "logs", label: "logs" },
  { key: "ctrl-r", glyph: "ctrl-r", cmd: "app-restart", label: "restart all" },
  { key: "ctrl-s", glyph: "ctrl-s", cmd: "app-sync", label: "sync" },
];

/** What `key` does on the whole app: {cmd}, {disabled: why}, or null when it means nothing for it. */
export function appAction(key, app, d, readOnly) {
  const a = APP_KEYS.find((k) => k.key === key);
  if (!a || !app || (a.cmd === "app-sync" ? app.origin !== "argo" : !app.workloads)) return null;
  if (a.cmd !== "logs" && readOnly) return { disabled: "Read-only: this cluster refuses any change." };
  if (!d) return { disabled: "Loading the application…" };
  if (a.cmd === "app-restart" && !restartOf(d).workloads.length) return { disabled: "Nothing to restart: no workload is running." };
  return { cmd: a.cmd };
}

const ORIGIN = { argo: "Argo CD", helm: "Helm", label: "labels", namespace: "namespace" };
export const originOf = (a) => ORIGIN[a.origin] ?? "";

/** "3/3", or "" when nothing runs. */
export const readyOf = (a) => (a.workloads ? `${a.ready}/${a.workloads}` : "");

/** Without a problem and running nothing: no workload, or all set to 0. Left out of the list until asked for, and not counted. */
export const isIdle = (a) => !a.workloads && a.level === "ok";

/** Sources that don't change how an app is doing; any other one unread and nothing can be called healthy. */
const HARMLESS = new Set(["PersistentVolumeClaim"]);
export const unreadIn = (sources) => (Array.isArray(sources) ? sources : []).some((x) => x.state !== "ok" && x.state !== "absent" && !HARMLESS.has(x.kind));

/** Those whose name, namespaces, addresses or reason hold every word typed. */
export function filterApps(apps, text) {
  const words = String(text ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  return words.length ? apps.filter((a) => { const all = [a.name, ...(a.namespaces ?? []), ...(a.hosts ?? []), a.reason].join(" ").toLowerCase(); return words.every((w) => all.includes(w)); }) : apps;
}

/** Those listed: what runs or has a problem; the others when asked for, searched for, or selected. */
export const shownApps = (apps, { idle = false, query = "", id = "" } = {}) => filterApps(apps, query).filter((a) => idle || query.trim() || !isIdle(a) || a.id === id);

/** What tells apart the apps of one name: id → its namespaces (and origin when they are the same too). */
export function twinsOf(apps) {
  const by = (f) => { const m = new Map(); for (const a of apps) m.set(f(a), (m.get(f(a)) ?? 0) + 1); return m; };
  const where = (a) => placesOf(a) || originOf(a), names = by((a) => a.name), both = by((a) => `${a.name}\n${where(a)}`);
  const from = (a) => (a.origin === "argo" ? `${originOf(a)}, ${a.id.slice(5).split("/")[0]}` : originOf(a)); // two Argo CD namespaces may each have one
  return new Map(apps.filter((a) => names.get(a.name) > 1).map((a) => [a.id, both.get(`${a.name}\n${where(a)}`) > 1 ? `${where(a)} (${from(a)})` : where(a)]));
}
/** "shop-prod", "a, b and 3 more". */
export const placesOf = (a) => few(a.namespaces ?? [], 2);

// ---- the list ----------------------------------------------------------------------------------

/** The list's rows: {head, n} titles and {app}; what needs a look, what runs, what runs nothing. Order kept. */
export function rowsOf(apps, unread = false) {
  const hurt = [], fine = [], idle = [];
  for (const a of apps ?? []) (a.level !== "ok" ? hurt : isIdle(a) ? idle : fine).push(a);
  return [["Look at first", hurt], [unread ? "Not checked" : "Running", fine], ["Nothing running", idle]]
    .flatMap(([head, l]) => (l.length ? [{ head, n: l.length }, ...l.map((app) => ({ app }))] : []));
}

/** The reason without the app's name, already on the line: "degraded · jobs: 0/1 ready". */
export const reasonOf = (a) => {
  const r = String(a?.reason ?? "");
  const rest = r.startsWith(a?.name) ? r.slice(a.name.length) : "";
  return /^:? /.test(rest) ? rest.replace(/^(: | is | )/, "") : r;
};

/** The incidents of the context by id, and Argo CD's sync trouble by application id. */
export function incidentIndex(incidents) {
  const byId = new Map(), sync = new Map();
  for (const i of Array.isArray(incidents) ? incidents : []) {
    byId.set(i.id, i);
    if (i.rule === "argo_sync") sync.set(`argo:${i.subject?.namespace}/${i.subject?.name}`, i.severity === "critical" ? "failed" : "drift");
  }
  return { byId, sync };
}

const add = (l, f) => l.reduce((n, a) => n + (f(a) || 0), 0);

/** How an app stands against git: "failed", "drift", "same", or "unknown". `sync`: what the incidents say, for a kommandd that doesn't send `git`. */
export function gitOf(a, sync) {
  if (!a.git) return sync?.get(a.id) ?? "unknown";
  return a.git.failed ? "failed" : a.git.sync === "OutOfSync" ? "drift" : a.git.sync === "Synced" && a.git.failed === false ? "same" : "unknown";
}
/** Argo CD's word on an app's health when it isn't Healthy; null when it is, or isn't sent. */
export function healthWord(git) {
  if (!git || git.health === undefined || git.health === "Healthy") return null;
  return { Progressing: "rolling out", Suspended: "paused", Degraded: "degraded", Missing: "missing resources" }[git.health] ?? "unknown";
}

/** The fleet: how many run, their health and (Argo CD) how they stand against git, as donut parts. What isn't known is a part of its own. */
export function fleetOf(apps, sync = null) {
  const live = apps.filter((a) => !isIdle(a)), of = (level) => live.filter((a) => a.level === level && (level !== "ok" || !healthWord(a.git))).length;
  const argo = apps.filter((a) => a.origin === "argo"), at = (k) => argo.filter((a) => gitOf(a, sync) === k).length;
  const [bad, warn, ok, failed, drift, unknown, same] = [of("critical"), of("warning"), of("ok"), at("failed"), at("drift"), at("unknown"), at("same")], open = live.length - bad - warn - ok;
  return {
    total: apps.length, live: live.length, idle: apps.length - live.length, ok, hurt: bad + warn, workloads: add(apps, (a) => a.workloads), ready: add(apps, (a) => a.ready),
    hosts: new Set(apps.flatMap((a) => a.hosts ?? [])).size,
    health: [{ n: bad, tone: "bad", label: "critical" }, { n: warn, tone: "warn", label: "to watch" }, { n: open, tone: null, label: "in progress, paused or unknown" }, { n: ok, tone: "ok", label: "healthy" }],
    git: argo.length ? { total: argo.length, same, unknown, parts: [{ n: failed, tone: "bad", label: "failed" }, { n: drift, tone: "warn", label: "different from git" }, { n: unknown, tone: null, label: "unknown" }, { n: same, tone: "ok", label: "same as git" }] } : null,
  };
}

// ---- the selected app --------------------------------------------------------------------------

/**
 * Its workloads' CPU and memory added up; a request or a limit only when every one measured has it. `measured` of
 * `of`: one stopped, or a CronJob, has nothing to measure. Null when nothing should be running.
 */
export function usageOf(d) {
  const up = (d?.workloads ?? []).filter((w) => w.usage || (w.desired !== 0 && w.desired != null)), all = up.map((w) => w.usage).filter(Boolean);
  if (!up.length) return null;
  const sum = (k, f) => (all.length && all.every((u) => typeof u[k]?.[f] === "number") ? add(all, (u) => u[k][f]) : null);
  const of = (k) => ({ used: sum(k, "now"), request: sum(k, "request"), limit: sum(k, "limit") });
  return { measured: all.length, of: up.length, cpu: of("cpu"), mem: of("mem") };
}

/** One of its lines, in words. A missing limit may be one workload's only: never "no limit". */
export function amountText({ used, request, limit }, fmt) {
  if (used === null) return "not measured";
  if (limit !== null) return gaugeText({ used, request, limit }, fmt);
  return `${fmt(used)}, ${request !== null ? `${percent(used, request)} of the request (${fmt(request)}), ` : ""}incomplete limits`;
}

const isHealth = (i) => String(i.id).startsWith("argo_health:");
/** The incident to read: the one of object `ref` when it has one, else the first that says more than Argo CD's "degraded". */
export function causeIn(d, ref = null) {
  const l = d?.incidents ?? [], own = ref && `:${ref.kind}:${ref.namespace ?? ""}/${ref.name}`;
  return (own && l.find((i) => String(i.id).endsWith(own))) || l.find((i) => !isHealth(i)) || l[0] || null;
}

const few = (l, n = 3) => l.slice(0, n).join(", ") + (l.length > n ? ` and ${l.length - n} more` : "");
/** How it stands against git: {tone, text}, or null when Argo CD doesn't manage it. */
export function gitText(d) {
  const g = d?.git;
  if (!g) return null;
  const drift = g.drift ?? [], prune = g.prune ?? [], failed = g.failed ?? ((d.incidents ?? []).some((i) => i.severity === "critical" && String(i.id).startsWith("argo_sync:")) || null);
  const apart = [drift.length && `Different from git: ${few(drift)}`, prune.length && `Gone from git: ${few(prune)}`].filter(Boolean).join(" · ");
  const same = !apart && g.sync === "Synced", now = apart || (same ? "Same as git" : g.sync === "OutOfSync" ? "Different from git" : "Difference from git unknown");
  if (failed) return { tone: "bad", text: `The last sync failed · ${now}` };
  return { tone: same ? null : "warn", text: same && failed === null ? `${now}, last sync not read` : now };
}

/** Since when its worst problem lasts ("for 1 d", "for at least 6 min"), "" when unknown. */
export function sinceOf(d, byId, now = Date.now()) {
  const i = byId?.get(causeIn(d)?.id);
  return typeof i?.since === "number" ? lasting(i, now) : "";
}

const onlyDrift = (d) => d?.incidents?.length > 0 && d.incidents.every((i) => i.severity === "warning" && i.id?.startsWith("argo_sync:"));

/** The next step on an app: {key, glyph, label}. A cause to read, else a difference to bring in, else its logs. */
export function nextOf(app, d, readOnly) {
  if (!app || !d) return null;
  const can = (k) => { const a = appAction(k, app, d, readOnly); return a && !a.disabled; };
  // Kommand never prunes: a sync brings nothing when all that differs is gone from git
  const leftovers = d.git?.prune?.length > 0 && !d.git.drift?.length;
  if (!leftovers && (onlyDrift(d) || (!d.incidents?.length && d.git?.sync === "OutOfSync")) && can("ctrl-s")) return { key: "ctrl-s", glyph: "ctrl-s", label: "Sync with git" };
  if (d.incidents?.length) return { key: "gd", glyph: "gd", label: "See the cause in Triage" };
  return can("l") ? { key: "l", glyph: "l", label: "Read its logs" } : null;
}

// ---- the drawing -------------------------------------------------------------------------------

const COLUMNS = [[["Entry points", "Certificates"], 1.2], [["Services"], 0.95], [["Workloads"], 1.3], [["Configuration", "Storage"], 1.2]];
const NARROW = [[["Entry points", "Certificates", "Services"], 1], [["Workloads", "Configuration", "Storage"], 1.1]]; // four would be unreadable
const QUIET = new Set(["Configuration", "Storage"]);
const GAP = 32, BETWEEN = 8, HEAD_H = 24, WIDEST = 320, FOUR = 680, CAP = 30;
const heightOf = (head, l) => ({ "Entry points": 52, Services: l.tone ? 52 : 34, Certificates: 52, Workloads: l.usage ? 88 : 52 }[l.more ? "" : head] ?? 34);

/**
 * Where each object goes, `width` px wide: from the addresses (left) to what the pods read and store (right),
 * each column in the order of what leads to it so that few lines cross, the workloads not ready first. Empty columns leave their room.
 * → {nodes: [{line, head, x, y, w, h}] in reading order, heads: [{text, n, x, y}], edges: [{from, to, quiet, side, d: [x1, y1, x2, y2]}], width, height}.
 * `quiet` edges (config, storage) are drawn only on the selected path: every pod reads several. `side`: both ends in one
 * column, joined in the gap at its right (1) or left (-1). A layer draws CAP objects, what is wrong first; a last line says how many more there are.
 */
export function mapOf(lines, width) {
  const layers = new Map();
  let head = null;
  for (const l of lines) { if (l.head) layers.set(head = l.head, []); else if (!l.incident) layers.get(head)?.push(l); }
  const cols = (width < FOUR ? NARROW : COLUMNS).map(([heads, share]) => ({ share, layers: heads.filter((h) => layers.get(h)?.length).map((h) => [h, layers.get(h)]) })).filter((c) => c.layers.length);
  const sum = add(cols, (c) => c.share), room = Math.max(0, width - GAP * Math.max(1, cols.length - 1)); // one column keeps room for its side lines
  const nodes = [], heads = [], at = new Map(), rank = new Map();
  let x = 0, height = 0;
  for (const [i, c] of cols.entries()) {
    const w = Math.floor(Math.min(WIDEST, (room * c.share) / sum));
    let y = 0;
    for (const [text, list] of c.layers) {
      heads.push({ text, n: list.length, x, y });
      y += HEAD_H;
      const hurt = (l) => l.tone === "warn" || l.tone === "bad", lead = (l) => text === "Workloads" && hurt(l);
      const kept = list.length > CAP ? [...list.filter(hurt), ...list.filter((l) => !hurt(l))].slice(0, CAP) : list;
      const first = new Map(kept.map((l, i) => [l, (lead(l) ? 0 : 1e13) + (rank.get(l.key) ?? 1e6) * 1e6 + i]));
      const shown = [...kept].sort((a, b) => first.get(a) - first.get(b));
      if (kept.length < list.length) {
        const drawn = new Set(kept), rest = list.filter((l) => !drawn.has(l)), bad = rest.filter(hurt).length;
        shown.push({ key: `more/${text}`, more: rest[0].ref, to: [], tone: bad ? "warn" : null, text: `and ${rest.length} more${bad ? `, ${bad} to look at` : ""}` });
      }
      for (const line of shown) {
        const n = { line, head: text, col: i, x, y, w, h: heightOf(text, line), quiet: QUIET.has(text) };
        nodes.push(n); at.set(line.key, n);
        for (const k of line.to) if (!rank.has(k)) rank.set(k, nodes.length);
        y += n.h + BETWEEN;
      }
      y += 12;
    }
    height = Math.max(height, y);
    x += w + GAP;
  }
  const last = cols.length - 1;
  const edges = nodes.flatMap((a) => a.line.to.map((k) => at.get(k)).filter((b) => b && b.col >= a.col).map((b) => {
    const side = b.col > a.col ? 0 : a.col && a.col === last ? -1 : 1, x1 = side < 0 ? a.x : a.x + a.w;
    return { from: a.line.key, to: b.line.key, quiet: b.quiet, side, d: [x1, a.y + a.h / 2, side ? x1 : b.x, b.y + b.h / 2] };
  }));
  return { nodes, heads, edges, width: Math.max(0, x - GAP), height };
}
