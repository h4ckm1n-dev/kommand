// Triage, the pure parts (test/triage.test.js): how long ago, what each key does on an incident, the
// bar's counts, the source lines worth showing; and how the incidents are read: those of one cause or one
// symptom together, the most pressing first, the next step. When unsure, two lines: a cause is never hidden.
import { actionFor } from "./keys.js";
import { gaps, inGap } from "./history.js";

/** "< 1 min", "12 min", "3 h", "2 d" since `since` (Unix s), at `now` (ms). */
export function ago(since, now = Date.now()) {
  if (typeof since !== "number") return "";
  const s = Math.max(0, Math.floor(now / 1000) - since);
  if (s < 60) return "< 1 min";
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  if (s < 86400) return `${Math.floor(s / 3600)} h`;
  return `${Math.floor(s / 86400)} d`;
}

const KEYS = new Set(["enter", "d", "y", "l", "p", "s", "gd", "ctrl-d", ":", "c"]);
/**
 * What `key` does on incident `inc` (or none): l, p and s act on its pod, y d and ↵ on its subject, c on the whole problem. Answers
 * like keys.actionFor: {cmd, label} | {disabled: why} | null. Deleting is Resources' job, not Triage's.
 */
export function triageAction(key, inc, readOnly = false, ctx = null) {
  if (!KEYS.has(key)) return null; // Resources' (↵), not Triage's
  if (key === "gd") return blamed(inc)?.res ? { cmd: "blamed", label: "go to the cause" } : { disabled: "No other object at fault" };
  if (key === "c") return inc ? { cmd: "brief", label: "prompt to fix it" } : { disabled: "No problem selected" }; // a read: also where the cluster is read-only
  const a = actionFor(key, { hasPod: Boolean(inc?.target), hasRow: Boolean(inc), readOnly, ctx });
  if (!a || a.disabled) return a;
  if (a.cmd === "delete") return { disabled: "Delete: open the object in Resources (↵)" };
  if (key !== "l" && key !== "p" && key !== "s" && inc?.subject && !inc.subject.res) return { disabled: `${inc.subject?.kind ?? "Object"}: no known API` };
  return key === "enter" ? { cmd: "open", label: "open" } : a;
}

/** What else can be done on an incident, next to its next step. */
export const TRIAGE_HINTS = [
  { key: "c", glyph: "c", label: "prompt to fix it" },
  { key: "enter", glyph: "↵", label: "open" },
  { key: "d", glyph: "d", label: "describe" },
  { key: "y", glyph: "y", label: "YAML" },
  { key: "l", glyph: "l", label: "logs" },
  { key: "p", glyph: "p", label: "prev. logs" },
  { key: "s", glyph: "s", label: "shell" },
  { key: "r", glyph: "r", label: "raw status" },
];

/** The sources worth a line: errors always; "absent" stays quiet. */
export const sourceNotes = (sources) => (Array.isArray(sources) ? sources.filter((s) => s.state === "error") : []);

/** The same, in one line where the page is `short`: the list needs the room. */
export function sourceLines(sources, short) {
  const all = sourceNotes(sources);
  return short && all.length > 1 ? [{ message: `${all.length} reads failed: ${all.map((s) => s.kind).join(", ")}`, raw: all.map(doubtText).join("\n") }] : all;
}

/** What /v1/incidents could not tell: the failed request itself, else the sources in error ([] = all read). */
export const doubtsOf = (data, error) => (error ? [error] : sourceNotes(data?.sources));
/** One doubt in words, its raw detail under it. */
export const doubtText = (d) => [d.message ?? d.kind, d.raw].filter(Boolean).join("\n");

/**
 * The top bar's counts from a /v1/incidents answer: [{glyph, n, tone}] (n null = not known yet).
 * kommandd counts no healthy pod when it can't read the pods: that is unknown, not zero.
 * Tone: "bad" for critical, "warn" for warnings, "ok" for healthy pods, null when zero.
 */
export function countsOf(data) {
  const c = data?.counts;
  const known = Boolean(c) && data.complete !== false;
  const n = (v) => (known && typeof v === "number" ? v : null), ok = podsRead(data) ? n(podShares(data).ok) : null;
  return [
    { glyph: "✕", n: n(c?.critical), tone: n(c?.critical) ? "bad" : null, tip: "critical" },
    { glyph: "▲", n: n(c?.warning), tone: n(c?.warning) ? "warn" : null, tip: "warnings" },
    { glyph: "✓", n: ok, tone: ok ? "ok" : null, tip: "pods without incident" },
  ];
}

