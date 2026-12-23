// The actions of ⌘K's command language that no key has: what each is called, what it applies to, what is typed after it, and
// what is wrong with that. Pure (test/acts.test.js); views/acts.js opens the dialog, view or terminal of one. kommandd
// checks everything again: `why` only says it sooner.
//
// An act: {verb, aliases, label, on, kinds, args, write, why(target, args), kubectl(target, args)}.
// - `on`: "object" (the target is one, of `kinds`; null: any kind) or "cluster" (no object: `create`, `top`). A namespace is an
//   object: {res: "v1/namespaces", kind: "Namespace", ns: "", name}.
// - `args`: [{name, hint, required, values?, rest?}]; the last one takes all that is left (`rest`: it may be several words).
// - `why`, `kubectl` and openAct take what was typed by name, as logic/language.js gives it: {values: "api LOG=debug"}. Quotes keep words
//   together (LOG="a b"), nothing else is expanded.
// - target: {ctx, res, kind, ns, name, uid?, readOnly, prod, strict}; on "cluster", only {ctx, readOnly, prod, strict}.
// Not here, since they exist elsewhere: `why` and `events` (language.js, keys.js), a node's shell (debug), undoing the last rollout (undo).

const WORKLOADS = ["Deployment", "StatefulSet", "DaemonSet"];
const TEMPLATED = [...WORKLOADS, "CronJob"];
/** Kubernetes' own kinds, by API group: a CRD may use the same name (a Knative Service). */
const GROUP = { Deployment: "apps", StatefulSet: "apps", DaemonSet: "apps", CronJob: "batch", Job: "batch", HorizontalPodAutoscaler: "autoscaling", CertificateSigningRequest: "certificates.k8s.io", Ingress: "networking.k8s.io" };

/** `a "b c" d='e f'` → ["a", "b c", "d=e f"]; null when a quote isn't closed. Nothing is expanded: no $, no \. */
export function split(text) {
  const out = [];
  let word = null, quote = null;
  for (const c of String(text ?? "")) {
    if (quote) { if (c === quote) quote = null; else word += c; }
    else if (c === '"' || c === "'") { quote = c; word ??= ""; }
    else if (/\s/.test(c)) { if (word !== null) out.push(word); word = null; }
    else word = (word ?? "") + c;
  }
  if (word !== null) out.push(word);
  return quote ? null : out;
}
const fail = (error) => ({ error });

// ---- what is typed, read ------------------------------------------------------------------------
// Each answers what kommandd is sent, or {error}: a plain sentence.

