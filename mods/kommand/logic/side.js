// The sidebar without the UI: which kinds go in which group, what stands out (pins, recents, trouble), the
// rows drawn from top to bottom, and where a key moves. Pure (test/side.test.js); views/side.js draws it.
// An incident counts once, on one kind (kindOf); what kommandd could not read shows as "?", never as healthy.
// What is remembered is one shared object ("kommand.side"): {pins, recent: [ref], ns: {ctx: [name]}, open: [group id]}.

import { doubtsOf, doubtText } from "./triage.js";

/** A kind of Kubernetes itself, known without asking the cluster. `label` when admins type a short name. */
const k = (id, kind, label = null, namespaced = true) => ({ id, kind, namespaced, label: label ?? pluralOf(kind, id.split("/").pop()) });
const CLUSTER_WIDE = false;

/** The groups, in the order an administrator thinks. The rarest built-in kinds are left to ⌘K. */
export const GROUPS = [
  { id: "work", label: "Workloads", kinds: [
    k("v1/pods", "Pod"), k("kommand/workloads", "Workload", "All workloads"), k("apps/v1/deployments", "Deployment"), k("apps/v1/statefulsets", "StatefulSet"), k("apps/v1/daemonsets", "DaemonSet"),
    k("batch/v1/jobs", "Job"), k("batch/v1/cronjobs", "CronJob"), k("apps/v1/replicasets", "ReplicaSet"), k("autoscaling/v2/horizontalpodautoscalers", "HorizontalPodAutoscaler", "HPA")] },
  { id: "net", label: "Network", kinds: [
    k("v1/services", "Service"), k("networking.k8s.io/v1/ingresses", "Ingress"), k("networking.k8s.io/v1/ingressclasses", "IngressClass", null, CLUSTER_WIDE),
    k("networking.k8s.io/v1/networkpolicies", "NetworkPolicy"), k("v1/endpoints", "Endpoints")] },
  { id: "conf", label: "Configuration", kinds: [
    k("v1/configmaps", "ConfigMap"), k("v1/secrets", "Secret"), k("v1/resourcequotas", "ResourceQuota"), k("v1/limitranges", "LimitRange"),
    k("policy/v1/poddisruptionbudgets", "PodDisruptionBudget", "PDB")] },
  { id: "store", label: "Storage", kinds: [
    k("v1/persistentvolumeclaims", "PersistentVolumeClaim", "PVC"), k("v1/persistentvolumes", "PersistentVolume", "PV", CLUSTER_WIDE),
    k("storage.k8s.io/v1/storageclasses", "StorageClass", null, CLUSTER_WIDE)] },
  { id: "cluster", label: "Cluster", kinds: [
    k("v1/nodes", "Node", null, CLUSTER_WIDE), k("v1/namespaces", "Namespace", null, CLUSTER_WIDE), k("v1/events", "Event"),
    k("apiextensions.k8s.io/v1/customresourcedefinitions", "CustomResourceDefinition", "CRD", CLUSTER_WIDE),
    k("scheduling.k8s.io/v1/priorityclasses", "PriorityClass", null, CLUSTER_WIDE)] },
  { id: "access", label: "Access", kinds: [
    k("v1/serviceaccounts", "ServiceAccount"), k("rbac.authorization.k8s.io/v1/roles", "Role"), k("rbac.authorization.k8s.io/v1/rolebindings", "RoleBinding"),
    k("rbac.authorization.k8s.io/v1/clusterroles", "ClusterRole", null, CLUSTER_WIDE), k("rbac.authorization.k8s.io/v1/clusterrolebindings", "ClusterRoleBinding", null, CLUSTER_WIDE)] },
];
const KNOWN = new Map(GROUPS.flatMap((g) => g.kinds.map((x) => [keyOfKind(x.id), x])));

/** Always in sight until the admin chooses otherwise. */
export const DEFAULT_PINS = ["v1/pods", "apps/v1/deployments", "v1/services", "networking.k8s.io/v1/ingresses", "v1/nodes", "v1/events"].map((id) => KNOWN.get(keyOfKind(id)));

