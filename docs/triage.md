# Triage rules

Triage reads the state of the cluster and applies fixed rules. No model, no guess: the same state gives the same answer.

## What is detected

| Problem | When | Level |
|---|---|---|
| **Crash loop** | A container keeps stopping and restarting | Critical |
| **Out of memory** | Killed for lack of memory, in a loop | Critical |
| | Killed once in the last hour, running again | Warning |
| **Image can't be pulled** | It doesn't exist, the registry refuses access, or its name is invalid | Critical |
| **Broken configuration** | A Secret, a ConfigMap or one of their keys is missing | Critical |
| **Waiting for a node** | No node can take the pod, for 1 minute | Warning |
| **Never ready** | It runs, but its probe has failed for 10 minutes | Warning |
| **Failed job** | A Job has failed; for a CronJob, only its latest run counts | Warning |
| **Node not ready** | Not ready, or its kubelet has stopped reporting | Critical |
| **Node short of resources** | Memory, disk or process pressure | Warning |
| **Node rebooted** | The machine started again, in the last 24 hours | Warning; Critical from 3 times in a day |
| **k3s or kubelet restarted** | It started again without the machine, in the last 24 hours. With a single k3s server, the whole API stops with it | The same |
| **Node dropped out** | It was not Ready for a while in the last 24 hours, and is back | The same |
| **Node short of CPU** | Something waited for a free CPU half of the last 5 minutes or more | Warning |
| **Probes time out** | On 5 pods of the same node or more, in 30 minutes | Warning |
| **Restarts often** | 10 times or more and 3 a day on average, the last one in the last 24 hours, without being in a crash loop | Warning |
| **Autoscaler stuck** | It has been unable to scale for 10 minutes. One whose application is at 0 replicas is asleep, not stuck | Warning |
| **Certificate not valid** | cert-manager says it isn't ready | Critical |
| **Certificate expiring** | In under 14 days; under 3 days | Warning; Critical |
| **Argo CD health** | Degraded; missing resources | Critical; Warning |
| **Argo CD sync** | Out of sync; last sync failed | Warning; Critical |
| **Backup off** | A CronJob that looks like a backup, or a backup tool's schedule, is paused | Warning |
| **Backup failed** | The last backup of a tool failed; its storage can't be reached | Warning; Critical |
| **Run missed** | A schedule is more than 10 minutes late | Warning |
| **Disk or volume almost full** | 85 % used; 95 % | Warning; Critical |
| **Volume in trouble** | Longhorn calls it degraded; the claim lost its volume, or Longhorn calls it faulted | Warning; Critical |
| **Route to nowhere** | It sends to a Service that no pod matches; to one that doesn't exist | Warning; Critical |
| **Tool stopped** | A known tool is at 0 replicas: Trivy Operator, Kyverno, cert-manager, Velero… | Warning |
| **Alert** | Active in Alertmanager, or in Prometheus or VictoriaMetrics when it doesn't answer | The alert's own |

Nothing to set up: a rule about a tool works when the cluster has it. Backups are read from Velero, K8up, CloudNativePG and VolumeSnapshots. An application you stopped isn't a problem; a backup that is off is, because nobody notices it.

### Nodes that mend themselves

A node that came back shows nothing wrong, so Triage keeps these three for 24 hours after the last time. The crashes that began with one, and the nodes that dropped out as the server restarted, are listed with it, under a title that says what is broken now, and the pods that restarted around then are named.

- The start times come from each kubelet, asked every 5 minutes. This needs the right to read `nodes/proxy`, as for disks.
- A kubelet only tells its last start. The number of times over 7 days is what Kommand saw while it ran, so it can be lower than the real one: `systemctl show k3s -p NRestarts` has the full count.
- A reboot hides the kubelet restart that comes with it, and a start hides the moment its node was away, up to 15 minutes. A longer absence is told too. A node that joins and clusters on your own computer (OrbStack, kind, minikube…) are left out, and so is a Kubernetes upgrade when the history is on.
- Why it stopped is in the machine's journal, which Kommand can't read.

## How to read it

| You see | It means |
|---|---|
| One line for several pods | They share one proven cause, or only the same symptom: the line then says so |
| `≥ 3 min`, a dim bar | The cluster doesn't say when it began: this is when Kommand first saw it |
| **Changed before it began** | Changes to the object and its application, with how long before. Close in time isn't a proof |
| **Latest changes** | The start isn't known, so nothing can be said to come before it |
| **From the failure to git** | The chain from the pod up to its workload, its Argo CD application and its source |
| "The week before was only partly read" | Some hours weren't recorded and could not all be rebuilt |

## What to do next

| Key | Does |
|---|---|
| `p` | Logs from before the crash |
| `h` | The change, in Timeline |
| `gd` | Goes to the object at the cause |
| `r` | The raw status, as Kubernetes says it |
| `c` | Copies a prompt for a coding agent |

### What works, but badly

- The CPU wait is the kernel's own measure (PSI), given by the kubelet every 5 minutes. A cluster that doesn't give it shows no such problem, and nothing says so: Kubernetes has had it on by default since 1.34, and it needs cgroup v2.
- Probes that time out are read from the cluster's events, which Kommand follows only when the history is on. When their node is short of CPU too, both are one problem.
- Restarts are an average over the pod's life: a pod that ran quietly for months takes a while to show.

## Not detected yet

A NetworkPolicy that blocks, an application that answers slowly or with errors, a Service without a ready pod that no route leads to.

A CronJob without `timeZone` runs on the clock of Kubernetes' controller, which the cluster doesn't tell. Kommand deduces it from the last run; before the first one, it can wait for up to one more turn of the schedule before it says a run is missed.
