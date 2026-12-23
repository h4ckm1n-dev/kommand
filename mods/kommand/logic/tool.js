// The tools' pages, the pure parts (test/tool.test.js): what kommandd found on the cluster (/v1/plugins), one tool's
// page (/v1/plugins/page) and the detail of a row, turned into columns, cells and keys. No tool is known here: a page is
// what its file says (docs/plugins.md).
import { age } from "./table.js";

/** The tools of an answer of /v1/plugins; none while it isn't read. */
export const toolsOf = (data) => (Array.isArray(data?.plugins) ? data.plugins : []);

/** "3d", "in 12d", or the text itself. */
export function cellText(c, now = Date.now()) {
  if (typeof c?.at !== "number") return c?.text ?? "";
  const s = now / 1000 - c.at;
  return s < 0 ? `in ${age(-s)}` : age(s);
}

const CHAR = 7.4, PAD = 18, MIN = 44, MAX = 250;
/**
 * The columns that fit `room` px: [{i, w}], `w` null for the one that takes what is left (the longest text). From the
 * left: a page's file puts first what matters most, and the detail says the rest.
 */
export function fitColumns(names, lines, room, now = Date.now()) {
  const wide = names.map((n, i) => Math.max(n.length, ...lines.slice(0, 200).map((l) => cellText(l.cells[i], now).length)) * CHAR + PAD);
  const grows = wide.indexOf(Math.max(...wide)), out = [];
  let left = room;
  for (const [i] of names.entries()) {
    if (wide[i] <= PAD + names[i].length * CHAR && lines.length && lines.every((l) => !cellText(l.cells[i], now))) continue; // nothing in it
    const w = Math.max(MIN, Math.min(MAX, Math.ceil(wide[i]))), need = i === grows ? Math.min(w, 140) : w;
    if (need > left && out.length) break;
    left -= need;
    out.push({ i, w: i === grows ? null : w });
  }
  // with room for all, the last one takes the rest: a gap in the middle would part a name from its state
  if (out.length && (left > 0 || !out.some((c) => c.w === null))) {
    const g = out.find((c) => c.w === null), spare = g && left - (Math.min(MAX, Math.ceil(wide[g.i])) - Math.min(wide[g.i], 140));
    if (!g) out.at(-1).w = null;
    else if (spare >= 0 && wide[g.i] <= MAX) { g.w = Math.max(MIN, Math.ceil(wide[g.i])); out.at(-1).w = null; }
  }
  return out;
}

/** What a line is, whatever its place: its object, else its first cells. */
export const lineKey = (l) => (l?.object ? [l.object.res, l.object.namespace ?? "", l.object.name, l.cells[0]?.text].join("|") : (l?.cells ?? []).slice(0, 3).map((c) => c.text).join("|"));

/** The lines that hold every word typed. */
export function filterLines(lines, text) {
  const words = String(text ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  return words.length ? lines.filter((l) => { const all = l.cells.map((c) => c.text).join(" ").toLowerCase(); return words.every((w) => all.includes(w)); }) : lines;
}

const fmt = (n) => String(Math.round(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
/**
 * A card in words: {parts: those above zero, says: when there is none, notes: [{text, tone}]}. A reading that is old or
 * leaves something out says so: a zero is only good news when everything was looked at (`complete`: the page's own reading).
 */
export function cardText(card, complete = true, now = Date.now()) {
  const parts = (card.parts ?? []).filter((p) => p.n > 0), notes = [];
  const [known, all] = card.covers ?? [], part = card.covers && known < all;
  if (card.covers) notes.push({ text: `${fmt(known)} of ${fmt(all)} workloads checked`, tone: part ? "warn" : null });
  if (card.uncounted) notes.push({ text: "Unknown how much of the cluster was checked", tone: "warn" });
  if (typeof card.latest === "number") notes.push({ text: `latest ${cellText({ at: card.latest }, now)} ago`, tone: card.stale ? "warn" : null });
  const whole = complete && !part && !card.uncounted && !card.stale;
  return { parts: parts.map((p) => ({ ...p, tone: p.tone === "ok" && !whole ? null : p.tone })), says: parts.length ? null : card.rows ? "Nothing found" : "Nothing to count", tone: !parts.length && card.rows && whole ? "ok" : null, notes };
}

/** `R` as a view hears it. */
export const heard = (key) => (/^[A-Z]$/.test(key) ? `shift-${key.toLowerCase()}` : key);
/** The action a key asks for, on a cluster that takes changes or not: {action} or {disabled: why}; null for another key. */
export function toolAction(key, actions, readOnly) {
  const a = (actions ?? []).find((x) => heard(x.key) === key);
  if (!a) return null;
  const why = readOnly ? "Read-only: this cluster refuses any change." : a.disabled;
  return why ? { action: a, disabled: why } : { action: a };
}

/** The options of an action as first shown: what the file says, everything in a list of several, nothing in a list of one. */
export const startOf = (action) => Object.fromEntries((action.options ?? []).map((o) => [o.name, o.pick ? (o.many ? [...o.items] : null) : Boolean(o.on)]));
/** What still has to be chosen, or null. */
export function missing(action, chosen) {
  const o = (action.options ?? []).find((x) => x.pick && !(x.many ? chosen[x.name]?.length || !x.items.length : chosen[x.name]));
  return o ? `${o.label}: choose ${o.many ? "at least one" : "one"}` : null;
}
/** What kommandd is sent: a list taken whole is left out, it then means "all". */
export const sentOf = (action, chosen) => Object.fromEntries((action.options ?? []).filter((o) => !(o.pick && o.many && chosen[o.name].length === o.items.length)).map((o) => [o.name, chosen[o.name]]));
