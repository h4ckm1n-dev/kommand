// The sentences ⌘K understands: `<verb> [kind] <name> [arguments] [in <namespace>] [on <cluster>]`. Pure
// (test/language.test.js): reads a line, says which exact objects it may mean, what is missing, and what would happen.
// It runs nothing: views/picker.js hands the row chosen to the code its shortcut runs.
// The verbs come from the tables the keys use (keys.js, helm.js, apps.js, acts.js); only other names for them,
// their arguments and their sentences are written here. A name typed is only ever a search: a row is one exact object.
import { OBJECT_ACTIONS, actionFor, coreKind } from "./keys.js";
import { HELM_ACTIONS, helmAction, newestFirst, sortReleases } from "./helm.js";
import { APP_KEYS, appAction } from "./apps.js";
import { GROUPS } from "./side.js";
import { parseReplicas, parsePorts, replicasOf } from "./ops.js";
import { parseTaint, parseImage, taintProblem } from "./nodes.js";
import { ACTS, fits as actFits } from "./acts.js";

// ---- the verbs ---------------------------------------------------------------------------------
const revision = { name: "revision", hint: "a revision", parse: (v) => (/^\d{1,6}$/.test(v) ? Number(v) : null), looks: /^\d+$/ };
const ref = (t) => `${t.kind} ${t.name}`;
const flag = (s) => (/^[\w@%+=:,./-]+$/.test(s) ? s : `'${String(s).replace(/'/g, "'\\''")}'`);
const kube = (t, ...words) => ["kubectl", "--context", flag(t.ctx), ...(t.ns ? ["-n", t.ns] : []), ...words].join(" ");
/** "apps/v1/deployments", web → "deployments.apps/web". */
const slash = (t) => { const p = t.res.split("/"); return `${p.at(-1)}${p.length > 2 ? `.${p[0]}` : ""}/${t.name}`; };
const helm = (t, ...words) => ["helm", "--kube-context", flag(t.ctx), "-n", t.ns, ...words].join(" ");
const open = (what) => (t) => `Opens ${what} of ${ref(t)}.`;

/**
 * What the tables don't say of an action: its verb when it isn't the action's own name, other names for it, its arguments, what it
 * does in a sentence, and the kubectl or helm command that does exactly the same, when there is one.
 */
const SAY = {
  logs: { also: ["log"], does: open("the logs") },
  previous: { also: ["prev"], does: open("the logs from before the last restart") },
  shell: { also: ["sh"], does: (t) => `Opens a shell in ${ref(t)}, in the terminal window.` },
  attach: { does: (t) => `Connects to the main process of ${ref(t)}: what is typed goes to it.`, line: (t) => kube(t, "attach", "-it", t.name) },
  yaml: { also: ["get"], does: open("the YAML"), line: (t) => (t.kind === "Secret" ? null : kube(t, "get", slash(t), "-o", "yaml")) },
  describe: { also: ["desc"], does: open("the description, events included,"), line: (t) => kube(t, "describe", slash(t)) },
  edit: { does: (t) => `Opens the YAML of ${ref(t)} to change it. The difference shows before anything is applied.` },
  history: { also: ["revisions"], does: open("the rollout history"), line: (t) => kube(t, "rollout", "history", slash(t)) },
  scale: { also: ["replicas"], args: [{ name: "replicas", hint: "how many replicas, 0 to 1000", parse: parseReplicas, looks: /^\d+$/ }],
    does: (t, [n]) => (n == null ? `Changes how many replicas ${ref(t)} asks for.` : `Asks for ${n} replica${n === 1 ? "" : "s"} of ${ref(t)}${n === 0 ? ": all its pods stop" : ""}.`), line: (t, [n]) => (n == null ? null : kube(t, "scale", slash(t), `--replicas=${n}`)) },
  restart: { also: ["rs", "rollout"], does: (t) => `Replaces the pods of ${ref(t)} gradually.`, line: (t) => kube(t, "rollout", "restart", slash(t)) },
  undo: { does: (t) => `Takes ${ref(t)} back to its previous revision.`, line: (t) => kube(t, "rollout", "undo", slash(t)) },
  forward: { also: ["pf", "port-forward"], args: [{ name: "ports", hint: "a port, or local:remote", parse: (v) => (parsePorts(v) ? v : null), looks: /^\d+(:\d+)?$/ }],
    does: (t, [p]) => `Forwards ${p ? `port ${p}` : "a port"} of ${ref(t)} to this computer.` },
  events: { also: ["ev"], does: (t) => `Shows the events of ${ref(t)} in Resources.` },
  delete: { also: ["rm", "del"], danger: true, does: (t) => `Deletes ${ref(t)}.`, line: (t) => kube(t, "delete", slash(t)) },
  metrics: { also: ["usage", "cpu", "memory"], does: open("the CPU and memory") },
  debug: { args: [{ name: "image", hint: "an image, busybox:1.36 if none", parse: (v) => parseImage(v) || null }], does: (t) => (t.kind === "Node" ? `Creates a privileged pod on ${ref(t)} and opens a shell in it.` : `Adds a temporary container to ${ref(t)} and opens a shell in it.`) },
  cordon: { does: (t) => `Places no new pod on ${ref(t)}. Those running stay.`, line: (t) => kube({ ctx: t.ctx }, "cordon", t.name) },
  uncordon: { does: (t) => `Lets new pods be placed on ${ref(t)} again.`, line: (t) => kube({ ctx: t.ctx }, "uncordon", t.name) },
  taint: { word: "taints", also: ["taint"], args: [{ name: "taint", hint: "key=value:NoSchedule to add, key:NoSchedule- to remove", parse: parseTaint, problem: taintProblem, looks: /[:=]|-$/ }],
    does: (t) => `Changes the taints of ${ref(t)}.`, line: (t, [v]) => (v ? kube({ ctx: t.ctx }, "taint", "nodes", t.name, flag(v)) : null) },
  drain: { danger: true, does: (t) => `Moves the pods away from ${ref(t)}. Their list shows before anything starts.` },
  access: { word: "rights", also: ["access"], does: (t) => `Shows what ${ref(t)} may do, in Security.` },
  scan: { also: ["trivy"], does: (t) => `Lists the images of ${ref(t)} in Security, to scan them.` },
  seal: { does: (t) => `Seals values for ${ref(t)}: the result is YAML for git, nothing goes to the cluster.` },
  renew: { does: (t) => `Asks cert-manager for a new certificate for ${t.name}.` },
  refresh: { does: (t) => `Asks Argo CD to compare ${t.name} with its repository again.` },
  differences: { word: "diff", also: ["differences"], does: (t) => `Shows how ${t.name} differs from its repository.` },
  custom: { word: "custom", does: (t) => `Lists your own actions for ${ref(t)}.` },
  nvim: { also: ["vim"], does: (t) => `Opens the YAML of ${ref(t)} in your editor, read-only.` },
  "nvim-edit": { also: ["vim-edit"], does: (t) => `Edits ${ref(t)} in your editor. The difference shows before anything is applied.` },
  "nvim-logs": { also: ["vim-logs"], does: (t) => `Opens the logs of ${ref(t)} in your editor.` },
  // a Helm release
  "release manifest": { args: [revision], does: open("the manifest"), line: (t, [r]) => helm(t, "get", "manifest", t.name, ...(r ? ["--revision", r] : [])) },
  "release values": { args: [revision], does: open("the values, secrets masked,") },
  "release diff": { args: [revision], does: (t) => `Shows what changed between a revision of ${ref(t)} and the one in service.` },
  "release upgrade": { does: (t) => `Opens ${ref(t)} to change its chart version or its values. The difference shows first.` },
  "release rollback": { args: [revision], does: (t, [r]) => `Takes ${ref(t)} back to ${r ? `revision ${r}` : "its last revision that worked"}.`, line: (t, [r]) => (r ? helm(t, "rollback", t.name, r) : null) },
  "release uninstall": { danger: true, does: (t) => `Uninstalls ${ref(t)}: its objects and its history are deleted.`, line: (t) => helm(t, "uninstall", t.name) },
  // a whole application
  "app logs": { does: (t) => `Opens the logs of every pod of ${t.name}.` },
  "app app-restart": { word: "restart", does: (t) => `Restarts every workload of ${t.name}. Their list shows first.` },
  "app app-sync": { word: "sync", does: (t) => `Asks Argo CD to apply what git has now for ${t.name}.` },
};
/** Those of acts.js that end or refuse something: never chosen in advance from the start of their name. */
const DANGER = new Set(["evict", "kill", "clean", "deny"]);

