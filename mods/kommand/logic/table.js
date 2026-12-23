// The Resources table without the UI: which columns fit, how a cell reads, paging, sorting, the
// selected row and the /v1/table query. Pure: no host, no fetch (test/table.test.js).

/** The width a column asks for, in px: Name wide, ages and numbers narrow, text in between. */
export function colWidth(c) {
  if (c.w) return c.w; // set by the kind's look (views/tables)
  if (isName(c)) return 200;
  if (isUsage(c)) return 124; // "1250m 100% ▁▂▃▅▇"
  if (c.type === "date" || /^age$/i.test(c.name)) return 64;
  if (c.type === "integer" || c.type === "number" || c.type === "boolean") return 80;
  return 120;
}
/** kommandd's own columns: CPU and memory, drawn from `metrics.items`. */
export const isUsage = (c) => c?.type === "cpu" || c?.type === "mem";
const isName = (c) => /^name$/i.test(c?.name ?? "");

/**
 * The columns to draw in `widthPx`, each with `index` (its cell in a row). Priority 0 first, then the
 * priority > 0 ones (kubectl's `-o wide`) when `wide`, each group in the order given (a look's columns bring their `index`). Columns that don't
 * fit are dropped from the end; Name always stays, however narrow. `skip`: that many left out after the name, to reach
 * the others (`→`); columnsLeft says how many are still out at the end.
 */
export function columnsToShow(columns, widthPx, wide, skip = 0) {
  const list = (Array.isArray(columns) ? columns : []).map((c, index) => ({ index, ...c }))
    .filter((c) => wide || !(c.priority > 0))
    .sort((a, b) => Number(a.priority > 0) - Number(b.priority > 0));
  const name = list.find(isName) ?? list[0], passed = new Set(list.filter((c) => c !== name).slice(0, skip));
  let used = name ? colWidth(name) : 0;
  return list.filter((c) => {
    if (passed.has(c)) return false;
    if (c === name) return true;
    if (used + colWidth(c) > widthPx) return false;
    used += colWidth(c);
    return true;
  });
}

/** How many of them have no room after `skip`, `shown` being drawn. */
export const columnsLeft = (columns, wide, skip, shown) => Math.max(0, (Array.isArray(columns) ? columns : []).filter((c) => wide || !(c.priority > 0)).length - skip - shown.length);

/** An age the way kubectl writes it: 30s, 5m, 2h, 3d, 2y. */
export function age(seconds) {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  if (s < 365 * 86400) return `${Math.floor(s / 86400)}d`;
  return `${Math.floor(s / (365 * 86400))}y`;
}

/** A cell as text. `date` cells (RFC 3339, CRD printer columns) read as an age against `now` (ms). */
export function fmtCell(type, value, now = Date.now()) {
  if (value === null || value === undefined) return "";
  if (type === "date" && typeof value === "string") {
    const t = Date.parse(value);
    return Number.isNaN(t) ? value : age((now - t) / 1000);
  }
  if (typeof value === "boolean") return value ? "yes" : "no";
  if (typeof value === "object") return JSON.stringify(value);
  return String(value);
}

/** `[` (dir -1) or `]` (dir 1): the offset of the page before or after, kept when there is none. */
export function nextPage({ offset = 0, limit = 200, total = 0 }, dir) {
  if (dir > 0) return { offset: offset + limit < total ? offset + limit : offset };
  return { offset: Math.max(0, offset - limit) };
}

/** shift-<letter>: the first shown column whose name starts with it (not the synthetic Namespace). */
export function sortColumn(columns, letter) {
  const l = String(letter ?? "").toLowerCase();
  return (columns ?? []).find((c) => c.index >= 0 && c.name.toLowerCase().startsWith(l)) ?? null;
}

/** Sorting by `name`: ascending first (`desc`: the biggest first), the same column again flips it; back to the first page. */
export function sortBy(state, name, desc = false) {
  return { sort: name, desc: state.sort === name ? !state.desc : desc, offset: 0 };
}

