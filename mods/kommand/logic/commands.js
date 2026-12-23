// ⌘K without the UI: what it offers, how a search ranks it, how it is grouped. Pure (test/commands.test.js);
// views/picker.js draws it and runs an entry's `go`, plain data so that a recent one can be kept as it is.
// An entry: {id, group, label, hint, icon, cap (its key, as written), chord (its key, as keys.json writes it), words, exact,
// why (it can't act now), current, tone, go: {do, …}}.
import { actionFor, labelOf, HINTS, TABLE_HINTS } from "./keys.js";
import { GROUPS, keyOfKind } from "./side.js";
import { SECTIONS, NAMES } from "./security.js";

/** The headings, in the order that settles a tie. */
export const TITLES = { recent: "Recent", actions: "Actions", commands: "Commands", views: "Go to", res: "Resources", objects: "Objects", ns: "Namespaces", ctx: "Clusters", settings: "Settings", app: "Kommand", keys: "Other shortcuts" };
/** What a first character keeps, and how the footer says it. */
export const SCOPES = { ">": ["actions", "commands", "settings", "app", "keys"], "@": ["ns"], "#": ["ctx"] };
export const SCOPE_NAMES = { ">": "actions", "@": "namespaces", "#": "clusters" };

const PER_GROUP = 7, RECENT_SHOWN = 3, RECENT_KEPT = 12, ACTIONS_SHOWN = 5;

const goTo = (id, label, words) => ({ id: `view:${id}`, group: "views", label, icon: id, words, go: { do: "view", view: id } });
const cmd = (group, icon, label, command, words, args) => ({ id: `run:${label}`, group, icon, label, words, action: args ? `${command}:${Object.values(args)[0]}` : command, go: { do: "run", command, args } });

/** What is always there. Those of mod.json's palette are all here (the test says so). */
export const FIXED = [
  goTo("triage", "Triage", "incidents problems health errors"),
  goTo("apps", "Applications", "apps argo graph relations"),
  goTo("history", "Timeline", "history changes diff git"),
  goTo("helm", "Helm", "releases chart values revisions rollback upgrade"),
  goTo("security", "Security", "hygiene rights rbac policies images"),
  ...SECTIONS.map((tab) => ({ id: `tab:${tab}`, group: "views", label: `Security: ${NAMES[tab]}`, icon: "security", deep: true, go: { do: "tab", tab },
    words: { overview: "dashboard trivy kyverno falco", hygiene: "review workloads", rights: "rights rbac who can permissions", policies: "kyverno rules", images: "scan trivy vulnerabilities cve" }[tab] })),
  { ...goTo("tool", "Tools of this cluster", "plugins dashboards argo cd trivy kyverno velero cert-manager"), icon: "tools", action: "kommand.tools" },
  { id: "res:kommand/workloads", group: "res", label: "All workloads", icon: "work", words: "workloads deployments statefulsets daemonsets jobs cronjobs", exact: ["workloads", "workload", "wl"], go: { do: "res", ref: { id: "kommand/workloads", kind: "Workload", namespaced: true } } },
  cmd("settings", "conf", "Settings…", "kommand.settings", "preferences options configuration"),
  cmd("settings", "theme", "Themes…", "kommand.themes", "theme gallery colors colours dark light appearance ghostty"),
  cmd("settings", "conf", "Larger text and controls", "app.zoom_in", "zoom in bigger font size"),
  cmd("settings", "conf", "Smaller text and controls", "app.zoom_out", "zoom out font size"),
  cmd("settings", "conf", "Normal size", "app.zoom_reset", "zoom reset font size"),
  cmd("settings", "window", "Show or hide the sidebar", "layout.toggle", "toggle layout", { id: "sidebar" }),
  { id: "scope:#", group: "app", label: "Switch cluster…", icon: "cluster", words: "context kubeconfig", action: "kommand.contexts", go: { do: "scope", text: "#" } },
  { id: "scope:@", group: "app", label: "Switch namespace…", icon: "namespace", words: "ns", action: "kommand.namespaces", go: { do: "scope", text: "@" } },
  { ...cmd("app", "terminal", "End this terminal", "kommand.end", "close kill shell exit"), danger: true },
  cmd("app", "ext", "Open an address of this terminal…", "kommand.urls", "url link browser web"),
  cmd("app", "net", "Port forwards", "kommand.forwards", "port-forward tunnel localhost"),
  cmd("views", "logs", "Logs", "kommand.logs", "tail follow all pods namespace output"),
  cmd("views", "terminal", "Terminal", "kommand.terminalpage", "shell console local mac starship page"),
  cmd("app", "terminal", "Terminal over this page", "kommand.terminal", "shell console local mac window hide"),
  cmd("app", "terminal", "Open or switch terminals…", "kommand.terminals", "shell pod session tab"),
  cmd("app", "terminal", "New terminal under the page", "terminal.open", "shell console split", { place: "down" }),
  cmd("app", "window", "Go to the sidebar", "kommand.sidebar", "keyboard navigation"),
  cmd("app", "window", "Page at full size, or back", "pane.zoom", "maximize zoom pane"),
  cmd("app", "window", "Minimize the window", "window.minimize", ""),
  cmd("app", "window", "Close the window", "window.close", ""),
  cmd("app", "window", "Quit Kommand", "app.quit", "exit leave"),
];