/** What doesn't act on an object of the cluster. */
const SPECIAL = {
  go: { hint: "a view or a resource", from: ["views", "res"] },
  open: { hint: "an ingress in the browser, or a page", from: ["views", "res"] },
  ns: { also: ["namespace"], hint: "a namespace", from: ["ns"] },
  cluster: { also: ["ctx", "context"], hint: "a cluster", from: ["ctx"] },
  theme: { hint: "a theme", from: ["themes"] },
  why: { hint: "what is wrong with an object" },
  who: { hint: "who can get secrets", free: true },
  what: { hint: "what can shop/builder do", free: true },
  help: { also: ["?"], hint: "every command, by situation" },
};

/** Where `help` puts each verb. A verb of no list comes last, under "More". */
export const SITUATIONS = {
  Incident: ["why", "logs", "previous", "events", "describe", "top", "shell", "attach", "exec", "debug", "metrics"],
  Rollout: ["restart", "scale", "image", "pause", "resume", "undo", "history", "env", "limits", "requests", "hpa", "diff", "sync", "refresh"],
  "Jobs and pods": ["run", "suspend", "evict", "kill", "clean", "forward", "download", "upload"],
  Nodes: ["cordon", "uncordon", "drain", "taints"],
  "Configuration and secrets": ["yaml", "edit", "label", "annotate", "seal", "uses", "owner", "quota", "nvim", "nvim-edit", "nvim-logs", "create", "delete"],
  "Network and storage": ["open", "browse", "renew", "resize"],
  "Access and security": ["who", "what", "rights", "scan", "approve", "deny"],
  Helm: ["values", "manifest", "upgrade", "rollback", "uninstall"],
  Kommand: ["go", "ns", "cluster", "theme", "custom", "help"],
};

const say = (domain, cmd) => SAY[domain === "object" ? cmd : `${domain} ${cmd}`] ?? {};

/**
 * Every verb: [{word, also, acts, special?, free?, hint, danger, write}]. An act: {domain: "object" | "release" | "app" | "more", cmd, key, write,
 * args, fits(kind, res), does, line}. `more`: acts.js; `customs`: kommandd.toml's actions, each a verb by its name.
 */
export function verbsOf(customs = [], more = ACTS) {
  const verbs = new Map(), names = new Map();
  const add = (word, also, act, rest = {}) => {
    const v = verbs.get(word) ?? { word, also: [], acts: [], hint: act?.label ?? "", danger: false, write: false, ...rest };
    if (act) v.acts.push(act);
    v.also.push(...also.filter((a) => !v.also.includes(a)));
    v.danger ||= Boolean(act?.danger); v.write ||= Boolean(act?.write);
    verbs.set(word, v);
  };
  for (const [domain, list] of [["object", OBJECT_ACTIONS.flatMap((a) => (a.cmd === "cordon" ? [a, { ...a, cmd: "uncordon" }] : [a]))], ["release", HELM_ACTIONS], ["app", APP_KEYS]]) {
    for (const a of list) {
      const s = say(domain, a.cmd), word = s.word ?? a.cmd;
      if (verbs.get(word)?.acts.some((x) => x.domain === domain)) continue; // two keys for one action
      add(word, s.also ?? [], { args: [], ...a, domain, danger: s.danger, does: s.does, line: s.line, ...(s.args && { args: s.args }), ...(domain === "app" && { write: a.cmd !== "logs" }) });
    }
  }
  for (const a of more) {
    add(a.verb, a.aliases ?? [], { domain: "more", cmd: a.verb, act: a, label: a.label, write: a.write, args: a.args, danger: DANGER.has(a.verb), kinds: a.kinds ?? undefined, cluster: a.on === "cluster",
      fits: (_kind, res, _env, name) => actFits(a, { res, kind: name }), does: (t) => (t.name ? `${a.label}: ${ref(t)}.` : `${a.label}.`), line: (t, args, one) => a.kubectl(t, argsOf(one, args)) });
  }
  for (const c of customs) {
    const word = c.name.trim().toLowerCase().replace(/\s+/g, "-");
    if (word && !verbs.has(word)) add(word, [], { domain: "custom", cmd: "custom", custom: c, label: c.name, args: [], write: c.tag !== "read", danger: c.tag === "danger", fits: (_k, _r, _e, name) => !c.kinds?.length || c.kinds.includes(name), does: (t) => `Runs your action "${c.name}" on ${ref(t)}.` });
  }
  for (const [word, s] of Object.entries(SPECIAL)) {
    const same = verbs.get(word);
    if (!same) add(word, s.also ?? [], null, { special: word, ...s });
  }
  for (const v of verbs.values()) names.set(v.word, v);
  for (const v of verbs.values()) for (const a of v.also) if (!names.has(a)) names.set(a, v); // a verb's own name wins
  return { list: [...verbs.values()], named: (w) => names.get(w.toLowerCase()) ?? null };
}

