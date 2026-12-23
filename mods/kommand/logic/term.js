// The terminal window (views/term.js), what needs no screen: what a terminal's title says, where a local shell's kubectl
// points, and the switcher's rows. Tested in test/term.test.js.
import { matching } from "./match.js";

/** What the title says to the holder of `key`: {inside: the shell}, or {code, enters} once it has ended (the exit code, how many ↵ since); null for any other title. */
export function saidBy(title, key) {
  const [k, a, b, more] = String(title ?? "").split(" ");
  if (!key || k !== key || more !== undefined) return null;
  if (a === "in" && /^\w+$/.test(b ?? "")) return { inside: b };
  return /^\d+$/.test(a ?? "") && /^\d+$/.test(b ?? "") ? { code: Number(a), enters: Number(b) } : null;
}

const bare = (s) => s?.trim().replace(/^(['"])(.*)\1$/, "$2") ?? null;
/** The context and namespace of a terminal's own kubeconfig (kommandd's, or as kubectl writes it again). */
export function aimOf(text) {
  const ctx = bare(/^current-context:(.*)$/m.exec(text ?? "")?.[1]);
  if (!ctx) return null;
  const mine = text.split(/^- /m).slice(1).find((b) => bare(/^(?: {2})?name:(.*)$/m.exec(b)?.[1]) === ctx);
  return { ctx, ns: bare(/^ +namespace:(.*)$/m.exec(mine ?? "")?.[1]) || null };
}

/** A session's name on its tab. */
export const nameOf = (s) => (s.kind === "local" ? "This Mac" : s.containers?.length > 1 ? `${s.name}/${s.container}` : s.name);

const OVER = new Set(["Completed", "Succeeded"]); // no shell there
const FINE = new Set(["Running", ...OVER]);
export const HOLDS_PODS = new Set(["Pod", "Deployment", "StatefulSet", "DaemonSet"]);

/** The pods of a table's answer as rows. `ill`: "ns/name" of the pods Triage names. */
export function podRows(data, ill, ctx) {
  const at = (data?.columns ?? []).findIndex((c) => c.name === "Status");
  return (data?.rows ?? []).map((r) => {
    const status = at < 0 ? "" : String(r.cells?.[at] ?? "");
    return { id: `pod:${r.namespace}/${r.name}`, label: r.name, hint: [r.namespace, status !== "Running" && status].filter(Boolean).join(" · "), words: `${r.name} ${r.namespace}`.toLowerCase(), icon: "pod",
      status, bad: ill.has(`${r.namespace}/${r.name}`) || Boolean(status && !FINE.has(status)), term: { do: "shell", target: { ctx, res: "v1/pods", kind: "Pod", ns: r.namespace, name: r.name } } };
  }).filter((r) => !OVER.has(r.status));
}

const troubled = (pods) => [["ill", "With problems", pods.filter((p) => p.bad)], ["pods", "Pods", pods.filter((p) => !p.bad)]];
const named = (groups, filter) => groups.map(([id, title, rows]) => { const m = matching(rows, filter); return { id, title, n: m.length, rows: m }; }).filter((g) => g.rows.length);
const selected = (h) => ({ id: "here", label: h.name, hint: `${h.kind} selected · ${h.ns}`, icon: "pod", words: `${h.name} ${h.ns}`.toLowerCase(), term: { do: "shell", target: { ctx: h.ctx, res: h.res, kind: h.kind, ns: h.ns, name: h.name } } });

/** The switcher: [{id, title, n, rows}]. `open`: sessions, `shown`: the one on screen, `here`: the page's selection, `pods`: podRows. */
export function groupsOf({ open, shown, here, pods }, filter) {
  const now = open.find((s) => s.terminal === shown);
  return named([
    ["open", "Open", open.map((s) => ({ id: `open:${s.terminal}`, label: nameOf(s), hint: s.kind === "local" ? "" : `${s.ns} · ${s.ctx}`, icon: s.kind === "local" ? "terminal" : "pod", current: s.terminal === shown, words: `${nameOf(s)} ${s.ns ?? ""} ${s.ctx ?? ""}`.toLowerCase(), term: { do: "show", terminal: s.terminal } }))],
    ["new", "New", [{ id: "local", label: "This Mac", hint: "your own shell", icon: "terminal", words: "this mac local shell", term: { do: "local" } },
      ...(here && HOLDS_PODS.has(here.kind) ? [selected(here)] : []),
      ...(now?.containers ?? []).filter((c) => c !== now.container).map((c) => ({ id: `in:${c}`, label: `${now.name}/${c}`, hint: "another container of this pod", icon: "pod", words: `${now.name} ${c}`.toLowerCase(), term: { do: "container", terminal: now.terminal, container: c } }))]],
    ...troubled(pods),
  ], filter);
}

/** The row ↵ takes before any arrow: another terminal than the one on screen; once something is typed, the best one. */
export const firstIn = (rows, filter) => Math.max(0, filter.trim() ? 0 : rows.findIndex((r) => !r.current));

/**
 * What to offer once a shell in a pod has ended by itself, with that exit code. `is`: /v1/shell/target of the same name ({ok, status, data, message}); `next`:
 * that of its maker, asked when the pod is gone. → {text, act: "enter" | "debug" | null, label, to, wait: ask again in a moment}.
 */
export function offerOf(s, code, is, next = null) {
  const same = is.ok && is.data.uid === s.uid && !is.data.ending;
  const none = same && !s.inside && (code === 126 || code === 127); // the image has no shell, or refuses to run it
  if (same && !none) return { text: s.inside ? "The connection was lost." : "The shell could not be opened: the reason is below.", act: "enter", label: s.inside ? "Reconnect" : "Try again", to: { ...is.data, container: is.data.containers.includes(s.container) ? s.container : is.data.container } };
  if (none) return { text: `There is no shell in ${nameOf(s)}.`, act: "debug", label: "Debug container…" };
  if (is.ok && !is.data.ending) return { text: `${s.name} was replaced by a new one.`, act: "enter", label: "Reconnect", to: is.data };
  if (!is.ok && is.status !== 404) return { text: is.message ?? "The pod can't be read.", act: null, wait: true };
  if (!s.owner) return { text: `${s.name} is gone, and nothing makes it again.`, act: null };
  if (next?.ok) return { text: `${s.name} is gone.`, act: "enter", label: `Go to ${next.data.pod}`, to: next.data };
  return { text: `${s.name} is gone. Waiting for the next pod of ${s.owner.kind} ${s.owner.name}…`, act: null, wait: true };
}

/** The web addresses in a terminal's text, each once, the last first. ponytail: one cut over two lines is cut here too. */
export const urlsIn = (text) => [...new Set((text.match(/https?:\/\/[^\s<>"'`│]+/g) ?? []).map((u) => u.replace(/[.,;:!?)\]}]+$/, "")).reverse())];