/** "Pod web-a → Deployment web → Secret db (key "url" missing)": the chain as one line (tooltips, tests). */
export const chainText = (chain) => (Array.isArray(chain) ? chain.map((l) => `${l.kind} ${l.name}${l.note ? ` (${l.note})` : ""}`).join(" → ") : "");

// ---- reading the incidents ---------------------------------------------------------------------

/** The Secret or ConfigMap an incident blames, or null: only a config error blames one (a certificate's Secret is what it makes). */
export const blamed = (inc) => (inc?.rule !== "config" ? null : inc.chain?.find((l) => l.note && (l.kind === "Secret" || l.kind === "ConfigMap"))) ?? null;

/** Argo CD's own words when it says nothing: two apps showing them don't share a cause. */
const VAGUE = /one or more (objects|synchronization tasks)|successfully synced/i;

/**
 * What two incidents must share to be shown together; null = always its own. A missing Secret counts per
 * namespace (two objects, two fixes), a certificate per issuer, a synchronization per repository; a crash only
 * in workloads of one name saying the same thing, as when staging and production run the same version.
 */
export function causeKey(inc) {
  const raw = inc.raw && !VAGUE.test(inc.raw) ? inc.raw : null, link = (f) => inc.chain?.find(f);
  switch (inc.rule) {
    case "config": { const b = blamed(inc); return b && `config|${b.kind}|${b.namespace}/${b.name}|${b.note}`; }
    case "image_pull": return `${inc.rule}|${inc.cause}`;
    case "unschedulable": return /volume/i.test(inc.cause) ? null : `${inc.rule}|${inc.cause}`; // each its own volume
    case "crash_loop": case "oom_killed": case "not_ready": {
      if (inc.subject?.kind === "Pod") return null;
      const said = String(inc.raw ?? "").replace(/^back-off .*$/gm, "").trim(); // that line names the pod
      return `${inc.rule}|${inc.subject?.kind}|${inc.subject?.name}|${String(inc.cause).replace(/: \d+ restarts?\.$/, "")}|${said}`;
    }
    case "cert_not_ready": { const by = link((l) => l.note === "issuer"); return raw && by ? `${inc.rule}|${by.kind}|${by.namespace}/${by.name}|${raw}` : null; }
    case "argo_sync": return inc.severity === "critical" && raw ? `${inc.rule}|${link((l) => l.kind === "Git")?.name ?? ""}|${raw}` : null;
    default: return null;
  }
}

/** Whether what they share is the cause itself (one object, an image that doesn't exist), not just the symptom. */
export const sameCause = (p) => p.lead.rule === "config" || (p.lead.rule === "image_pull" && /does not exist|invalid image name/.test(p.lead.cause));

/** Over by itself, and shown because it happened: the time is when, not since when. */
const PAST = new Set(["node_rebooted", "node_agent_restarted", "node_dropped_out"]);
/** A node takes everything on it down; then what stops pods, then what only announces trouble. */
const WEIGHT = { node_not_ready: 0, node_agent_restarted: 1, node_rebooted: 1, node_dropped_out: 1, node_cpu: 2, probes_late: 2, restarts_often: 3, autoscaler_stuck: 4, crash_loop: 1, config: 1, image_pull: 1, oom_killed: 1, unschedulable: 1, not_ready: 1, node_pressure: 2, cert_not_ready: 2, argo_health: 3, argo_sync: 4, cert_expiry: 4, job_failed: 5,
  volume_lost: 1, route_dead: 2, disk_full: 2, volume_full: 2, volume_degraded: 2, backup_failed: 3, alert: 3, tool_stopped: 4, backup_off: 4, cron_missed: 4 };
const appKey = (r) => `${r.namespace ?? ""}/${r.name}`;

/** The objects Argo CD blames for its app's health, as "Kind name"; null when it doesn't name them all. */
function culprits(health) {
  const m = /at fault: (.+)\.$/s.exec(health.cause ?? "");
  return !m || / and \d+ more$/.test(m[1]) ? null : m[1].split(", ");
}

/**
 * The incidents that explain why Argo CD calls its app unhealthy, among `inside` (those of the app): [] unless
 * every object it blames has one, so that no culprit is hidden. Two objects of one name count as two.
 */
