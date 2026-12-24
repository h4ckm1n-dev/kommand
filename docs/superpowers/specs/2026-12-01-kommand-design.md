# Kommand — design

Status: draft for approval · 2026-12-01 · working name "Kommand" (final name TBD)
Visual reference: design canvas https://claude.ai/artifact/1ggz8gJgQzER8yQJWm31yM (artboard "★ Synthèse" is the target; A/B/C and "Assistant" detail each part).
The Assistant, its MCP server and its pull requests were built (M3), then removed on 2026-12-23: of little use here. What follows about them is history.

## 1. Intent

A Kubernetes administration app for **cluster administrators**. It does everything k9s and Freelens do, but its philosophy is different: **it explains instead of listing**. It answers an admin's three real questions:

1. *What is wrong right now, and why?* → **Triage**
2. *What is this application made of, and is it healthy?* → **Applications**
3. *What changed?* → **Chronologie**

Plus a 4th: *help me fix it* → **Assistant** (Claude Code or Codex, connected to the cluster).

It is **our own product**: k9s and Freelens are only the benchmark for what "complete" means. No code, config or plugin is reused from them. It launches from its own Dock icon.

## 1b. Design principles (owner, 2026-12-01)

Kommand is **centred on the cluster administrator**: the person who runs the cluster *and* has access to its GitOps repo. Developers are a secondary audience. Everything must be logical, obvious and easy for that admin first.

- **One question per screen.** Triage = what's wrong, Applications = what is it made of, Chronologie = what changed. If a screen needs explaining, it's wrong.
- **The next action is always on screen.** Key hints are shown next to what they act on. No hidden modes. The same key does the same thing everywhere (`l` logs, `s` shell, `e` edit, `d` describe, `↵` open).
- **Repo-aware by default.** Every object shows where it comes from (Argo app, repo path, commit). For a GitOps-managed object, the default fix is **Open PR**. Live apply is the secondary choice, and it warns plainly when Argo would revert the change (self-heal) or mark the app out of sync.
- **Plain words.** Problems are explained with their cause in a sentence ("the secret has no key `url`"), not only raw status codes. The raw status is still one key away.
- **Developer-friendly without clutter.** Scoping a view to an app or namespace, following its logs, opening a shell: each is one action.

## 2. Audience and rollout

- Designed as a **public product** (any admin, any conformant cluster).
- First releases are used and tested by its authors on macOS against a production cluster (k3s, Argo CD, cert-manager, sealed-secrets, Kyverno) and `orbstack`.
- Nothing specific to that cluster in the core.

## 3. Goals / non-goals / anti-goals

**Goals**
- The four views above, plus a full resource browser (every API resource including CRDs), terminals (exec, logs, shell), and the k9s/Freelens feature inventory in §8, in milestones.
- Live data (Kubernetes watches), not polling.
- A recorded history so "what changed" can be answered precisely (diffs between two moments).
- Adding a feature = adding a mod or a backend module, without touching the rest.
- Safe by default on production clusters.

**Non-goals (for now)**: Windows; a web UI; third-party plugin marketplace; reimplementing Helm templating (writes go through the `helm` binary).

**Anti-goals** (failure even if it technically works)
- Slower or laggier than k9s on a cluster with thousands of pods.
- A destructive action on the wrong cluster because the context wasn't obvious.
- The assistant changing the cluster without an explicit human click.
- "Complete" on paper but shallow: a feature ships only when it handles the admin's real case.
- A fork of herdr-app that drifts so far upstream fixes can't be taken.

## 4. Approaches considered

**UI base**

| | Approach | Trade-off |
|---|---|---|
| — | Rust TUI (ratatui) in a Ghostty window | First idea. Dropped by the user in favour of Herdr: we'd rebuild terminals, layout, panes and chrome that Herdr already has. |
| **✅ chosen** | **herdr-app** (Rust + GPUI desktop app, JS mods) | Real terminals, panes, tabs, palette, theming and agent handling come for free; our screens are mods. Cost: follow herdr-app's mod API and releases. |

