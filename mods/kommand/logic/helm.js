// Helm, the pure parts (test/security.test.js): a release's state in words, which revision a rollback goes to,
// what each key does.

const STATUS = {
  deployed: ["live", "ok"], failed: ["failed", "bad"], superseded: ["superseded", null], uninstalled: ["uninstalled", null],
  "pending-install": ["installing", "warn"], "pending-upgrade": ["upgrading", "warn"], "pending-rollback": ["rolling back", "warn"], uninstalling: ["uninstalling", "warn"],
};
/** {text, tone: "ok" | "warn" | "bad" | null} of a release's or a revision's status. */
export const statusOf = (s) => ({ text: STATUS[s]?.[0] ?? s ?? "?", tone: STATUS[s]?.[1] ?? null });

/** "ingress-nginx-4.11.3" → {name: "ingress-nginx", version: "4.11.3"}. */
export function chartOf(text) {
  const m = /^(.+?)-(v?\d+\.\d+.*)$/.exec(String(text ?? ""));
  return m ? { name: m[1], version: m[2] } : { name: String(text ?? ""), version: "" };
}

export const releaseId = (r) => `${r.namespace}/${r.name}`;
/** Those that need a look first, then by namespace and name. */
export function sortReleases(list) {
  const rank = (r) => ["bad", "warn"].indexOf(statusOf(r.status).tone) >>> 0; // -1 → last
  return [...(Array.isArray(list) ? list : [])].sort((a, b) => rank(a) - rank(b) || releaseId(a).localeCompare(releaseId(b)));
}
/** helm gives them oldest first. */
export const newestFirst = (revs) => [...(Array.isArray(revs) ? revs : [])].sort((a, b) => b.revision - a.revision);

/** Whether it was in service one day. A failed one can end up "superseded" too: only its description still tells. */
const served = (r) => r.status === "deployed" || (r.status === "superseded" && !/ failed: |^Preparing |underway/.test(r.description ?? ""));
/** The last revision before the current one that was in service: a failed one is no place to go back to. */
export const previousGood = (revs) => newestFirst(revs).slice(1).find(served) ?? null;

const KEYS = {
  enter: { cmd: "manifest", label: "manifest" },
  y: { cmd: "manifest", label: "manifest" },
  "ctrl-v": { cmd: "values", label: "values" },
  "=": { cmd: "diff", label: "diff" },
  e: { cmd: "upgrade", label: "upgrade", write: true },
  u: { cmd: "rollback", label: "roll back", write: true },
  "ctrl-d": { cmd: "uninstall", label: "uninstall", write: true },
};
/** Every action on a release, for the sentences of ⌘K. */
export const HELM_ACTIONS = Object.entries(KEYS).map(([key, a]) => ({ key, ...a }));
export const HELM_HINTS = [["enter", "↵"], ["ctrl-v", "ctrl-v"], ["=", "="], ["e", "e"], ["u", "u"], ["ctrl-d", "ctrl-d"]].map(([key, glyph]) => ({ key, glyph, label: KEYS[key].label }));

/**
 * What `key` does on release `rel`, or on its revision `rev` when the history has the keys. `revs`: its history, null
 * while it loads. Answers {cmd, revision?, to?} | {disabled: why} | null.
 */
export function helmAction(key, { rel, rev = null, revs = null, readOnly = false, ctx = null }) {
  const a = KEYS[key];
  if (!a) return null;
  if (!rel) return { disabled: "No release selected" };
  if (a.write && readOnly) return { disabled: `Read-only on ${ctx ?? "this cluster"}` };
  const current = Number(rel.revision);
  if (a.cmd === "manifest" || a.cmd === "values") return { cmd: a.cmd, revision: rev?.revision ?? current };
  if (a.cmd === "upgrade" || a.cmd === "uninstall") return { cmd: a.cmd };
  if (rev && rev.revision === current) return { disabled: "This is the current revision" };
  if (!rev && !revs) return { disabled: "Still reading the history" };
  const from = rev ?? previousGood(revs);
  if (!from) return { disabled: "No previous working revision" };
  if (a.cmd === "rollback") return { cmd: a.cmd, revision: from.revision, ...(!served(from) && { failed: true }) };
  // a current revision that failed is not what runs: compared with the last in service, unless that is the one asked about
  const inService = rel.status === "deployed" ? current : previousGood(revs)?.revision ?? current;
  return { cmd: a.cmd, revision: from.revision, to: inService === from.revision ? current : inService };
}
