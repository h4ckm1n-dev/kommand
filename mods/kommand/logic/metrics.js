// CPU and memory as text: figures, percentages, sparklines. Pure (test/metrics.test.js). kommandd sends CPU
// in cores and memory in bytes, each with what it is measured against (/v1/table, /v1/apps, /v1/metrics).

/** 0.25 → "250m", 2.24 → "2.2". */
export const fmtCpu = (v) => (v < 0.9995 ? `${Math.round(v * 1000)}m` : String(Math.round(v * 10) / 10));

/** Bytes → "512Mi", "1.2Gi". */
export function fmtMem(v) {
  const mi = v / 1048576;
  if (mi < 1) return `${Math.round(v / 1024)}Ki`;
  return mi < 1023.5 ? `${Math.round(mi)}Mi` : `${Math.round((mi / 1024) * 10) / 10}Gi`;
}
export const fmtOf = { cpu: fmtCpu, mem: fmtMem };

const BLOCKS = "▁▂▃▄▅▆▇█";
/** The last `n` values as block characters, from 0 to their highest. */
export function spark(values, n = 5) {
  const v = (values ?? []).slice(-n), max = Math.max(...v, 0);
  return v.map((x) => BLOCKS[max > 0 ? Math.min(7, Math.round((x / max) * 7)) : 0]).join("");
}

/** The percentage shown: of what caps it (limit, a node's allocatable), else of the request; null without either. */
export const pctOf = (a) => a?.pct_limit ?? a?.pct_allocatable ?? a?.pct_request ?? null;

const USUAL = { cpu: [80, 90], mem: [80, 90] };
let marks = USUAL;
/** `[thresholds]` of kommandd.toml. */
export const setThresholds = (t) => { marks = { ...USUAL, ...t }; };
/** [warn, bad] in %, for "cpu" or "mem". */
export const marksOf = (kind) => marks[kind] ?? USUAL.cpu;
/** "bad" from 90% of what caps it, "warn" from 80%, or what kommandd.toml says; going over a request is allowed, so no tone. */
export function toneOf(a, kind = "cpu") {
  const p = a?.pct_limit ?? a?.pct_allocatable, [warn, bad] = marksOf(kind);
  return p == null ? null : p >= bad ? "bad" : p >= warn ? "warn" : null;
}

/** A table cell: "250m 12% ▁▂▃▅▇". */
export function cellOf(kind, a) {
  if (!a) return "";
  const p = pctOf(a);
  return [fmtOf[kind](a.now), p == null ? null : `${p}%`, a.spark?.length > 1 ? spark(a.spark) : null].filter(Boolean).join(" ");
}

/** What each percentage is of, in words, one per line. */
export function sharesOf(kind, a) {
  const of = (p, what, v) => (p == null ? null : `${p}% ${what} (${fmtOf[kind](v)})`);
  const all = [of(a.pct_limit, "of the limit", a.limit), of(a.pct_request, "of the request", a.request), of(a.pct_allocatable, "of what the node can allocate", a.allocatable)].filter(Boolean);
  return all.length ? all : ["no request or limit"];
}

/** A workload's line in Applications: "CPU 12m 24% ▁▂ · mem 78Mi 15% ▅▅". */
export const usageText = (u) => (u ? `CPU ${cellOf("cpu", u.cpu)} · mem ${cellOf("mem", u.mem)}` : "");

/** At most `n` columns for a chart, each the highest of the points it stands for. `i`: 1 CPU, 2 memory. */
export function columnsOf(points, i, n = 120) {
  const l = points ?? [], step = Math.max(1, Math.ceil(l.length / n)), out = [];
  for (let k = 0; k < l.length; k += step) out.push(Math.max(...l.slice(k, k + step).map((p) => p[i])));
  return out;
}