**Data layer**

| | Approach | Trade-off |
|---|---|---|
| A | Mods call `kubectl … -o json` | No backend, but polling only, no history (no real Chronologie), triage logic in JS. |
| **B ✅ chosen** | **`kommandd`, a Rust daemon (kube-rs) on the Mac**, mods talk to it over HTTP | Live watches, triage engine in Rust, local SQLite history. |
| C ✗ dropped | The same binary also deployed in the cluster for 24/7 history | First picked ("B then C"), then **dropped by the owner for security**. A cluster-wide reader is a prime target: its token and history DB map the whole cluster, and RBAC can't grant Secret metadata without the values. Owner's rule: **like k9s, nothing is installed in the cluster.** Kommand is a client that uses the admin's kubeconfig. |

The mods only speak HTTP to kommandd.

## 5. Architecture

```
Kommand.app (herdr-app + our mods, Catppuccin Mocha)
  ├─ mods (JS): Triage · Applications · Chronologie · Ressources · Assistant · Settings · bar / sidebar / ⌘K
  ├─ herdr terminals: kubectl exec / logs -f / debug shells / helm / k9s-style raw views if wanted
  └─ HTTP + bearer (127.0.0.1) ──▶ kommandd (Rust, one binary, one SQLite file, on the Mac)
                          one process for all kube contexts, the admin's own kubeconfig credentials
                          kube-rs watches → state cache → triage engine → history recorder → HTTP API + MCP server
Nothing runs in the cluster.
Assistant: `claude -p` / Codex CLI with kommandd's MCP server (read-only tools)
```