const IMAGE = /^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,254}$/;
const LABEL = /^[a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?$/;

/** "nginx:1.28", "api=nginx:1.28" → {container?, image}. */
export function parseImageArg(args) {
  const w = args, m = /^(?:([^=]*)=)?(.*)$/s.exec(w[0] ?? "");
  if (w.length !== 1) return fail("Type the image: [container=]image:tag");
  if (m[1] !== undefined && !LABEL.test(m[1])) return fail(`Not a container's name: "${m[1]}"`);
  if (!IMAGE.test(m[2])) return fail("Not an image: type it as name:tag");
  return { ...(m[1] && { container: m[1] }), image: m[2] };
}

/** ["api", "A=1", "B-"] → {container?, set: {A: "1"}, unset: ["B"]}: a word without a sign names the container, when `named`. */
export function parsePairs(args, { usage, named = false } = {}) {
  const set = {}, unset = [];
  let container = null;
  for (const a of args) {
    const at = a.indexOf("=");
    if (at > 0) set[a.slice(0, at)] = a.slice(at + 1);
    else if (at < 0 && a.length > 1 && a.endsWith("-")) unset.push(a.slice(0, -1));
    else if (named && !container && LABEL.test(a)) container = a;
    else return fail(usage);
  }
  const twice = unset.find((k) => Object.hasOwn(set, k));
  if (twice) return fail(`${twice} is both set and removed`);
  if (!Object.keys(set).length && !unset.length) return fail(usage);
  return { ...(container && { container }), set, unset };
}

// as kommandd (secrets.rs, looks_secret): a guess, on the safe side
const SECRET = /pass|pwd|token|secret|credential|private|api_?key|(^|[_.-])key$/i, LOGIN = /:\/\/[^/\s:@]*:[^/\s@]+@/;
export function parseEnv(args) {
  const p = parsePairs(args, { named: true, usage: "Type KEY=value, or KEY- to remove it; before it, the container if there are several" });
  if (p.error) return p;
  const bad = [...Object.keys(p.set), ...p.unset].find((k) => !/^[-._a-zA-Z][-._a-zA-Z0-9]*$/.test(k));
  if (bad) return fail(`Not a variable's name: "${bad}"`);
  const secret = Object.entries(p.set).find(([k, v]) => { const s = v.replace(/\$\([\w.-]+\)/g, ""); return s && (SECRET.test(k) || LOGIN.test(s)); });
  if (secret) return fail(`${secret[0]} looks like a secret: it would be readable by all. Put it in a Secret, sealed (ctrl-k)`);
  return p;
}

const QUANTITY = /^\d+(\.\d+)?(m|k|Ki|[MGTPE]i?)?$/;
export function parseResources(args, which) {
  const usage = "Type cpu=500m memory=256Mi, or cpu- to remove it; before it, the container if there are several";
  const p = parsePairs(args, { named: true, usage });
  if (p.error) return p;
  if ([...Object.keys(p.set), ...p.unset].some((k) => k !== "cpu" && k !== "memory")) return fail(usage);
  const bad = Object.entries(p.set).find(([, v]) => !QUANTITY.test(v));
  if (bad) return fail(`Not a quantity: ${bad[0]}=${bad[1]}`);
  if (/m$/.test(p.set.memory ?? "")) return fail(`memory=${p.set.memory} is in thousandths of a byte: Mi for mebibytes`);
  return { which, ...p };
}

export function parseHpa(args) {
  const usage = "Type min=2, max=10, or both", p = parsePairs(args, { usage });
  if (p.error || p.unset.length || Object.keys(p.set).some((k) => k !== "min" && k !== "max")) return fail(usage);
  const out = {};
  for (const [k, v] of Object.entries(p.set)) {
    if (!/^\d{1,4}$/.test(v) || Number(v) < 1 || Number(v) > 1000) return fail(`${k}: a whole number from 1 to 1000`);
    out[k] = Number(v);
  }
  return out.min > out.max ? fail(`min (${out.min}) is above max (${out.max})`) : out;
}

export function parseSize(args) {
  const w = args;
  return w.length === 1 && /^\d+(\.\d+)?(Ki|[MGTPE]i?|k)$/.test(w[0]) && parseFloat(w[0]) > 0 ? { size: w[0] } : fail("Type the new size with its unit: 20Gi");
}

/** Nothing (the revision before), or the revision to go back to. */
export function parseRevision(args) {
  const w = args;
  if (!w.length) return { revision: null };
  return w.length === 1 && /^[1-9]\d{0,8}$/.test(w[0]) ? { revision: Number(w[0]) } : fail("Type a revision's number (h shows the history), or nothing for the one before");
}

/** ["-c", "app", "--", "ls", "-l"] → {container?, command: ["ls", "-l"]}; the `--` can be left out. */
export function parseExec(args) {
  let w = args;
  const usage = "Type the command after --: exec web-1 -- ls -l /data";
  let container = null;
  if (w[0] === "-c") { container = w[1] ?? ""; w = w.slice(2); }
  if (w[0] === "--") w = w.slice(1);
  else if (w[0]?.startsWith("-")) return fail(usage);
  if (container !== null && !LABEL.test(container)) return fail("-c: type the container's name");
  if (!w.length || !w[0]) return fail(usage);
  return { ...(container && { container }), command: w };
}

/** download /in/the/pod [here] · upload here /in/the/pod, each with -c container before if there are several. */
export function parseCopy(args, way) {
  let w = args;
  let container = null;
  if (w[0] === "-c") { container = w[1] ?? ""; w = w.slice(2); }
  if (container !== null && !LABEL.test(container)) return fail("-c: type the container's name");
  const down = way === "download", [remote, local] = down ? w : [w[1], w[0]];
  if (w.length > 2 || !remote || (!down && !local)) return fail(down ? "Type the file's path in the pod, then where to put it (Downloads if nothing)" : "Type the file on this Mac, then its path in the pod");
  if (!remote.startsWith("/")) return fail("The path in the pod starts with /");
  if (local && !/^(\/|~\/)/.test(local)) return fail("The path on this Mac starts with / or ~/");
  if (w.some((p) => p.includes(":"))) return fail("A path with a : can't be copied: kubectl would take it for a pod's");
  return { ...(container && { container }), remote, ...(local && { local }) };
}

// ---- the kubectl that does the same --------------------------------------------------------------
const quote = (s) => (/^[\w@%+=:,./-]+$/.test(s) ? s : `'${String(s).replace(/'/g, "'\\''")}'`);
const line = (...w) => w.flat().filter((x) => x !== null && x !== undefined && x !== false).map(quote).join(" ");
const kubectl = (t, ...w) => line("kubectl", "--context", t.ctx, t.ns ? ["-n", t.ns] : [], ...w);
/** "apps/v1/deployments" → "deployments.apps/web". */
function ref(t) {
  const p = (t.res ?? "").split("/");
  return `${p.length > 2 ? `${p.at(-1)}.${p[0]}` : p.at(-1)}/${t.name}`;
}
const patch = (t, body) => kubectl(t, "patch", ref(t), "--type=merge", "-p", JSON.stringify(body));
const pairs = (p) => [...Object.entries(p.set).map(([k, v]) => `${k}=${v}`), ...p.unset.map((k) => `${k}-`)];
const container = (p) => (p.container ? ["-c", p.container] : []);

// ---- the table ----------------------------------------------------------------------------------
const none = (args) => (args.length ? fail("Nothing to type after the name") : {});

/** `read(words)`: what is typed, or {error}; `same(target, read)`: its kubectl. */
function act({ verb, aliases = [], label, on = "object", kinds = null, args = [], write = true, read = none, same = () => null }) {
  const parse = (typed) => {
    const w = split(args.map((a) => typed?.[a.name]).filter((v) => v !== null && v !== undefined).join(" "));
    return w ? read(w) : fail("A quote isn't closed");
  };
  return {
    verb, aliases, label, on, kinds, args, write, read: parse,
    why(target, typed) {
      const t = target ?? {};
      if (on === "object" && !t.name) return `${verb}: name an object`;
      if (on === "object" && !fits(this, t)) return `${verb}: ${kinds.join(", ")} only`;
      if (write && t.readOnly) return `Read-only on ${t.ctx ?? "this cluster"}`;
      return parse(typed).error ?? null;
    },
    kubectl(target, typed) {
      const r = parse(typed);
      return r.error || !target ? null : same(target, r);
    },
  };
}

/** Whether an act applies to this object's kind. */
export function fits(a, t) {
  if (a.on !== "object") return false;
  if (!a.kinds) return Boolean(t?.kind);
  if (!a.kinds.includes(t?.kind)) return false;
  const p = (t.res ?? "").split("/");
  return !t.res || (p.length > 2 ? p[0] : "") === (GROUP[t.kind] ?? "");
}

const PAIR = (hint) => [{ name: "values", hint: `${hint}; the container first if there are several`, required: true, rest: true }];
const QUANTITIES = PAIR("cpu=500m memory=256Mi, cpu- to remove");

export const ACTS = [
  // one field of a live object: the edit dialog shows the server's diff, then asks
  act({ verb: "image", aliases: ["set-image"], label: "Change the image", kinds: TEMPLATED, read: parseImageArg,
    args: [{ name: "image", hint: "[container=]image:tag", required: true }],
    same: (t, r) => kubectl(t, "set", "image", ref(t), `${r.container ?? "*"}=${r.image}`) }),
  act({ verb: "pause", label: "Pause the rollout", kinds: ["Deployment"], same: (t) => kubectl(t, "rollout", "pause", ref(t)) }),
  act({ verb: "resume", aliases: ["unpause", "unsuspend"], label: "Resume", kinds: ["Deployment", "CronJob", "Job"],
    same: (t) => (t.kind === "Deployment" ? kubectl(t, "rollout", "resume", ref(t)) : patch(t, { spec: { suspend: false } })) }),
  act({ verb: "suspend", label: "Suspend", kinds: ["CronJob", "Job"], same: (t) => patch(t, { spec: { suspend: true } }) }),
  act({ verb: "env", aliases: ["set-env"], label: "Change the environment variables", kinds: TEMPLATED, read: parseEnv, args: PAIR("KEY=value, KEY- to remove"),
    same: (t, r) => kubectl(t, "set", "env", ref(t), container(r), pairs(r)) }),
  ...["limits", "requests"].map((which) => act({ verb: which, aliases: [which.slice(0, -1)], label: `Change the CPU and memory ${which}`, kinds: TEMPLATED, args: QUANTITIES,
    read: (args) => parseResources(args, which),
    same: (t, r) => (r.unset.length ? null : kubectl(t, "set", "resources", ref(t), container(r), `--${which}=${pairs(r).join(",")}`)) })),
  act({ verb: "hpa", aliases: ["autoscale"], label: "Change the autoscaler's bounds", kinds: ["HorizontalPodAutoscaler"], read: parseHpa,
    args: [{ name: "bounds", hint: "min=2 max=10", required: true, rest: true }],
    same: (t, r) => patch(t, { spec: { ...(r.min && { minReplicas: r.min }), ...(r.max && { maxReplicas: r.max }) } }) }),
  ...[["label", "labels"], ["annotate", "annotations"]].map(([verb, what]) => act({ verb, aliases: [what], label: `Change the ${what}`,
    read: (args) => { const p = parsePairs(args, { usage: "Type key=value, or key- to remove it" }); return p.error ? p : { what, ...p }; },
    args: [{ name: "values", hint: "key=value, key- to remove", required: true, rest: true }],
    same: (t, r) => kubectl(t, verb, ref(t), pairs(r), "--overwrite") })),
  act({ verb: "resize", aliases: ["grow", "expand"], label: "Grow the volume", kinds: ["PersistentVolumeClaim"], read: parseSize,
    args: [{ name: "size", hint: "20Gi (never smaller)", required: true }],
    same: (t, r) => patch(t, { spec: { resources: { requests: { storage: r.size } } } }) }),

  // operations: the confirm dialog
  act({ verb: "run", aliases: ["trigger"], label: "Run now", kinds: ["CronJob"], same: (t) => kubectl(t, "create", "job", `${t.name}-manual`, `--from=cronjob/${t.name}`) }),
  act({ verb: "rollback", label: "Go back to a revision", kinds: WORKLOADS, read: parseRevision,
    args: [{ name: "revision", hint: "revision (nothing: the one before)", required: false }],
    same: (t, r) => kubectl(t, "rollout", "undo", ref(t), r.revision && `--to-revision=${r.revision}`) }),
  act({ verb: "evict", label: "Evict, within the disruption budgets", kinds: ["Pod"] }),
  act({ verb: "restart", label: "Restart the pod", kinds: ["Pod"], same: (t) => kubectl(t, "delete", "pod", t.name) }),
  act({ verb: "kill", aliases: ["force-delete"], label: "Force the end of a stuck pod", kinds: ["Pod"], same: (t) => kubectl(t, "delete", "pod", t.name, "--grace-period=0", "--force") }),
  act({ verb: "clean", aliases: ["cleanup"], label: "Delete the finished pods and jobs", kinds: ["Namespace"] }),
  act({ verb: "create", label: "Create a namespace", on: "cluster",
    args: [{ name: "what", hint: "namespace", required: true, values: ["namespace"] }, { name: "name", hint: "its name", required: true }],
    read: (args) => { const w = args; return w[0] !== "namespace" && w[0] !== "ns" ? fail("Type: create namespace <name>") : w.length === 2 && LABEL.test(w[1]) ? { name: w[1] } : fail("The namespace's name: small letters, digits and -, 63 at most"); },
    same: (t, r) => line("kubectl", "--context", t.ctx, "create", "namespace", r.name) }),
  ...["approve", "deny"].map((verb) => act({ verb, label: verb === "approve" ? "Approve the certificate request" : "Deny the certificate request", kinds: ["CertificateSigningRequest"],
    same: (t) => kubectl(t, "certificate", verb, t.name) })),

  // terminals
  act({ verb: "exec", label: "Run a command in the pod", kinds: ["Pod"], read: parseExec,
    args: [{ name: "command", hint: "-- command (-c container before it)", required: true, rest: true }],
    same: (t, r) => kubectl(t, "exec", "-it", t.name, container(r), "--", r.command) }),
  act({ verb: "download", aliases: ["copy-from"], label: "Copy a file from the pod", kinds: ["Pod"], read: (args) => parseCopy(args, "download"),
    args: [{ name: "path", hint: "/path/in/the/pod", required: true }, { name: "to", hint: "~/where (nothing: Downloads)", required: false }],
    same: (t, r) => kubectl(t, "cp", container(r), `${t.name}:${r.remote}`, r.local ?? `~/Downloads/${r.remote.split("/").filter(Boolean).at(-1) ?? ""}`) }),
  act({ verb: "upload", aliases: ["copy-to"], label: "Copy a file to the pod", kinds: ["Pod"], read: (args) => parseCopy(args, "upload"),
    args: [{ name: "path", hint: "~/file/on/this/Mac", required: true }, { name: "to", hint: "/path/in/the/pod", required: true }],
    same: (t, r) => kubectl(t, "cp", container(r), r.local, `${t.name}:${r.remote}`) }),

  // reads: nothing to confirm
  act({ verb: "uses", aliases: ["used-by", "who-uses"], label: "Who uses it", kinds: ["ConfigMap", "Secret", "PersistentVolumeClaim", "ServiceAccount", "PriorityClass"], write: false }),
  act({ verb: "owner", label: "What made it", write: false }),
  act({ verb: "quota", aliases: ["quotas"], label: "Quotas of the namespace", kinds: ["Namespace"], write: false, same: (t) => line("kubectl", "--context", t.ctx, "-n", t.name, "get", "resourcequotas") }),
  act({ verb: "top", label: "The biggest users of CPU or memory", on: "cluster", write: false,
    args: [{ name: "what", hint: "pods or nodes", required: true, values: ["pods", "nodes"] }, { name: "by", hint: "cpu or memory", required: false, values: ["cpu", "memory"] }],
    read: (args) => { const [what, by = "cpu", more] = args; return ["pods", "nodes"].includes(what) && ["cpu", "memory"].includes(by) && !more ? { what, by } : fail("Type: top pods or nodes, then cpu or memory"); },
    same: (t, r) => line("kubectl", "--context", t.ctx, "top", r.what, r.what === "pods" && "-A", `--sort-by=${r.by}`) }),
  act({ verb: "browse", label: "Open in the browser", kinds: ["Ingress"], write: false }),
];
