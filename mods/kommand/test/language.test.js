// The sentences of ⌘K (logic/language.js): every action has its verb, a line finds exact objects only, and says why it can't.
import { test } from "node:test";
import assert from "node:assert/strict";
import { verbsOf, parse, suggest, helpSections, verbEntries, preview, argsOf, examples, WORDS } from "../logic/language.js";
import { OBJECT_ACTIONS } from "../logic/keys.js";
import { HELM_ACTIONS } from "../logic/helm.js";
import { APP_KEYS } from "../logic/apps.js";
import { ACTS } from "../logic/acts.js";
import { FIXED, sectionsOf, firstOf } from "../logic/commands.js";

const verbs = verbsOf([{ name: "Flush cache", kinds: ["Deployment"], tag: "write", argv: ["x"] }]);
const CLUSTERS = [{ context: "dev", policy: {} }, { context: "prod", policy: { prod: true } }, { context: "locked", policy: { mode: "read-only" } }];
const DATA = {
  "v1/namespaces": ["shop", "blog"].map((name) => ["", name]),
  "apps/v1/deployments": [["shop", "web", "2/3"], ["blog", "web", "1/1"], ["shop", "api", "2/2"], ["shop", "in-memory", "1/1"]],
  "apps/v1/statefulsets": [["shop", "db", "1/1"]], "apps/v1/daemonsets": [],
  "v1/pods": [["shop", "web-1", ""], ["shop", "job-1", ""]], "v1/nodes": [["", "node-1", ""]],
  "v1/services": [["shop", "front", "80:30080/TCP,443/TCP"]], "networking.k8s.io/v1/ingresses": [["shop", "site", ""], ["shop", "api", ""]],
};
const KINDS = { "v1/namespaces": "Namespace", "apps/v1/deployments": "Deployment", "apps/v1/statefulsets": "StatefulSet", "apps/v1/daemonsets": "DaemonSet", "v1/pods": "Pod", "v1/nodes": "Node", "v1/services": "Service", "networking.k8s.io/v1/ingresses": "Ingress", "batch/v1/cronjobs": "CronJob", "v1/configmaps": "ConfigMap", "v1/secrets": "Secret" };
const SHORT = { Deployment: ["deploy"], Pod: ["po"], Service: ["svc"], Namespace: ["ns"], Node: ["no"] };
/** kommandd's answers, from DATA; `asked` keeps the paths. */
function reader(asked = [], holes = {}) {
  return (path) => {
    asked.push(path);
    const u = new URL(path, "http://x"), q = u.searchParams, res = q.get("res");
    if (holes[res ?? u.pathname] !== undefined) return holes[res ?? u.pathname] ?? undefined;
    if (u.pathname === "/v1/resources") return { data: Object.entries(KINDS).map(([id, kind]) => ({ id, kind, plural: id.split("/").pop(), short_names: SHORT[kind] ?? [], verbs: ["list"], namespaced: !["Namespace", "Node"].includes(kind) })) };
    if (u.pathname === "/v1/helm/releases") return { data: { releases: [{ name: "web", namespace: "shop", revision: 3, status: "deployed", chart: "web-1" }] } };
    if (u.pathname === "/v1/helm/history") return { data: { revisions: [{ revision: 3, status: "deployed" }, { revision: 2, status: "superseded" }] } };
    if (u.pathname === "/v1/apps") return { data: { apps: [{ id: "a", name: "shop", origin: "argo", namespaces: ["shop"], workloads: 2, ready: 2 }], detail: { workloads: [] } } };
    const rows = (DATA[res] ?? []).filter(([ns]) => !q.get("ns") || ns === q.get("ns")).map(([namespace, name, x], i) => ({ uid: `${res}${i}`, name, namespace, cells: [name, x] }));
    return { data: { columns: [{ name: "Name" }, { name: res === "v1/services" ? "Port(s)" : "Ready" }], rows, total: rows.length, complete: true } };
  };
}
const say = (line, env = {}, holes, asked) => suggest(parse(line, verbs), { ctx: "dev", ns: "", clusters: CLUSTERS, target: null, entries: [], incidents: [], ...env }, reader(asked, holes), verbs);
const chosen = (line, env, holes) => { const s = say(line, env, holes), r = s.rows[s.at]; return r && [r.act.cmd, r.target.kind, `${r.target.ns}/${r.target.name}`, r.target.ctx, ...r.args]; };

