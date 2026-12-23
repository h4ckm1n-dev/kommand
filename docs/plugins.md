# Tools and plugins

`ge` shows a page for each product found on your cluster. Each page is described by one file, a plugin. Nineteen come with Kommand; you can add yours.

| Shipped | Found by | What you can do from it |
|---|---|---|
| Argo CD | `applications.argoproj.io` | Sync with options, refresh, roll back, stop, automatic sync, delete |
| Trivy Operator | `vulnerabilityreports.aquasecurity.github.io` | Read |
| Kyverno | `clusterpolicies.kyverno.io` | Read |
| Falco | Its pods | Read its last 1,000 events, a day at most |
| Argo Rollouts | `rollouts.argoproj.io` | Promote, promote fully, stop and go back, try again, pause, resume, restart |
| Flux | Its Kustomizations, HelmReleases or GitRepositories | Apply now, read a source again, force a release, pause, resume |
| Velero | `backups.velero.io` | Back up now, restore, delete a backup, pause, resume |
| CloudNativePG | `clusters.postgresql.cnpg.io` | Back up now, restart, pause, resume |
| External Secrets | `externalsecrets.external-secrets.io` | Copy a Secret again now |
| KEDA | `scaledobjects.keda.sh` | Pause, resume |
| Longhorn | `volumes.longhorn.io` | Take a snapshot, close a node to new copies and open it |
| cert-manager | `certificates.cert-manager.io` | Renew now |
| Gateway API | A Gateway: its kinds alone are not enough, k3s brings them to every cluster | Read |
| Prometheus Operator, VictoriaMetrics, Sealed Secrets, Traefik, Vertical Pod Autoscaler, k3s | Their own kinds | Read |

A product that isn't there has no page. One without objects in Kubernetes, such as Grafana or Vault, can't have one.

### What waits

| Product | Why |
|---|---|
| Istio, Cilium, Linkerd | What matters is their traffic, which is not in their objects |
| Karpenter, Cluster API | Their objects are the nodes: they belong with Nodes, not on a page aside |
| Crossplane | Its kinds differ on each cluster, and a plugin names its kinds in advance |
| Rook Ceph, Strimzi, Tekton, Knative | They would fit. Nobody has tried a page on a real one yet: a pull request is welcome |
| Switching the primary of a CloudNativePG database | `kubectl cnpg promote` checks the pods first, which a file can't do |

## Add a plugin

1. Put its file in `~/.config/kommand/plugins/`, for example `kafka.toml`.
2. Open a cluster that has the product. The page appears within a minute, without a restart.

To remove it, delete the file. A file named as a shipped plugin (`argocd.toml`) takes its place, with the limits below. A file with a mistake is left out, and the Tools page says why.

**Is it safe to use someone else's?** A plugin holds no code. It can't read Secrets, run a command or call an address. It changes only objects of the product it is for, each time after a confirmation that shows what will be sent; anything else is refused, even if the object changed in between. A read-only cluster refuses every change.

A file you add has three more limits. All its actions are marked `danger`, and the confirmation names the file. It changes objects of one API group only. And it can't act on products through which one can change the whole cluster, such as Argo CD, Velero, Kyverno, Flux, Crossplane or k3s' Helm charts: only shipped plugins do.

That list can't know every product. An operator may do a lot from one small object, such as starting pods of any image. Read a plugin's `[[actions]]` before you use it on production, and read what the confirmation shows, not only its description.

## A complete example

Strimzi runs Kafka. This file gives it a page, with two actions. Put it in `~/.config/kommand/plugins/kafka.toml`.

```toml
name = "Kafka"
about = "The Kafka clusters Strimzi runs, and what it holds back"
every = 30

[detect]
kinds = ["kafkas.kafka.strimzi.io"]

[sources.clusters]
kinds = ["kafkas.kafka.strimzi.io"]

[[cards]]
title = "Clusters"
from = "clusters"
opens = "Clusters"
parts = [
  { label = "ready", tone = "ok", when = { path = ".status.conditions[?(@.type=='Ready')].status", is = ["True"] } },
  { label = "not ready", tone = "bad", when = { path = ".status.conditions[?(@.type=='Ready')].status", not = ["True"] } },
]

[[tables]]
title = "Clusters"
from = "clusters"
sort = ["!READY", "NAME"]
empty = "No Kafka cluster."
columns = [
  { name = "NAME", path = ".metadata.name" },
  { name = "IN", path = ".metadata.namespace" },
  { name = "READY", path = ".status.conditions[?(@.type=='Ready')].status", tones = { True = "ok", "*" = "bad" }, no = "not yet" },
  { name = "STATE", path = ".metadata.annotations['strimzi.io/pause-reconciliation']", tones = { true = "warn" }, yes = "paused", no = "on" },
  { name = "VERSION", path = ".status.kafkaVersion | .spec.kafka.version" },
]

[[tables.sections]]
title = "Cluster"
columns = [
  { name = "Why", path = ".status.conditions[?(@.type=='Ready')].message" },
  { name = "Warnings", path = ".status.conditions[?(@.type=='Warning')].message", tone = "warn" },
]

[[tables.sections]]
title = "Listeners"
each = ".status.listeners[*]"
columns = [{ name = "NAME", path = ".name" }, { name = "ADDRESS", path = ".bootstrapServers" }]

[[actions]]
name = "Pause"
key = "p"
tag = "write"
on = ["kafkas.kafka.strimzi.io"]
does = "Strimzi applies no change to this cluster until you resume. Kafka keeps running."
refuse = [{ when = { path = ".metadata.annotations['strimzi.io/pause-reconciliation']", is = ["true"] }, say = "It is already paused." }]
patch = { metadata = { annotations = { "strimzi.io/pause-reconciliation" = "true" } } }

[[actions]]
name = "Resume"
key = "r"
tag = "write"
on = ["kafkas.kafka.strimzi.io"]
does = "Strimzi applies what changed meanwhile."
refuse = [{ when = { path = ".metadata.annotations['strimzi.io/pause-reconciliation']", not = ["true"] }, say = "It is not paused." }]
patch = { metadata = { annotations = { "strimzi.io/pause-reconciliation" = "{null}" } } }
```