// Kubernetes' own API groups whose name looks like a CRD's.
const BUILT_IN = /^(admissionregistration|apiextensions|apiregistration|authentication|authorization|certificates|coordination|discovery|events|flowcontrol\.apiserver|internal\.apiserver|metrics|networking|node|rbac\.authorization|resource|scheduling|storage|storagemigration)\.k8s\.io$/;
// The name people know a product by; any other API group shows as it is.
const PRODUCT = {
  "argoproj.io": "Argo", "aquasecurity.github.io": "Trivy", "autoscaling.k8s.io": "VPA", "bitnami.com": "Sealed Secrets", "cert-manager.io": "cert-manager",
  "gateway.networking.k8s.io": "Gateway API", "helm.cattle.io": "Helm (k3s)", "k3s.cattle.io": "k3s", "kyverno.io": "Kyverno", "monitoring.coreos.com": "Prometheus",
  "operator.victoriametrics.com": "VictoriaMetrics", "traefik.io": "Traefik", "wgpolicyk8s.io": "Policy Reports",
};

const productOf = (g) => PRODUCT[g] ?? g;

// the host's localeCompare puts every capital before "cert-manager"
const byLabel = (a, b) => a.label.toLowerCase().localeCompare(b.label.toLowerCase());

const NO_TOOLS = "no-tools"; // remembered when folded: open until then
const RECENT_SHOWN = 3, RECENT_KEPT = 8, TIP_SHOWN = 12;
const groupOf = (id) => id.split("/").slice(0, -2).join("/");

/** A kind whatever its version (a cluster may serve another one): "apps/v1/deployments" → "apps/deployments". */
export function keyOfKind(id) {
  const p = String(id ?? "").split("/");
  return `${p.slice(0, -2).join("/")}/${p[p.length - 1]}`;
}

/** The plural with the kind's capitals: ("NetworkPolicy", "networkpolicies") → "NetworkPolicies". */
export function pluralOf(kind, plural) {
  const low = kind.toLowerCase();
  let n = 0;
  while (n < low.length && low[n] === plural[n]) n++;
  return n ? kind.slice(0, n) + plural.slice(n) : kind;
}

/** What is kept of a kind, and what the shared "kommand.res" holds. */
export const refOf = (r) => ({ id: r.id, kind: r.kind, namespaced: Boolean(r.namespaced) });
const labelled = (r) => ({ ...refOf(r), label: KNOWN.get(keyOfKind(r.id))?.label ?? pluralOf(r.kind, r.id.split("/").pop()) });

/**
 * The kinds to offer. `kinds`: /v1/resources' answer, or null (loading or failed): then Kubernetes' own
 * kinds only. Otherwise nothing the cluster lacks, and its custom kinds by API group, a subdomain with its
 * parent (acme.cert-manager.io under cert-manager.io). Answers {groups, custom, has: Map key → kind,
 * twice: the labels more than one kind has}. Made once per answer: a cluster may have thousands of CRDs.
 */
export function catalog(kinds) {
  if (!Array.isArray(kinds)) return { groups: GROUPS, custom: [], has: KNOWN, twice: new Set() };
  if (!made.has(kinds)) made.set(kinds, build(kinds));
  return made.get(kinds);
}
const made = new WeakMap();

/** The values seen more than once. */
function repeated(values) {
  const seen = new Set(), out = new Set();
  for (const v of values) (seen.has(v) ? out : seen).add(v);
  return out;
}

function build(kinds) {
  const list = [{ id: "kommand/workloads", kind: "Workload", namespaced: true, verbs: ["list"] }, ...kinds].filter((r) => typeof r?.id === "string" && r.kind && r.verbs?.includes("list"));
  const has = new Map(list.map((r) => [keyOfKind(r.id), labelled(r)]));
  const groups = GROUPS.map((g) => ({ ...g, kinds: g.kinds.map((x) => has.get(keyOfKind(x.id))).filter(Boolean) })).filter((g) => g.kinds.length);
  const names = new Set(list.map((r) => groupOf(r.id)).filter((g) => g.includes(".") && !BUILT_IN.test(g)));
  const root = (g) => { // the shortest parent the cluster serves: from "io" up to the group itself
    const parts = g.split(".");
    for (let i = parts.length - 1; i > 0; i--) if (names.has(parts.slice(i).join("."))) return parts.slice(i).join(".");
    return g;
  };
  const byRoot = new Map();
  for (const r of list) {
    const g = groupOf(r.id);
    if (!names.has(g)) continue;
    const at = root(g);
    if (!byRoot.has(at)) byRoot.set(at, []);
    byRoot.get(at).push(r);
  }
  const custom = [...byRoot].map(([g, rs]) => {
    const items = rs.map((r) => ({ ...has.get(keyOfKind(r.id)), from: groupOf(r.id) }));
    const same = repeated(items.map((i) => i.label));
    for (const i of items) { // two API groups of one product may share a kind (Kyverno's PolicyException)
      if (i.from !== g && same.has(i.label)) i.label += ` (${i.from.slice(0, -g.length - 1)})`;
    }
    return { id: `x:${g}`, label: productOf(g), tip: [...new Set(items.map((i) => i.from))].join("\n"), kinds: items.sort(byLabel) };
  }).sort(byLabel);
  return { groups, custom, has, twice: repeated([...has.values()].map((r) => r.label)) };
}

