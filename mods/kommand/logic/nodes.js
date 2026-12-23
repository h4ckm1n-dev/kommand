// Node upkeep, the pure parts (test/nodes.test.js): what is typed for a taint or an image, a drain's plan and
// progress in words.

import { fmtCpu, fmtMem } from "./metrics.js";

const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;

/** Whether the row's STATUS says the node takes no new pod ("Ready,SchedulingDisabled"). */
export function isCordoned(columns, row) {
  const i = (Array.isArray(columns) ? columns : []).findIndex((c) => /^status$/i.test(c.name ?? ""));
  return /SchedulingDisabled/.test(String(row?.cells?.[i] ?? ""));
}

/** kubectl's syntax: key[=value]:Effect adds, key[:Effect]- removes; else null (kommandd checks again). NoExecute is only removed. */
export function parseTaint(text) {
  const s = String(text ?? "").trim(), effect = "(NoSchedule|PreferNoSchedule|NoExecute)";
  if (evictsNow(s)) return null;
  return new RegExp(`^[\\w./-]+(=[\\w./-]*)?:${effect}-?$`).test(s) || /^[\w./-]*[\w./]-$/.test(s) ? s : null;
}
const evictsNow = (taint) => /:NoExecute$/.test(taint);
export const taintProblem = (text) => (evictsNow(String(text ?? "").trim()) ? "NoExecute would evict the pods with no plan and no PodDisruptionBudget: drain the node instead (ctrl-o)." : "Invalid value.");

/** "" → "" (kommandd's default image), a plausible image reference, else null. */
export function parseImage(text) {
  const s = String(text ?? "").trim();
  return s === "" || /^[A-Za-z0-9][\w.:/@-]{0,254}$/.test(s) ? s : null;
}

const fullName = (p) => `${p.ns}/${p.name}`;
/** The pods whose eviction must be accepted: gone for good, or that won't (or may not) start again. */
export const hardOf = (plan) => (plan?.leaving ?? []).filter((p) => p.unmanaged || p.stuck || p.unchecked);
/** "losing shop/db for good; 2 pods stopped while this node is cordoned". */
export function acceptText(plan) {
  const l = hardOf(plan), lost = l.filter((p) => p.unmanaged), n = (f) => l.filter(f).length;
  return [
    lost.length && `losing ${lost.map(fullName).join(", ")} for good`,
    n((p) => p.stuck) && `${plural(n((p) => p.stuck), "pod stopped", "pods stopped")} while this node is cordoned`,
    n((p) => p.unchecked) && `${plural(n((p) => p.unchecked), "pod not checked", "pods not checked")}`,
  ].filter(Boolean).join("; ");
}
/** The plan as kommandd wants it back: each pod's uid, with the losses it announced. */
export const acceptOf = (plan) => Object.fromEntries((plan?.leaving ?? []).map((p) => [p.uid, p.losses ?? []]));

/** The plan's lines, what deserves a look first: {name, text, tone}. */
export function planLines(plan) {
  const rank = (p) => (p.unmanaged ? 0 : p.stuck ? 1 : p.unchecked ? 2 : p.blocked ? 3 : p.empty_dirs?.length ? 4 : 5);
  return [...(plan?.leaving ?? [])].sort((a, b) => rank(a) - rank(b)).map((p) => {
    const notes = [
      p.unmanaged && "lost for good: no controller will recreate it",
      p.stuck && `won't restart elsewhere: ${p.stuck}`,
      p.unchecked && "restart elsewhere not checked",
      p.budget && `budget ${p.budget}`,
      p.empty_dirs?.length && `local data lost (${p.empty_dirs.join(", ")})`,
    ].filter(Boolean);
    return { name: fullName(p), text: notes.join(" · ") || (p.finished ? "already finished: only removed" : p.owner ? `recreated by ${p.owner}` : "finished"), tone: ["bad", "bad", "warn", "warn", "warn", null][rank(p)] };
  });
}

/** "12 pods will be evicted: 1 lost for good, 4 won't restart elsewhere, 3 lose local data". */
export function planSummary(plan) {
  const l = plan?.leaving ?? [], n = (f) => l.filter(f).length;
  if (!l.length) return "No pod to evict: the node will only be cordoned.";
  const part = (f, one, many) => (n(f) ? plural(n(f), one, many) : null);
  const parts = [
    part((p) => p.unmanaged, "lost for good", "lost for good"),
    part((p) => p.stuck, "won't restart elsewhere", "won't restart elsewhere"),
    part((p) => p.unchecked, "not checked", "not checked"),
    part((p) => p.blocked, "blocked by a budget", "blocked by a budget"),
    part((p) => p.empty_dirs?.length, "loses local data", "lose local data"),
  ].filter(Boolean);
  return plural(l.length, "pod will be evicted", "pods will be evicted") + (parts.length ? `: ${parts.join(", ")}.` : ".");
}

