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
| **Certificate not valid** | cert-manager says it isn't ready | Critical |
| **Certificate expiring** | In under 14 days; under 3 days | Warning; Critical |
| **Argo CD health** | Degraded; missing resources | Critical; Warning |
| **Argo CD sync** | Out of sync; last sync failed | Warning; Critical |

The certificate and Argo CD rules need cert-manager and Argo CD in the cluster.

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

## Not detected yet

A volume nearly full, a Service without endpoints, a NetworkPolicy that blocks, an application that answers slowly or with errors.