// ---- what is remembered ------------------------------------------------------------------------

/** The shared object, whatever was stored: well-formed kinds and names, each once. */
export function stateOf(raw) {
  const s = raw && typeof raw === "object" ? raw : {};
  const names = (v) => (Array.isArray(v) ? [...new Set(v.filter((n) => typeof n === "string" && n))] : []);
  const refs = (v) => [...new Map(v.filter((r) => typeof r?.id === "string" && r.id && typeof r.kind === "string" && r.kind).map((r) => [keyOfKind(r.id), r]).reverse()).values()].reverse();
  return {
    pins: Array.isArray(s.pins) ? refs(s.pins) : DEFAULT_PINS.map(refOf),
    recent: Array.isArray(s.recent) ? refs(s.recent) : [],
    ns: s.ns && typeof s.ns === "object" ? Object.fromEntries(Object.entries(s.ns).map(([c, v]) => [c, names(v)])) : {},
    open: names(s.open),
  };
}
const without = (refs, ref) => refs.filter((r) => keyOfKind(r.id) !== keyOfKind(ref.id));
const holds = (refs, ref) => refs.some((r) => keyOfKind(r.id) === keyOfKind(ref.id));

export const toggleGroup = (s, id) => ({ ...s, open: s.open.includes(id) ? s.open.filter((o) => o !== id) : [...s.open, id] });

/** Pins a kind, or unpins it (it then stays in sight as a recent one). */
export function togglePin(s, ref) {
  return holds(s.pins, ref)
    ? { ...s, pins: without(s.pins, ref), recent: [refOf(ref), ...without(s.recent, ref)].slice(0, RECENT_KEPT) }
    : { ...s, pins: [...s.pins, refOf(ref)] };
}

/**
 * A kind was opened, from anywhere. One already in sight keeps its place: rows must not jump under the
 * pointer. `shown`: the recents drawn, not simply the first ones when this cluster lacks some of them.
 */
export function sawKind(s, ref, shown = []) {
  if (holds(s.pins, ref) || holds(shown, ref) || holds(s.recent.slice(0, RECENT_SHOWN), ref)) return s;
  return { ...s, recent: [refOf(ref), ...without(s.recent, ref)].slice(0, RECENT_KEPT) };
}

/** A namespace was chosen on `ctx`, from anywhere. */
export function sawNs(s, ctx, ns) {
  const old = s.ns[ctx] ?? [];
  if (!ctx || !ns || old.slice(0, RECENT_SHOWN).includes(ns)) return s;
  return { ...s, ns: { ...s.ns, [ctx]: [ns, ...old.filter((n) => n !== ns)].slice(0, RECENT_KEPT) } };
}

// ---- trouble -----------------------------------------------------------------------------------

/** The one kind an incident is marked on: the pods it touches, else what it is about. Twice would read as two problems. */
const kindOf = (i) => (i.target?.kind === "Pod" || i.subject?.kind === "Pod" ? "/pods" : i.subject?.res ? keyOfKind(i.subject.res) : null);

/** Open incidents by kind, from a /v1/incidents answer: key → {critical, warning}. Empty until the cluster has been read whole. */
export function troubleOf(data) {
  const out = new Map();
  if (data?.complete === false || !Array.isArray(data?.incidents)) return out;
  for (const i of data.incidents) {
    const key = kindOf(i);
    if (!key) continue;
    const t = out.get(key) ?? { critical: 0, warning: 0 };
    t[i.severity === "critical" ? "critical" : "warning"]++;
    out.set(key, t);
  }
  return out;
}

// kommandd's incident sources, by the kind each one watches
const SOURCES = { Pod: "/pods", Node: "/nodes", Job: "batch/jobs", Certificate: "cert-manager.io/certificates", Application: "argoproj.io/applications" };

/** The kinds whose health is not known, and why: key → text. A failed request leaves every source unread. */
export function unreadOf(data, error) {
  if (error) return new Map(Object.values(SOURCES).map((key) => [key, doubtText(error)]));
  return new Map(doubtsOf(data).filter((d) => SOURCES[d.kind]).map((d) => [SOURCES[d.kind], doubtText(d)]));
}
const sum = (list) => list.reduce((a, b) => ({ critical: a.critical + b.critical, warning: a.warning + b.warning }), { critical: 0, warning: 0 });