/** What the rest of the cluster can take, and what is cut: [{text, tone}]. What could not be read is said, never taken as fine. */
export function roomLines(plan) {
  const r = plan?.room, out = [];
  if (!r || !plan.leaving?.length) return out;
  if (r.nodes === 0) out.push({ text: "No other node is open: nothing will restart until this one is uncordoned.", tone: "bad" });
  else if (r.nodes == null || !r.free) out.push({ text: "Room on the other nodes: could not be checked.", tone: "warn" });
  else if (r.moving) {
    const short = r.asked.some((v, i) => v > r.free[i]);
    out.push({ text: `${plural(r.moving, "pod", "pods")} can move elsewhere, requesting CPU ${fmtCpu(r.asked[0])}, mem ${fmtMem(r.asked[1])}. Free on ${plural(r.on, "node that accepts them", "nodes that accept them")}: CPU ${fmtCpu(r.free[0])}, mem ${fmtMem(r.free[1])}.${short ? " Not everything will fit." : ""}`, tone: short ? "bad" : null });
  }
  if (r.cut == null) out.push({ text: "Outages: could not be checked.", tone: "warn" });
  else if (r.cut) out.push({ text: `${plural(r.cut, "workload cut off", "workloads cut off")}, with no ready pod elsewhere, ${r.single} of them with a single replica.`, tone: "warn" });
  if (plan.unread?.length) out.push({ text: `Could not read: ${plan.unread.join(", ")}. The plan is incomplete.`, tone: "warn" });
  return out;
}

/** "2 pods stay (DaemonSet or static)", or "". */
export const stayText = (plan) => (plan?.staying?.length ? `${plural(plan.staying.length, "pod stays", "pods stay")} (DaemonSet or static).` : "");

const STEPS = { waiting: ["waiting", null], blocked: ["blocked", "warn"], stopping: ["stopping", null], gone: ["gone", "ok"], kept: ["left in place", "bad"] };
/** A drain's pods, what holds it first. */
export function progressLines(d) {
  const order = ["kept", "blocked", "stopping", "waiting", "gone"];
  return [...(d?.pods ?? [])].sort((a, b) => order.indexOf(a.step) - order.indexOf(b.step))
    .map((p) => ({ name: fullName(p), text: [STEPS[p.step]?.[0] ?? p.step, p.note].filter(Boolean).join(": "), tone: STEPS[p.step]?.[1] ?? null }));
}

/** "3/10 pods gone, 2 blocked". */
export function progressText(d) {
  const l = d?.pods ?? [], n = (s) => l.filter((p) => p.step === s).length;
  if (!l.length) return d?.state === "running" ? "cordoning the node…" : "";
  return `${n("gone")}/${l.length} ${l.length === 1 ? "pod" : "pods"} gone${n("blocked") ? `, ${n("blocked")} blocked` : ""}`;
}

/** The lines under the nodes' table: drains, and debug pods left behind. */
export function activityLines(a) {
  const drains = (a?.drains ?? []).map((d) => ({ id: `drain-${d.id}`, drain: d, tone: d.state === "done" ? "ok" : d.state === "running" ? "warn" : "bad",
    text: `Drain of ${d.node}: ${[progressText(d), d.message].filter(Boolean).join(" · ")}` }));
  const pods = (a?.debug_pods ?? []).map((p) => ({ id: `debug-${fullName(p)}`, pod: p, tone: "warn",
    text: `Debug pod on ${p.node}: ${fullName(p)} (${p.phase === "Running" ? "open, or left behind by a terminal closed abruptly: delete it if it is no longer used" : "to delete"})` }));
  return [...drains, ...pods];
}

/** The drain's options: "grace=30 timeout=60" → {grace (seconds each pod gets to stop), timeout (minutes before giving up)}, or {error}. */
export function parseDrain(text) {
  const out = {};
  for (const w of String(text ?? "").trim().split(/\s+/).filter(Boolean)) {
    const m = /^(grace|timeout)=(\d{1,5})$/.exec(w), n = Number(m?.[2]);
    if (!m || (m[1] === "grace" ? n > 86400 : n < 1 || n > 1440)) return { error: "Type grace=30 (seconds, 0 to 86400) and timeout=60 (minutes, 1 to 1440)" };
    out[m[1]] = n;
  }
  return out;
}
export const drainText = ({ grace, timeout }) => `Each pod gets ${grace == null ? "its own time" : `${grace} s`} to stop; it gives up after ${timeout == null ? "an hour" : `${timeout} min`}.`;
