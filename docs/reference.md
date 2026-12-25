# Technical reference

How Kommand works inside: the daemon's API, the choices behind each module, the interface, the installer.
To use the app, start with the [README](../README.md).

## kommandd

Local daemon (Rust). Listens on `127.0.0.1:47390` only; every `/v1/*` call needs
`Authorization: Bearer <token>`. The token lives in the macOS Keychain
(service `Kommand`, account `kommandd-token`).

```sh
cargo run -p kommandd -- serve [--config PATH]
```

Triage: `GET /v1/incidents?ctx=&ns=&since=&wait=` (long poll on `rev`, ≤ 25 s). One session per context
watches pods, nodes, jobs, and cert-manager `Certificate` / Argo CD `Application` when installed; the rules
(`kommandd/src/triage/rules.rs`) give incidents with a plain-English cause, the affected workload, a cause
chain up to the Argo app and its git source, `due_to` (the id of the node incident a crash began with), and `counts` (critical and warning incidents; under `pods`, each pod once at its worst severity, `ok` for those no incident names). `ns` keeps
cluster-wide incidents and Argo apps deploying there. A session stops 10 min after its last request, unless it
records the history (below).

Applications: `GET /v1/apps?ctx=&ns=&app=&since=&wait=`, from the same session, which also watches workloads,
Services, claims and routes (Ingress, Traefik IngressRoute, HTTPRoute). `kommandd/src/apps.rs` groups the
workloads by Argo CD app (the workload's, or its owner's), else Helm release, else `app.kubernetes.io/*`
labels, else namespace, and follows references for the rest: hosts → services → workloads → config,
certificates, claims. `app=` adds that app's detail. No app is given (`complete`) until pods,
workloads and Argo CD's apps have been read, or are refused or absent: without them the groups would be wrong.
Another kind that fails only leaves a note. Workloads are Deployments, StatefulSets, DaemonSets and CronJobs:
the pods an operator makes itself count only in an Argo CD app, through its incidents; elsewhere, see Triage.
Config lists names only, never a Secret's content.

Logs (`kommandd/src/logs.rs`): `POST /v1/logs` opens a session on a pod, a workload, an application or a `scope` (`since` 1m, 15m, 1h, 24h or
`seconds`, up to 30 days; `container`, `init`, `previous`, `deep`). `GET /v1/logs/{id}?cursor=&rev=&wait=&q=&re=&only=&around=&levels=&filters=`
reads on from a cursor (long poll), `GET …/find?q=` searches loosely, as fzf does (`logs/fuzzy.rs`), `POST …/keep` only keeps the session alive,
`DELETE` ends it, `POST …/terminal` gives the same lines as a `kubectl logs` argv (`?page=true`: the whole period, piped to nvim).
A `scope` is `{namespaces, pods}`, two lists, empty for all: a pod is `namespace/name`, and a workload's name stands for its pods, later ones too. `GET /v1/logs/pods?ctx=` lists
what can be chosen; `kubectl logs` can't follow a scope, so `terminal` refuses one.
`filters` is a JSON list, 20 at most, of `{on: pod|container|text|re|field|http|time, v, k, not}` (`logs/filter.rs`); `left_out` counts the lines that each
filter, the level and the search hide. A regex that compiles to over 1 MiB is refused: it would be too slow. A session follows every container of every matching pod, later ones
too, in memory only: the last 50,000 lines or 16 MiB, a line cut at 16 KiB. At most 30 streams a session, 200 for a `scope` (the others wait their turn, those that crash
or aren't ready first), 20 workloads an application, 100 namespaces or pods chosen, 12 sessions. 200 streams, measured on a local cluster: a quarter of a core and 110 MB more for the API server, 5% of a core
for kommandd; past 600 in all, a new `scope` gets fewer. Each is a connection, so the launchd agent asks for 8,192 open files instead of 256; what is dropped or waiting, and why a container says nothing, is in the answer.

What isn't read is said. The period starts at a fixed time (`start`). The last lines are read first, 10,000 for one container and less when there are
many (`deep`: 50,000); `from` says since when nothing is missing in what was read, `held_from` in what is kept. A container that restarted in the period
has `restarted`: what it said before is read only with `previous`, and `lost` says that some of it can't be (Kubernetes keeps one earlier run, and
nothing of a deleted pod). Lines the node has already rotated away can't be known. A session ends 2 min after its last request, and its streams with it.
Every 20 s it asks the API server for a sign of life: without one, `offline` says since when, and once it is back every stream is opened again on new
connections; a container that restarted meanwhile gives its last words first. A stream belongs to a pod's UID: another pod under the same name is
another source. Text-reordering marks, characters that don't show and escape sequences are removed; colours are kept apart, as names. A level is given
only when the line states it (JSON, logfmt, klog, usual text formats; `logs/text.rs`); a stack trace follows its error.