/**
 * What the filter field asks for. `-l <selector>` (kubectl's flag: `-l app=web,tier!=db`) is a label
 * selector, sent as `labels`; anything else is the regex filter. A leading `/` is the filter key typed
 * into the field (vim's search), not part of the pattern: it goes. kommandd itself reads `!x` (the rows without x) and `-f x` (its
 * letters in that order in the name).
 */
export function parseFilter(text) {
  const t = String(text ?? "").replace(/^\/+/, "").trim();
  const l = /^-l(?:\s+|$)(.*)$/s.exec(t);
  if (l) return { filter: "", labels: l[1].trim() };
  return { filter: t, labels: "" };
}

/** Every kind that runs pods, in one table: kommandd's own, not one of Kubernetes. */
export const WORKLOADS = { id: "kommand/workloads", kind: "Workload", namespaced: true };
const OF_KIND = { Deployment: "apps/v1/deployments", StatefulSet: "apps/v1/statefulsets", DaemonSet: "apps/v1/daemonsets", CronJob: "batch/v1/cronjobs", Job: "batch/v1/jobs" };
/** The resource a row belongs to: the table's, but in the table of every workload, where its first cell says. */
export const resOf = (res, row) => (res.id === WORKLOADS.id && row ? { id: OF_KIND[row.cells?.[0]] ?? res.id, kind: row.cells?.[0], namespaced: true } : res);

/** The query string for /v1/table. `ns` only for a namespaced resource; `since`/`wait` for a long poll. */
export function tableQuery({ ctx, res, ns, filter, faults, sort, desc, offset = 0, limit = 200, since, wait }) {
  const q = new URLSearchParams({ ctx: ctx ?? "", res: res?.id ?? "" });
  if (res?.namespaced && ns) q.set("ns", ns);
  const f = parseFilter(filter);
  if (f.labels) q.set("labels", f.labels);
  if (f.filter) q.set("filter", f.filter);
  if (faults) q.set("faults", "true");
  if (sort) q.set("sort", sort);
  if (sort && desc) q.set("desc", "true");
  q.set("offset", String(offset));
  q.set("limit", String(limit));
  if (since !== null && since !== undefined) { q.set("since", String(since)); q.set("wait", String(wait ?? 20)); }
  return q.toString();
}

/**
 * The selected row's index, or -1 for none. A row picked (`uid`) is followed by its uid; once it is gone
 * nothing is selected: never its neighbour, which the next ctrl-d would otherwise act on. With no row
 * picked yet, `at` (kept in range) is the implicit selection; `at` < 0 is none.
 */
export function selectedIndex(rows, uid, at) {
  if (uid) return rows.findIndex((r) => r.uid === uid);
  if (at < 0 || !rows.length) return -1;
  return Math.min(at, rows.length - 1);
}

/**
 * The state a Status / Phase cell shows: "ok" (green), "warn" (yellow), "bad" (red) or null. Red, yellow
 * and green are for state only (the look's rule), so no other column gets a tone.
 */
export function stateTone(column, text) {
  if (!/^(status|phase|state)$/i.test(column ?? "") || !text) return null;
  const s = String(text);
  if (/error|fail|backoff|crash|evicted|oomkilled|notready|lost|unknown|invalid|denied/i.test(s)) return "bad";
  if (/^(running|active|bound|ready|succeeded|completed|available|true|healthy)$/i.test(s)) return "ok";
  return "warn"; // Pending, Terminating, ContainerCreating, Init:0/1…
}

/** A table as CSV: what a spreadsheet could take for a formula is kept as text. */
export function csvOf(columns, rows) {
  const cols = columns.map((c, i) => [c, i]).filter(([c]) => !isUsage(c));
  const say = (v) => { const s = String(v ?? "").replace(/^(?=[=+\-@\t])/, "'"); return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s; };
  const line = (l) => l.map(say).join(",");
  return `${[line(["Namespace", ...cols.map(([c]) => c.name)]), ...rows.map((r) => line([r.namespace, ...cols.map(([, i]) => r.cells[i])]))].join("\n")}\n`;
}
