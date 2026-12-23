// The settings page without the UI: what can be set, how a key moves a value, what a change writes. Pure
// (test/settings.test.js); views/settings.js draws it. Every value lives in a file that was there before the page:
// settings.json (the host reads it again by itself), layouts/kommand.json, kommandd.toml (through kommandd: it checks,
// writes and applies).
// A setting: {id, section, group, label, why, in (its file), key, ctx, kind, value, base (the default), set (not the default),
// values: [[value, how it is said]…], fixed (why it can't change now), words}
//   kind: "choice" (← → along `values`), "text" (typed), "pick" (from a long list), "open" (another window), "info".

export const SECTIONS = [["clusters", "Clusters", "cluster"], ["appearance", "Appearance", "theme"], ["terminal", "Terminal", "terminal"],
  ["history", "History", "history"], ["shortcuts", "Shortcuts", "key"]].map(([id, label, icon]) => ({ id, label, icon }));

const YES = [[false, "no"], [true, "yes"]];
const steps = (from, to, by, say) => Array.from({ length: Math.round((to - from) / by) + 1 }, (_, i) => Math.round((from + i * by) * 100) / 100).map((v) => [v, say(v)]);
const percent = (v) => `${Math.round(v * 100)} %`, times = (v) => `× ${v}`;

/** The host's: [section, key in settings.json, label, default, values, why, words for ⌘K]. */
const HOST = [
  ["appearance", "appearance", "Light or dark", "system", [["system", "as macOS"], ["light", "light"], ["dark", "dark"]], "Which half of the theme is shown. Each half has its own theme.", "mode appearance"],
  ["appearance", "zoom", "Size of everything", 1, steps(0.5, 3, 0.1, percent), "Texts, icons and spaces together. ⌘+ and ⌘- do the same.", "zoom scale bigger smaller text"],
  ["terminal", "font_size", "Text size", 14, steps(8, 32, 1, (v) => `${v} px`), "In the terminals only, before the size of everything.", "font size"],
  ["terminal", "terminal_line_height", "Line height", 1, steps(0.8, 2, 0.1, times), "Room between the lines of the terminals.", "spacing"],
  ["terminal", "terminal_scroll_speed", "Scroll speed", 1, [0.25, 0.5, 0.75, 1, 1.5, 2, 3, 5].map((v) => [v, times(v)]), "Of the wheel and the trackpad in a terminal.", "wheel trackpad"],
  ["terminal", "copy_on_select", "Copy what is selected", true, YES, "The selection goes to the clipboard when the button is released.", "clipboard"],
  ["terminal", "minimum_contrast", "Contrast of the text", 1, [[1, "as programs ask"], [3, "at least 3:1"], [4.5, "at least 4.5:1"], [7, "at least 7:1"]], "Makes the faint colors that programs choose easier to read.", "readable faint colors"],
];
/** The host writes 1.1 back as 1.100000023841858. */
const plain = (v) => (typeof v === "number" ? Math.round(v * 1000) / 1000 : v);
const at = (o, path) => path.split(".").reduce((x, k) => x?.[k], o);

const HISTORY = [
  ["record", "Record changes", [["always", "always"], ["while-open", "while a page is open"], ["off", "never"]], "What the Timeline shows. Always: also with Kommand closed, for the clusters looked at in the last week.", "timeline"],
  ["days", "Keep them for", [3, 7, 14, 30, 60, 90, 180, 365].map((v) => [v, `${v} days`]), "Older changes are deleted, within the hour.", "retention"],
  ["max_mb", "At most on this Mac", [64, 128, 256, 512, 1024, 2048, 4096].map((v) => [v, v < 1024 ? `${v} MB` : `${v / 1024} GB`]), "Past this size, the oldest changes go first.", "disk size"],
  ["git", "Read the commits", YES, "Of the repositories Argo CD deploys from, with your own git: the Timeline then says who changed what.", "repository argo author"],
];