A Secret's values are masked in the YAML, the editor and its diffs (`kommandd/src/secrets.rs`): each shows as a
mark, the same for the same value until kommandd restarts. Annotations that copy a value (`kubectl apply`, kapp,
Rancher, or any that quotes one) are masked too, and `describe` leaves annotations out. `x` in the YAML view
reveals the values (`/v1/object?reveal=true`). In the editor, a mark left as is keeps its value; a new one is
written in clear under `stringData`, and refused under `data`, where clear text would pass for base64.

CPU and memory (`kommandd/src/metrics.rs`): an open triage session reads metrics.k8s.io every 30 s and keeps 20 min
in memory. `/v1/table` (pods, nodes) adds CPU and MEM columns, sortable, with the figures of the rows sent under
`metrics.items`; `/v1/apps` gives each workload's; `/v1/metrics?ctx=&res=&ns=&name=&span=` one object's curve. A
percentage of a limit or request is given only when every container has one. Without metrics-server the columns are
absent and a sentence says why. With `prometheus` set for the cluster, `span` (seconds) reads the history from it.

⌘K's other actions (`kommandd/src/admin.rs`, verbs in `mods/kommand/logic/acts.js`): `POST /v1/propose` changes one field of the live object
(image, env, limits, pause, suspend, HPA bounds, labels, a volume's size) and answers its YAML, which the edit dialog diffs and applies;
`/v1/acts/{run,evict,restart,kill,approve,deny}`, `/v1/cleanup` and `POST /v1/namespaces`: GET says what will happen, POST does it to that
very uid; `/v1/relations` says who uses an object, what made it, where an Ingress answers. `POST /v1/actions/{exec,copy}` only answer an argv,
under the shell's policy: `views/run.js` runs it in a terminal held in a dialog, which shows its exit code and stays until closed.

Nodes (`kommandd/src/nodes.rs`): `POST /v1/actions/{cordon,uncordon,taint,drain,debug}`, `GET /v1/nodes/taints` and
`/v1/nodes/drain-plan`: who leaves, what is lost, what a PodDisruptionBudget holds, which pods can't start on another
open node (volume, node selector, required affinity, taints, room for this pod; `kommandd/src/placement.rs`), the room left
there and the workloads cut. What can't be read is listed in `unread`, never taken as fine; anti-affinity, topology
spread and `hostPath` data aren't looked at. A drain goes through the
Eviction API and runs in kommandd: the POST answers an id, `/v1/nodes/activity` gives its progress, `DELETE
/v1/drains/{id}` stops it. It must send the plan back in `accept` (`{uid: losses}`):
a pod or a loss not in it gives a 409 and evicts nothing; a pod that comes later is left. The node stays
cordoned afterwards. A drain gives up after an hour, and stops if kommandd does. Debug shells are `kubectl debug` in a
terminal: a node's pod is deleted when the terminal ends, stops by itself after 4 h, and is listed under the nodes
while it exists; a pod's ephemeral container ends with the terminal or after 4 h, but stays listed in the pod, as
Kubernetes can't remove one. A `NoExecute` taint can be removed, not added: it evicts without plan nor budgets. Editing the node's YAML can't add one either.

Helm (`kommandd/src/helm.rs`, `/v1/helm/*`): kommandd runs the user's own `helm` (3.13+ or 4), always with the context named. Values and
Secret objects are masked (`reveal=true` for the values); a value the chart writes elsewhere, a ConfigMap for one, is not.
A mark is a whole value: inside a longer text it is refused. An upgrade is a dry run first, which shows the values as helm read them,
the objects and the hooks, compared with the last revision in service: after a failed attempt it says so, since the cluster may hold part of
it (the live objects are not compared: the server's defaults would bury the change). The real one runs that dry run again and is refused (409) unless the chart version, the revision in service and
every object are the same; then helm renders once more, so a chart folder edited in that very second would still pass. A chart that draws random
values at each render is therefore always refused. helm never updates a chart's `crds/`: the diff says so. A rollback and an uninstall
send the revision the user was looking at, and kommandd makes one change at a time on a release. An uninstall first lists what stays, and the CRDs, namespaces
and volume claims it deletes, with what becomes of their data. A chart address holding a login or parameters (a signed one) is refused: `ps` would show it. A failed revision is listed without its reason, which can quote a value. In helm's errors a value is masked as written: one the chart encodes inside a longer text (base64) is not. Work that
lasts answers 202 before 30 s, and `/v1/helm/jobs/{id}` gives its end. helm runs in its own process group and writes its errors to
an unnamed file: it finishes even when kommandd stops. The UI then says that the end is unknown, and reads the release again before another try. If the Mac itself stops, the release stays `pending`: roll back (`u`). Kommand reads the repositories, it never adds or
updates one.

Plugins (`kommandd/src/plugins/`, files in `kommandd/plugins/` and `~/.config/kommand/plugins/`, format in [plugins.md](plugins.md)): `GET /v1/plugins?ctx=`
gives those the cluster has, and the user's files that can't be read; `/v1/plugins/page?ctx=&id=&ns=&cards=` the figures and tables (`cards=true`: figures
alone), `/v1/plugins/detail` a row's sections and actions. `POST /v1/plugins/act` changes one object: `dry` says what would be sent (`sends`), and the change must bring that back as `shown`, or it gets a 409; the change itself goes through the
policy (`confirm`) with the resourceVersion that was read. The page is drawn by `views/tool.js`, which knows no product.

Security (`rbac.rs`, `hygiene.rs`, `scan.rs`): `/v1/rbac/can-i` and `/rules` ask the cluster; `/who-can` and `/account` are
computed from roles and bindings, so they don't see another authorizer (a cloud's IAM, the node authorizer).
`/v1/hygiene` checks the declared workloads by app; a missing CPU limit is not a point (it throttles more than it protects), an API version
counts as removed only if this cluster's version removed it, and pods without a workload are not looked at. `/v1/scans` runs `trivy` or
`grype`, only when asked, one image at a time; an image in which the tool finds no package is "not analysed", never clean. Results
are kept in memory. The first scan downloads the tool's database (over 1 GB on disk for trivy, in its own cache).

Several objects at once (`many.rs`): `POST /v1/actions/many` runs a delete, restart, scale or cordon on each object named, with the policy checked and the
uid compared for each, and says which were refused. `POST /v1/files` takes YAML, or a file, folder or kustomization of this Mac: a server dry run gives a plan and
its digest, and applying (or deleting) those objects needs that digest, so a file edited meanwhile is refused. The namespace shown is only the default of the
objects that name none: it is given through a kubeconfig of names put before the user's own, because `kubectl -n` refuses an object of another namespace. `GET /v1/pulse` (`pulse.rs`): nodes, CPU and memory against what
they can give, warning events of the last hour (each counted once, where it was last seen). The kind `kommand/workloads` of `/v1/table` is every workload in one table. `POST /v1/contexts`
(`contexts.rs`) renames a cluster of the kubeconfig, its settings and its protection following, or takes it out, its name typed.

Operators (`eco.rs`, `seal.rs`), when installed: Argo CD refresh and differences (its status and conditions, its out-of-sync objects, and
where one is not what was last applied; not who changed it, nor the lines git would bring), cert-manager renewal, and the PolicyReports.
Sealing gives `kubeseal` the values on its stdin only, and the controller's certificate, fetched once. Any namespace can hold a service that
looks like the controller: several candidates are refused, and the one found is accepted by hand, with its certificate's fingerprint, the first time
and whenever it changes (`~/.config/kommand/kommandd/sealed-secrets.json`), unless `sealed_secrets` names it below.

History: `GET /v1/history?ctx=&ns=&app=&object=&made=&hours=&cursor=&since=&wait=` (`object=Kind/ns/name`: its application's; `made=true`: without events and restarts; lanes per app, changes, recorded ranges),
`/v1/history/change?id=` (one diff), `/compare?from=&to=`, `/restore?id=` (the object as before a change, for the
editor) and `/drift` (what differs from git). The triage session's watches also feed a SQLite file,
`~/.config/kommand/kommandd/history/history.db` (0600, never in the cluster): each change of spec, labels, annotations or
data as a reversible diff with its time and author (managedFields), plus deletions, restarts (a node's machine and kubelet too, from `/stats/summary`; `triage/steady.rs` counts them) and warning events. Recorded: Pods (restarts only), Nodes, Deployments, StatefulSets, DaemonSets, CronJobs, Jobs,
Services, Ingresses, IngressRoutes, HTTPRoutes, NetworkPolicies, HPAs, PersistentVolumeClaims, ConfigMaps, Secrets,
SealedSecrets, Roles, ClusterRoles and their bindings, Certificates, Argo CD Applications. Nothing else (ResourceQuota,
PersistentVolume, other CRDs…): the view lists them. Status,
resourceVersion, managedFields, leases, owned pods' and Jobs' own changes, and Helm's storage are left out. The hours
nobody recorded are rebuilt from Argo CD's sync history, `git log` of its source repos (your own `git` / `gh`
login, 25 s at most, cached 5 min when it worked; a server that can't leave file contents out is not read, as a manifest there may hold a
Secret; a copy unused for 7 days is deleted), Helm revisions and ReplicaSet / ControllerRevision history, and shown as such.

- **Only what is certain is written.** managedFields doesn't say who removed a field: an author is named only when their entry
  is new since the last recorded state, else "unknown author". A change found after a sleep, a stop, a network cut or
  change (seen within 20 s, however short) or a failed write is given between two times, and the time counts as recorded again only once every kind was listed anew.
- **Secret values never reach the file.** Key names and a keyed mark (HMAC-SHA256, 64 bits) only; the key is in the
  Keychain (`kommandd-history-key`), so the file alone does not let anyone test guesses. To compute the marks, kommandd reads
  full Secrets: their values pass through its memory. If that key is lost, the file is refused and named, not misread.
- **Outside Secrets, masking goes by names.** Masked: what a field, variable, flag or tag whose name ends like a credential's
  holds (`password`, `DB_PW`, `api_key`, `token`…: `NAMES` in `kommandd/src/history/clean.rs`; joined without a sign, only
  those listed there: `DBPASS`, `signingKey`), and in a text, what follows such a
  name on its line, in its block or list, or as the `value` right after a `name`. In doubt more is masked, up to the rest of the line. Also
  bearer tokens, logins in URLs, private keys. **Not masked**: a credential under another name (`mysql -pX`, `curl -u me:X`,
  SQL `IDENTIFIED BY 'X'`, a Slack webhook's URL, pgbouncer's `userlist.txt`), on another line than its name in a format not listed here
  (Hadoop's `<name>` then `<value>`, a `value:` block under `token:`), or encoded (a ConfigMap's `binaryData`). It is stored in clear, so treat the file as sensitive.
- **Recording goes on with no view open**, for the contexts looked at in the last 7 days, while kommandd runs. It costs the API
  server 24 watches per context at most, and one `GET /version` every 15 s: watches alone can't tell a dead network from a quiet
  cluster. A kind the cluster refuses or doesn't have is asked for again every 5 min. `record = "while-open"` stops it with the session, `"off"` for good. A context
  unused for longer than `days` (7 at least) is forgotten; one whose name now means another cluster starts a new history (told by the
  uid of `kube-system`, or by the server's address and certificate authority when reading it is refused).
- Going back is refused on an object recreated since. It leaves the replicas alone when an autoscaler sets them, and says so when
  it would undo a later scaling.
- A Secret can't be put back to an earlier state: its values were never kept.

Default config: `~/.config/kommand/kommandd/kommandd.toml`; logs in `~/.config/kommand/kommandd/logs/`.
The settings page changes `[history]` and the clusters' `mode`, `confirm`, `prod`, `theme` and `prometheus` (`/v1/settings`, `src/settings.rs`): one key at a time, comments kept,
in force at once. What leaves a cluster less protected needs its name typed, what deletes history a yes. What is edited by hand counts once kommandd restarts.

Every option, with an example: [Configuration](configuration.md).

An action is an argument list, never a shell line. `{ctx}`, `{ns}`, `{name}`, `{kind}`, `{res}`, `{container}`, `{col:Status}` (a column of the row) and what `ask` names are each a whole argument.
kubectl, helm and the other cluster tools must be given `{ctx}`, else the configuration is refused: they would act on the kubeconfig's
current cluster. For another program without `{ctx}`, the dialog says that the cluster isn't passed.
Its tag is the owner's word: kommandd applies the cluster's policy to it, and can't check what the command really does.

## The UI: `mods/kommand`

One herdr-app mod; `props().view` picks the region (`side`, `bar`, `picker`, `triage`, `apps`, `history`, `resources`, `containers`, `files`, `confirm`,
`detail`, `edit`, `forwards`, `drain`, `metrics`, `helm`, `upgrade`, `security`, `tool`, `choose`, `text`, `seal`, `custom`, `help`, `logs`, `settings`). `api.js` is the kommandd client (token from the Keychain, `call`, `get`, `poll`, shared
`kommand.ctx` / `kommand.ns`). Each screen is a tab of the main area found by its name (`views/nav.js`):
Triage (`views/triage.js`) long-polls `/v1/incidents` while on screen and shows problems, not incidents, the most
pressing first (`problemsOf` in `logic/triage.js`): incidents of one proven cause (the same Secret, an image that doesn't
exist) or of one symptom (named as such) share a line, and an Argo CD app folds under a problem only when every object
Argo CD blames has an incident there; when unsure, two lines. A refresh never moves the selection; an incident another screen asks for that isn't in the list is said,
and gives way to the first key or click. The pods' figure is the top bar's (`podShares`): without `counts.pods`, a minimum and no share. Each problem has
its time on one axis shared by the list (`timeScale` in `logic/charts.js`: the last hour has as much room as the last week; pale and with no dot
when the cluster doesn't give the start). Then the selected one's cause and next step, what changed before it began, and its chain (each link opens in
Resources filtered to its name). Those changes come from `/v1/history` with the start as cursor (`changesQuery`, `changesBefore`): its Argo CD app's, else
its object's application's, in the week before; the page says how long before, never that one is the cause, and says "none" only of a week that was read (`noneBefore`). `h`, or a click, opens the change in Timeline.
Under 560 px of height the list goes beside the detail, without the axis. With nothing wrong: what was checked, and the latest changes. `l p s` act on its pod,
`y d ↵` on its subject, `gd` goes to the cause (the Secret or ConfigMap at fault), `← →` choose among what the problem holds, `r` shows
the raw status, `c` the prompt to fix it (`GET /v1/brief`, `kommandd/src/brief.rs`: pods, logs, events, changes and objects of the problem in one text, Secret values masked; `c` again copies it for Claude Code or Codex, nothing is sent); the top bar's counts (incidents) and the sidebar open it. Applications (`views/apps.js`) long-polls `/v1/apps`: on top the
health of what runs and, with Argo CD, how it stands against git, what isn't known being a grey part of its own; one source unread
(a volume's aside) and nothing there is called healthy; on the left every app, those to look at first (`/` filters them); on the right the
selected one drawn from its addresses to its storage (`mapOf` in `logic/apps.js`: 30 objects a layer, what is wrong first, then "and N more",
which opens their table; two columns under 680 px), CPU and memory of the workloads measured against requests and limits
(`→` enters, `←` leaves), the selected object's path marked; Resources' keys act on that object (`y` its YAML) and `↵` opens it there; `gd` shows
in Triage the selected object's incident, else the app's first that says more than Argo CD's "degraded". On an app
(`kommandd/src/app_ops.rs`): `l` opens all its logs in the Logs view, `ctrl-r` restarts all its workloads, `ctrl-s` asks
Argo CD to sync it to what git has now (never pruning). The dialogs list what is touched, with the outages a restart
means and the hooks a sync runs again; kommandd refuses a restart whose list changed since.
Timeline (`views/history.js`) long-polls `/v1/history`:
one lane per app, shaded where nobody recorded; `↑↓` lane, `← →` older or newer change with its diff, `=` compares two
moments, `z` goes back to before a change (the editor's diff, then the usual confirmation), `D` lists what differs from git,
`- +` the period.
Charts are shared: `views/charts.js` draws (donut, bar against request and limit, trend, share bar, countdown),
`logic/charts.js` has the geometry and each chart's text.
Kommander (⌘K, or `:`) searches everything (views, kinds, objects by name, the page's own actions, settings, shortcuts; `>` keeps the actions, `@` the
namespaces, `#` the clusters) and takes sentences: `<verb> [kind] <name> [arguments] [in <namespace>] [on <cluster>]`, the verb and the
name either way round. `restart web`, `scale web 3 in shop`, `logs api previous`, `image api nginx:1.28`, `drain node-1`, `rollback shop 4 on prod`,
`exec web-1 -- ls -l`, `top pods memory`, `open shop`, `who can get secrets`.
`?` lists every verb by situation, Tab completes, ↓ chooses, the right half says what will happen and the kubectl or helm that does the same.
Without a name, the selection; a name that several objects share is never decided for you; no chain, no wildcard, no raw kubectl. A sentence
runs the function behind the shortcut, so confirmations, typed names and read-only refusals are the same. Verbs come from the tables of the keys
(`logic/keys.js`, `helm.js`, `apps.js`) and from `logic/acts.js`; `logic/language.js` reads the line, `views/sentence.js` fetches names and runs it.
A kind's look in Resources is one file of `views/tables/` (Pods, Nodes; the hooks are described in `index.js`), its readings in
`logic/tables/`; a kind without one gets the plain table. Its strip counts the whole list, not the page or filter: from the table when it
holds it all, else read by pages of 500 apart; a page missing and nothing is counted. Up to four nodes stand side by side in full, from `describe`.
Resources is one tab that switches resource in place
(shared `kommand.res`, set by ⌘K and the sidebar); it long-polls `/v1/table` while on screen, opens a
shell in the terminal window and logs in the Logs view, and sends changes through the `confirm` dialog. `logic/` holds
the pure table, key, change and startup code; `logic/keys.js` says which key acts on which kind:
`↵` goes down to what the object holds (a workload's, Service's, Job's, Node's or Namespace's pods, a CronJob's jobs, what an autoscaler scales, a Certificate's or SealedSecret's Secret; a pod's containers, `views/containers.js`), `gu` up to what made it, `go` to a pod's node, `Esc` back along that path, written above the table (`GET /v1/relations?ask=down|up|node` says which table and rows); a kind that leads nowhere opens its YAML,
`l` logs (all pods of a workload), `p` previous logs, `s` shell (in the best pod of a workload), `y` YAML, `d` describe, `v` events,
`e` edit, `n` YAML in nvim, `ctrl-e` edit in nvim, `ctrl-l` logs in nvim (last 5,000 lines of each container), `c` replicas, `ctrl-r` restart, `h` rollout history, `u` undo, `f` port-forward, `ctrl-d` delete,
`m` CPU and memory curve, `b` debug (pod or node), and on a node `o` cordon/uncordon, `t` taints, `ctrl-o` drain;
`i` a ServiceAccount's rights, `ctrl-t` scan the images, `ctrl-n` renew a Certificate, `ctrl-g` refresh and `=` differences of an Argo CD app,
`ctrl-k` seal, `!` the actions of `kommandd.toml`, `⌥` and a letter those that have one, `a` attach,
`x` marks a row and `ctrl-x` up to it, for `ctrl-d`, `ctrl-r`, `c` and `o` on all of them; `ctrl-z` only what is wrong; `ctrl-y` from YAML or a file (`views/files.js`); `⌘S` the table as CSV, every page of it up to 20,000 rows;
`/ : w [ ]` (a filter also takes `!regex` and `-f letters`) and shift-letter sorts for the table (not `G`), `← →` for the columns that have no room. Moving and leaving are Vim's
in every view (`logic/vim.js`, run by `views/frame.js`): `j k gg G ctrl-f ctrl-b`, and where text is only read `ctrl-d ctrl-u`, `/ n N`
(`views/reader.js`, which colours YAML itself with `logic/yamlpaint.js`: keys, texts, numbers; `c` copies the line, `V` takes several, `↵` unfolds a very long one); `q`, `Esc`, `✕` and `:q` go one level back or close, `:q!` drops an edit, `:w` checks it, `?` lists the page's keys.
Everything can be done without a mouse. `g` leads somewhere: `gi` Triage, `ga` Applications, `gc` Timeline, `gm` Helm, `gs` Security, `gr` Resources, `gl` Logs, `gx` Terminal, `gp` forwards, `gn` namespace, `gb` the page before, `gB` forward again, `gy` copies the name and `gY` namespace/name,
`gt gT` the next and previous; `gf` puts a letter on what only a click would reach (a view draws it with `link()`, `views/links.js`), `gh` says in full what the selection cuts (a view's `about`). `ctrl-w` is for the panels: `h j k l`, `w` the sidebar
or back, `o < > + - =` the sections, `c` close. Who waits after `g` or `ctrl-w` sees what can follow. In a terminal, where `ctrl-w` deletes a word, the same with `⌘`: `⌘⌥` arrows go to the panel, `⌘⌥⇧` arrows move its border, `⌘↑ ⌘↓` scroll,
`⌘⇧Space` then `⌘⇧↑ ⌘⇧↓` select, `⌘⇧U` lists the web addresses on screen. `⌘W` closes a window or the logs, never a page nor a shell; `⌘⇧W` ends the shell; `⌃⇥` goes to the next shell where several are open, else to the next page.
The host gives the keyboard to the page shown (command `focus`, our patch): after a window closes or another page comes, no click is needed.
Sections (`views/split.js`, sizes in `logic/split.js`): in every page the dividers are dragged, a double click giving the usual size back; `⌥` and an arrow move
them from the keyboard, `⌥⌫` puts the page back. `space`, or the `⤢` a section shows under the pointer, gives it the whole page, again the next one, `Esc` them
all. Resources has one section: `space` hides what surrounds it; in Logs, everything but the lines. Shares, not pixels, are kept in shared
`kommand.layout`, so a layout survives a restart and another window size; an enlarged section doesn't. A page says its sections with `sections(self)`.
Logs and Terminal are pages like the others, and windows over any page too. The Logs page follows every pod of the namespace shown, or asks which when none is; it goes with the sidebar's cluster and namespace until
its scope is changed by hand, and reads nothing while another page is shown. The Terminal page (`views/term.js`, `logic/term.js`) draws a shell in its own pane, under its header: `terminal.show` on a mod's pane, which our patch
adds (`header` in the pane's props: the px the mod keeps). On any other page `⌘J` shows and hides the same shells in a window and stops nothing; a shell is never in both. `⌘J` on the Terminal page gives it the keyboard back. `⌘⇧J` or `+` switches or opens: this Mac,
the selected object, the pods in trouble, then every pod. Each shell is a tab, held by the host, so it outlives the window and the app. Routes in `kommandd/src/shell.rs`:
- `POST /v1/shell/local`: your login shell and prompt, with a kubeconfig of its own (names only, mode 600, deleted with the shell, or at the next one if it was killed) put before yours. kubectl
  starts on the cluster and namespace shown, and a context or namespace changed there leaves your files as they are; `set-credentials`, `set-cluster` and `delete-user` on an entry you already have change your file, and a new entry is lost with the shell. The header reads where kubectl points now. Kommand's
  policy does not apply there: it is your shell, and a `kubectl delete` typed in it runs. A startup file that sets `KUBECONFIG` itself wins over it.
- `GET /v1/shell/target` (a pod, or the readiest pod of a workload, its running containers, what makes it) then `POST /v1/shell/pod`: the shell's policy
  (read-only refuses, strict wants the name), bash or else sh, with a prompt like Starship's (`shell_rc.bash`, `shell_pod.sh`): cluster, in peach on production,
  namespace, pod/container, shell, directory, `❯` red after a failure. It goes with the command: no file is written in the container, not even a history.
- A shell left closes its tab. One that is cut says why, and `↵` reconnects, goes to the pod that replaces it, or opens the debug container when the image has no shell.

A view exports `onKey` (true when it did something) and `keys`, and never listens to keys itself. Terminals open through
`openTerminal` (`views/nav.js`): the first under the page, the next ones beside it, the same logs in place of the old ones; `q` on a
page closes its logs, never a shell or an editor. The pointer on a terminal shows its ✕ (`views/pane.js`, the pane header of `layouts/kommand.json`), which closes it as `⌘⇧W` does; a page shows none. Under 360 px of height a page's header is one line, under 220 it goes
(`isShort`, `isTiny` in `views/look.js`, whose `theme()` also keeps the dim text readable in every theme). Helm (`views/helm.js`): releases, `→` their revisions; `↵` manifest, `ctrl-v` values
(`x` reveals), `=` differences with the current revision, `e` upgrade, `u` roll back, `ctrl-d` uninstall. Security (`views/security.js`),
`1` to `5`: overview (the cards of the plugins whose `area` is security, `readCards`), hygiene, rights (`/` asks `get secrets`, `get /metrics` or `account ns/name`), policies, images (`↵` scans, `ctrl-d` stops); `ctrl-g` reads either screen again. Edit (`views/edit.js`, `i` or a click to type) always shows the server-side dry-run
diff before applying that same text; a change (not a restart, which git says nothing of) to an object Argo CD manages
says so in its dialog, or with its result when confirmed before that check answered. The nvim keys
(`$VISUAL`, `$EDITOR`, else nvim) run `kommandd text` in a terminal (`kommandd/src/editor.rs`): it asks the daemon for
the text, so Secrets stay masked, and an edit gets the same diff, confirmation and policy; the file is private
(`~/.config/kommand/kommandd/edit`, 0600), removed on exit, and nvim keeps no undo, swap or backup file of it. Port-forwards live in
kommandd: the top bar counts them (`⇄`) and opens their list. The filter field takes a regex, or `-l app=web,tier!=db` for a
label selector (shown in the breadcrumb); the namespace picker also takes a typed name.

The sidebar (`views/side.js`, rows and keys in `logic/side.js`) has the namespace scope, the views (one line each in its
`VIEWS`, plus `TABS` in `nav.js`), the resources (pinned, recent, groups, then this cluster's own kinds by product under
Extensions, from `/v1/resources`; Kubernetes' own kinds alone if that fails) and the clusters. `⌘L` (`kommand.sidebar`) moves the
keyboard there, and back: arrows, `↵`, `*` pins, `⌥← ⌥→` its width. Pins, recents and open groups are kept in shared `kommand.side`; its `✕ ▲` marks
reuse the top bar's `/v1/incidents` answer, one mark per incident; a dim `?`, in both, is what that answer could not tell.
Logs (`views/logs.js`; `logsSpec(target)` for the window that `l` opens) shows a session of `/v1/logs`. The page has every pod of the namespace shown, over 5 minutes; without one, or when the last one is taken off, it asks first, and reads the whole cluster only when "All namespaces" (or "All pods") is chosen: `ctrl-n` checks namespaces and `ctrl-k` pods or whole
workloads (`⇥` or a click checks, `↵` reads), each a chip to take off; fewer are read further back, and how many containers are followed is always said. `⌘T` follows others in a new tab
(`views/logtabs.js`, 8 at most; the window's go with it), `gt gT` go from one to the next, `⌘W` closes one; a tab not shown is still read and counts its new errors. It has the keyboard to itself: its keys are `KEYS` in
`logic/logs.js`, `?` lists them. Vim's moves (`j k gg G ctrl-d ctrl-u ctrl-f ctrl-b`, `m` and `'` marks, `V` then `y`), `/` searches (text, or
`/regex/`) with `n N`, `*` searches a value of the line, `f` searches loosely, `a` shows only what is found or what is around it. `i` level, `& !` keep
or hide a text, `.` filters on a value of the line, `ctrl-k` picks pods and containers of a single target, `⌫` and `X` take filters off; each is a chip with what it hides.
`e E` errors (the latest first), `[ ]` bars of the graph, `:` a time, a duration back, a range, `w` or `q`. `↵` opens a line (JSON, trace, repeats), `w` wraps,
`space` leaves only the lines, `⌥↓ ⌥↑` or the mouse size the graph, `t` and `U` change the times, `- +` the period, `<` reads further back, `p` adds previous logs, `I` init containers, `y` copies, `⌘S` saves the lines held
under a header that says what they are and lack, `l` opens them in a terminal, `ctrl-l` in nvim. Going up pauses: new lines wait, counted, until `G`.
It never says "0 errors" without the lines read, since when, and what isn't read. It holds the same 50,000 lines as kommandd, which filters and
searches them; only the rows on screen are coloured (`logic/logline.js`). A hidden window keeps its session; if kommandd restarted, the lines, marks and
place stay, and what follows comes under "session resumed at …", which says when lines may be missing before it. `Esc` leaves the field, then the selection, then the enlarged lines, then the search, then closes; so do `q` and ✕.
A wait looks the same everywhere: `waitPage` and `waitLine` in `views/emblem.js`.
The look: `views/look.js` has the sizes, accents and shared pieces, all derived from the current theme, and `icons/` our own line
icons. Surfaces are flat, parted by thin lines; red, yellow and green only ever say a state. The top bar's `◐` opens the
themes (`views/themes.js`): every theme the host knows and Ghostty's, previewed on the app itself; `↵` keeps one, `Esc` gives back the previous.
The settings (`⌘,`, or any of them by name in `⌘K`; `views/settings.js`, `logic/settings.js`) have no Save: `← →` change a value at once, `⌫` gives the default back,
`u` undoes, `o` opens the file. Each value stays in the file it always had: `settings.json`, `layouts/kommand.json` or `kommandd.toml`.
`layouts/kommand.json` is the window; `defaults/` holds the app home's `settings.json`, `keys.json`
and `themes/Catppuccin Mocha.json` (Mocha's named colors, dim = `#9399b2`), all copied by `kommandd setup`.

## Install (macOS)

```sh
scripts/install.sh        # builds, installs, starts kommandd; run again to update
scripts/check-bundle.sh   # checks the bundle, the app home and kommandd
scripts/make-dmg.sh       # dist/Kommand-<version>-arm64.dmg, signed; installs nothing
open -a Kommand
```

`bundle.sh` builds herdr-app from tag `v0.1.18` with `app/patches/kommand.patch` in
`~/.cache/kommand` (own `CARGO_TARGET_DIR`, Zig 0.16, never with `HERDR_APP_RELEASE`: no self-update, no
telemetry; it refuses to run if that variable is set or the disk has under 4 GiB free for a first build) and
kommandd in release. It assembles `Kommand.app`: herdr-app as `Contents/MacOS/Kommand`, and in `Contents/Resources`
kommandd (`bin/`), what the app home starts with (`home/`), the licences (`licenses/`), the icon (made from `app/kommand.svg` by
`scripts/make-icon.sh`) and the build (`build-info.txt`). It holds no path of the Mac it was built on in its settings, so it suits any user.

`install.sh` puts it in `~/Applications`, or over the copy in `/Applications` when there is one, so the app you open is the one updated,
signed ad hoc. The new bundle is built whole in `.Kommand.new` beside it and swapped in by one
rename; if macOS refuses (App Management), install stops with the old app intact: allow your terminal in
System Settings › Privacy & Security › App Management, then run it again. `make-dmg.sh` signs it with a Developer ID and puts it in a disk image.

`kommandd setup` (`kommandd/src/setup.rs`) does the rest: it copies the mod, layout and theme into `~/.config/kommand` (settings, keys and `kommandd.toml` only when
absent; the toml template names no cluster), makes `kommand` the shown layout, and installs the LaunchAgent for the kommandd beside it.
`install.sh` runs it, and so does the app when it opens, with `--if-needed`: only when `~/.config/kommand/.installed-from` names another build or place,
or the LaunchAgent is gone. It refuses to run from a disk image, whose path would not last. Without `HERDR_APP_HOME` in its environment, the app takes `~/.config/kommand` and the
herdr-core session `kommand`; with it, that home is yours to prepare.

The window is 80 % opaque by default. To change it: `⌘,` › Appearance › Window opacity
(`window_opacity` in `~/.config/kommand/layouts/kommand.json`); updates keep your value.

The patch makes the window see-through and leaves only Kommand in it. Herdr's settings, help, welcome, palette, feedback and update windows, its other
layouts, and its ways to move between agents and spaces are gone: from the menu bar, the keys and the right click, and `do` refuses them (`DROPPED` in
`src/commands.rs`). Of its mods stay `confirm`, `prompt`, `toast` and `menu`, which the host opens itself. `defaults/keys.json` and
`layouts/kommand.json` are also what the host falls back to (copies in the patch, `scripts/test-install.sh` compares them). The first install with this patch
takes herdr's old shortcuts out of your `keys.json`, but those you gave another command; put one back and it stays. Herdr's own Rust tests expect what was taken out: they aren't run.

To change the patch: edit `~/.cache/kommand/herdr-app`, then `. scripts/install-lib.sh; src_diff ~/.cache/kommand/herdr-app > app/patches/kommand.patch`.

launchd starts kommandd without your shell's environment, so `setup` asks your shell for
`KUBECONFIG` (merged files, `a:b`) and `PATH` (kubeconfig exec plugins: gcloud SDK, asdf/mise shims,
`~/.local/bin`…): the interactive one first, since most set them in `~/.zshrc`, then the login one if that takes over 8 s. `install.sh` passes its own shell's instead. They are
written into the LaunchAgent (`EnvironmentVariables`); with no `KUBECONFIG`, kommandd reads `~/.kube/config`.
After changing either, run `…/Kommand.app/Contents/Resources/bin/kommandd setup`, with `--env KUBECONFIG=… --env PATH=…` to choose them until the next update, which asks your shell again (if it does not answer, the values in place stay)
(only these two keys are accepted; a missing `PATH` falls back to Homebrew's and the system's). On start the top bar opens the Triage tab, making its space on a fresh app home
(`logic/startup.js`). A context whose name contains `prod` is prod; mark any other in the settings
(`⌘,` › Clusters › Production).

## Develop

```sh
cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check
node --test 'mods/kommand/test/*.test.js'
sh scripts/test-install.sh   # install.sh's bundle swap and helpers, on throwaway files
# herdr-app check hangs on a folder under ~/Documents (macOS folder access): check a copy instead
# use the pinned build (a herdr-app on PATH may be older and lack mod APIs such as `checking`)
rsync -a --delete mods/kommand/ "${TMPDIR}kommand-check/" && ~/Applications/Kommand.app/Contents/MacOS/Kommand check "${TMPDIR}kommand-check"
```