### 5.1 kommandd (Rust)
- Stack: `tokio`, `kube` / `kube-runtime` / `k8s-openapi` (with `ws` for exec/port-forward where the daemon does it), `axum` for HTTP, `rusqlite` (or `sqlx` sqlite) for storage, `tracing` for logs.
- **Discovery** of all API resources (CRDs included) per context; **generic tables** via server-side printing (`Accept: application/json;as=Table;g=meta.k8s.io;v=v1`), so any resource is browsable with sensible columns.
- **Watches**: always-on watches for the kinds the triage, apps and history need (pods, workloads, nodes, events, services, ingresses, secrets (read in full, since a watch of metadata alone can't tell which value changed; values go through memory only, the history keeps key names and keyed marks), configmaps, PVCs, certificates, Argo apps, SealedSecrets, HelmRelease secrets…); on-demand watches for whatever the Ressources view opens.
- **Triage engine**: rules turn state into ranked **incidents** (crash loops, pending pods, image pull errors, node pressure, cert expiry/renewal failure, Argo out-of-sync/degraded, failed jobs, PVC near full…). Each incident carries a **cause chain** built from object references (pod → secret/configmap → sealed secret → Argo app → commit) and from the history (what changed just before).
- **App model**: groups resources into applications: Argo Application › Helm release › `app.kubernetes.io/*` labels › namespace fallback. Builds the relation graph (Ingress → Service → workloads → Pods; config; PVC → PV; Certificate → Secret).
- **History** comes from several sources, so it doesn't depend on anything running in the cluster:
  - **Recorded live** while kommandd runs: every change to the recorded kinds, stored as a diff (resourceVersion, time, actor when managedFields shows one, old/new), plus events and restarts.
  - **Rebuilt from what the cluster and git already keep**, which covers the hours when the Mac was off: Argo sync history with commits, plus the git log and diffs of the Argo source repo (read through the user's own git/`gh` access); Helm release revisions; Deployment ReplicaSet and StatefulSet/DaemonSet ControllerRevision history; current events.
  - **Drift**: live state compared with git shows manual changes made while nobody was recording.
  - Secret *values* are never stored, only key names and a hash, so a key rename is visible without leaking data. The SQLite file stays on the Mac, `0600`. Retention is configurable (default 14 days). The Chronologie view marks the time ranges with no live recording.
- **Actions API**: the mutating operations (scale, restart, delete, edit/apply with server-side dry-run first, rollback, cordon/drain, Argo sync, cert renew…). Each action is tagged `read`, `write` or `danger` (see §7).
- **MCP server** (stdio and HTTP) exposing **read-only** tools to the assistant: list/get/describe, logs (incl. previous), events, incidents, app graph, history/diff, secret key names (never values), `can-i`.
- **Runtime**: kommandd runs on the Mac, binds 127.0.0.1 only, bearer token in the Keychain.
  - It acts with **the admin's own kubeconfig credentials**, like k9s. Kubernetes RBAC decides what is possible, and audit logs see the real person.
  - Supervised by a per-user **launchd LaunchAgent** (`KeepAlive`), installed on the app's first run. The mod API can't run long-lived processes (`exec` is capped at 10 min), and patching herdr-app for this would be fork drift.
  - Terminal panes (`kubectl exec`, `logs -f`, `helm`, `kubeseal`) use the same kubeconfig directly.

### 5.2 Mods (JS, herdr-app mod API)
- One mod per view (Triage, Applications, Chronologie, Ressources, Assistant, Settings) plus the chrome (top bar with context + health counts + ⌘K, sidebar with views / apps / clusters).
- The look follows the canvas: **Catppuccin Mocha**, JetBrains Mono, a window at 80 % opacity by default (`window_opacity` in the layout; views take their backgrounds from `theme()` so it shows), mauve accent for actions, peach for the prod context, red/yellow/green only for state.
- Terminal work (exec, `logs -f`, debug shells, `helm`, `$EDITOR`) opens **real herdr terminal panes** (`terminal.open`), not re-implemented viewers. Rich log views (multi-pod, search) are a mod over kommandd's log stream.
- **Live updates = short polling or long-poll under 30 s.** A mod's `fetch` buffers the whole response, times out at 30 s and caps the body at 8 MiB, so SSE/streams are impossible. kommandd offers `GET …?since=<rev>&wait=20s` (it returns as soon as something changes) and **paged, delta-only** tables, so 5,000 pods never come in one body. Poll only while the view shows. Validate the latency target with a spike in M0.

### 5.3 Assistant
- Providers **Claude Code** (`claude -p`, stream-json) and **Codex**, signed in with the user's own account; the selected incident/object goes into the prompt as context.
- The agent gets kommandd's MCP server, read-only. It **proposes**; a proposal is a diff + evidence + server-side dry-run result, and the human chooses **Open PR** (GitOps-managed object: commit to the Argo repo), **Apply** (direct, `write` rights needed) or **Reject**.
- **Open PR scope, v1**: GitHub only, through the user's `gh` CLI login; Argo apps whose source is plain manifests or Kustomize (our production cluster's case). Live object → file: the Argo app's `repoURL` + `path`, then the file whose YAML has the same kind/namespace/name. If nothing matches, show the diff and let the user pick the file. Helm-values sources, GitLab and others come in M6.

### 5.4 Packaging
- **From M0**, `Kommand.app` is **built from source**, a pinned herdr-app tag plus our own patches, with **the updater off**. That avoids the risk that a copied Herdr release binary replaces the app with plain Herdr on restart. It has its own name, icon, app home and `hc` session, our mods as embedded defaults, and `kommandd` inside the bundle.
- The patches are **our own**, and Kommand **keeps terminals** (tabs, panes). Today it is one patch in this repo, `app/patches/window-opacity.patch` (see-through window: the owner's herdr-app PR #1007 and its focused-terminal follow-up, ported to v0.1.18), applied by `scripts/install.sh`; drop it once a pinned tag has `window_opacity`. We keep that series small and rebasable on a pinned herdr-app tag, and branding patches that both products need are shared where they apply cleanly.
- **M6 (public)**: the rest of the standalone recipe (no Herdr strings, telemetry or CLI link, `hc` bundled, signing), with the Apache 2.0 attribution kept.

## 6. Configuration
- App side: herdr settings/keys/theme files in the app home, plus our Settings panel (clusters and their backend, assistant provider, safety per cluster).
- kommandd: `kommandd.toml` (listen address, contexts, retention, recorded kinds, triage rule thresholds, custom actions and columns).
- kubeconfig: standard loading (`KUBECONFIG`, merged files, exec auth plugins).

## 7. Safety rules
- Actions are tagged **read / write / danger**. `danger` = delete, drain, force, rollback, uninstall, exec into prod, anything bulk.
- Per cluster: `mode = read-only | normal`, `confirm = normal | strict`. **A cluster with no setting is `normal` with `strict` confirmation if its name or context matches `prod`.** (builder's call, adjustable)
- `read-only` blocks every `write` and `danger` action **and** exec/attach/port-forward/debug shells and custom actions not explicitly marked `read`.
- Every `write`/`danger` confirmation names **cluster + namespace + object(s)**; `strict` makes you type the object or cluster name.
- Edits always go through a server-side dry-run with a diff before the real apply.
- The prod cluster is coloured (peach) in the top bar and sidebar.
- The assistant never mutates: only the human's click on a proposal does.
- Nothing is installed in the cluster. kommandd binds 127.0.0.1 only and requires its bearer token. Every read and change uses the admin's own credentials (§5.1).
- The safety rules are enforced **in kommandd** (the Actions API refuses), not only in the UI.

## 8. Feature inventory and milestones

Each milestone is usable on its own. ✱ = beyond k9s/Freelens.

**M0 — Skeleton you can launch**
- `Kommand.app` with icon, Mocha theme, sidebar, top bar, ⌘K.
- `kommandd local` started by the app; contexts and namespace switch.
- Ressources view: discovery + generic table for every resource, live; filter (text/regex/label selector), sort, YAML, describe, delete.
- Terminal pane: exec shell, `logs -f`.
- Safety rules of §7 in place from day one.

**M1 — Triage** ✱
- Incidents engine (first rule set: crash loops, pending, image pull, OOMKilled, node pressure/not ready, failed jobs, cert expiry, Argo degraded/out-of-sync).
- Triage view with cause chains and actions; health counts in the top bar.
- Day-to-day ops: logs (previous, all containers, multi-pod, search), edit with dry-run diff, scale, restart, rollout history/undo, port-forward manager, events.
- A prompt to fix it (`c`, 2026-12-23): all that is known of a problem in one text to paste in Claude Code or Codex.

**M2 — Applications** ✱
- App model + relation graph; Applications view (ingress → workloads → config → cert → storage); app-wide logs/restart/sync.
- Metrics: metrics-server CPU/MEM, % of requests/limits; sparklines; optional Prometheus history.
- Nodes: cordon/uncordon/drain, taints, node debug shell; pod ephemeral debug container.

**M3 — Assistant** ✱
- MCP server in kommandd; assistant mod with Claude Code and Codex; proposals (Open PR / Apply / Reject).

**M4 — Chronologie** ✱
- Live recorder + rebuilt history (Argo/git, Helm, ReplicaSet/ControllerRevision, events) + drift against git.
- Chronologie view: lanes per app, cursor, diff at a moment, compare two moments, "go back to before", time ranges without live recording marked.

**M5 — Ecosystem, Helm, security**
- Helm: releases, values, history, rollback/uninstall/upgrade (via `helm`), repos.
- Argo CD (sync, refresh, diff), cert-manager (renew), sealed-secrets (seal via `kubeseal`), Kyverno PolicyReports.
- RBAC: can-i, SA effective permissions, who-can ✱ (computed); secret decode with explicit reveal; image scans via `trivy`/`grype`; built-in hygiene checks ✱ (no limits, `:latest`, no probes, privileged, deprecated APIs).
- Custom actions/columns from `kommandd.toml`.

**M6 — Public release**
- Standalone app build (§5.4), Linux build, docs, public release, compatibility matrix (k3s, kind, EKS, GKE, AKS).

**Daily essentials — what k9s does that Kommand must do** (owner's request, 2026-12-22; audited on 2026-12-23 against k9s' source at `d09a731`; before the final pass). The seven lots are done in code and tests, and their screens were seen once in the app against `orbstack` (CPU and memory with simulated figures: no metrics-server there); the cluster tests, a real drain included, pass there. Fields were tried by replaying the events the host sends (focus, a change a letter, submit), not with a real keyboard.

Already there: read and edit in nvim (`n`, `ctrl-e`, `ctrl-l`), who uses a Secret, ConfigMap or claim (`uses`), logs since / timestamps / search / save / all pods together, run or suspend a CronJob, change an image, copy files (`download`, `upload`), Kubernetes' short names in ⌘K, debug pod and node, image scan, hygiene, who-can, ServiceAccount rights, relations (Applications, for `:xray`).

| Lot | Need | In k9s | In Kommand | Status |
|---|---|---|---|---|
| 1 Navigation | Follow the chain down | `↵` | `↵` opens what the object leads to: workload, Service, Job, Node, Namespace → pods; CronJob → jobs; autoscaler → its workload; Certificate, SealedSecret → the Secret. Elsewhere the YAML; `y` is always the YAML | **done** |
| 1 | Go back up | `shift-j` owner, `o` node | `gu` what made it, `go` its node; `Esc` goes back along the path, shown above the table | **done** |
| 1 | Containers of a pod | container view | `↵` on a pod: state, restarts, image, CPU and memory, ports; logs, shell and forward of one container | **done** |
| 1 | History of pages | `[` `]` `-` | `gb` goes back through the pages, `gB` forward again | **done** |
| 2 Tables | Only what is wrong | `ctrl-z` | the same key on every table, with the count of rows hidden | **done** |
| 2 | Inverse and loose filter | `/!x`, `/-f x` | the same, in the filter field | **done** |
| 2 | Copy a name, a namespace | `c`, `n` | `gy` the name, `gY` namespace/name, and a short notice | **done** |
| 3 Several objects | Mark rows, a range | `space`, `ctrl-space` | `x` marks, `ctrl-x` a range (`space` enlarges a section here); then delete, restart, scale, cordon: each object named in the dialog, the policy checked for each | **done** |
| 4 Create | From a file or from scratch | `:dir` | `ctrl-y`: YAML typed, or a file, folder or kustomization of this Mac; server dry run first, then the confirmation; `ctrl-d` there deletes the same objects | **done** |
| 5 Actions | Attach | `a` | a terminal on the main process; refused on a read-only cluster | **done** |
| 5 | Port-forward | `shift-f` | also on a Deployment, StatefulSet, DaemonSet; the address to listen on; ports preset by annotation | **done** |
| 5 | Scale any kind that can | `s` | through the `scale` subresource, custom resources included | **done** |
| 5 | Options of a delete | `ctrl-d` | propagation, and force on any object, said in plain words | **done** |
| 5 | Options of a drain | `r` | grace period and timeout (`o` in the plan). Bypassing the disruption budgets: not done on purpose, it is what the plan protects from | **done** |
| 5 | Who uses it, more kinds | `u` | ServiceAccount, PriorityClass | **done** |
| 5 | Rights of a User or Group | `:user`, `:group` | in Security, as for a ServiceAccount | **done** |
| 6 Overviews | Cluster pulse | `:pulse` | a line in Triage: nodes ready, CPU and memory used and asked for, warning events of the last hour. No trend without metrics-server | **done** |
| 6 | Every workload in one table | `:workload` | "All workloads" in the sidebar and ⌘K | **done** |
| 7 Your own | Columns | `views.yaml` | a path in the object (GPU included), a label or an annotation; the order and hidden ones, per namespace | **done** |
| 7 | Actions | `plugins.yaml` | `⌥` and a letter of its own, values asked before, in the background, the container and a column as arguments | **done** |
| 7 | Aliases, hot keys | `aliases.yaml`, `hotkeys.yaml` | a name in ⌘K, and `⌥` and a letter, for a kind with its namespace and filter | **done** |
| 7 | Jumps between custom resources | `jumps.yaml` | the owner's own `↵`, in `kommandd.toml` | **done** |
| 7 | Smaller ones | — | theme per cluster (one of the half, light or dark, on screen), CPU and memory thresholds, GPU columns, a table saved as CSV (`⌘S`), managedFields (`m` in the YAML), a context renamed or removed (settings), the debug pod's limits, volumes and pull secrets | **done** |

Left out on purpose: HTTP benchmarks, screen dumps, skins, node shell over SSH; deleting without a confirmation (`ctrl-k`), against "safe by default"; Popeye, which Security › hygiene answers.

**Final pass — every screen, seen and judged** (owner's request, 2026-12-22; page by page, each as soon as it is finished and merged; all done before M6 is published)
- Scope: every view (Triage, Applications, Chronologie, Ressources, Helm, Sécurité, Assistant), the dialogs, and in Ressources the table of each main kind (Pods, Nodes, Deployments, Services, PVCs, Jobs, Events, Certificates…).
- Loop per screen: capture → critique → improve → capture again → validate, with the `unslop` and `dashboard-design` skills (`dataviz` for the charts). A screen is done when a fresh reviewer, given only the capture, can say what needs attention and what to do next.
- Each table gets a summary of its own, drawn from what that kind is about: donuts for shares (pod states, sync states), bars against requests/limits for capacity, sparklines for trends, a timeline for events and jobs, a countdown for certificates. It must look good **and** answer an administrator's question; a chart that answers none is removed.
- Kept from §1: one question per screen, red/yellow/green only for state, every figure also readable as text, `theme()` backgrounds at 80 % opacity, no slowdown at 5,000 pods.

## 9. Testing and quality
- kommandd: unit tests for triage rules, app grouping, cause chains, diffing (fixtures as YAML), API contract tests; integration tests against a throwaway `kind` cluster in CI (GitHub Actions).
- Mods: `node --test` against a stubbed host, plus `herdr-app check` (herdr has no mod test runner of its own).
- Performance: 5,000 pods — Triage and Ressources stay responsive (input → render < 100 ms), kommandd memory bounded.
- Manual acceptance per milestone on `orbstack` (everything, including destructive actions) and the production cluster (read-only unless §11 says otherwise).
- Dependabot for both Cargo and the mods.

## 10. Left to the builder
- Repo layout (one repo with `kommandd/`, `mods/`, `app/` is the expectation).
- HTTP API shape (within §5.2's long-poll + paging constraint), SQLite schema.
- Triage rule thresholds and the exact first rule set beyond §8 M1.
- Which herdr-app version to pin.
- Port-forwards live in kommandd local (so they survive closing a pane, not quitting the app).

## 11. Owner decisions
- **License** (2026-12-24): source available, **Apache 2.0 with the Commons Clause**: free to use, copy and change, not to sell. herdr-app stays Apache 2.0.
- **Name**: **Kommand** for the repo, the app and `kommandd` (availability on crates.io, Homebrew and GitHub checked before M6).
- **Nothing in the cluster, like k9s** (2026-12-01): the in-cluster recorder (option C) is dropped for security; see §4.
- **Acceptance on production = sandbox namespace**: reads everywhere. Changes during testing (scale, restart, edit, delete, Argo sync) only in a dedicated test namespace (`kommand-sandbox`, created for this). Never a node drain. Everything, including deletions, is tested on `orbstack`.

## 12. Done when
Kommand runs from its Dock icon against production and `orbstack`, and every item in §8 either ships or sits on the agreed roadmap. A milestone is done when its features work on `orbstack`, are checked on production within §11's limits, and its tests pass.
