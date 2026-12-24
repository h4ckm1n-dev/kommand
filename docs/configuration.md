# Configuration

Most settings are in the app (`⌘,`) and apply at once. They are kept in:

```text
~/.config/kommand/kommandd/kommandd.toml
```

What you edit by hand counts once the daemon restarts. A file with a mistake is refused, with the reason:

```sh
launchctl kickstart -k gui/$(id -u)/dev.kommand.kommandd
```

## An example with everything

```toml
listen = "127.0.0.1:47390"   # loopback only

[history]
record = "always"    # or "while-open", "off"
days = 14            # 1 to 365
max_mb = 256         # 16 to 4096; the oldest changes go first
git = true           # false: never run git or gh

[clusters.my-context]
mode = "normal"      # or "read-only"
confirm = "normal"   # or "strict"
prod = false
# optional, for the CPU and memory history: "namespace/service:port" (through the API server) or an http:// URL
prometheus = "monitoring/prometheus:9090"
# sealed_secrets = "sealed-secrets/sealed-secrets"   # the controller to trust: namespace/service
# theme = "Catppuccin Mocha"   # shown while this cluster is; only if it is of the half (light or dark) on screen

[[actions]]                      # `!` on a row; opens in a terminal
name = "top"
kinds = ["Pod"]                  # absent: every kind
argv = ["kubectl", "--context", "{ctx}", "-n", "{ns}", "top", "pod", "{name}"]
tag = "read"                     # or "write"; "danger" when absent
key = "alt-t"                    # optional: ⌥ and a letter
# ask = ["branch"]               # typed before it runs; {branch} must then be in argv
# background = true              # no terminal: a notice says how it ended

[[columns]]                      # one more column in a table
res = "v1/pods"
name = "Team"
label = "team"                   # or annotation = "…", or a path in the object (refused on Secrets):
# path = ".spec.containers[*].resources.limits['nvidia.com/gpu']"

[[tables]]                       # the order of a table's columns, and those left out
res = "v1/pods"
# ns = "shop"                    # only there
order = ["Name", "Team", "Status"]
hide = ["IP"]

[[aliases]]                      # a table with a name, in ⌘K
name = "broken"
res = "v1/pods"
ns = "shop"
filter = "!^test-"
faults = true                    # only what is wrong
key = "alt-b"

[[jumps]]                        # where ↵ leads from a kind of yours
from = "acme.io/v1/shops"
to = "v1/pods"
labels = "shop={name}"           # or name = "…"

[thresholds]                     # yellow, then red, in % of the limit or of the node
cpu = [80, 90]
mem = [80, 90]

[debug]                          # the debug pod of a node
cpu = "500m"
memory = "256Mi"
```

## Every option

### General

| Option | Default | Meaning |
|---|---|---|
| `listen` | `127.0.0.1:47390` | Address of the daemon, on `127.0.0.1` only. Leave the port as it is: the app always calls 47390 |
| `home` | `~/.config/kommand` | Where the daemon keeps its files |

### `[clusters.<context>]`

| Option | Default | Meaning |
|---|---|---|
| `prod` | `true` if the name contains `prod` | Production: its own colour, and strict confirmation |
| `mode` | `"normal"` | `"read-only"` refuses changes, shells, attach and port-forwards |
| `confirm` | `"normal"` | `"strict"` asks you to type the name. A production cluster is always strict |
| `prometheus` | none | `"namespace/service:port"`, through the API server, or an `http://` or `https://` address |
| `sealed_secrets` | found | The controller to trust: `"namespace/service"` |
| `theme` | none | A theme shown while this cluster is |

### `[history]`

| Option | Default | Meaning |
|---|---|---|
| `record` | `"always"` | Clusters opened in the last 7 days. `"while-open"` records only with a page open; `"off"` never |
| `days` | `14` | 1 to 365 |
| `max_mb` | `256` | 16 to 4096. The oldest changes go first |
| `git` | `true` | `false` never runs git or gh |

### `[[actions]]`: your own commands

| Option | Meaning |
|---|---|
| `name` | Shown in the list that `!` opens. Used once |
| `argv` | The program and its arguments. There is no shell |
| `kinds` | Where it is offered, such as `["Pod"]`. Absent: everywhere |
| `tag` | `"read"`, `"write"` or `"danger"`, the default. It decides what the cluster's policy allows |
| `key` | `"alt-<letter>"` |
| `ask` | Words to type before it runs: `ask = ["branch"]` fills `{branch}` |
| `background` | `true`: no terminal, a notice says how it ended |

These are replaced, each as a whole argument: `{ctx}` `{ns}` `{name}` `{kind}` `{res}` `{container}` `{col:Status}`.

kubectl and helm must be given `{ctx}`, or the file is refused: they would act on another cluster than the one shown. The `tag` is your word, and Kommand can't check what your command does.

### `[[columns]]` and `[[tables]]`

| Option | Meaning |
|---|---|
| `columns.res` `columns.name` | The table, such as `v1/pods`, and the column's title |
| `columns.label`, `annotation` or `path` | What it shows: one of the three. On Secrets, only a label |
| `tables.res` `tables.ns` | The table, and optionally one namespace |
| `tables.order` `tables.hide` | Columns that come first, columns left out |

### `[[aliases]]`: a table with a name

| Option | Meaning |
|---|---|
| `name` `res` | What you type in `⌘K`, and the table it opens |
| `ns` | A namespace; `""` for all; absent for the one shown |
| `filter` `faults` `key` | Its filter, only what is wrong, `"alt-<letter>"` |

### `[[jumps]]`: where `↵` leads

| Option | Meaning |
|---|---|
| `from` `to` | Two tables |
| `labels` or `name` | How to find the rows: a selector such as `"shop={name}"`, or a field such as `".spec.selector"` |
| `ns` | The field that says the namespace. Absent: the object's own |

### `[thresholds]` and `[debug]`

| Option | Default | Meaning |
|---|---|---|
| `thresholds.cpu` `thresholds.mem` | `[80, 90]` | Yellow, then red, in % of the limit or of the node |
| `debug.cpu` `debug.memory` | none | Limits of a node's debug pod |
| `debug.pull_secrets` | none | Secrets to pull its image from a private registry |
| `debug.volumes` | `false` | `true`: a pod's debug container sees the pod's volumes |

## The app's own files

In `~/.config/kommand/`: `keys.json` for the `⌘` shortcuts, `settings.json` for fonts and theme, and `layouts/kommand.json` for the window. An update replaces that last one, except its opacity.

The files in `~/.config/kommand/plugins/` add a page for a product of your cluster: see [plugins](plugins.md).