function reasons(health, inside) {
  const named = health.severity === "critical" ? culprits(health) : null; // a warning: objects missing, no failing pod explains it
  if (!named) return [];
  const label = (i) => `${i.subject?.kind} ${i.subject?.name}`;
  const all = named.every((x) => new Set(inside.filter((i) => label(i) === x).map((i) => i.subject.namespace)).size >= named.filter((y) => y === x).length);
  return all ? inside.filter((i) => named.includes(label(i))) : [];
}

/**
 * The problems to deal with: incidents of one cause (or symptom) together, with the Argo CD apps they make
 * unhealthy as `effects` (`causes`: effect id → the incidents behind it; `near`: other incidents of an app whose
 * culprit isn't known, said without a claim), the most pressing first (severity, what it stops, how much it hits, the latest).
 * → [{id, lead, members, effects, causes, near?, severity, pods, since}]
 */
export function problemsOf(incidents) {
  const list = Array.isArray(incidents) ? incidents : [];
  const groups = new Map(), byApp = new Map();
  const health = list.filter((i) => i.rule === "argo_health");
  const ids = new Set(list.map((i) => i.id));
  for (const inc of list) {
    if (inc.rule === "argo_health") continue;
    const k = ids.has(inc.due_to) ? inc.due_to : causeKey(inc) ?? inc.id; // began with what happened to a node
    if (!groups.has(k)) groups.set(k, { members: [], effects: [], causes: new Map() });
    groups.get(k).members[inc.id === k ? "unshift" : "push"](inc); // the node leads what comes with it
    if (inc.rule === "argo_sync" || inc.rule === "job_failed") continue; // neither makes an app unhealthy
    for (const l of inc.chain ?? []) if (l.kind === "Application") byApp.set(appKey(l), [...(byApp.get(appKey(l)) ?? []), [groups.get(k), inc]]);
  }
  for (const h of health) {
    const inside = byApp.get(appKey(h.subject ?? {})) ?? [], why = reasons(h, inside.map(([, inc]) => inc));
    for (const [g, inc] of inside) {
      if (!why.includes(inc)) continue;
      if (!g.causes.has(h.id)) { g.effects.push(h); g.causes.set(h.id, []); }
      g.causes.get(h.id).push(inc);
    }
    if (!why.length) groups.set(h.id, { members: [h], effects: [], causes: new Map(), near: inside.map(([, inc]) => inc) });
  }
  const out = [...groups.values()].map((g) => {
    g.members.sort((a, b) => PAST.has(a.rule) - PAST.has(b.rule)); // but what is broken now leads what is over
    const all = [...g.members, ...g.effects], at = all.map((i) => i.since).filter((s) => typeof s === "number");
    return { ...g, id: g.members[0].id, lead: g.members[0], severity: all.some((i) => i.severity === "critical") ? "critical" : "warning",
      pods: g.members.reduce((n, i) => n + (i.target ? i.count ?? 1 : 0), 0), since: at.length ? Math.min(...at) : null };
  });
  const rank = (p) => [p.severity === "critical" ? 0 : 1, WEIGHT[p.lead.rule] ?? 3, -(p.pods || p.members.length), -(p.since ?? 0)];
  return out.map((p) => [rank(p), p]).sort(([a, x], [b, y]) => {
    const i = a.findIndex((v, i) => v !== b[i]);
    return i >= 0 ? a[i] - b[i] : x.lead.title < y.lead.title ? -1 : 1;
  }).map(([, p]) => p);
}

/** What /v1/brief is asked for `inc` of problem `p`: the rest of the problem with it, what explains it first. */
export function briefQuery(p, inc) {
  const all = [...(p.causes.get(inc.id) ?? []), ...p.members, ...p.effects, ...(p.near ?? [])];
  return { id: inc.id, also: [...new Set(all.map((i) => i.id))].filter((id) => id !== inc.id).join(",") };
}

/** What `inc` itself degrades, among what its problem does. */
export const effectsOf = (p, inc) => p.effects.filter((h) => p.causes.get(h.id)?.includes(inc));

const s = (n) => (n > 1 ? "s" : "");

/** What a node went through as these began, when they are shown with it. */
const fellWith = (p) => (PAST.has(p.lead.rule) ? null : p.members.find((i) => PAST.has(i.rule))) ?? null;
const brokenNow = (p) => p.members.filter((i) => !PAST.has(i.rule)).length;