test("every action of the tables has a verb, and every verb its place in help", () => {
  const has = (domain, cmd) => verbs.list.some((v) => v.acts.some((a) => a.domain === domain && a.cmd === cmd));
  for (const a of OBJECT_ACTIONS) assert.ok(has("object", a.cmd), a.cmd);
  for (const a of HELM_ACTIONS) assert.ok(has("release", a.cmd), a.cmd);
  for (const a of APP_KEYS) assert.ok(has("app", a.cmd), a.cmd);
  for (const a of ACTS) assert.ok(has("more", a.verb), a.verb);
  for (const v of verbs.list) for (const a of v.acts) assert.ok(a.does, `${v.word}: a sentence`);
  const help = helpSections(verbs);
  assert.deepEqual(help.find((s) => s.title === "More").rows.map((r) => r.exact[0]), ["flush-cache"], "only what kommandd.toml adds has no place");
  for (const [word] of WORDS) assert.ok(sectionsOf(FIXED, word).length, word);
});

test("a sentence, in any order: verb, kind, name, arguments, in, on", () => {
  const api = ["restart", "Deployment", "shop/api", "dev"];
  for (const line of ["restart api", "rs api", "restart deploy api", "restart deploy/api", "api restart", "restart api in shop", "in shop restart api"]) assert.deepEqual(chosen(line), api, line);
  assert.deepEqual(chosen("restart api on prod"), ["restart", "Deployment", "shop/api", "prod"]);
  assert.deepEqual(chosen("scale api 3"), ["scale", "Deployment", "shop/api", "dev", 3]);
  assert.deepEqual(chosen("scale 3 api"), ["scale", "Deployment", "shop/api", "dev", 3]);
  assert.deepEqual(chosen("forward front 8080:80"), ["forward", "Service", "shop/front", "dev", "8080:80"]);
  assert.deepEqual(chosen("logs web-1 previous"), ["previous", "Pod", "shop/web-1", "dev"]);
  assert.deepEqual(chosen("drain node-1"), ["drain", "Node", "/node-1", "dev"]);
  assert.deepEqual(chosen("uncordon node-1"), ["uncordon", "Node", "/node-1", "dev"]);
  assert.deepEqual(chosen("flush-cache api"), ["custom", "Deployment", "shop/api", "dev"]);
  assert.deepEqual(chosen("sync shop"), ["app-sync", "Application", "shop/shop", "dev"]);
  assert.deepEqual(chosen("uninstall web"), ["uninstall", "Release", "shop/web", "dev"]);
  for (const line of ["web", "restart", "checkout pods", "> logs", "@shop"]) assert.equal(parse(line, verbs), null, `${line}: a search`);
});

test("an ambiguous name is never decided: the candidates, with what tells them apart", () => {
  const s = say("restart web");
  assert.equal(s.at, -1);
  assert.deepEqual(s.rows.slice(0, 2).map((r) => r.text), ["restart web in shop", "restart web in blog"]);
  assert.match(s.note, /2 objects are called web/);
  assert.deepEqual(chosen("restart web", { ns: "blog" }), ["restart", "Deployment", "blog/web", "dev"], "the namespace shown decides");
  const both = say("rollback web in shop");
  assert.deepEqual([both.at, ...both.rows.map((r) => r.target.kind)], [-1, "Deployment", "Release"]);
  assert.deepEqual(chosen(both.rows[1].text)?.slice(0, 2), ["rollback", "Release"], "Tab names the kind");
  assert.equal(say("restart ap").at, -1, "the start of a name runs nothing");
  assert.equal(say("restart ap ").rows.length, 0, "a finished word is the name, exactly");
});

test("while a list is missing nothing is chosen; why it can't be read is said", () => {
  const waits = say("restart api", {}, { "apps/v1/statefulsets": null });
  assert.deepEqual([waits.at, waits.reading], [-1, true]);
  const refused = say("restart api", {}, { "apps/v1/statefulsets": { error: "forbidden" } });
  assert.equal(refused.at, -1);
  assert.match(refused.note, /StatefulSet: forbidden/);
});

