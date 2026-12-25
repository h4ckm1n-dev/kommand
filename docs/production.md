# Running production with Kommand

For the administrator who is responsible for the cluster. Every key is in the [keyboard reference](keyboard.md).

## Before you point it at production

1. **Mark the cluster.** `⌘,` › Clusters › Production. Only contexts whose name contains `prod` are marked by default.
2. **Choose its mode.** Read-only is a good start: Triage, Applications, Timeline, logs and YAML all work.
3. **Use the right credentials.** Kommand can do what your kubeconfig can do, no more. A read-only role in the cluster is a stronger guard than any setting here.
4. **Add Prometheus** if you have it, for CPU and memory beyond the last 20 minutes.

```toml
[clusters.live-eu]
prod = true
mode = "read-only"
prometheus = "monitoring/prometheus:9090"
```

### What each setting allows

| | Normal | Strict, or production | Read-only |
|---|---|---|---|
| Read, logs, YAML, describe | Yes | Yes | Yes |
| Shell, attach, port-forward, debug | Yes | Type the name | Refused |
| Change or delete | Confirm | Type the name | Refused |
| Your own `[[actions]]` | By their tag | By their tag | Only `tag = "read"` |

Production is always strict, even with `confirm = "normal"`. For several objects at once, you type their number: `3 objects`. A port-forward that listens beyond this Mac counts as a change. The Terminal page's local shell is outside this policy: it is your own shell.

## On call

**Something is wrong**

1. `gi` opens Triage. The most pressing problem is first.
2. Read its cause, then the changes listed before it. They are leads, not proof.
3. `l` for logs, `p` for those before the crash, `r` for the raw status.
4. `h` opens the last change in Timeline, with its diff.
5. Fix it in git when Argo CD manages the object: the dialog tells you. A live change may be reverted by the next sync.
6. To hand it to a coding agent, `c` copies a prompt. Read it first: masking can miss a secret with an ordinary name.

**A deployment went wrong**

- `u` on the workload undoes the rollout; `u` in Helm rolls the release back.
- In Timeline, `z` puts an object back as it was before a change, after a diff. Secrets can't: their values were never kept.

**A node needs maintenance**

1. On the node, `ctrl-o` shows the drain plan. Nothing moves yet.
2. Read what is lost and what can't restart elsewhere. On a small cluster with local volumes, that can be most pods.
3. Accept, and follow the progress. A blocked disruption budget waits; it is never bypassed.
4. `o` reopens the node afterwards. Kommand leaves it cordoned.

The plan doesn't look at anti-affinity, topology spread or `hostPath` data.

## Routine checks

| When | Where | Look for |
|---|---|---|
| Daily | Triage | Anything new; certificates close to expiry |
| Weekly | Security › Hygiene | Privileged containers, missing limits and probes |
| Weekly | Timeline, `D` | Objects that differ from git |
| Before a Kubernetes upgrade | Security › Hygiene | API versions removed soon |
| Before a release | Security › Images | Known vulnerabilities |

## What it costs the cluster

- At most 24 watches per context, plus one small request every 15 s while recording.
- While a window looks at the cluster: the objects of the backup and storage tools found, the autoscalers and the active alerts every minute, and the disk and CPU figures and start times of each node every 5 minutes. With no window open, the history still asks each node every 5 minutes, to count its restarts.
- A tool's page is read again every 15 s to 5 minutes depending on the tool, only while it is open. Trivy's lists all its reports, 100 at a time.
- Recording goes on with no window open, for contexts used in the last 7 days. `record = "while-open"` or `"off"` changes that.
- Following 200 containers at once cost the API server about a quarter of a core and 110 MB on a local cluster.

## Your data

| What | Where | Notes |
|---|---|---|
| History | `~/.config/kommand/kommandd/history/history.db` | Mode 0600; 14 days or 256 MB by default |
| Daemon settings | `~/.config/kommand/kommandd/kommandd.toml` | Worth backing up |
| App settings, keys, layout | `~/.config/kommand/` | Worth backing up |
| Daemon logs | `~/.config/kommand/kommandd/logs/` | |
| Token and history key | macOS Keychain, service `Kommand` | Without the key, the history can't be read |

Secret values never reach the history: it keeps key names and keyed marks. Elsewhere, masking goes by names (`password`, `token`, `api_key`…), so a credential under an unusual name may be stored in clear. Treat `history.db` as sensitive. The exact rules are in the [technical reference](reference.md).

Lines read in Logs stay in memory until you save them.

## Troubleshooting

| You see | Do |
|---|---|
| The daemon doesn't answer | `launchctl kickstart -k gui/$(id -u)/dev.kommand.kommandd`, then read its logs |
| A cluster can't be reached | Check the VPN, then `kubectl --context <name> version`. Kommand gives up connecting after 5 s |
| Login fails here but works in your shell | The daemon has an old `PATH` or `KUBECONFIG`: run `/Applications/Kommand.app/Contents/Resources/bin/kommandd setup` |
| No CPU or memory columns | metrics-server is missing; the page says why |
| Applications stays empty | It waits for pods, workloads and Argo CD to be read once, because partial groups would be wrong |
| A change is refused as out of date | Someone changed the object since you opened it: open it again |
| A Helm release stays `pending` | The Mac stopped during the change: roll back with `u` |
| Settings edited by hand have no effect | Restart the daemon |

`scripts/check-bundle.sh` checks the whole installation and changes nothing.

## Update and remove

Update: replace the app in Applications, or get the new sources and run `scripts/install.sh`. Settings, keys and history are kept.

Remove, after changing the path if your app is in `~/Applications`:

```sh
/Applications/Kommand.app/Contents/Resources/bin/kommandd agent uninstall
```

Then move the app to the Trash. Two Keychain items stay, `kommandd-token` and `kommandd-history-key`, both under the service `Kommand`. `~/.config/kommand` holds your settings and history: delete it only if you want them gone.