/** The tools found on this cluster, each with its page. */
export const toolEntries = (tools) => tools.map((x) => ({ id: `tool:${x.id}`, group: "views", label: x.name, icon: "tools", hint: "tool", exact: [x.name.toLowerCase(), x.id], words: x.about, go: { do: "tool", id: x.id } }));

/** `[[aliases]]` of kommandd.toml: their name typed in full opens them. */
export const aliasEntries = (list) => (list ?? []).map((a) => ({ id: `alias:${a.name}`, group: "views", label: a.name, icon: iconOfRes(a.res), exact: [a.name.toLowerCase()], words: "alias yours",
  hint: [a.res.split("/").pop(), a.ns, a.filter, a.faults && "only faults"].filter(Boolean).join(" · "), ...(a.key && { cap: a.key.replace("alt-", "⌥").toUpperCase(), chord: a.key }), go: { do: "alias", alias: a } }));

const MAC = { cmd: "⌘", shift: "⇧", ctrl: "⌃", alt: "⌥", left: "←", right: "→", up: "↑", down: "↓", enter: "↵" };
/** "cmd-shift-l" → "⌘⇧L"; "cmd--" → "⌘-". */
export const chordText = (keys) => keys.replace(/-$/, "\u0000").split("-").filter(Boolean).map((p) => MAC[p] ?? p.replace("\u0000", "-").toUpperCase()).join("");

/** FIXED with the key that keys.json gives each: the first bound. */
export const withKeys = (entries, bindings) => entries.map((e) => {
  const b = e.action && bindings.find((x) => x.action === e.action);
  return b ? { ...e, cap: chordText(b.keys), chord: b.keys } : e;
});

/** Kommand's own themes and those already used; the others are in the gallery. `shown`: the name of the one on screen. */
export const themeEntries = (themes, shown) => themes.map((t) => ({ id: `theme:${t.name}`, group: "settings", label: `Theme: ${t.name}`, icon: "theme", hint: t.light ? "light" : "dark", words: "colors colours appearance", deep: true, current: t.name === shown, go: { do: "theme", name: t.name } }));

const ICONS = { "/pods": "pod", "apps/deployments": "deployment", "/services": "service", "networking.k8s.io/ingresses": "ingress", "/nodes": "node", "/events": "event" };
export const iconOfRes = (id) => ICONS[keyOfKind(id)] ?? GROUPS.find((g) => g.kinds.some((x) => keyOfKind(x.id) === keyOfKind(id)))?.id ?? "ext";