function ofCluster(c, themes = []) {
  const p = c.policy ?? {}, s = c.set ?? {};
  const of = (key, label, why, o) => ({ id: `${key}@${c.context}`, section: "clusters", group: c.context, prod: Boolean(p.prod), label, why, in: "kommandd.toml", key, ctx: c.context, kind: "choice", set: s[key] != null, ...o });
  return [
    of("prod", "Production", c.by_name ? "Shown in orange, and the name is asked before every change. Yes by default: its name contains “prod”." : "Shown in orange, and the name is asked before every change.", { value: Boolean(p.prod), base: Boolean(c.by_name), values: YES, words: "prod protect" }),
    of("mode", "Changes", "Read-only: Kommand refuses changes, shells in pods and new port-forwards. Your own terminal (⌘J) isn't limited.", { value: p.mode ?? "normal", base: "normal", values: [["normal", "allowed"], ["read-only", "read-only"]], words: "read-only readonly protect mode" }),
    of("confirm", "Before a change", "What is asked before a delete, a restart, a drain, a rollback…", { value: p.confirm ?? "normal", base: "normal", values: [["normal", "a yes"], ["strict", "its name, typed"]], words: "confirm strict confirmation", fixed: p.prod ? "Production always asks for the name." : null }),
    of("prometheus", "Prometheus", "For CPU and memory over days. Written namespace/service:port, or http://host:port.", { kind: "text", value: s.prometheus ?? "", base: "", words: "metrics cpu memory graph" }),
    of("theme", "Theme", "Shown while this cluster is, so that it can't be taken for another. A light theme only shows when the app is light, a dark one when it is dark.", { value: s.theme ?? "", base: "", values: withValue([["", "as everywhere"], ...themes.map((n) => [n, n])], s.theme ?? "", String), words: "colors colours" }),
    of("name", "Name", "In the kubeconfig: kubectl and your other tools see the new one too. Its settings and its protection follow; what the Timeline recorded stays under the old one.", { in: "kubeconfig", kind: "text", value: c.context, set: false, words: "rename context" }),
    of("remove", "Take it out of the kubeconfig", "Kommand and kubectl forget it. The cluster itself is untouched; its address and login stay in the file.", { in: "kubeconfig", kind: "open", value: "", set: false, values: [["", ""]], words: "remove delete context forget" }),
  ];
}

/**
 * Everything there is to set. `d`: {person: settings.json, opacity, daemon: /v1/settings' answer, ctx, theme, keys: [{label, cap}]}. What isn't known yet is left out, so nothing is shown as a default it may not be.
 */
export function settingsOf(d) {
  const p = d.person, opacity = plain(d.opacity) ?? 1, clusters = [...(d.daemon?.clusters ?? [])].sort((a, b) => (b.context === d.ctx) - (a.context === d.ctx));
  const host = !p ? [] : HOST.map(([section, key, label, base, values, why, words]) => {
    const own = at(p, key), value = plain(own) ?? base;
    return { id: key, section, label, why, in: "settings.json", key, kind: "choice", value, base, set: own != null && value !== base, words,
      values: values.some(([v]) => v === value) ? values : [...values, [value, String(value)]].sort((a, b) => (a[0] > b[0] ? 1 : -1)) };
  });
  const theme = { id: "theme", section: "appearance", label: "Theme", why: "Colors of the whole app, terminals included. The list shows each one on the app itself.", kind: "open", value: d.theme ?? "", words: "colors colours ghostty" };
  const glass = d.opacity === undefined ? [] : [{ id: "window_opacity", section: "appearance", label: "Window opacity", why: "Below 100 %, what is behind the window shows through.", in: "layouts/kommand.json", key: "window_opacity", kind: "choice",
    value: opacity, base: 0.8, set: opacity !== 0.8, values: withValue(steps(0.3, 1, 0.05, percent), opacity, percent), words: "transparency transparent see-through glass blur" }];
  const font = !p ? [] : [{ id: "font", section: "terminal", label: "Font", why: "Of the terminals.", in: "settings.json", key: "font", kind: "pick", value: p.font ?? "", base: "JetBrainsMono Nerd Font", set: (p.font ?? "") !== "JetBrainsMono Nerd Font", words: "typeface nerd" }];
  const h = d.daemon?.history, hist = !h ? [] : HISTORY.map(([key, label, values, why, words]) => {
    const base = d.daemon.history_default?.[key];
    return { id: `history.${key}`, section: "history", label, why, in: "kommandd.toml", key, kind: "choice", value: h[key], base, set: h[key] !== base, words, values: withValue(values, h[key], (v) => String(v)) };
  });
  const keys = (d.keys ?? []).map(({ label, cap }) => ({ id: `key.${label}`, section: "shortcuts", label, why: "Shortcuts are changed in keys.json: o opens it.", in: "keys.json", kind: "info", value: cap }));
  const mine = [...clusters.flatMap((c) => ofCluster(c, d.themes)), theme, ...host.filter((s) => s.section === "appearance"), ...glass, ...font, ...host.filter((s) => s.section !== "appearance"), ...hist, ...keys];
  return SECTIONS.flatMap(({ id }) => mine.filter((s) => s.section === id));
}
const withValue = (values, v, say) => (values.some(([x]) => x === v) ? values : [...values, [v, say(v)]].sort((a, b) => (typeof v === "number" ? a[0] - b[0] : 0)));