test("what is missing or wrong is said in words", () => {
  assert.match(say("scale api ").note, /how many replicas.*2 now/);
  assert.deepEqual(say("scale api ").rows.slice(1).map((r) => r.args[0]), [3, 1, 0]);
  assert.match(say("scale api lots").note, /"lots": expected/);
  assert.match(say("restart nothere ").note, /No Deployment, StatefulSet, DaemonSet or Pod called "nothere"/);
  assert.match(say("cordon deploy api").note, /can't act on a Deployment.*Node/);
  assert.match(say("restart api in nowhere ").note, /No namespace called "nowhere"/);
  assert.match(say("restart api on mars ").note, /No cluster called "mars"/);
  assert.match(say("restart api now").note, /isn't understood/);
  const image = say("image api ");
  assert.match(image.rows[0].missing, /image:tag/);
  assert.equal(image.rows[0].why, null);
  assert.deepEqual(say("forward front ").rows.slice(1).map((r) => r.args[0]), ["80", "443"]);
  assert.deepEqual(say("restart api in s").rows.map((r) => [r.runs, r.text]), [[false, "restart api in shop "]]);
});

test("prod is strict and read-only refuses, by the cluster named, not the one shown", () => {
  const row = (line, env) => { const s = say(line, env); return s.rows[s.at]; };
  const p = row("delete deploy api on prod");
  assert.deepEqual([p.target.ctx, p.target.prod, p.target.strict, p.why], ["prod", true, true, null]);
  assert.equal(row("delete deploy api on locked").why, "Read-only on locked");
  assert.equal(row("image api nginx:1 on locked").why, "Read-only on locked");
  assert.equal(row("delete deploy api", { ctx: "locked" }).why, "Read-only on locked");
  assert.equal(row("logs api on locked").why, null);
  assert.equal(row("restart api", { clusters: null }).target.strict, true, "the policy unknown: strict");
  const asked = [];
  say("restart api on prod", { ns: "blog" }, {}, asked);
  assert.ok(asked.every((x) => new URL(x, "http://x").searchParams.get("ctx") === "prod"), "nothing read from the old cluster");
  assert.ok(asked.every((x) => !new URL(x, "http://x").searchParams.get("ns")), "nor its namespace kept");
});

test("no name: the selection, only when the verb suits it", () => {
  const target = { ctx: "dev", res: "apps/v1/deployments", kind: "Deployment", ns: "blog", name: "web" };
  assert.deepEqual(chosen("restart ", { target }), ["restart", "Deployment", "blog/web", "dev"]);
  assert.equal(say("restart on prod ", { target }).at, -1, "not on another cluster");
  const s = say("cordon ", { target });
  assert.deepEqual([s.at, /Not on the Deployment selected.*Node/.test(s.note)], [-1, true]);
  assert.equal(say("restart ").at, -1);
  assert.deepEqual(chosen("clean ", { ns: "shop" }), ["clean", "Namespace", "/shop", "dev"]);
  assert.deepEqual(chosen("events in shop"), ["events", "Namespace", "/shop", "dev"]);
  assert.ok(examples(verbs, target).some((e) => e.label === "restart web"));
});

test("no chain, no wildcard, no kubectl; after exec -- everything is the command's", () => {
  assert.match(say("restart api && delete api").note, /One command/);
  assert.match(say("delete pod *").note, /not understood/);
  assert.match(say("kubectl delete pod web-1").note, /Without kubectl/);
  assert.match(say("exec * -- ls").note, /not understood/);
  const cmd = `-- sh -c "ls *; cd  x && ls in on"`, s = say(`exec web-1 in shop ${cmd}`), r = s.rows[s.at];
  assert.deepEqual([r.target.name, r.target.ns, r.why, argsOf(r.act, r.args)], ["web-1", "shop", null, { command: cmd }]);
  assert.deepEqual(argsOf(...((x) => [x.act, x.args])(say("exec web-1 -c app -- ls").rows[0])), { command: "-c app -- ls" });
  assert.equal(chosen("shell web-1")[0], "shell");
  assert.equal(say(`env api A="x in y"`).rows[0].args[0], `A="x in y"`);
});

test("top and create act on the cluster, with no object looked for", () => {
  const asked = [], s = say("top pods memory on prod", {}, {}, asked), r = s.rows[s.at];
  assert.deepEqual([r.target, argsOf(r.act, r.args), r.why], [{ ctx: "prod", readOnly: false, prod: true, strict: true }, { what: "pods", by: "memory" }, null]);
  assert.deepEqual(asked, []);
  assert.deepEqual(say("top ").rows.map((x) => x.label), ["top pods", "top nodes"]);
  assert.deepEqual(say("top no").rows.map((x) => x.label), ["top nodes"]);
  const c = say("create namespace team-a").rows[0];
  assert.deepEqual([argsOf(c.act, c.args), c.why], [{ what: "namespace", name: "team-a" }, null]);
  assert.ok(say("create namespace ").rows[0].missing);
  assert.equal(say("create namespace team-a on locked").rows[0].why, "Read-only on locked");
});

test("open: an ingress in the browser first, then its page; a kind by its name", () => {
  const entries = [{ id: "res:v1/pods", group: "res", label: "Pod", exact: ["pod", "pods"], go: { do: "res" } }];
  const s = say("open site", { entries });
  assert.deepEqual([s.at, s.rows[0].act.cmd, s.rows[1].go.do, s.rows[1].go.ref.name], [0, "browse", "page", "site"]);
  const pods = say("open pods", { entries });
  assert.equal(pods.rows[pods.at].go.do, "res");
  assert.equal(say("go pods", { entries }).rows[0].go.do, "res");
});

test("a question goes to its screen, never sent", () => {
  assert.deepEqual(say("who can get secrets").rows[0].go, { do: "rights", question: "get secrets" });
  assert.deepEqual(say("what can shop/builder do").rows[0].go, { do: "rights", question: "account shop/builder" });
  assert.equal(say("why web", { incidents: [{ id: "i", title: "web crashes", subject: { kind: "Deployment", name: "web", namespace: "shop" } }] }).rows[0].go.id, "i");
  assert.match(say("why web on prod").note, /cluster shown/);
});

test("reads come before what deletes, which is chosen in advance only when its verb is typed in full", () => {
  const all = verbEntries(verbs), first = (text) => { const rows = sectionsOf(all, text).flatMap((s) => s.rows), i = firstOf(rows, text); return i < 0 ? null : rows[i].exact[0]; };
  const de = sectionsOf(all, "de")[0].rows.map((e) => e.exact[0]);
  assert.ok(de.indexOf("describe") < de.indexOf("delete"));
  assert.equal(first("de"), "describe");
  assert.notEqual(first("dele"), "delete");
  assert.equal(first("delete"), "delete");
  assert.notEqual(first("unins"), "uninstall");
});

test("the terminal's line is there only when it does the same", () => {
  const line = (text) => { const s = say(text); return preview(s.rows[s.at]).line; };
  assert.equal(line("scale api 3"), "kubectl --context dev -n shop scale deployments.apps/api --replicas=3");
  assert.equal(line("scale api "), null, "incomplete");
  assert.equal(line("delete deploy api on locked"), null, "refused");
  assert.equal(line("uninstall web"), "helm --kube-context dev -n shop uninstall web");
  assert.equal(line("drain node-1"), null, "Kommand's drain has its own plan");
  assert.match(line("image api nginx:1"), /set image deployments.apps\/api/);
});

test("Tab never changes what a line does: same object, cluster and arguments once completed", () => {
  const lines = ["exec web-1 on prod -- rm -rf /data", "exec web-1 -- ls /x", "exec web-1 -c app in shop on prod -- ls in on", "web-1 exec -- ls", "restart api on prod", "scale api 3 on prod", "scale 0 api",
    "forward front 8080:80", "image api web:2 on prod", `env api A="x in y" on prod`, "limits api memory=1Gi", "label web-1 a=b", "rollback release web 2", "sync shop", "drain node-1 on prod", "delete web in blog on prod", "download web-1 /etc/hosts", "logs api"];
  for (const line of lines) {
    const s = say(line), text = s.rows[s.at]?.text;
    assert.ok(text, `${line}: ${s.note}`);
    assert.deepEqual(chosen(text), chosen(line), `${line} → ${text}`);
  }
  assert.match(say("exec web-1 on pro -- ls").rows[0]?.text ?? "exec web-1 on prod -- ls", /on prod -- ls/);
});

test("the selection is read as a name typed is: its history, its application", () => {
  const release = { ctx: "dev", kind: "Release", ns: "shop", name: "web", release: { name: "web", namespace: "shop", revision: 3, status: "deployed", chart: "web-1" } }, asked = [];
  const s = say("rollback ", { target: release }, {}, asked);
  assert.deepEqual([s.at, s.rows[0].act.cmd, s.rows[0].why], [0, "rollback", null]);
  assert.ok(asked.some((p) => p.startsWith("/v1/helm/history")));
  assert.deepEqual(chosen(s.rows[0].text), chosen("rollback ", { target: release }), "Tab says its kind: a Deployment has the same name");
  const app = { ctx: "dev", kind: "Application", ns: "shop", name: "shop", app: { id: "a", name: "shop", origin: "argo", namespaces: ["shop"], workloads: 2, ready: 2 } };
  for (const [line, cmd] of [["sync ", "app-sync"], ["restart ", "app-restart"]]) {
    const r = say(line, { target: app }).rows[0];
    assert.equal(r?.target.name, "shop", line);
    assert.ok(r.target.detail, `${line}: read`);
    assert.equal(r.act.cmd, cmd);
    assert.equal(say(r.text).rows[0].act.cmd, cmd, `${line}: the same once completed`);
  }
});