The [shipped plugins](../kommandd/plugins) use the same format. Start from the closest one.

## The format

### Top

| Field | |
|---|---|
| `name` | Its name in the sidebar |
| `about` | One line under the title |
| `every` | Seconds between two readings while the page is open, 5 to 3600. 30 if absent |
| `area` | `"security"` puts its figures on Security's overview too |
| `[detect]` | `kinds`, or `pods` (a label selector). One match is enough. In a file you add that has actions, all the kinds share one API group. `used = true`: only if there is an object of these kinds, for those that come with every cluster |

### `[sources.<name>]`: what to read

| Field | |
|---|---|
| `kinds` | Kinds to list, as `plural.group`. One the cluster doesn't have is left out. In a namespace, those for the whole cluster are still read. Never Secrets |
| `logs`, `container` | Or the log of the pods with this label selector, each line being a JSON object |
| `each` | A row per element of this list, instead of one per object. `^.` then reads the object: `^.metadata.name` |
| `running` | Leaves out what belongs to a ReplicaSet or a Job with no pod left |

### Paths

`.spec.source.repoURL`, `.spec.list[*].name`, `.metadata.labels['app.kubernetes.io/name']`, `.status.conditions[?(@.type=='Ready')].status`. `.a | .b` takes the first that has a value.

A **test** is a path and one of `is = [...]`, `not = [...]`, `there = true` or `false`. `and = {...}` adds a second test that must pass too.

A **tone** is `bad`, `warn`, `ok` or `dim`. `tones = { Failed = "bad", "*" = "warn" }` gives one per value, `*` being any other.

### `[[cards]]`: the figures on top

| Field | |
|---|---|
| `title`, `from` | Its name and its source |
| `by`, `tones` | A part per value of this field |
| `parts` | Or these: `label`, `tone`, and `when` (counts the rows that pass) or `sum` (adds a field up) |
| `fresh`, `stale_days` | A date field. The card says the latest, and warns after so many days (7) |
| `covers` | `true`: says how many running workloads have one |
| `opens` | The table it opens |

A figure is green only if the reading is recent and complete: one source not read, and none is. Nor when an API of the product did not answer: the page says so.

### `[[tables]]`

| Field | |
|---|---|
| `title`, `from`, `columns` | |
| `sort` | `NAME`; `-FIGURE`, largest first; `!STATE`, worst tone first |
| `group` | A row per value of this field |
| `only` | A test the rows must pass |
| `empty` | What to say when there is none |

A column has a `name`, a `path`, and if needed:

| Field | |
|---|---|
| `as` | `age` (a date), `short` (8 characters), `image` (without its registry), `bytes` |
| `tones`, `tone` | Per value; or for a figure above 0 |
| `yes`, `no` | Said instead of the value, and when there is none. With `yes`, `false` counts as none |
| `count`, `sum` | In a grouped table: how many rows have one of these values; their total |

Put the most useful columns first: the last ones give way in a narrow window.

`[[tables.sections]]` is the detail of the selected row. Without `each`, a line per column; with it, a table with a line per element. `object = { kind, group, namespace, name }`, all paths, says which object a line stands for, so that `↵` opens it.

### `[[actions]]`

| Field | |
|---|---|
| `name`, `key`, `does` | Its name, one letter, and what will happen in a sentence |
| `on` | The kinds it is for, from the API group of `[detect]` |
| `tag` | `write`, or `danger`, which is the default. What deletes is always `danger`, and so is all that a file you add does |
| `refuse` | Tests that make it impossible, each with what to `say` |
| `options` | What to ask first |

It does exactly one thing:

| Field | |
|---|---|
| `patch`, `add_finalizers`, `remove_finalizers`, `delete` | Changes the object, or deletes it |
| `create` | Makes a new object of the product in the same namespace. Its `apiVersion` and `kind` are written in full |
| `status` | Changes its status, for the products that are asked things there |
| `condition` | Sets one condition of its status, and keeps the others |

The letters `a b d g h i j k l q y v G N` are the page's own.

In `patch`, `status` and `create`, `{.spec.x}` is a field of the object, `{name}` an option, `{name.field}` a field of what was chosen, `{null}` nothing, which removes a field, and `{now}` the time it is sent. In `show`, `{.}` is the element itself.

An option has a `name` and a `label`. It is a switch (`on = true` to start on), or a list with `pick` (its path), `show` (how each reads, `"{.kind} {.name}"`), `value` (what each gives) and `many`.

## Share one

Open a pull request that adds the file to `kommandd/plugins/` and its line to `SHIPPED` in `kommandd/src/plugins/mod.rs`. Try each action on a throwaway cluster first, and say so.
