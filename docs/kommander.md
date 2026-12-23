# Kommander

`⌘K` goes anywhere and understands short sentences:

```text
<verb> [kind] <name> [arguments] [in <namespace>] [on <cluster>]
```

```text
restart web                      scale web 3 in shop
logs api previous                image api nginx:1.28
rollback shop 4 on prod          drain node-1
who can get secrets              top pods memory
```

![Kommander](images/kommander.webp)

- Without a name, the verb acts on the row selected.
- Several objects with the same name are listed. It never picks for you.
- You see what will happen, and the same command for `kubectl` or `helm` where there is one. A change then asks for a confirmation. A shell, an attach, an `exec` or a port-forward opens at once, except on a production or strict cluster.
- Raw `kubectl`, chains and wildcards are refused.

A first character narrows the search: `>` actions, `@` namespaces, `#` clusters.

## Every command

`help` lists them in the app. ✎ changes something, or opens a way in: a read-only cluster refuses it.

### Incident

| Command | Does | Also |
|---|---|---|
| `why [name]` | What is wrong with an object |  |
| `logs [name]` | Read the logs | `log` |
| `previous [name]` | Logs from before the restart | `prev` |
| `events [name]` | Its events | `ev` |
| `describe [name]` | Describe | `desc` |
| `top <what> [by]` | The biggest users of CPU or memory |  |
| `shell [name]` ✎ | Open a shell | `sh` |
| `attach [name]` ✎ | Attach to its main process |  |
| `exec [name] <command>` ✎ | Run a command in the pod |  |
| `debug [name] [image]` ✎ | Debug a pod or a node |  |
| `metrics [name]` | CPU and memory | `usage` `cpu` `memory` |

### Rollout

| Command | Does | Also |
|---|---|---|
| `restart [name]` ✎ | Restart | `rs` `rollout` |
| `scale [name] [replicas]` ✎ | Change the replicas | `replicas` |
| `image [name] <image>` ✎ | Change the image | `set-image` |
| `pause [name]` ✎ | Pause the rollout |  |
| `resume [name]` ✎ | Resume | `unpause` `unsuspend` |
| `undo [name]` ✎ | Undo the last rollout |  |
| `history [name]` | Revisions of the rollout | `revisions` |
| `env [name] <values>` ✎ | Change the environment variables | `set-env` |
| `limits [name] <values>` ✎ | Change the CPU and memory limits | `limit` |
| `requests [name] <values>` ✎ | Change the CPU and memory requests | `request` |
| `hpa [name] <bounds>` ✎ | Change the autoscaler's bounds | `autoscale` |
| `diff [name]` | Differences | `differences` |
| `sync [name]` ✎ | Sync with Argo CD |  |
| `refresh [name]` ✎ | Refresh from Argo CD |  |

### Jobs and pods

| Command | Does | Also |
|---|---|---|
| `run [name]` ✎ | Run now | `trigger` |
| `suspend [name]` ✎ | Suspend |  |
| `evict [name]` ✎ | Evict, within the disruption budgets |  |
| `kill [name]` ✎ | Force the end of a stuck pod | `force-delete` |
| `clean [name]` ✎ | Delete the finished pods and jobs | `cleanup` |
| `forward [name] [ports]` ✎ | Forward a port | `pf` `port-forward` |
| `download [name] <path> [to]` ✎ | Copy a file from the pod | `copy-from` |
| `upload [name] <path> <to>` ✎ | Copy a file to the pod | `copy-to` |

### Nodes

| Command | Does | Also |
|---|---|---|
| `cordon [name]` ✎ | Accept no new pod |  |
| `uncordon [name]` ✎ | Accept pods again |  |
| `drain [name]` ✎ | Drain |  |
| `taints [name] [taint]` ✎ | See or change the taints | `taint` |

### Configuration and secrets

| Command | Does | Also |
|---|---|---|
| `yaml [name]` | YAML | `get` |
| `edit [name]` ✎ | Edit |  |
| `label [name] <values>` ✎ | Change the labels | `labels` |
| `annotate [name] <values>` ✎ | Change the annotations | `annotations` |
| `seal [name]` | Seal the Secret |  |
| `uses [name]` | Who uses it | `used-by` `who-uses` |
| `owner [name]` | What made it |  |
| `quota [name]` | Quotas of the namespace | `quotas` |
| `nvim [name]` | Read in nvim | `vim` |
| `nvim-edit [name]` ✎ | Edit in nvim | `vim-edit` |
| `nvim-logs [name]` | Logs in nvim | `vim-logs` |
| `create <what> <name>` ✎ | Create a namespace |  |
| `delete [name]` ✎ | Delete | `rm` `del` |

### Network and storage

| Command | Does | Also |
|---|---|---|
| `open <name>` | An ingress in the browser, or a page |  |
| `browse [name]` | Open in the browser |  |
| `renew [name]` ✎ | Renew |  |
| `resize [name] <size>` ✎ | Grow the volume | `grow` `expand` |

### Access and security

| Command | Does | Also |
|---|---|---|
| `who can <verb> <resource>` | Who can get secrets |  |
| `what can <namespace>/<account> do` | What can shop/builder do |  |
| `rights [name]` | What the account can do | `access` |
| `scan [name]` | Scan its images | `trivy` |
| `approve [name]` ✎ | Approve the certificate request |  |
| `deny [name]` ✎ | Deny the certificate request |  |

### Helm

| Command | Does | Also |
|---|---|---|
| `values [name] [revision]` | Values |  |
| `manifest [name] [revision]` | Manifest |  |
| `upgrade [name]` ✎ | Upgrade |  |
| `rollback [name] [revision]` ✎ | Roll back to a revision |  |
| `uninstall [name]` ✎ | Uninstall |  |

### Kommand

| Command | Does | Also |
|---|---|---|
| `go <name>` | A view or a resource |  |
| `ns <name>` | A namespace | `namespace` |
| `cluster <name>` | A cluster | `ctx` `context` |
| `theme <name>` | A theme |  |
| `help` | Every command, by situation | `?` |

Your own [actions](configuration.md) can be typed by their name too.
