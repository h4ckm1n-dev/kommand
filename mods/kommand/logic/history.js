// Timeline, the pure parts (test/history.test.js): the time axis, the ranges nobody recorded, who did a
// change and when, in words.

/** The periods shown, in hours; kommandd bounds them to its retention. */
export const PERIODS = [1, 6, 24, 72, 336];
export const periodText = (h) => (h < 24 ? `${h} h` : h === 24 ? "24 h" : `${Math.round(h / 24)} d`);

const two = (n) => String(n).padStart(2, "0");
/** "14:05" today, else "21/12 14:05" (Unix s, in this Mac's time zone). */
export function timeText(at, now = Date.now()) {
  if (typeof at !== "number") return "";
  const d = new Date(at * 1000), hm = `${two(d.getHours())}:${two(d.getMinutes())}`;
  return d.toDateString() === new Date(now).toDateString() ? hm : `${two(d.getDate())}/${two(d.getMonth() + 1)} ${hm}`;
}
/** When a change was made: a time, or the two times between which nobody was recording. */
export const whenText = (e, now) => (e.after ? `between ${timeText(e.after, now)} and ${timeText(e.at, now)}` : timeText(e.at, now));

/** Where `at` falls in [from, to], in percent, never outside. */
export const place = (at, from, to) => Math.max(0, Math.min(100, ((at - from) / Math.max(1, to - from)) * 100));

/** The parts of [from, to] that no recorded range covers, as [start, end]. A hole of a minute is the clock's. */
export function gaps(ranges, from, to) {
  const out = [];
  let at = from;
  for (const [a, b] of [...(Array.isArray(ranges) ? ranges : [])].sort((x, y) => x[0] - y[0])) {
    if (a - at > 60) out.push([at, Math.min(a, to)]);
    at = Math.max(at, b);
  }
  if (to - at > 120) out.push([at, to]); // the last range's end is written once a minute
  return out;
}

/** Whether nobody was recording at `at`. */
export const inGap = (ranges, from, to, at) => gaps(ranges, from, to).some(([a, b]) => at >= a && at < b);

/** Who made a change: "Argo CD", "by hand (kubectl-edit)"… or "" when the cluster doesn't say. */
export function byText(e) {
  if (!e?.actor) return ["created", "changed", "deleted"].includes(e?.what) ? "unknown author" : "";
  switch (e.by) {
    case "argo": return e.actor.includes("(") ? e.actor : "Argo CD";
    case "helm": return "Helm";
    case "person": return e.actor === "kommandd" ? "by hand (Kommand)" : `by hand (${e.actor})`;
    case "tool": return `tool: ${e.actor}`;
    default: return e.actor;
  }
}

const RANK = ["change", "sync", "person", "warn"];
/** Every lane's marks added up: the line "All". */
export function sumMarks(lanes) {
  const at = new Map();
  for (const l of lanes ?? []) for (const [b, n, tone] of l.marks) {
    const m = at.get(b) ?? [b, 0, "change"];
    at.set(b, [b, m[1] + n, RANK.indexOf(tone) > RANK.indexOf(m[2]) ? tone : m[2]]);
  }
  return [...at.values()].sort((a, b) => a[0] - b[0]);
}

/** Entries of several pages, each once, newest first as they come. */
export function join(first, older) {
  const seen = new Set(first.map((e) => e.id));
  return [...first, ...older.filter((e) => !seen.has(e.id))];
}

/** The entry the time cursor is on: the one chosen, else the last one made by then, else the oldest. */
export function atCursor(entries, id, at) {
  const same = entries.find((e) => e.id === id);
  if (same || !entries.length) return same ?? null;
  return at == null ? entries[0] : entries.find((e) => e.at <= at) ?? entries[entries.length - 1];
}

/** What differs from git, in words. */
export function driftText(d, now) {
  const out = [];
  if (d.not_compared) out.push("not compared: Argo CD can't tell whether the cluster matches the repository");
  if (d.out_of_sync) out.push(d.prune ? "no longer in the repository" : "different from the repository, says Argo CD");
  if (d.manual) out.push(`changed by hand (${d.manual.by}) ${timeText(d.manual.at, now)}: ${(d.manual.fields ?? []).join(", ")}`);
  return out.join(" · ");
}

/** What a comparison covers, and what it can't know: {note, none (said when nothing differs)}. */
export function comparedText(d, now) {
  if (d.since == null) return { note: "Nothing was recorded between these two times: nothing could be compared.", none: "" };
  const say = d.cut ? [`Too many changes to compare them all: only those made after ${timeText(d.since, now)} are.`] : [];
  say.push(`Compared: the changes recorded from ${timeText(d.since, now)} to ${timeText(d.to, now)}.`);
  if (!d.sure_from && !d.cut) say.push(`Nothing was recorded at the first time: the starting state is only certain from ${timeText(d.since, now)}.`);
  if (!d.sure_to) say.push("Nothing was recorded at the second time: the latest changes may be missing.");
  say.push("Failures and restarts are not compared.");
  return { note: say.join(" "), none: d.cut ? "No difference in the part compared." : "No difference in what was recorded." };
}

/** Whether recording goes on with no window open, and how to stop it. */
export function recordText(d) {
  const kept = `kept ${d.days} ${d.days === 1 ? "day" : "days"} on this Mac`;
  if (d.record === "off") return "Recording is off ([history] record in kommandd.toml): only the rebuilt history shows.";
  if (d.record === "while-open") return `Records only while Kommand watches this cluster, and for 10 minutes after; ${kept}.`;
  return `Records this cluster even with no window open, as long as kommandd runs; ${kept}. To stop it: record = "while-open" or "off" under [history], in kommandd.toml.`;
}
/** The kinds recorded, and that the others are not. */
export const kindsText = (kinds) => (kinds?.length ? `Kinds recorded: ${kinds.map((k) => (k === "Pod" ? "Pod (restarts)" : k)).join(", ")}. The others are not (ResourceQuota, PersistentVolume…).` : "");