// ---- rows --------------------------------------------------------------------------------------

/**
 * The sidebar from top to bottom, in three parts: {top: namespace scope, mid: views and resources (scrolls),
 * foot: clusters}. A row is {key, type, label, …}; one with `act` can be clicked or reached by the keyboard.
 * `tools`: those found on the cluster (/v1/plugins), `tool` the one shown.
 * `data`, `error`: the bar's /v1/incidents answer, or why it failed. `view`: the screen shown; `res`: the resource Resources is on; `failed`: discovery's error, if any.
 */
export function sideRows({ state, kinds = null, failed = null, views = [], tools = [], tool = null, view = null, res = null, ns = "", ctx = null, data = null, error = null, clusters = [], nsShown = 3 }) {
  const { groups, custom, has, twice } = catalog(kinds);
  const trouble = troubleOf(data), doubt = unreadOf(data, error);
  const isOpen = (id) => state.open.includes(id);
  const here = view === "resources" && res ? keyOfKind(res.id) : null;
  // a kind the cluster is known to lack is left out; when discovery failed we can't tell, so it stays
  const known = (refs) => refs.map((r) => has.get(keyOfKind(r.id)) ?? (failed && !kinds ? labelled(r) : null)).filter(Boolean);
  const pins = known(state.pins);
  const opened = [...groups.filter((g) => isOpen(g.id)), ...(isOpen("custom") ? custom.filter((g) => g.kinds.length === 1 || isOpen(g.id)) : [])];
  const inOpened = opened.flatMap((g) => g.kinds);
  const recent = known(state.recent.filter((r) => !holds(pins, r) && !holds(inOpened, r))).slice(0, RECENT_SHOWN);
  const above = [...pins, ...recent];

  // out of its group, a custom kind that shares a name with a view, a built-in kind or another custom one says whose it is
  const taken = new Set([...views.map((v) => v.label), ...[...KNOWN.values()].map((x) => x.label)]);
  for (const l of [...twice, ...repeated(above.map((r) => r.label))]) taken.add(l);
  const named = (r) => (!KNOWN.has(keyOfKind(r.id)) && taken.has(r.label) ? `${productOf(groupOf(r.id))} ${r.label}` : r.label);

  const kind = (r, where, level, parent = null) => {
    const key = keyOfKind(r.id), pinned = holds(state.pins, r), again = where === "in" && pinned; // said once, at its pin
    return {
      key: `${where}:${key}`, type: "kind", label: where === "in" && parent !== "g:custom" ? r.label : named(r), level, parent, ref: refOf(r), pinned, recent: where === "recent",
      on: key === here && !again, echo: key === here && again,
      wide: !r.namespaced, trouble: again ? null : trouble.get(key) ?? null, doubt: again ? null : doubt.get(key) ?? null, act: { do: "kind", ref: refOf(r) },
    };
  };
  // a closed group says there is trouble inside, unless a pin or a recent already does
  const inside = (gs, by) => gs.flatMap((g) => g.kinds).filter((r) => !holds(above, r)).map((r) => by.get(keyOfKind(r.id))).filter(Boolean);
  const group = (g, level, parent, gs) => ({
    key: `g:${g.id}`, type: "group", label: g.label, level, parent, open: isOpen(g.id), tip: g.tip ?? null,
    trouble: isOpen(g.id) ? null : sum(inside(gs, trouble)), doubt: isOpen(g.id) ? null : inside(gs, doubt).join("\n") || null, act: { do: "toggle", id: g.id },
  });

  const mid = [{ key: "l:views", type: "label", label: "VIEWS", hint: "side" }];
  const counts = data?.complete === false ? null : data?.counts ?? null;
  for (const v of views) {
    const triage = v.id === "triage";
    mid.push({ key: `v:${v.id}`, type: "view", label: v.label, view: v, on: view === v.id, trouble: triage ? counts : null, doubt: triage ? doubtsOf(data, error).map(doubtText).join("\n") || null : null,
      waiting: triage && Boolean(ctx) && !counts && !error, act: v.live ? { do: "view", command: v.command } : null });
  }
  if (tools.length) { // what this cluster has, and nothing else
    const open = !isOpen(NO_TOOLS);
    mid.push({ key: "g:tools", type: "group", label: "Tools", level: 0, parent: null, open, first: true, tip: "The products found on this cluster, each with its page", trouble: null, doubt: null, act: { do: "toggle", id: NO_TOOLS } });
    if (open) mid.push(...tools.map((x) => ({ key: `t:${x.id}`, type: "tool", label: x.name, level: 1, parent: "g:tools", tip: x.about, on: view === "tool" && tool === x.id, act: { do: "tool", id: x.id } })));
  }
  mid.push({ key: "l:res", type: "label", label: "RESOURCES", hint: "res" });
  if (failed && !kinds) mid.push({ key: "n:failed", type: "note", bad: true, label: "Cluster types could not be read: basic list", tip: [failed.message, failed.raw].filter(Boolean).join("\n") });
  mid.push(...pins.map((r) => kind(r, "pin", 0)), ...recent.map((r) => kind(r, "recent", 0)));
  for (const g of groups) {
    mid.push({ ...group(g, 0, null, [g]), first: g === groups[0] });
    if (isOpen(g.id)) mid.push(...g.kinds.map((r) => kind(r, "in", 1, `g:${g.id}`)));
  }
  if (custom.length) {
    const all = { id: "custom", label: "Extensions", tip: ["Resources added to this cluster, by product:", ...custom.slice(0, TIP_SHOWN).map((g) => g.label), ...(custom.length > TIP_SHOWN ? ["…"] : [])].join("\n") };
    mid.push(group(all, 0, null, custom));
    if (isOpen("custom")) {
      for (const g of custom) {
        if (g.kinds.length === 1) { mid.push(kind(g.kinds[0], "in", 1, "g:custom")); continue; }
        mid.push(group(g, 1, "g:custom", [g]));
        if (isOpen(g.id)) mid.push(...g.kinds.map((r) => kind(r, "in", 2, `g:${g.id}`)));
      }
    }
  }

  const old = (state.ns[ctx] ?? []).filter((n) => n !== ns);
  const top = [{ key: "ns", type: "scope", label: ns || "all", act: { do: "pickNs" } },
    ...[...(ns ? [""] : []), ...old].slice(0, nsShown).map((n) => ({ key: `ns:${n}`, type: "ns", label: n || "all", act: { do: "ns", ns: n } }))];
  const foot = clusters.map((c) => ({ key: `ctx:${c.context}`, type: "cluster", label: c.context, cluster: c, on: c.context === ctx, act: { do: "ctx", ctx: c.context } }));
  return { top, mid, foot };
}

