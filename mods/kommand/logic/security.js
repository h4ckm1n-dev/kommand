// Security, the pure parts (test/security.test.js): what a question about rights asks, and each section's
// answer as one list to draw: [{id, text, note, tone, head, lines: [{text, tone}], objects: [{kind, res, namespace, name, detail}]}].

export const SECTIONS = ["overview", "hygiene", "rights", "policies", "images"];
export const NAMES = { overview: "Overview", hygiene: "Hygiene", rights: "Access", policies: "Policies", images: "Images" };
export const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
const TONES = { high: "bad", medium: "warn", critical: "bad", low: null };

/** "get secrets", "create pods/exec", "get /metrics", "get secrets db", "account shop/api", "user alice", "group devs" → the question; {error} when it is none; null when empty. */
export function parseQuestion(text) {
  const w = String(text ?? "").trim().split(/\s+/).filter(Boolean);
  if (!w.length) return null;
  if (w[0] === "user" || w[0] === "group") {
    return w.length > 1 ? { account: { kind: w[0], name: w.slice(1).join(" ") } } : { error: `Type a name after ${w[0]}` };
  }
  if (w[0] === "account") {
    const [ns, name, more] = (w[1] ?? "").split("/");
    return w.length === 2 && ns && name && more === undefined ? { account: { ns, name } } : { error: "An account is written: account namespace/name" };
  }
  return w.length === 2 || w.length === 3 ? { verb: w[0], res: w[1], name: w[2] ?? "" } : { error: "A question is written: verb resource [name], for example \"get secrets\"" };
}

const nameOf = (o) => (o.namespace ? `${o.namespace}/${o.name}` : o.name);
const scope = (s) => (s ? `in ${s}` : "whole cluster");
const COUNTS = [["severe", "severe"], ["to fix", "to fix"], ["minor", "minor"]];

/** Apps in kommandd's order: the riskiest first. */
export const hygieneItems = (d) => (d?.apps ?? []).map((a) => ({
  id: a.id, text: a.name, tone: a.counts[0] ? "bad" : a.counts[1] ? "warn" : null,
  note: a.counts.map((n, i) => (n ? plural(n, ...COUNTS[i]) : null)).filter(Boolean).join(" · "),
  head: a.name,
  points: a.points.map((p) => ({ lines: [{ text: p.title, tone: TONES[p.risk] ?? "plain" }, { text: p.fix, tone: null }], objects: p.where })),
}));

export const policyItems = (d) => (d?.rules ?? []).map((r) => ({
  id: `${r.policy}/${r.rule}`, text: r.rule || r.policy, note: plural(r.count, "violation"), tone: TONES[r.severity] ?? "warn", head: `${r.policy} · ${r.rule}`,
  points: [{ lines: [{ text: r.message, tone: "plain" }, ...(r.count > r.objects.length ? [{ text: `${r.objects.length} objects shown of ${r.count} violations`, tone: null }] : [])], objects: r.objects }],
}));

const ruleLine = (r) => ({
  text: `${r.verbs.join(", ")}: ${r.what.join(", ")}${r.only?.length ? ` (only ${r.only.join(", ")})` : ""}${r.sensitive ? ` (${r.sensitive})` : ""}`,
  tone: r.sensitive ? "warn" : "plain",
});
const WHO = { User: "User", Group: "Group", ServiceAccount: "Account" };

