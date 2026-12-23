# Tour

Every page, on a demo cluster where a deployment has just gone wrong. All names are made up.

**Pages:** [Triage](#triage) · [Applications](#applications) · [Timeline](#timeline) · [Resources](#resources) · [Logs](#logs) · [Terminal](#terminal) · [Nodes](#nodes) · [Helm](#helm) · [Security](#security) · [Kommander](#kommander) · [Changes on production](#changes-on-production)

## Triage

`gi`. What is wrong, and why.

![Triage](images/triage.webp)

- Problems are ordered by urgency. Those with one proven cause, or the same symptom, share one line, which says which of the two.
- They sit on one time axis, so you see what began together.
- Below: the cause in plain words, the next step as a button, the changes made before it, and the chain from the pod up to git.
- A change shown there is a lead. Kommand never says it is the cause.

The [13 rules](triage.md) are listed with their thresholds.

### A prompt to fix it

`c` gathers the evidence for the coding agent of your choice: status, events, logs, manifests, recent changes, and strict limits on what the agent may do.

![The prompt, with its limits and the facts of the problem](images/prompt.webp)

Kommand runs no model and sends nothing: it copies a text. The Secrets the workload uses, and what looks like a credential, are masked. Masking can miss one, so read the text before you paste it.

## Applications

`ga`. What an app is made of, from its host to its storage.

![Applications](images/applications.webp)

- Workloads are grouped by Argo CD application, else Helm release, else labels, else namespace.
- `→` goes into the objects. `l` reads the logs of the app: up to 20 workloads and 30 containers.
- `ctrl-r` restarts it and `ctrl-s` syncs it, after saying what will be cut and which hooks will run.

## Timeline

`gc`. What changed, when, and by what.

![Timeline](images/timeline.webp)

- Changes to more than 20 kinds are recorded as diffs, in a private file on your Mac.
- The hours your Mac was off are rebuilt from Argo CD, git, Helm and ReplicaSets, and marked as such.
- `=` compares two moments. `D` lists what differs from git.
- `z` puts an object back as it was, after a diff and a confirmation. Secrets can't be: their values were never kept.

## Resources

`gr`. Everything k9s does daily.

![Pods, only those with a fault](images/only-faults.webp)

- `ctrl-z` keeps only what is wrong. `/` filters by regex, loosely, or by label.
- `↵` goes down from a workload to its pods and containers. `gu` goes up to the owner, `go` to the node.
- `x` marks rows, to delete, restart, scale or cordon together, 200 at most.
- `:` opens any kind, custom resources included.

### Create or change from YAML

`ctrl-y` takes YAML, a file, a folder or a kustomization. The server checks it first, and you see the diff. When it can't check everything, for objects in a namespace the file itself creates for instance, it says so.

![What a file would change](images/yaml-plan.webp)

What is applied is what you saw: a file edited in between is refused.

### Secrets stay masked

![A Secret, its values masked](images/secret-masked.webp)

`x` reveals the values, when you ask. The marks differ when the values do, so you can still compare.

## Logs

`gl`, or `l` on a pod, a workload or an application.

![Logs](images/logs.webp)

- Up to 200 containers together for namespaces, 30 for one workload or application. New pods are included.
- `i` keeps errors and warnings, `/` searches, `&` and `!` keep or hide a text, `.` filters on a value of the line.
- The chart shows when errors came. `e` goes to the next one.
- What is missing is said: restarts not read, rotated lines, lost connections.

## Terminal

`gx`, or `s` on a pod. `⌘J` opens it over any page.

![A shell in a pod](images/pod-shell.webp)

The prompt says which cluster, namespace and pod you are in. Your own shell opens on the right cluster and namespace too. Shells outlive the window.

## Nodes

![Nodes](images/nodes.webp)

Usage, requests and limits side by side, and the pods that use the most memory.

### A drain is a plan first

![Drain plan](images/drain-plan.webp)

`ctrl-o` says which pods leave, what is lost, which disruption budget blocks, and what would be cut off. The drain refuses to go on if a new loss has appeared since. Budgets are never bypassed. It gives up after an hour, and the plan doesn't look at anti-affinity, topology spread or `hostPath` data.

## Helm

`gm`. Releases, values, manifests, and the diff between two revisions.

![Diff between two revisions](images/helm-diff.webp)

An upgrade starts with a dry run. An uninstall first lists what it deletes.

## Security

`gs`. What to fix, who can do what, policy reports and image scans.

![Hygiene](images/security.webp)

- **Overview:** what Trivy, Kyverno, Falco and Sealed Secrets say, if the cluster has them. It shows first then.
- **Hygiene:** ten checks, from privileged containers to missing probes, each with its fix.
- **Access:** what you, a ServiceAccount, a user or a group can do, and who can do a given action.
- **Policies:** PolicyReports, such as Kyverno's.
- **Images:** a scan by `trivy` or `grype`, only when you ask.

## Tools

`ge`, or the sidebar. A page for each product found on the cluster, and nothing for the others.

Argo CD, Trivy, Kyverno, Falco, Velero, CloudNativePG, cert-manager, Sealed Secrets, Traefik, the Vertical Pod Autoscaler, VictoriaMetrics and k3s have one. Each shows its figures, its tables and the detail of a row.

From the Argo CD page you sync with options, refresh, roll back, stop an operation, turn automatic sync on or off, and delete an application. It works through Kubernetes, so it needs no Argo CD password. Every change shows what will be sent, then asks.

[Add a product](plugins.md) with one file.

## Kommander

`⌘K`. Go anywhere, or type what you want.

![Kommander](images/kommander.webp)

More than 60 commands: [all of them](kommander.md).

## Changes on production

![Typing the name to confirm](images/production-confirm.webp)

On a production cluster, a change asks you to type the object's name, or "3 objects" for three. The daemon checks it, not only the screen. See the [production guide](production.md).
