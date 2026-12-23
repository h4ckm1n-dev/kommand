// The charts' geometry and words, without drawing (views/charts.js draws them; test/charts.test.js). Every
// chart has a text saying the same thing. Missing, zero, negative or endless values never break a shape.

const num = (v) => (typeof v === "number" && Number.isFinite(v) ? v : null);
const count = (v) => Math.max(0, num(v) ?? 0);
const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));

/** 1284 → "1,284" (on any engine). */
export const fmtInt = (n) => String(Math.round(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ",");

/** A share in words. Never "100%" with something missing, never "0%" with something there. */
export function percent(n, total) {
  if (!(total > 0) || num(n) === null || n < 0) return "–";
  const p = (n / total) * 100;
  if (n > 0 && p < 1) return "< 1%";
  if (n < total && p > 99) return "> 99%";
  return `${Math.round(p)}%`;
}

/**
 * Parts [{n, …}] → those above zero with where each starts and ends on 0..1. A small part keeps at least
 * `min` (one broken pod in 5,000 still shows), taken from the bigger ones: the text gives the true figures.
 */
export function shares(parts, min = 0) {
  const list = (Array.isArray(parts) ? parts : []).map((p) => ({ ...p, n: count(p?.n) })).filter((p) => p.n > 0);
  if (!list.length) return [];
  const top = Math.max(...list.map((p) => p.n)), sum = list.reduce((s, p) => s + p.n / top, 0); // /top: no overflow
  const floor = Math.min(min, 1 / list.length);
  const raw = list.map((p) => p.n / top / sum);
  const small = raw.filter((f) => f < floor).length;
  const rest = raw.reduce((s, f) => s + (f < floor ? 0 : f - floor), 0);
  const spare = 1 - floor * list.length;
  let at = 0;
  return list.map((p, i) => {
    const f = !small ? raw[i] : floor + (raw[i] < floor || !rest ? 0 : ((raw[i] - floor) / rest) * spare);
    const from = at;
    at = i === list.length - 1 ? 1 : at + f;
    return { ...p, from, to: at };
  });
}

/**
 * The donut's arcs in a `size` square, clockwise from noon: each part with `d`, the points to join by
 * arcs of radius `r` (each under half a turn: a whole ring is no single arc). `gap` px between parts.
 */
export function donutArcs(parts, size, width, gap = 2) {
  const r = (size - width) / 2, round = 2 * Math.PI * r;
  const at = (f) => { const a = f * 2 * Math.PI - Math.PI / 2; return [size / 2 + r * Math.cos(a), size / 2 + r * Math.sin(a)]; };
  const list = shares(parts, (3 * gap + 2) / round);
  return list.map((p) => {
    const cut = list.length > 1 ? gap / 2 / round : 0;
    const from = p.from + cut, to = p.to - cut, steps = Math.ceil((to - from) / 0.34);
    return { ...p, r, d: Array.from({ length: steps + 1 }, (_, i) => at(from + ((to - from) * i) / steps)) };
  });
}

/** "113 healthy, 2 with a warning (115)": the parts in words. */
export function sharesText(parts, total = null) {
  const list = (Array.isArray(parts) ? parts : []).filter((p) => count(p?.n) > 0);
  if (!list.length) return "none";
  return list.map((p) => `${fmtInt(p.n)} ${p.label}`).join(", ") + (total === null ? "" : ` (${fmtInt(total)})`);
}

/**
 * Use against request and limit (one unit for all three): places on 0..1 of the widest of them, null for
 * what is missing. `tone` as everywhere (logic/metrics.js toneOf): "bad" from `marks[1]` % of the limit, "warn" from
 * `marks[0]`; going over a request is allowed.
 */
export function gauge({ used, request, limit }, [warn, bad] = [80, 90]) {
  const [u, q, l] = [used, request, limit].map((v) => { const n = num(v); return n === null || n < 0 ? null : n; });
  const max = Math.max(u ?? 0, q ?? 0, l ?? 0);
  const on = (v) => (v === null || !(max > 0) ? null : v / max);
  const tone = u === null ? null : l && u >= ((bad - 0.5) / 100) * l ? "bad" : l && u >= ((warn - 0.5) / 100) * l ? "warn" : "ok"; // - 0.5: the figure shown is rounded
  return { used: on(u), request: on(q), limit: on(l), tone };
}

/** "120 Mi, 60% of the limit (200 Mi)". `fmt` writes a value with its unit. */
export function gaugeText({ used, request, limit }, fmt = String) {
  const u = num(used);
  if (u === null || u < 0) return "usage unknown";
  if (num(limit) > 0) return `${fmt(u)}, ${percent(u, limit)} of the limit (${fmt(limit)})`;
  if (num(request) > 0) return `${fmt(u)}, ${percent(u, request)} of the request (${fmt(request)}), no limit`;
  return `${fmt(u)}, no request or limit`;
}

/**
 * A trend in `w`×`h` px: runs of points, one run per stretch without a missing value, from zero (or the
 * lowest value under it) to the highest. More values than pixels: the highest of each pixel, so a peak stays.
 */
export function sparkRuns(values, w, h) {
  let v = (Array.isArray(values) ? values : []).map(num);
  const slots = Math.max(2, Math.floor(w));
  if (v.length > slots) {
    v = Array.from({ length: slots }, (_, i) => {
      const part = v.slice(Math.floor((i * v.length) / slots), Math.floor(((i + 1) * v.length) / slots)).filter((x) => x !== null);
      return part.length ? Math.max(...part) : null;
    });
  }
  const known = v.filter((x) => x !== null);
  if (!known.length) return [];
  const lo = Math.min(0, ...known), hi = Math.max(...known), span = hi - lo || 1;
  const runs = [];
  let run = null;
  v.forEach((x, i) => {
    if (x === null) { run = null; return; }
    if (!run) runs.push(run = []);
    run.push([v.length > 1 ? (i * w) / (v.length - 1) : w / 2, h - ((x - lo) / span) * h]);
  });
  return runs;
}

/** "from 12 to 40, maximum 55". */
export function sparkText(values, fmt = String) {
  const known = (Array.isArray(values) ? values : []).map(num).filter((x) => x !== null);
  if (!known.length) return "no history";
  const hi = known.reduce((a, b) => Math.max(a, b));
  return known.length === 1 ? fmt(known[0]) : `from ${fmt(known[0])} to ${fmt(known.at(-1))}, maximum ${fmt(hi)}`;
}

const MIN = 60, HOUR = 3600, DAY = 86400;
const MARKS = [[10 * MIN, "10 min"], [HOUR, "1 h"], [DAY, "1 d"], [7 * DAY, "1 wk"], [30 * DAY, "1 mo"], [365 * DAY, "1 yr"]];

/**
 * From long ago (left) to now (right), in `w` px: a scale that gives the last hour as much room as the last week.
 * `oldest`: the age to hold, in seconds. → {x(at: Unix s), from: where it starts, ticks: [{x, label}]}; "" for a label with no room.
 */
export function timeScale(oldest, w, now = Date.now()) {
  const s = now / 1000, far = num(oldest) ?? 0;
  const span = (MARKS.find(([a]) => a >= DAY && a >= far) ?? [far])[0];
  const of = (age) => w * (1 - Math.log1p(clamp(age, 0, span) / MIN) / Math.log1p(span / MIN));
  const ticks = [...MARKS.filter(([a]) => a <= span).reverse().map(([a, label]) => ({ x: of(a), label })), { x: w, label: "now" }];
  let seen = -Infinity;
  for (const k of ticks.slice(0, -1)) { if (k.x - seen < 40 || w - k.x < 40) k.label = ""; else seen = k.x; } // the tick stays
  return { x: (at) => of(s - at), from: s - span, ticks };
}

/**
 * Time left before `until` (Unix s): `left` 0..1 of `span` seconds (a certificate's 90 days), in words, and
 * the tone under `warn` and `bad` days.
 */
export function countdown(until, { now = Date.now(), span = 90 * DAY, warn = 14, bad = 3 } = {}) {
  if (num(until) === null) return { left: null, tone: null, text: "expiry unknown" };
  const s = until - now / 1000, a = Math.abs(s);
  const words = a < HOUR ? `${Math.max(1, Math.floor(a / MIN))} min` : a < 2 * DAY ? `${Math.floor(a / HOUR)} h` : `${fmtInt(Math.floor(a / DAY))} d`;
  return {
    left: clamp(s / (span > 0 ? span : 1), 0, 1),
    tone: s < bad * DAY ? "bad" : s < warn * DAY ? "warn" : "ok",
    text: s <= 0 ? `expired ${words} ago` : `expires in ${words}`,
  };
}
