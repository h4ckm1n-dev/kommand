// The day-to-day changes, the pure parts (test/ops.test.js): the replicas a row wants, what is typed for a
// scale or a port-forward, the Events filter of an object, the lines of a diff.
import { visible } from "./text.js";

export const MAX_REPLICAS = 1000; // kommandd's own bound

/** The replicas a table row asks for: READY "1/3" → 3 (Deployment, StatefulSet), DESIRED (ReplicaSet), else null. */
export function replicasOf(columns, row) {
  const at = (name) => row?.cells?.[(Array.isArray(columns) ? columns : []).findIndex((c) => c.name?.toLowerCase() === name)];
  const m = /^\d+\/(\d+)$/.exec(String(at("ready") ?? ""));
  if (m) return Number(m[1]);
  const d = at("desired");
  return /^\d+$/.test(String(d ?? "")) ? Number(d) : null;
}

/** "3" → 3; anything but a whole number from 0 to MAX_REPLICAS → null. */
export function parseReplicas(text) {
  const s = String(text ?? "").trim();
  return /^\d{1,4}$/.test(s) && Number(s) <= MAX_REPLICAS ? Number(s) : null;
}

/** "" → {} (kommandd picks both), "8080" → {remote}, "9000:8080" → {local, remote} as kubectl, "0.0.0.0:9000:8080" → {address} too; else null. */
export function parsePorts(text) {
  const s = String(text ?? "").trim();
  if (!s) return {};
  const at = /^((?:\d{1,3}\.){3}\d{1,3}):(?=\d{1,5}:)/.exec(s), m = /^(?:(\d{1,5}):)?(\d{1,5})$/.exec(at ? s.slice(at[0].length) : s);
  if (!m || at?.[1].split(".").some((n) => n > 255)) return null;
  const ports = [m[1], m[2]].filter((p) => p !== undefined).map(Number);
  if (ports.some((p) => p < 1 || p > 65535)) return null;
  return m[1] === undefined ? { remote: ports[0] } : { ...(at && { address: at[1] }), local: ports[0], remote: ports[1] };
}

const escape = (s) => String(s).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
export const exactName = (name) => `^${escape(name)}$`;

/** The Resources filter for the rows an object leads to (`only`, from kommandd's /v1/relations). */
export function filterOf(only) {
  if (only?.labels) return `-l ${only.labels}`;
  if (only?.name) return exactName(only.name); // a row's name, or a cell of its own: a pod's node
  // ponytail: by the names Kubernetes and `run` give, so jobs made since show too; a very long name, cut in a manual job's, misses that one
  if (only?.cron) return `^${escape(only.cron)}-([0-9]+|manual-[a-z0-9]+)$`;
  return "";
}

/**
 * The Resources filter that keeps an object's events (their OBJECT cell, "pod/web-1"); a workload's also
 * keep those of the ReplicaSets and pods it makes, by the names Kubernetes gives them for that kind.
 * ponytail: by name, so a Deployment `web` still catches a pod of a ReplicaSet named by hand like a hash;
 * filter by involvedObject.uid in kommandd if that ever matters.
 */
export function eventsFilter(kind, name, workload = false) {
  const n = escape(name), id = "[bcdfghjklmnpqrstvwxz2456789]", all = [`${escape(kind)}/${n}`];
  if (workload && kind === "Deployment") all.push(`replicaset/${n}-${id}{6,10}`, `pod/${n}-${id}{6,10}-${id}{5}`);
  else if (workload && kind === "StatefulSet") all.push(`pod/${n}-[0-9]+`);
  else if (workload) all.push(`pod/${n}-${id}{5}`);
  return `^(${all.join("|")})$`;
}

/**
 * A unified diff's lines as {text, tone: "add" | "del" | "at" | "head" | null}, without its two header lines.
 * "=== Kind name" starts another object, in a diff over several (Helm, Argo CD).
 */
export function diffLines(diff) {
  return String(diff ?? "").replace(/\n$/, "").split("\n")
    .filter((l, i) => !(i < 2 && /^(---|\+\+\+) /.test(l)))
    .map((text) => (text.startsWith("=== ") ? { text: visible(text.slice(4), true), tone: "head" } : { text: visible(text, true), tone: text.startsWith("+") ? "add" : text.startsWith("-") ? "del" : text.startsWith("@@") ? "at" : null }));
}