// ---- the page's keys ---------------------------------------------------------------------------
const GLYPHS = { "↵": "enter", "←": "left", "→": "right", "↑": "up", "↓": "down", Esc: "escape", "⌫": "backspace" };
const keyOfGlyph = (g) => GLYPHS[g] ?? (/^[A-Z]$/.test(g) ? `shift-${g.toLowerCase()}` : /^(\S|(ctrl|cmd)-\S|g[duo]|z[az])$/.test(g) ? g : null);
/** The two halves of a key pair said in one word. */
const HALVES = { page: ["previous page", "next page"] };
/** Never chosen in advance from the start of its name. */
const ENDS = /^(delete|drain|uninstall)\b/i;
const capital = (s) => s.charAt(0).toUpperCase() + s.slice(1);

/** Other words for what a key does. */
const ALSO = { replicas: "scale", forward: "port-forward tunnel", rights: "rbac access permissions", delete: "remove kill", shell: "exec terminal", "undo rollout": "rollback", "roll back": "undo", yaml: "manifest", restart: "rollout", "restart all": "rollout", "cpu/mem": "metrics usage", "cordon/uncordon": "schedule", filter: "search find", history: "revisions rollout" };
const wordsOf = (label) => ALSO[label.toLowerCase()] ?? "";

/**
 * A page's own list of keys (view.keys: {glyph, label, why, key}) as entries. "[ ]" or "1 2 3 4" are as many keys, each with
 * its part of the label when it has as many. A key that can't be pressed from here (":w") is left out, and so are the
 * arrows that only move: they are quicker by hand.
 */
export function actionEntries(rows) {
  return rows.flatMap((r) => {
    const glyphs = r.key ? [r.glyph] : r.glyph.split(" "), keys = r.key ? [r.key] : glyphs.map(keyOfGlyph);
    const parts = HALVES[r.label] ?? r.label.split(/, | \/ /), own = parts.length === glyphs.length;
    return keys.map((key, i) => key && (own || !/^(up|down|left|right)$/.test(key)) && { id: `key:${key}`, group: "actions", danger: ENDS.test(own ? parts[i] : r.label), label: capital(own ? parts[i] : r.label), icon: "action", cap: glyphs[i], chord: key, why: r.why || null, words: wordsOf(r.label), go: { do: "key", key } }).filter(Boolean);
  });
}

/** The keys of the tables that mean nothing on this page: what they do and where, never pressed. */
export function otherKeys(here) {
  const mine = new Set(here.map((e) => e.label.toLowerCase()));
  return [...HINTS, ...TABLE_HINTS].filter((h) => h.key !== ":" && !mine.has(labelOf(h.key).toLowerCase())).map((h) => {
    const label = labelOf(h.key), a = actionFor(h.key, { hasRow: false });
    return { id: `other:${h.key}`, group: "keys", label: capital(label), icon: "key", cap: h.glyph, chord: h.key, words: wordsOf(label), why: a?.na ? capital(a.disabled.replace(/^[^:]+: /, "")) : HINTS.includes(h) ? "On an object, in Resources" : "In Resources", go: null };
  });
}

/** An object found by its name. */
export const objectEntry = (ctx, res, row) => ({ id: `obj:${ctx}/${res.id}/${row.namespace ?? ""}/${row.name}`, group: "objects", label: row.name, hint: [res.kind, row.namespace].filter(Boolean).join(" · "), icon: iconOfRes(res.id), ctx,
  go: { do: "object", ref: { res: res.id, kind: res.kind, namespace: row.namespace ?? null, name: row.name } } });

// ---- searching ---------------------------------------------------------------------------------

/** ">restart" → {groups: [...], text: "restart"}; a ":" typed by habit counts for nothing. */
export function scopeOf(filter) {
  const f = filter.trimStart().replace(/^:/, ""), groups = SCOPES[f[0]] ?? null;
  return { mark: groups ? f[0] : null, groups, text: (groups ? f.slice(1) : f).trim() };
}

/**
 * How well an entry answers `text`, 0 the best; -1: not at all. A key counts as typed ("ctrl-r", "G", "⌘B"). One character
 * is a key or the start of a word, a sign only a key: anything holds an "e" or a "/".
 */