/** Who can (holders), what an account may (grants), or what you may (rules). */
export function rightsItems(d) {
  if (d?.holders) {
    return d.holders.map((h, i) => ({
      id: `h${i}`, text: `${WHO[h.who.kind] ?? h.who.kind} ${nameOf(h.who)}`, note: scope(h.scope), tone: null, head: nameOf(h.who),
      points: [{ lines: [{ text: `${h.role}, given by ${h.binding}`, tone: "plain" }, { text: `Scope: ${scope(h.scope)}`, tone: "plain" }, ...(h.only?.length ? [{ text: `Only: ${h.only.join(", ")}`, tone: "plain" }] : [])], objects: [] }],
    }));
  }
  if (d?.grants) {
    return d.grants.map((g, i) => ({
      id: `g${i}`, text: g.role, note: scope(g.scope), tone: g.rules.some((r) => r.sensitive) ? "warn" : null, head: g.role,
      points: [{ lines: [{ text: `Given by ${g.binding}${g.through ? `, through ${g.through}` : ""}`, tone: null }, ...g.rules.map(ruleLine)], objects: [] }],
    }));
  }
  if (d?.rules) return [{ id: "me", text: "Your rights", note: "", tone: null, head: "Your rights", points: [{ lines: d.rules.map(ruleLine), objects: [] }] }];
  return [];
}

const STATES = { running: "running", failed: "failed", cancelled: "stopped" };
const LEVELS = ["critical", "high", "medium", "low", "unknown"];
const SEVERITY = { critical: "bad", high: "bad", medium: "warn" };
export const MAX_VULNS = 200;

/** The picked object's images, then the others scanned since kommandd started; an image's last scan speaks for it. */
export function imageItems(images, scans) {
  const last = new Map();
  for (const s of [...(scans ?? [])].sort((a, b) => a.id - b.id)) last.set(s.image, s);
  const order = [...new Set([...(images ?? []), ...[...last.values()].sort((a, b) => b.id - a.id).map((s) => s.image)])];
  return order.map((image) => {
    const s = last.get(image), r = s?.report;
    const found = r ? r.counts.map((n, i) => (n ? `${n} ${LEVELS[i]}` : null)).filter(Boolean).join(", ") : "";
    const lines = [];
    if (!s) lines.push({ text: "Not scanned yet.", tone: null });
    else if (s.state === "running") lines.push({ text: s.progress || "Starting…", tone: "plain" }, { text: "The first scan downloads the vulnerability database: a few minutes.", tone: null });
    else if (r) {
      if (!r.analysed) lines.push({ text: `${s.tool ?? "The tool"} found no package to check in this image (a lone program, or a system it does not know): this is not an image without flaws, it is an image that was not analysed.`, tone: "warn" });
      else lines.push({ text: found || "No known vulnerability in the packages found.", tone: "plain" });
      if (r.analysed && !r.system) lines.push({ text: "This image's system is not recognised: only the application's packages are checked.", tone: "warn" });
      if (r.end_of_life) lines.push({ text: "This image's system is no longer maintained: its recent flaws are no longer published, this result is incomplete.", tone: "warn" });
      if (r.fixable) lines.push({ text: `${r.fixable} fixed in a newer version of the package: update the image.`, tone: "plain" });
      lines.push(...r.vulns.slice(0, MAX_VULNS).map((v) => ({ text: `${v.id} · ${v.package} ${v.installed}${v.fixed ? ` → ${v.fixed}` : ", no fix"} · ${v.title}`, tone: SEVERITY[v.severity] ?? null })));
      // kommandd lists the first 200; the counts are of all
      const more = r.counts.reduce((a, b) => a + b, 0) - Math.min(r.vulns.length, MAX_VULNS);
      if (more > 0) lines.push({ text: `… ${more} more, not shown`, tone: "warn" });
    } else lines.push({ text: s.error ?? (s.state === "cancelled" ? "Scan stopped." : "The scan failed."), tone: s.state === "failed" ? "bad" : null });
    return {
      id: image, text: image, head: image, scan: s ?? null, points: [{ lines, objects: [] }],
      note: !s ? "to scan" : r ? (!r.analysed ? "not analysed" : r.end_of_life && !found ? "system no longer maintained" : found ? found.split(", ")[0] : "nothing found") : STATES[s.state] ?? s.state,
      tone: r ? (r.counts[0] || r.counts[1] ? "bad" : r.counts[2] || r.counts[4] || r.end_of_life || !r.analysed || !r.system ? "warn" : "ok") : s?.state === "failed" ? "bad" : null,
    };
  });
}
