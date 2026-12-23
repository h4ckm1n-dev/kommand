// What the Nodes table says beyond kubectl's cells (test/tables.test.js): a node's state with its pressures, how
// full it is in requests and in use, how the nodes compare. Pure.
import { cellAt } from "./pods.js";

const UNIT = { m: 1e-3, k: 1e3, M: 1e6, G: 1e9, T: 1e12, Ki: 1024, Mi: 1024 ** 2, Gi: 1024 ** 3, Ti: 1024 ** 4 };
/** "1776m" → 1.776, "5481Mi" → bytes; null when it isn't a quantity. */
export function quantity(s) {
  const m = /^([\d.]+)([a-zA-Z]*)$/.exec(String(s ?? "").trim()), by = m && (m[2] ? UNIT[m[2]] : 1);
  return by ? Number(m[1]) * by : null;
}

/** `kubectl describe node`, as far as the card needs it: null for what it doesn't say. */
export function factsOf(text) {
  const t = String(text ?? ""), part = (head) => new RegExp(`^${head}:\\n((?: +.*\\n)+)`, "m").exec(t)?.[1] ?? "";
  const alloc = part("Allocatable"), used = part("Allocated resources"), conds = part("Conditions");
  const own = (what) => quantity(new RegExp(`^ +${what}: +(\\S+)`, "m").exec(alloc)?.[1]);
  const asked = (what) => { const m = new RegExp(`^ +${what} +(\\S+) \\(\\d+%\\) +\\S+ \\((\\d+)%\\)`, "m").exec(used); return { request: quantity(m?.[1]), limits: m ? Number(m[2]) : null }; };
  const taints = /^Taints: +(.+(?:\n +\S.*)*)/m.exec(t)?.[1];
  const count = /^Non-terminated Pods: +\((\d+) in total\)/m.exec(t);
  return {
    taints: taints === undefined ? null : taints.split("\n").map((x) => x.trim()).filter((x) => x && x !== "<none>"),
    pressures: conds ? [...conds.matchAll(/^ +(\w+)Pressure +True/gm)].map((m) => m[1]) : null,
    pods: count ? Number(count[1]) : null, room: own("pods"),
    cpu: { ...asked("cpu"), allocatable: own("cpu") }, mem: { ...asked("memory"), allocatable: own("memory") },
  };
}

/** Node name → its pressures ("Memory", "Disk", "PID"), from the incidents; null when they or the nodes weren't read. */
export function pressuresOf(answer) {
  if (!answer || answer.complete === false || !Array.isArray(answer.incidents) || (answer.sources ?? []).some((s) => s.kind === "Node" && s.state !== "ok")) return null;
  return new Map(answer.incidents.filter((i) => i.rule === "node_pressure").map((i) => [i.subject?.name, [...String(i.raw).matchAll(/^(\w+)Pressure:/gm)].map((m) => m[1])]));
}

const PRESSURE = { Memory: "memory", Disk: "disk", PID: "PID" };
/** STATUS "Ready,SchedulingDisabled" and pressures → {tone, text: "Ready, cordoned, memory pressure"}; pressures not read (null) are said, and make no node healthy. */
export function nodeState(status, pressures) {
  const words = String(status).split(","), closed = words.includes("SchedulingDisabled"), ready = words[0] === "Ready", p = pressures ?? [], unread = ready && !pressures;
  return { tone: !ready ? "bad" : p.length || closed ? "warn" : unread ? "unknown" : "ok", ready, closed, pressed: p.length > 0,
    text: [words[0], closed && "cordoned", p.length && `${p.map((x) => PRESSURE[x] ?? x).join(", ")} pressure`, unread && "pressures unknown"].filter(Boolean).join(", ") };
}

/** A node as the card, the cells and the figures want it. `tally`: the pods' count (logic/tables/pods.js) or null, `facts`: factsOf or null. */
export function nodeOf(columns, row, usage, { tally = null, facts = null, pressures = null } = {}) {
  const mine = tally ? tally.nodes.get(row.name) ?? { pods: 0, cpu: 0, mem: 0, unsure: 0, biggest: [] } : null;
  const side = (k) => {
    const used = usage?.[k]?.now ?? null, all = usage?.[k]?.allocatable ?? facts?.[k].allocatable ?? null, exact = facts?.[k].request ?? null, request = exact ?? mine?.[k] ?? null;
    const pct = (v) => (v === null || !(all > 0) ? null : Math.round((v / all) * 100));
    return { used, request, atLeast: exact === null && request !== null && mine.unsure > 0, allocatable: all, usedPct: pct(used), requestPct: pct(request), limitsPct: facts?.[k].limits ?? null };
  };
  return { uid: row.uid, name: row.name, roles: cellAt(columns, row, "roles").replace("<none>", ""), ...nodeState(cellAt(columns, row, "status"), facts?.pressures ?? (pressures && (pressures.get(row.name) ?? []))),
    taints: facts?.taints ?? null, pods: facts?.pods ?? mine?.pods ?? null, room: facts?.room ?? null, biggest: mine?.biggest ?? null, cpu: side("cpu"), mem: side("mem") };
}

/** How many of `values` (percentages) in each tenth, the last taking all from 90%; unknown ones are left out. */
export function tenths(values) {
  const out = Array(10).fill(0);
  for (const v of values) if (v !== null) out[Math.max(0, Math.min(9, Math.floor(v / 10)))]++;
  return out;
}
export function median(values) {
  const v = values.filter((x) => x !== null).sort((a, b) => a - b);
  return v.length ? v[Math.floor((v.length - 1) / 2)] : null;
}

const WHAT = [["cpu", "requestPct", "CPU requested"], ["mem", "requestPct", "memory requested"], ["cpu", "usedPct", "CPU used"], ["mem", "usedPct", "memory used"]];
export const APART = 25;
/** What differs most between the nodes that take pods: "CPU requested: 59% on node-1, 90% on node-2"; null under APART points. A minimum isn't compared. */
export function imbalance(nodes) {
  const open = nodes.filter((n) => n.ready && !n.closed);
  const all = WHAT.map(([k, f, what]) => {
    const l = open.filter((n) => n[k][f] !== null && !(f === "requestPct" && n[k].atLeast)).sort((a, b) => a[k][f] - b[k][f]);
    return l.length > 1 && { what, low: l[0], high: l.at(-1), from: l[0][k][f], to: l.at(-1)[k][f] };
  }).filter(Boolean).sort((a, b) => b.to - b.from - (a.to - a.from));
  const x = all[0];
  return x && x.to - x.from >= APART ? `${x.what}: ${x.from}% on ${x.low.name}, ${x.to}% on ${x.high.name}` : null;
}