// ---- keyboard ----------------------------------------------------------------------------------

/** Where the keyboard starts: on what is shown, else on the first view. */
export const startKey = (rows) => (rows.find((r) => r.on && r.type !== "cluster") ?? rows.find((r) => r.type === "view" && r.act) ?? rows.find((r) => r.act))?.key ?? null;

/**
 * What `key` does with the cursor on row `cur`: {cur} moves it, {act} runs a row's action, {pin: ref},
 * {picker}, {leave}; null: not a key of the sidebar's. ← closes a group or goes up to it, → opens it.
 */
export function sideKey(rows, cur, key) {
  const live = rows.filter((r) => r.act);
  const at = live.findIndex((r) => r.key === cur), row = live[at];
  const to = (i) => ({ cur: live[Math.max(0, Math.min(live.length - 1, i))]?.key ?? null });
  switch (key) {
    case "down": return to(at + 1);
    case "up": return to(at < 0 ? 0 : at - 1);
    case "home": return to(0);
    case "end": return to(live.length - 1);
    case "enter": return row ? { act: row.act } : { cur };
    case "right": return row?.type !== "group" ? { cur } : row.open ? to(at + 1) : { act: row.act };
    case "left": return row?.type === "group" && row.open ? { act: row.act } : { cur: row?.parent ?? cur };
    case "*": return row?.ref ? { pin: row.ref } : { cur };
    case ":": return { picker: true };
    case "escape": return { leave: true };
    default: return null;
  }
}

/** The key hints for the row the cursor is on. */
export function hintsFor(row) {
  const enter = { kind: "open", view: "open", tool: "open", scope: "switch", ns: "choose", cluster: "choose" }[row?.type];
  return [
    ...(enter ? [{ glyph: "↵", label: enter }] : []),
    ...(row?.type === "group" ? [{ glyph: row.open ? "←" : "→", label: row.open ? "collapse" : "expand" }] : []),
    ...(row?.ref ? [{ glyph: "*", label: row.pinned ? "remove" : "pin" }] : []),
    { glyph: "Esc", label: "back" },
  ];
}