export function rankOf(e, text) {
  const q = text.toLowerCase(), label = e.label.toLowerCase();
  const late = (e.why ? 0.5 : 0) + (e.danger ? 0.4 : 0); // what reads before what deletes
  if (e.cap === text || e.chord === text || e.exact?.includes(q) || label === q) return late;
  if (!/[\p{L}\p{N}]/u.test(q)) return -1;
  if (label.startsWith(q)) return 1 + late;
  if (label.split(/[^a-z0-9]+/).some((w) => w && w.startsWith(q))) return 2 + late;
  if (q.length === 1) return -1;
  if (label.includes(q)) return 3 + late;
  const all = `${label} ${e.words ?? ""} ${e.group === "commands" ? "" : e.hint ?? ""} ${TITLES[e.group]}`.toLowerCase();
  return q.split(/\s+/).every((w) => all.includes(w)) ? 4 + late : -1;
}

const section = (id, rows, max = Infinity) => ({ id, title: TITLES[id], n: rows.length, rows: rows.slice(0, max) });

/** The row chosen in advance: the first that deletes nothing, unless its name is typed in full; -1: none. */
export const firstOf = (rows, text) => rows.findIndex((e) => !e.danger || e.exact?.[0] === text.toLowerCase() || e.label.toLowerCase() === text.toLowerCase() || e.cap === text);

/**
 * What ⌘K shows: [{id, title, n, rows}]. Nothing typed: the recent ones, what the selection allows (then what it doesn't), the
 * views. Else the groups by their best answer, the best first in each; what means nothing here comes last.
 */
export function sectionsOf(entries, filter, recent = [], examples = []) {
  const { groups, text } = scopeOf(filter), order = Object.keys(TITLES);
  const list = groups ? entries.filter((e) => groups.includes(e.group)) : entries;
  const of = (g) => list.filter((e) => e.group === g);
  if (!text && groups) return groups.map((g) => section(g, of(g))).filter((s) => s.n);
  if (!text) {
    const acts = of("actions");
    return [section("recent", recent, RECENT_SHOWN), section("actions", [...acts.filter((e) => !e.why), ...acts.filter((e) => e.why)], ACTIONS_SHOWN), { ...section("commands", examples), title: "Or write it" }, section("views", of("views").filter((e) => !e.deep))].filter((s) => s.n);
  }
  const hits = list.map((e, i) => ({ e, i, r: rankOf(e, text) })).filter((h) => h.r >= 0).sort((a, b) => a.r - b.r || a.i - b.i);
  const best = (g) => (g === "keys" ? 9 : hits.find((h) => h.e.group === g).r);
  return order.filter((g) => hits.some((h) => h.e.group === g)).sort((a, b) => best(a) - best(b) || order.indexOf(a) - order.indexOf(b))
    .map((g) => section(g, hits.filter((h) => h.e.group === g).map((h) => h.e), groups ? Infinity : PER_GROUP));
}

// ---- what was used lately ----------------------------------------------------------------------
const KEPT = new Set(["view", "tab", "res", "object", "ns", "ctx", "run", "theme", "settings"]);
/** `list` with `e` first; what depends on a selection isn't kept. */
export function remember(list, e) {
  const old = Array.isArray(list) ? list : [];
  if (e?.danger || !KEPT.has(e?.go?.do)) return old; // what ends something is never one ↵ away
  const { id, group, label, hint, icon, ctx, go } = e;
  return [{ id, group, label, hint, icon, ctx, go }, ...old.filter((x) => x?.id !== id || x.ctx !== ctx)].slice(0, RECENT_KEPT);
}
/**
 * Those that still mean something: a namespace, a kind or an object belongs to its cluster; the place shown
 * (`at`: "view:triage", "res:v1/pods") is no place to go. */
export const recentOf = (list, ctx, ns, at = null) => (Array.isArray(list) ? list : [])
  .filter((e) => e?.go && e.id !== at && (!e.ctx || e.ctx === ctx) && !(e.go.do === "ctx" && e.go.ctx === ctx) && !(e.go.do === "ns" && e.go.ns === ns))
  .map((e) => ({ ...e, hint: e.hint || TITLES[e.group] }));