/** `help`: [title, verbs] by situation. */
export function helpOf(verbs) {
  const placed = new Set(Object.values(SITUATIONS).flat());
  return [...Object.entries(SITUATIONS).map(([title, words]) => [title, words.map((w) => verbs.list.find((v) => v.word === w)).filter(Boolean)]),
    ["More", verbs.list.filter((v) => !placed.has(v.word))]].filter(([, l]) => l.length);
}

/** `restart [name]`, as help and the suggestions write it. */
export const usage = (v) => [v.word, v.free ? { who: "can <verb> <resource>", what: "can <namespace>/<account> do", ask: "<question>" }[v.word] : v.special ? { help: "", why: "[name]" }[v.word] ?? "<name>" : v.acts[0].cluster ? "" : "[name]",
  ...(v.special ? [] : (v.acts[0].args ?? []).map((a) => (a.required ? `<${a.name}>` : `[${a.name}]`)))].filter(Boolean).join(" ");

// ---- reading the line --------------------------------------------------------------------------
const WORD = /(?:[^\s"']|"[^"]*"?|'[^']*'?)+/g;
const IN = new Set(["in", "-n"]), ON = new Set(["on"]);
const APP_WORDS = new Set(["app", "apps", "application"]), RELEASE_WORDS = new Set(["release", "releases", "helm"]);

/**
 * The line's parts: {verb, words (kind, name and arguments, not told apart yet), ns, ctx, at: which part the end of the line is
 * writing ("words" | "ns" | "ctx"), partial: whether its last word may go on, rest (free text), problem}; null when it is no sentence, which is then a search.
 * The verb may come after the name; one word alone is a sentence only once a space follows it.
 */
export function parse(line, verbs) {
  // quotes keep words together; after `exec … --` everything is the command's, as it was typed
  const all = [...line.matchAll(WORD)], cut = all.findIndex((m, i) => i > 0 && m[0] === "--" && all.slice(0, i).some((w) => verbs.named(w[0])?.word === "exec"));
  const tail = cut < 0 ? null : line.slice(all[cut].index).trim(), words = (cut < 0 ? all : all.slice(0, cut)).map((m) => m[0]);
  const open = tail === null && !/\s$/.test(line);
  if (!words.length || /^[>@#]/.test(words[0])) return null;
  if (words[0] === "kubectl" || words[0] === "k") return { verb: null, words, at: "words", partial: open, problem: "Without kubectl: write what to do, for example \"restart web\" or \"logs web\"." };
  if (words.length === 1 && open && !["help", "?"].includes(words[0].toLowerCase())) return null;
  const value = (i) => IN.has(words[i - 1]?.toLowerCase()) || ON.has(words[i - 1]?.toLowerCase());
  let v = 0;
  if (!verbs.named(words[0])) v = words.findIndex((w, i) => i > 0 && !value(i) && verbs.named(w) && !verbs.named(w).free && (i < words.length - 1 || !open || verbs.named(w).word === w.toLowerCase()));
  if (v < 0) return null;
  const verb = verbs.named(words[v]);
  if (verb.free) return { verb, words: [], rest: line.trim().slice(words[0].length).trim(), at: "words", partial: open };
  if (words.some((w) => /^(&&|\|\|?|;)$|;$/.test(w))) return { verb, words: [], problem: "One command at a time." };
  const p = { verb, words: [], ns: null, ctx: null, at: "words", partial: open, tail };
  for (let i = 0; i < words.length; i++) {
    if (i === v) continue;
    const part = IN.has(words[i].toLowerCase()) ? "ns" : ON.has(words[i].toLowerCase()) ? "ctx" : null;
    const last = i === words.length - 1;
    if (part && last && open && p.words.length) p.at = "keyword"; // "in", its value still to come
    else if (part && !(last && open)) {
      if (p[part] !== null) return { ...p, problem: part === "ns" ? "One namespace at a time." : "One cluster at a time." };
      p[part] = words[i + 1] ?? "";
      if (last || (open && i + 1 === words.length - 1)) p.at = part;
      i++;
    } else p.words.push(words[i]);
  }
  if (p.words.some((w) => w.replace(/"[^"]*"?|'[^']*'?/g, "").includes("*"))) return { ...p, problem: "One object at a time: * is not understood." };
  return p;
}

// ---- the objects it may mean -------------------------------------------------------------------
const builtIn = GROUPS.flatMap((g) => g.kinds).map((k) => ({ ...k, plural: k.id.split("/").pop(), short_names: [], verbs: ["list"] }));
/** Looked through when neither the verb nor the line says the kind: each costs a list of the cluster. */
const COMMON = ["apps/v1/deployments", "apps/v1/statefulsets", "apps/v1/daemonsets", "v1/pods", "v1/services", "networking.k8s.io/v1/ingresses", "v1/configmaps", "v1/secrets"];
const LIMIT = 500, SHOWN = 60;
const ICON = { release: "helm", app: "apps", custom: "action" };

const kindWords = (k) => [k.kind.toLowerCase(), k.plural, ...(k.short_names ?? [])];
const kindsNamed = (kinds, word) => kinds.filter((k) => kindWords(k).includes(word.toLowerCase()));
const fits = (act, k) => act.fits(coreKind({ id: k.id, kind: k.kind }), k.id, { custom: true }, k.kind);
const many = (list, word = "or") => (list.length < 2 ? list.join("") : `${list.slice(0, -1).join(", ")} ${word} ${list.at(-1)}`);
/** The kinds a verb acts on, in words. */
const kindsText = (verb, kinds) => {
  const own = verb.acts.filter((a) => a.fits), any = own.some((a) => a.fits(null, "x/v1/y", { custom: true }, "Y"));
  const all = [...new Set([...(any ? [] : kinds.filter((k) => own.some((a) => fits(a, k))).map((k) => k.kind)), ...own.flatMap((a) => a.kinds ?? [])])];
  return many([...(any ? ["any resource"] : all), ...(verb.acts.some((a) => a.domain === "release") ? ["Helm release"] : []), ...(verb.acts.some((a) => a.domain === "app") ? ["application"] : [])]);
};

const tablePath = (ctx, res, ns, filter = "") => `/v1/table?${new URLSearchParams({ ctx, res, ...(ns && { ns }), ...(filter && { filter: filter.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") }), limit: String(LIMIT) })}`;
const RELEASES = (ctx, ns) => `/v1/helm/releases?${new URLSearchParams({ ctx, ns })}`;
const APPS = (ctx, ns) => `/v1/apps?${new URLSearchParams({ ctx, ns, app: "" })}`;
export const revisionsPath = (t) => `/v1/helm/history?${new URLSearchParams({ ctx: t.ctx, ns: t.ns, name: t.name })}`;

/**
 * What the line may mean now. `env`: {ctx, ns, clusters, target (the page's selection), entries (⌘K's own: views, kinds…), incidents};
 * `read(path)`: {data} or {error} of a GET already made, or undefined: then the caller fetches it and asks again.
 * → {rows, at: the row ↵ runs (-1: none, it must be chosen), note (what is missing, or why nothing runs), bad (the note is an error), reading}.
 * A row: {id, label, hint, act, target, args, why, text (the line completed), runs: false when it only completes the line}.
 */
export function suggest(p, env, read, verbs) {
  const out = (rows, at, note = null, more = {}) => ({ rows, at, note, bad: false, reading: false, ...more });
  if (p.problem) return out([], -1, p.problem, { bad: true });
  const { verb } = p, typing = (part) => p.at === part && p.partial;
  const ends = (parts) => parts.filter((x) => x !== null && x !== "").join(" ");
  // the command after `--` stays last: what follows it is its own, a cluster named there would run it on another
  const line = (words, { ns = p.ns, ctx = p.ctx } = {}) => ends([verb.word, ...words, ...(ns ? ["in", ns] : []), ...(ctx ? ["on", ctx] : []), p.tail ?? null]);

  if (verb.word === "open") return browseOrGo(p, env, read, verbs, out);
  if (verb.special) return special(p, env, out);

  // the cluster, then the namespace: a word that is neither runs nothing
  const contexts = (env.clusters ?? []).map((c) => c.context);
  const ctx = p.ctx === null ? env.ctx : p.ctx;
  if (p.ctx !== null && !contexts.includes(p.ctx)) {
    if (!env.clusters) return out([], -1, "Reading the clusters…", { reading: true });
    const rows = contexts.filter((c) => c.toLowerCase().includes(p.ctx.toLowerCase())).map((c) => ({ id: `on:${c}`, icon: "cluster", label: c, hint: "cluster", runs: false, text: `${line(p.words, { ctx: c })} ` }));
    return p.at === "ctx" && rows.length ? out(rows, -1, "On which cluster?") : out([], -1, `No cluster called "${p.ctx}". There is ${many(contexts, "and")}.`, { bad: true });
  }
  if (!ctx) return out([], -1, "No cluster selected: # lists them.", { bad: true });
  const cluster = (env.clusters ?? []).find((c) => c.context === ctx) ?? null, readOnly = cluster?.policy?.mode === "read-only";
  if (p.ns !== null) {
    const r = read(tablePath(ctx, "v1/namespaces", "")), names = (r?.data?.rows ?? []).map((x) => x.name).sort();
    if (!r) return out([], -1, "Reading the namespaces…", { reading: true });
    if (!r.error && !names.includes(p.ns)) {
      const rows = names.filter((n) => n.includes(p.ns.toLowerCase())).slice(0, SHOWN).map((n) => ({ id: `in:${n}`, icon: "namespace", label: n, hint: "namespace", runs: false, text: `${line(p.words, { ns: n })} ` }));
      return p.at === "ns" && rows.length ? out(rows, -1, "In which namespace?") : out([], -1, `No namespace called "${p.ns}" on ${ctx}.`, { bad: true });
    }
    if (r.error && !p.ns) return out([], -1, `The namespaces can't be read (${r.error}): type the name.`, { bad: true });
  }
  const ns = p.ns ?? (ctx === env.ctx ? env.ns : "");
  const guard = { readOnly, prod: Boolean(cluster?.policy?.prod), strict: !cluster || Boolean(cluster.policy?.prod || cluster.policy?.confirm === "strict") };
  const whole = verb.acts.find((a) => a.cluster);
  if (whole) return onCluster(whole, p, { ctx, ...guard }, line, out);

  // the kind, when it is said: "pod web", "pod/web"
  const list = read(`/v1/resources?${new URLSearchParams({ ctx })}`), kinds = Array.isArray(list?.data) ? list.data.filter((k) => k.kind && k.verbs?.includes("list")) : builtIn;
  let words = p.words.flatMap((w, i) => { const cut = i === 0 && /^([^/:=]+)\/([^/:=]+)$/.exec(w); return cut && (kindsNamed(kinds, cut[1]).length || APP_WORDS.has(cut[1]) || RELEASE_WORDS.has(cut[1])) ? [cut[1], cut[2]] : [w]; });
  let acts = verb.acts, said = null, domain = null;
  const k = words.findIndex((w, i) => i < 2 && !(typing("words") && words.length === 1) && (kindsNamed(kinds, w).length || APP_WORDS.has(w) || RELEASE_WORDS.has(w)));
  if (k === 0 || k === 1) {
    const w = words[k], named = kindsNamed(kinds, w), ok = named.filter((x) => acts.some((a) => a.fits && fits(a, x)));
    if (ok.length) said = ok;
    else if (APP_WORDS.has(w) && acts.some((a) => a.domain === "app")) domain = "app";
    else if (RELEASE_WORDS.has(w) && acts.some((a) => a.domain === "release")) domain = "release";
    else if (k === 0 && named.length && (words.length > 1 || !typing("words"))) return out([], -1, `"${verb.word}" can't act on a ${named[0].kind}. It acts on: ${kindsText(verb, kinds)}.`, { bad: true });
    if (said || domain) words = words.filter((_w, i) => i !== k);
  }
  // Kubernetes' own first when two groups share a word; an application only when it is said, or when nothing else has the verb
  if (said?.length > 1) said = said.some((x) => coreKind({ id: x.id, kind: x.kind })) ? said.filter((x) => coreKind({ id: x.id, kind: x.kind })) : said;
  if (domain) acts = acts.filter((a) => a.domain === domain);
  else if (said) acts = acts.filter((a) => a.fits);
  else if (!words.length && env.target?.app && acts.some((a) => a.domain === "app")) acts = acts.filter((a) => a.domain === "app"); // the one selected
  else if (acts.some((a) => a.domain !== "app")) acts = acts.filter((a) => a.domain !== "app");

  // the name and the arguments, either way round
  const looks = acts.flatMap((a) => a.args ?? []).find((a) => a.looks)?.looks;
  if (looks && words.length > 1 && looks.test(words[0]) && !looks.test(words[1])) words = [words[1], words[0], ...words.slice(2)];
  if (verb.word === "logs" && words.includes("previous")) {
    words = words.filter((w) => w !== "previous");
    acts = verbs.named("previous").acts;
  }
  let name = words[0] ?? null;
  if (!name && !said && ns && verb.word === "events" && (p.ns || !env.target)) { said = kinds.filter((x) => x.id === "v1/namespaces"); name = ns; }
  if (!name && !said && ns && acts.length === 1 && acts[0].kinds?.length === 1 && acts[0].kinds[0] === "Namespace") name = ns; // clean, quota: the namespace said or shown
  const given = [...words.slice(1), ...(p.tail ? [p.tail] : [])], naming = typing("words") && words.length === 1;

  /** One exact object as a row, for the first act that suits it. */
  const row = (act, target, extra = {}) => {
    const { args, missing, ...read_ } = readArgs(act, given), t = { ...guard, ...target };
    let why = null, { bad } = read_;
    if (act.domain === "object") why = actionFor(act.key, { kind: coreKind({ id: t.res, kind: t.kind }), res: t.res, custom: true, readOnly, ctx, hasRow: true })?.disabled ?? null;
    else if (act.domain === "release") {
      const turn = act.cmd === "rollback" || act.cmd === "diff", h = turn && (name === t.name || extra.selected) ? read(revisionsPath(t)) : null, revs = h?.data?.revisions ? newestFirst(h.data.revisions) : null;
      const rev = args[0] ? revs?.find((r) => r.revision === args[0]) ?? null : null;
      const a = helmAction(act.key, { rel: t.release, rev: args[0] && !turn ? { revision: args[0] } : rev, revs, readOnly, ctx });
      if (h?.error) why = `Its history can't be read: ${h.error}`;
      else if (args[0] && revs && !rev) bad = `No revision ${args[0]}: there is ${many(revs.slice(0, 8).map((r) => r.revision), "and")}.`;
      else if (a.disabled) why = a.disabled;
      t.helm = a;
    } else if (act.domain === "app") {
      const d = name === t.name || extra.selected ? read(`/v1/apps?${new URLSearchParams({ ctx, ns, app: t.app.id })}`)?.data?.detail ?? null : null;
      why = appAction(act.key, t.app, d, readOnly)?.disabled ?? null;
      t.detail = d;
    } else {
      if (act.write && readOnly) why = `Read-only on ${ctx}`;
      else if (act.act && !missing) bad ??= act.act.why(t, argsOf(act, args));
    }
    const twin = extra.twin, kindWord = twin || said || domain ? (act.domain === "app" ? "app" : act.domain === "release" ? "release" : t.kind.toLowerCase()) : null;
    return { id: `${act.domain}:${act.cmd}:${t.res ?? ""}/${t.ns}/${t.name}:${args.join()}`, label: t.name, hint: [t.kind, t.ns || (t.res && "cluster-wide"), extra.hint].filter(Boolean).join(" · "), icon: ICON[act.domain] ?? null, res: t.res, act, target: t, args, missing: why ? null : missing, danger: Boolean(act.danger), why: why ?? bad, runs: true,
      text: line([kindWord, t.name, ...(p.tail ? given.slice(0, -1) : given)], { ns: p.ns ?? (act.domain !== "app" && t.ns && t.ns !== (ctx === env.ctx ? env.ns : "") ? t.ns : null) }) };
  };

  // every object that has this name in its own, among the kinds the verb acts on
  const found = [], failed = [], sources = [];
  let reading = false;
  const look = (path, title, take) => { const r = read(path); if (!r || r.partial) reading = true; if (!r) return; if (r.error) failed.push(`${title}: ${r.error}`); else take(r.data); };
  const objects = acts.filter((a) => a.fits), seen = new Set();
  const all = said ?? kinds.filter((x) => objects.some((a) => fits(a, x)));
  const usual = COMMON.flatMap((id) => all.filter((x) => x.id === id)); // workloads before their pods
  const searched = said ? all : all.length <= COMMON.length ? [...usual, ...all.filter((x) => !usual.includes(x))] : usual;
  for (const x of objects.length ? searched : []) {
    if (seen.has(x.id)) continue;
    seen.add(x.id);
    const act = objects.find((a) => fits(a, x)), scope = x.namespaced ? ns : "";
    sources.push(x.kind);
    const take = (d) => { for (const r of d?.rows ?? []) found.push({ act, columns: d.columns, cells: r, target: { ctx, res: x.id, kind: x.kind, ns: r.namespace ?? "", name: r.name, uid: r.uid, ...(verb.word === "scale" && { now: replicasOf(d.columns, r) }) } }); };
    const whole = read(tablePath(ctx, x.id, scope));
    // more than one page: kommandd keeps those that hold the name
    if (whole?.data && name && whole.data.total > (whole.data.rows?.length ?? 0)) look(tablePath(ctx, x.id, scope, name), x.kind, take);
    else look(tablePath(ctx, x.id, scope), x.kind, take);
  }
  for (const act of acts.filter((a) => a.domain === "release")) { sources.push("Helm release"); look(RELEASES(ctx, ns), "Helm releases", (d) => { for (const r of sortReleases(d?.releases)) found.push({ act, target: { ctx, kind: "Release", ns: r.namespace, name: r.name, release: r } }); }); }
  for (const act of acts.filter((a) => a.domain === "app")) { sources.push("application"); look(APPS(ctx, ns), "Applications", (d) => { for (const a of d?.apps ?? []) if (appAction(act.key, a, {}, false)) found.push({ act, target: { ctx, kind: "Application", ns: (a.namespaces ?? []).join(", "), name: a.name, app: a } }); }); }

  const low = name?.toLowerCase() ?? "", exact = name ? found.filter((f) => f.target.name === name) : [];
  const near = found.filter((f) => f.target.name !== name && f.target.name.toLowerCase().includes(low)).sort((a, b) => Number(b.target.name.startsWith(low)) - Number(a.target.name.startsWith(low)));
  const twins = (f) => found.some((g) => g !== f && g.target.name === f.target.name && g.target.ns === f.target.ns);
  const rows = (naming || !name ? [...exact, ...near] : exact).slice(0, SHOWN).map((f) => ({ ...row(f.act, f.target, { twin: twins(f) }), f }));
  const failure = failed.length ? `Could not be read: ${failed.join("; ")}` : null, waits = reading ? "Reading…" : null;
  const more = { reading };

  if (!name) { // the selection of the page, when the verb suits it and the line doesn't say another place
    const s = env.target, at = s && s.ctx === ctx && (p.ns === null || p.ns === s.ns) && !(p.at !== "words");
    const act = at && acts.find((a) => (a.fits ? s.res && fits(a, { id: s.res, kind: s.kind }) && (!said || said.some((x) => x.id === s.res)) : a.domain === "release" ? s.release : s.app));
    if (act) {
      const mine = { ...row(act, s, { hint: "selected on the page", selected: true, twin: true }) };
      return out([mine, ...rows.filter((r) => r.id !== mine.id)], 0, mine.why ?? failure ?? waits ?? argNote(act, mine), more);
    }
    if (s?.kind && at && !said && !domain && !waits && !failure) return out(rows, -1, `Not on the ${s.kind} selected. "${verb.word}" acts on: ${kindsText(verb, kinds)}.`, more);
    return out(rows, -1, waits ?? failure ?? (rows.length ? `Which one? ${kindsText(verb, kinds)}.` : `No ${many(sources)} ${ns ? `in ${ns}` : `on ${ctx}`}.`), more);
  }
  if (exact.length === 1 && !reading && !failed.length) {
    const [one] = rows, { f } = one, options = one.why ? [] : argRows(f, one, read);
    return out([one, ...options, ...rows.slice(1)], 0, one.why ?? argNote(f.act, one), { bad: Boolean(one.why), ...more });
  }
  if (exact.length > 1) return out(rows, -1, `${exact.length} objects are called ${name}: choose one (↓), or add its kind or "in <namespace>".`, more);
  if (rows.length) return out(rows, -1, waits ?? failure ?? (exact.length ? null : "Tab completes the name, ↓ chooses."), more);
  if (reading) return out([], -1, "Reading…", more);
  const where = `${ns ? `in ${ns}` : `on ${ctx}`}`;
  if (failure) return out([], -1, failure, { bad: true, ...more });
  const kindWordsAt = naming ? kinds.filter((x) => objects.some((a) => fits(a, x)) && kindWords(x).some((w) => w.startsWith(low))).slice(0, 8) : [];
  if (kindWordsAt.length) return out(kindWordsAt.map((x) => ({ id: `kind:${x.id}`, label: x.plural, hint: "kind", res: x.id, runs: false, text: `${line([x.plural])} ` })), -1, "Which one?", more);
  return out([], -1, `No ${many([...new Set(sources)])} called "${name}" ${where}.${ns && p.ns === null ? " Add \"in <namespace>\" to look elsewhere." : said ? "" : all.length > searched.length ? " Name the kind to look among others." : ""}`, { bad: true, ...more });

  /** What the arguments may be, for the one object named. */
  function argRows(f, one, read) {
    const specs = f.act.args ?? [], i = one.args.findIndex((a) => a === null);
    if (i < 0 || given.length > i) return [];
    const { now = null } = f.target;
    const from = f.act.cmd === "scale" ? (now === null ? [] : [now + 1, now - 1, 0].filter((n, j, l) => n >= 0 && n !== now && l.indexOf(n) === j).map((n) => [n, n === 0 ? "stops all its pods" : `now ${now}`]))
      : f.act.cmd === "forward" ? portsOf(f, read).map((n) => [n, "declared port"])
        : f.act.domain === "release" ? (read(revisionsPath(f.target))?.data?.revisions ? newestFirst(read(revisionsPath(f.target)).data.revisions).slice(1, 9).map((r) => [r.revision, r.description ?? r.status]) : [])
          : (typeof specs[i].values === "function" ? specs[i].values(one.target) ?? [] : specs[i].values ?? []).map((v) => [v, specs[i].name]);
    return from.map(([v, hint]) => {
      given.push(String(v));
      const r = { ...row(f.act, f.target, { twin: twins(f) }), label: `${verb.word} ${f.target.name} ${given.join(" ")}`, hint };
      given.pop();
      return r;
    });
  }
}

/** What acts.js is given: its arguments by name. */
export const argsOf = (act, args) => Object.fromEntries((act.args ?? []).map((a, i) => [a.name, args[i]]).filter(([, v]) => v !== null && v !== undefined));

/** What was typed after the name, one value an argument (the last takes what is left): {args, missing: the first required one that isn't there, bad}. */
function readArgs(act, given) {
  const specs = act.args ?? [], args = [];
  let bad = given.length && !specs.length ? `"${given.join(" ")}" isn't understood after the name.` : null;
  specs.forEach((a, i) => {
    const v = (i === specs.length - 1 ? given.slice(i).join(" ") : given[i]) || null, said = v && a.parse ? a.parse(v) : v;
    if (v && said === null) bad = `"${v}": ${a.problem && a.problem(v) !== "Invalid value." ? a.problem(v) : `expected ${a.hint}`}`;
    args.push(said);
  });
  const none = bad ? -1 : specs.findIndex((a, i) => a.required && args[i] === null);
  return { args, bad, missing: none < 0 ? null : specs[none].hint ?? specs[none].name };
}

/** top, create: on the cluster itself, no object to look for. */
function onCluster(act, p, target, line, out) {
  if (p.ns !== null) return out([], -1, `"${act.cmd}" is for the whole cluster: no "in".`, { bad: true });
  const writing = p.at === "words" && p.partial && p.words.length ? p.words.at(-1) : null, i = p.words.length - (writing === null ? 0 : 1), values = act.args[i]?.values ?? null;
  const row = (words) => {
    const { args, bad, missing } = readArgs(act, words), refused = act.write && target.readOnly ? `Read-only on ${target.ctx}` : null;
    return { id: `cluster:${act.cmd}:${words.join(" ")}`, icon: act.cmd === "create" ? "namespace" : "cluster", label: [act.cmd, ...words].join(" "), hint: act.label, act, target, args, missing: refused ? null : missing, danger: false, why: refused ?? bad ?? (missing ? null : act.act.why(target, argsOf(act, args))), runs: true, text: line(words) };
  };
  const before = p.words.slice(0, i), offered = (values ?? []).filter((v) => v !== writing && v.startsWith(writing ?? "")).map((v) => row([...before, v]));
  const now = row(p.words), rows = now.why && offered.length ? offered : p.words.length && !(now.missing && offered.length) ? [now, ...offered] : offered.length ? offered : [now];
  return out(rows, 0, rows[0].why ?? argNote(act, rows[0]), { bad: Boolean(rows[0].why) });
}

/** open: an ingress in the browser, then its page here; a view or a kind when that is its name. */
function browseOrGo(p, env, read, verbs, out) {
  const b = suggest({ ...p, verb: verbs.named("browse") }, env, read, verbs), text = p.words.join(" ").toLowerCase();
  const web = b.rows.map((r) => ({ ...r, text: r.text.replace(/^browse/, "open") })).flatMap((r) => (r.runs ? [{ ...r, hint: `${r.hint} · in the browser` }, { id: `page:${r.id}`, icon: "ingress", label: r.label, hint: `${r.hint} · its page here`, runs: true, says: `Shows ${ref(r.target)} in Resources.`, text: r.text,
    go: { do: "page", ctx: r.target.ctx, ref: { res: r.target.res, kind: r.target.kind, namespace: r.target.ns, name: r.target.name } } }] : [r]));
  const g = p.ns === null && p.ctx === null ? special({ ...p, verb: verbs.named("go") }, env, out).rows.map((r) => ({ ...r, text: r.text.replace(/^go/, "open") })) : [];
  if (g.length && (g[0].exact?.includes(text) || g[0].label.toLowerCase() === text) && !b.rows.some((r) => r.label === text)) return out([...g, ...web], 0, null, { reading: b.reading });
  return web.length || !g.length ? { ...b, rows: [...web, ...g] } : out(g, text && !b.reading ? 0 : -1, b.reading ? b.note : null, { reading: b.reading });
}

/** What can still be said after the name. */
function argNote(act, row) {
  if (row.why) return row.why;
  const i = row.args.findIndex((a) => a === null), a = (act.args ?? [])[i];
  if (!a) return null;
  const { now = null } = row.target;
  return `${a.required ? "Missing" : "You can add"}: ${a.hint ?? a.name}${now === null ? "" : `, ${now} now`}.`;
}

/** The ports a Service lists, or those a pod's containers declare. */
function portsOf(f, read) {
  if (f.target.kind === "Service") {
    const i = (f.columns ?? []).findIndex((c) => /^port/i.test(c.name));
    return [...String(f.cells?.cells?.[i] ?? "").matchAll(/(\d+)(?::\d+)?\/TCP/g)].map((m) => m[1]);
  }
  const { ctx, res, ns, name } = f.target;
  return [...new Set([...String(read(`/v1/object?${new URLSearchParams({ ctx, res, ns, name })}`)?.data?.yaml ?? "").matchAll(/containerPort:\s*(\d+)/g)].map((m) => m[1]))];
}

/** go, ns, cluster, theme: ⌘K's own entries; why: the incidents known; who can, what can, ask: a sentence for another screen. */
function special({ verb, words, rest, partial, ns, ctx }, env, out) {
  if (verb.special === "why" && (ctx ?? env.ctx) !== env.ctx) return out([], -1, `Incidents are known for the cluster shown, ${env.ctx}: "cluster ${ctx}" first.`, { bad: true });
  if (ns !== undefined && (ns !== null || ctx !== null) && verb.special !== "why") return out([], -1, `"${verb.word}" takes a name only.`, { bad: true });
  const text = words.join(" ").toLowerCase();
  if (verb.from) {
    const own = env.entries.filter((e) => (verb.word === "theme" ? e.go?.do === "theme" : verb.from.includes(e.group)));
    const key = (e) => (e.go?.name ?? e.label).toLowerCase(), same = (e) => key(e) === text || e.exact?.includes(text);
    const rows = [...own.filter(same), ...own.filter((e) => !same(e) && (key(e).includes(text) || e.exact?.some((x) => x.startsWith(text))))].slice(0, SHOWN).map((e) => ({ ...e, id: `go:${e.id}`, runs: true, text: `${verb.word} ${key(e)}` }));
    return rows.length ? out(rows, 0) : out([], -1, `Not found: ${verb.hint} called "${text}".`, { bad: true });
  }
  if (verb.special === "why") {
    if (!env.incidents) return out([], -1, "The cluster's health is not known yet.", { reading: true });
    const s = env.target, all = env.incidents.filter((i) => i.subject && (text ? [i.subject, ...(i.pods ?? []), ...(i.chain ?? [])].some((o) => o?.name?.toLowerCase().includes(text)) : true) && (!ns || i.subject.namespace === ns));
    const mine = (i) => !text && s && i.subject.name === s.name;
    const rows = [...all.filter(mine), ...all.filter((i) => !mine(i))].slice(0, SHOWN).map((i) => ({ id: `why:${i.id}`, icon: "triage", label: i.title, hint: [i.subject.kind, i.subject.namespace].filter(Boolean).join(" · "), says: i.cause, runs: true, go: { do: "incident", id: i.id }, text: `why ${i.subject.name}` }));
    return rows.length ? out(rows, 0) : out([], -1, text ? `No incident on "${text}": nothing is known to be wrong with it.` : "No incident now.");
  }
  const who = /^can\s+(\S+)\s+(\S+)(?:\s+(\S+))?$/i.exec(rest ?? ""), what = /^can\s+([^\s/]+)\/([^\s/]+)(?:\s+do)?\??$/i.exec(rest ?? "");
  const q = verb.special === "who" ? who && [who[1], who[2], who[3]].filter(Boolean).join(" ") : what && `account ${what[1]}/${what[2]}`;
  if (q) return out([{ id: `rights:${q}`, icon: "access", label: `${verb.word} ${rest}`, hint: "Security", runs: true, says: "Opens Security, Access, with this question. Only roles are read.", go: { do: "rights", question: q }, text: `${verb.word} ${rest}` }], 0);
  return out([], -1, `Written: ${verb.hint}.`, { bad: !partial && Boolean(rest) });
}

// ---- the verbs themselves, as rows ---------------------------------------------------------------
/** What the verb doesn't say itself: its action in other words, else the kinds it acts on. */
const hintOf = (v) => {
  const label = v.special ? v.hint : v.acts[0].act?.label ?? v.acts[0].label;
  return v.special || label.toLowerCase() !== v.word && !v.acts.some((a) => a.domain === "object") ? sentenceCase(label) : sentenceCase(kindsText(v, builtIn));
};
export const verbEntry = (v) => ({ id: `verb:${v.word}`, group: "commands", icon: "terminal", label: usage(v), hint: hintOf(v), exact: [v.word, ...v.also], danger: v.danger, write: v.write, verb: v, go: { do: "scope", text: `${v.word} ` } });
const sentenceCase = (s) => s.charAt(0).toUpperCase() + s.slice(1);
/** What a search offers of them: reads, then changes, then what deletes or stops. */
export const verbEntries = (verbs) => verbs.list.filter((v) => v.word !== "open" || v.special).map(verbEntry).sort((a, b) => weight(a) - weight(b));
const weight = (e) => (e.danger ? 2 : e.write ? 1 : 0);

/** `help`: [{id, title, n, rows}], and what a plain word finds without a verb. */
export function helpSections(verbs) {
  return [...helpOf(verbs).map(([title, list]) => ({ id: `help:${title}`, title, n: list.length, rows: list.map(verbEntry) })),
    { id: "help:words", title: "By their name, without a verb", n: WORDS.length, rows: WORDS.map(([word, hint]) => ({ id: `word:${word}`, group: "commands", icon: "search", label: word, hint, go: { do: "scope", text: word } })) }];
}
export const WORDS = [["timeline", "what changed in the cluster, when and by whom"], ["port forwards", "the list, and how to stop one"], ["security: policies", "the rules of the cluster and what breaks them"], ["security: hygiene", "what to fix in each application"], ["new terminal", "under the page"]];

/** A few sentences to begin with, for what is selected: each fills the field. */
export function examples(verbs, target) {
  const k = target?.name && (target.res || target.release || target.app) ? target : null;
  const fitting = k ? ["logs", "describe", "scale", "restart", "image", "metrics", "taints", "drain", "run", "browse", "uses", "values", "upgrade", "sync", "yaml", "events"].filter((w) => verbs.named(w)?.acts.some((a) => (a.fits ? k.res && fits(a, { id: k.res, kind: k.kind }) : a.domain === "release" ? k.release : k.app && appAction(a.key, k.app, {}, false)))).slice(0, 4) : [];
  const texts = fitting.length ? fitting.map((w) => `${w} ${k.name}`) : ["logs ", "restart ", "top pods memory", "who can get secrets"];
  return [...texts, "help"].map((text) => ({ id: `try:${text}`, group: "commands", icon: "terminal", label: text.trim(), hint: text === "help" ? "every command, by situation" : hintOf(verbs.named(text.split(" ")[0])), go: { do: "scope", text } }));
}

/** The pane at the right: {title, says, target, key, line (kubectl or helm), why}. The line is for what is complete and allowed only. */
export function preview(row) {
  const { act, target: t, args = [] } = row;
  if (!act) return null;
  const whole = !row.why && !row.missing;
  return { says: act.does?.(t, args, act) ?? sentenceCase(act.label), key: act.domain === "more" || act.domain === "custom" ? null : act.key, line: whole ? act.line?.(t, args, act) ?? null : null };
}
/** The same pane, for a verb: {kinds, args, also}. */
export const verbHelp = (v) => ({ kinds: v.special || v.acts.some((a) => a.cluster) ? null : sentenceCase(kindsText(v, builtIn)), args: (v.acts[0]?.args ?? []).map((a) => a.hint ?? a.name).join(", then ") || null, also: v.also.join(", ") || null });