/** The row's title: the lead's, or what the incidents of one cause share. */
export function titleOf(p) {
  const n = p.members.length, x = p.lead.subject ?? {}, own = String(p.lead.title ?? "").replace(/: \d+ pods — /, " "); // the pods are counted under it
  if (n < 2) { const b = blamed(p.lead); return b ? `${x.name}: ${b.kind} ${b.name}${b.note === "not found" ? "" : ","} ${b.note}` : own; }
  const past = fellWith(p);
  if (past) return `${brokenNow(p) > 1 ? `${brokenNow(p)} workloads broken` : own} since ${past.title}`;
  if (PAST.has(p.lead.rule)) return own;
  const same = p.members.every((i) => i.subject?.name === x.name);
  if (same) return own;
  const b = blamed(p.lead), image = /"(?:[^"]*\/)?([^"/]+)"/.exec(p.lead.cause)?.[1];
  const why = /does not exist/.test(p.lead.cause) ? "not found" : /refuses/.test(p.lead.cause) ? "refused by the registry" : "can't be pulled";
  return { image_pull: image && `Image ${image} ${why}`, config: b && `${b.kind} ${b.name}: ${b.note}`, unschedulable: "No node can take them",
    cert_not_ready: `${n} certificates not valid`, argo_sync: `${n} syncs failing` }[p.lead.rule] || p.lead.title;
}

const KIND = { Node: "node", HorizontalPodAutoscaler: "autoscaler", Job: "job", Certificate: "certificate", Application: "Argo CD application", CronJob: "scheduled job", PersistentVolumeClaim: "volume claim", Backup: "backup", Schedule: "backup schedule", ScheduledBackup: "backup schedule", BackupStorageLocation: "backup storage", Ingress: "route", IngressRoute: "route", HTTPRoute: "route", Alert: "alert" };
/** Where a problem is felt: its namespaces; for an Argo CD app, those it deploys to rather than Argo's own. */
export const placesOf = (p) => [...new Set(p.members.flatMap((i) => {
  const x = i.subject ?? {}, to = x.kind === "Application" ? (i.namespaces ?? []).filter((n) => n !== x.namespace) : [];
  return to.length ? to : [x.namespace];
}).filter(Boolean))];

/** What is hit, in words: "3 workloads, same symptom · 6 pods · degrades 2 applications", or what it is ("node"). */
export function impactOf(p) {
  const words = [], kind = KIND[p.lead.subject?.kind];
  if (fellWith(p)) words.push(`${brokenNow(p)} workload${s(brokenNow(p))}`);
  else if (PAST.has(p.lead.rule) && p.members.length > 1) words.push(`node, ${p.members.length - 1} other${s(p.members.length - 1)} dropped out around then`);
  else if (p.members.length > 1 && p.members.every((i) => i.subject?.kind === "Node" && i.subject.name === p.lead.subject.name)) words.push("node"); // two signs of one node
  else if (p.members.length > 1) words.push(`${p.members.length} ${kind ? `${kind}s` : "workloads"}${sameCause(p) ? "" : ", same symptom"}`);
  else if (kind && !p.pods) words.push(kind);
  if (p.pods && !(p.members.length > 1 && p.pods === p.members.length)) words.push(`${p.pods} pod${s(p.pods)}`);
  if (p.effects.length === 1) words.push(`degrades ${p.effects[0].subject.name}`);
  else if (p.effects.length) words.push(`degrades ${p.effects.length} applications`);
  return words.join(" · ");
}

/** Rules whose start the cluster doesn't give: kommandd then says when it first saw them, not when they began. */
const SEEN_ONLY = new Set(["argo_sync", "cert_expiry"]);
export const seenOnly = (inc) => Boolean(inc?.seen_only) || SEEN_ONLY.has(inc?.rule);
/** "1 d", or "≥ 6 min" when the start isn't known; just seen, that says nothing of its age. */
export function ageOf(inc, since = inc.since, now = Date.now()) {
  if (!seenOnly(inc) || typeof since !== "number") return ago(since, now);
  return now / 1000 - since < 60 ? "just seen" : `≥ ${ago(since, now)}`;
}
/** The same as a phrase: "for 1 d", "for at least 6 min", "1 d ago". */
export function lasting(inc, now = Date.now()) {
  if (typeof inc?.since !== "number") return "start unknown";
  const age = ageOf(inc, inc.since, now);
  if (PAST.has(inc.rule)) return `${age} ago`;
  return age.startsWith("just") ? age : `for ${age.replace("≥", "at least")}`;
}

/** The cause's first sentence, and the rest. */
export function causeParts(cause) {
  const text = String(cause ?? "").replace(/\.{2}$/, "."), m = /^(.+?\.) (?=[A-Z])/s.exec(text);
  return m ? [m[1], text.slice(m[0].length)] : [text, ""];
}

/** The next step on an incident: the key to press and what it is for, the first that can be done. */
export function nextStep(inc, readOnly = false, ctx = null) {
  if (!inc) return null;
  const b = blamed(inc);
  const says = {
    crash_loop: ["p", "Read the logs from before it stopped"], oom_killed: ["y", "See the memory limit in the YAML"], not_ready: ["l", "Read the logs"],
    image_pull: ["y", "Check the image in the YAML"], unschedulable: ["y", "See the resources requested in the YAML"],
    config: b && b.note !== "not found" ? ["gd", `Open the ${b.kind} ${b.name}`] : ["y", b ? `See where the YAML asks for ${b.name}` : "Check the configuration in the YAML"],
    node_not_ready: ["d", "Read the node's status"], node_pressure: ["d", "Read the node's status"], node_rebooted: ["d", "Read the node's events"], node_agent_restarted: ["d", "Read the node's events"], node_dropped_out: ["d", "Read the node's events"], node_cpu: ["enter", "Open the node to see its pods"], probes_late: ["enter", "Open the node to see its pods"],
    restarts_often: ["p", "Read the logs from before it stopped"], autoscaler_stuck: ["d", "Read its status"], job_failed: ["d", "Read the job's events"],
    cert_not_ready: ["d", "Read the certificate's events"], cert_expiry: ["d", "Read the certificate's events"],
    argo_health: ["d", "Read the status Argo CD sees"], argo_sync: ["d", inc.severity === "critical" ? "Read the sync error" : "Read the difference from git"],
    backup_off: ["y", "See its schedule in the YAML"], cron_missed: ["d", "Read its events"], backup_failed: ["d", "Read why in its status"], tool_stopped: ["enter", "Open it to scale it up"],
    volume_full: ["d", "See what uses this claim"], disk_full: ["d", "Read the node's status"], volume_lost: ["d", "Read the claim's events"], volume_degraded: ["d", "Read the volume's status"],
    route_dead: ["y", "See where the YAML sends it"], alert: ["d", "Read the status of what it names"],
  }[inc.rule];
  for (const [key, label] of [says, ["enter", "Open in Resources"], ["l", "Read the logs"]].filter(Boolean)) {
    const a = triageAction(key, inc, readOnly, ctx);
    if (a && !a.disabled) return { ...a, key, glyph: key === "enter" ? "↵" : key, label };
  }
  return null;
}

/**
 * The chain to draw, from what is broken to where it is described: [{…link, blame, state}]. `blame` marks the
 * object at fault (the Secret or ConfigMap named, else the first); `state` says an app Argo CD calls unhealthy.
 */
export function chainOf(inc, effects = []) {
  const chain = Array.isArray(inc?.chain) ? inc.chain : [], b = blamed(inc);
  return chain.map((l, i) => {
    const hit = l.kind === "Application" ? effects.find((e) => appKey(e.subject) === appKey(l)) : null;
    const git = l.kind === "Git" ? String(l.name).replace(/^(https?:\/\/|ssh:\/\/)?(git@)?[^/:]+[:/]/, "").replace(/\.git$/, "") : l.name;
    return { ...l, name: git, note: l.note === "Argo CD application" ? null : l.note, blame: b ? l === b : i === 0, state: hit ? "degraded" : null, level: hit?.severity ?? null };
  });
}

/** Whether the pods' figures are known: all read, and still being watched. */
export const podsRead = (data) => Boolean(data) && data.complete !== false && !(data.sources ?? []).some((x) => x.kind === "Pod" && x.state !== "ok");

/**
 * The pods as shares of the whole: down with a critical incident, with a warning, without incident, each pod once
 * (`counts.pods`). An older kommandd takes a pod off `counts.ok` once per incident: then `ok` is a minimum, with no shares nor `total`.
 */
export function podShares(data) {
  const c = data?.counts ?? {}, p = c.pods;
  if (!p) return { parts: [], ok: c.ok ?? null, total: null };
  return { parts: [{ n: p.critical, tone: "bad", label: "down" }, { n: p.warning, tone: "warn", label: "to watch" }, { n: p.ok, tone: "ok", label: "without incident" }], ok: p.ok, total: p.critical + p.warning + p.ok };
}

const READ = { Pod: "pods", Node: "nodes", Job: "jobs", Certificate: "certificates", Application: "Argo CD applications",
  Deployment: "deployments", StatefulSet: "stateful sets", DaemonSet: "daemon sets", Tools: "backup and storage tools, disks, alerts",
  CronJob: "scheduled jobs", Service: "services", PersistentVolumeClaim: "volume claims", Ingress: "ingresses", IngressRoute: "Traefik routes", HTTPRoute: "HTTP routes", Disks: "disks, CPU and restarts of nodes", Autoscalers: "autoscalers", Alerts: "alerts" };
/** What was looked at before saying all is well: {read, absent, failed, loading}, in words. */
export function checkedOf(sources) {
  const of = (state) => (Array.isArray(sources) ? sources : []).filter((x) => x.state === state).map((x) => READ[x.kind] ?? x.kind);
  return { read: of("ok"), absent: of("absent"), failed: of("error"), loading: of("loading") };
}

// ---- what changed before it began ----------------------------------------------------------------

const same = (a, b) => a.kind === b.kind && a.name === b.name && (a.namespace ?? "") === (b.ns ?? "");
/** When an incident began, or null when the cluster doesn't say. */
export const beganAt = (inc) => (typeof inc?.since === "number" && !seenOnly(inc) ? inc.since : null);
const SLACK = 120; // a pod is said unready a little before or after what made it so
const WEEK = 7 * 86400;

/** What to ask /v1/history for the last changes before `inc`: those of its Argo CD app, else of its object's application (the CronJob's for a run of it), up to a week before. */
export function changesQuery(inc, now = Date.now()) {
  const app = inc.chain?.find((l) => l.kind === "Application"), x = inc.chain?.find((l) => l.kind === "CronJob") ?? inc.subject ?? {}, s = Math.floor(now / 1000), until = Math.min(s, beganAt(inc) ?? s);
  return { ...(app ? { app: `argo:${appKey(app)}` } : { object: `${x.kind}/${x.namespace ?? ""}/${x.name}` }), made: "true", hours: String(Math.ceil((s - until + WEEK) / 3600)), cursor: `${until + SLACK}@`, limit: "3", buckets: "10" };
}

/**
 * The changes that may explain `inc`, the closest to its start first: [{e, own, near}]. `own`: made to an object of its
 * chain; `near`: within the hour before it began. Close in time is no proof: the screen says when, never "because".
 */
export function changesBefore(entries, inc) {
  const chain = inc?.chain ?? [], began = beganAt(inc);
  return (Array.isArray(entries) ? entries : []).map((e) => ({ e, own: chain.some((l) => same(l, e)), near: began !== null && began - (e.after ?? e.at) <= 3600 }));
}

/** When a change was made, seen from the start of the incident: "2 min before", "as it began", "just after"; "3 h ago" when that isn't known. */
export function beforeText(e, inc, now = Date.now()) {
  const began = beganAt(inc);
  if (began === null) return `${ago(e.at, now)} ago`;
  if (e.at - began >= 60) return "just after";
  if (e.after) return `in the ${ago(e.after, began * 1000)} before`; // nobody was recording: no closer than that
  return began - e.at < 60 ? "as it began" : `${ago(e.at, began * 1000)} before`;
}

/** What of the time before `inc` (null: of the last 24 h) /v1/history couldn't answer for, or null when all of it was read. */
export function unread(d, inc) {
  const began = beganAt(inc), to = began ?? d.to, from = to - (inc ? WEEK : 86400);
  if (d.record === "off") return "The history is not being recorded.";
  if (d.rebuilding) return "Still reading Argo CD and git.";
  if (to < d.from) return "It began before what the history keeps.";
  if (began !== null && inGap(d.ranges, d.from, d.to, to)) return "Nobody was recording when it began.";
  const part = from < d.from - 3600 || gaps(d.ranges, Math.max(from, d.from), to).some(([a, b]) => b - a > SLACK) || d.notes?.length;
  return part ? `The ${inc ? "week before" : "last 24 h"} ${inc ? "was" : "were"} only partly read.` : null;
}
/** Why no change is shown: "none" alone is only said of a time that was read. */
export function noneBefore(d, inc) {
  const not = unread(d, inc);
  return not ? `None known. ${not}` : inc ? "None in the week before." : "None in the last 24 h.";
}
