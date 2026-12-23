// What the Pods table says beyond kubectl's cells, and the count of a whole list of pods (test/tables.test.js):
// how many are in trouble, near their memory limit, restarted lately, and where they run. Pure.
import { stateTone } from "../table.js";
import { exactName } from "../ops.js";
import { toneOf } from "../metrics.js";

/** A row's cell by its column's name, as text. */
export const cellAt = (columns, row, name) => String(row?.cells?.[(columns ?? []).findIndex((c) => c.name.toLowerCase() === name)] ?? "");

const DONE = /^(completed|succeeded)$/i;
/** kubectl's words for a failed pod that say nothing of the kind elsewhere (a GameServer ends in Shutdown). */
const FAILED = /^(init:)?(err|deadlineexceeded|outof|nodeaffinity|exitcode:(?!0$)|signal:|terminated|\w*shutdown|preempting)/i;
/** `ready` "1/2" with STATUS → {tone: "bad" | "warn" | "ok" | "done", ready, wanted}. Running with a container not ready is a warning, whatever STATUS says. */
export function podState(status, ready) {
  const m = /^(\d+)\/(\d+)$/.exec(ready), [n, of] = m ? [Number(m[1]), Number(m[2])] : [null, null];
  const tone = DONE.test(status) ? "done" : FAILED.test(status) ? "bad" : stateTone("status", status) ?? "warn";
  return { tone: tone === "ok" && (n === null || n < of) ? "warn" : tone, ready: n, wanted: of };
}

const UNIT = { s: 1, m: 60, h: 3600, d: 86400, y: 365 * 86400 };
/** kubectl's "4h9m" in seconds, or null. */
export function seconds(text) {
  const parts = [...String(text ?? "").matchAll(/(\d+)([smhdy])/g)];
  return parts.length ? parts.reduce((n, [, v, u]) => n + v * UNIT[u], 0) : null;
}
/** RESTARTS "7 (4h9m ago)" → {n: 7, ago: 14940}; `ago` null when the cell doesn't say. */
export function restartsOf(text) {
  const m = /^(\d+)(?: \((\S+) ago\))?/.exec(String(text));
  return { n: m ? Number(m[1]) : 0, ago: m?.[2] ? seconds(m[2]) : null };
}

export const newTally = () => ({ pods: 0, bad: 0, warn: 0, ok: 0, done: 0, statuses: new Map(), waiting: [], near: [], top: null, metrics: null, measured: 0, unmeasured: 0, unlimited: 0, restarts: [], nodes: new Map() });
const RECENT_S = 3600;
// ponytail: STATUS stands for the phase, so a pod caught in "Error" between two crashes isn't counted on its node; kommandd could send the phase
const BIGGEST = 4; // pods named on a node's card
const OVER = /^(completed|succeeded|failed|evicted|containerstatusunknown|error|oomkilled|deadlineexceeded|outof\w+|nodeaffinity|exitcode:\d+|signal:\d+|terminated|\w*shutdown|preempting|unexpectedadmissionerror)$/i;

/** Adds a page of /v1/table's pods to `t`. `now`: when it was read, the restarts' ages are as of then. */
export function addPods(t, table, now = Date.now()) {
  const { columns, rows, metrics } = table, at = (n) => columns.findIndex((c) => c.name.toLowerCase() === n);
  const [ready, status, node, restarts] = ["ready", "status", "node", "restarts"].map(at);
  t.metrics ??= metrics ?? null;
  for (const r of rows) {
    const word = String(r.cells[status] ?? ""), { tone } = podState(word, String(r.cells[ready] ?? "")), u = metrics?.items?.[r.uid], who = { name: r.name, ns: r.namespace };
    t.pods++; t[tone]++;
    if (tone === "bad") t.statuses.set(word, (t.statuses.get(word) ?? 0) + 1);
    if (tone === "warn") t.waiting.push(who);
    if (u) {
      const p = u.mem.pct_limit;
      t.measured++;
      if (p == null) t.unlimited++;
      else { if (toneOf({ pct_limit: p }, "mem")) t.near.push({ ...who, pct: p }); if (!t.top || p > t.top.pct) t.top = { ...who, pct: p }; }
    }
    else if (tone === "ok") t.unmeasured++;
    const last = restartsOf(r.cells[restarts]);
    if (last.ago !== null) t.restarts.push({ ...who, at: now - last.ago * 1000, n: last.n });
    const on = String(r.cells[node] ?? "");
    if (!on || on === "<none>") continue;
    const x = t.nodes.get(on) ?? { all: 0, pods: 0, cpu: 0, mem: 0, unsure: 0, biggest: [] };
    x.all++;
    if (!OVER.test(word)) {
      x.pods++;
      if (u?.cpu.request == null || u.mem.request == null) x.unsure++;
      x.cpu += u?.cpu.request ?? 0; x.mem += u?.mem.request ?? 0;
    }
    if (u) x.biggest = [...x.biggest, { ...who, mem: u.mem.now }].sort((a, b) => b.mem - a.mem).slice(0, BIGGEST);
    t.nodes.set(on, x);
  }
  return t;
}

/** Those restarted within the hour, the latest first. */
export const recentOf = (t, now = Date.now()) => t.restarts.filter((x) => now - x.at < RECENT_S * 1000).sort((a, b) => b.at - a.at);

const MANY = 40;
/** The filter that keeps exactly these names (in their namespace when `ns` says it), or null when they are too many to write. */
export const namesFilter = (list) => (list.length && list.length <= MANY ? `^(${[...new Set(list.map((x) => exactName(x.ns ? `${x.ns}/${x.name}` : x.name).slice(1, -1)))].join("|")})$` : null);
/** The filter that keeps the pods in failure, by their STATUS. */
export const failingFilter = (t) => (t.statuses.size ? namesFilter([...t.statuses.keys()].map((name) => ({ name }))) : null);