/** How a value is said. */
export const said = (s, v = s.value) => s.values?.find(([x]) => x === v)?.[1] ?? (v === "" || v == null ? "none" : String(v));

/** The value `d` steps along, or undefined at the end. `turn`: from the last to the first (↵). */
export function step(s, d, turn = false) {
  const n = s.values?.length ?? 0, i = s.values?.findIndex(([v]) => v === s.value) ?? -1;
  if (s.kind !== "choice" || s.fixed || n < 2) return undefined;
  const to = turn ? (i + d + n) % n : i + d;
  return s.values[to]?.[0];
}

const ONE_WIDTH = /mono|code|courier|menlo|monaco|consol|nerd|\bterm|hack|iosevka|typewriter|fixed|pragmata|\bpt m|sf m/i;
/** The fonts to choose from: by name, no way to ask; those whose letters have one width first, the others only when looked for. */
export function fontsFor(list, text) {
  const f = text.trim().toLowerCase(), found = list.filter((x) => x.toLowerCase().includes(f)), fits = found.filter((x) => ONE_WIDTH.test(x));
  return f ? [...fits, ...found.filter((x) => !ONE_WIDTH.test(x))] : fits;
}

/** Those holding every word typed, in the name, the section, the cluster or what it is about. */
export function matching(list, text) {
  const words = text.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return list.filter((s) => { const all = `${s.label} ${s.section} ${s.group ?? ""} ${s.words ?? ""} ${said(s)}`.toLowerCase(); return words.every((w) => all.includes(w)); });
}

/** A JSON file's text with `path` ("sounds.enabled") changed, or taken out (undefined). Throws on a file that isn't an object. */
export function withKey(text, path, value) {
  const o = text?.trim() ? JSON.parse(text) : {}, names = path.split("."), last = names.pop();
  if (!o || typeof o !== "object" || Array.isArray(o)) throw new Error("not an object");
  let x = o;
  for (const n of names) x = x[n] && typeof x[n] === "object" ? x[n] : (x[n] = {});
  if (value === undefined) delete x[last]; else x[last] = value;
  return `${JSON.stringify(o, null, 2)}\n`;
}

/** For ⌘K, before anything is read: the settings by name, those of clusters for the one in use. */
export const settingEntries = (ctx) => settingsOf({ person: {}, opacity: 1, ctx, daemon: { clusters: ctx ? [{ context: ctx }] : [], history: {} } })
  .filter((s) => s.kind !== "open" || s.key === "remove").map((s) => ({ id: `set:${s.id}`, group: "settings", label: s.group ? `${s.label}: ${s.group}` : s.label, icon: SECTIONS.find((x) => x.id === s.section).icon,
    hint: `Settings › ${SECTIONS.find((x) => x.id === s.section).label}`, words: `setting ${s.section} ${s.words ?? ""}`, deep: true, ...(ctx && s.group ? { ctx } : {}), go: { do: "settings", on: s.id, why: s.why } }));
