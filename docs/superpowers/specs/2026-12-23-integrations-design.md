# Integrations: what the cluster has, shown without setup

## Why

A backup that never ran, a scanner that stopped a month ago or a full disk breaks nothing today, so nobody
looks. The tools that know (Velero, Trivy Operator, Kyverno, Falco, Alertmanager) each have their own page, or none.
Kommand finds the ones a cluster has and shows what they say where the question is asked.

## Rules

- Nothing to configure and nothing installed. A tool is found by its API group, or by its Service or pod label.
- A tool that is absent shows nothing. A tool that can't be read says so. Old or partial results say it before
  their figures: unknown is never shown as healthy.
- Triage has what is broken; Security has what is risky. A finding is in one of them only.
- A choice someone made (an app scaled to zero) is not a failure. A backup that is off is the exception: it
  is reported because nobody notices it.

## Approaches

1. Built into kommandd, one table of tools: what Triage does, since a rule needs a judgement a file can't hold.
2. **Files that describe a product** (chosen for its page): the shipped ones and the users' are the same format, `docs/plugins.md`.
3. Plugins that run code: refused. They would run with the administrator's rights on production.

## Triage

| Rule | When | Severity |
|---|---|---|
| `backup_off` | a CronJob that looks like a backup, or a tool's schedule, is suspended | warning |
| `backup_failed` | the last backup of a tool failed, or its storage can't be reached | critical for storage, else warning |
| `cron_missed` | a CronJob's run is more than 10 minutes late | warning |
| `job_failed` | as today; for a backup, also says when the last good one was | warning |
| `volume_full`, `disk_full` | 85 % used (critical at 95 %) | |
| `volume_lost`, `volume_degraded` | a claim lost its volume; Longhorn says degraded or faulted | critical / warning |
| `route_dead` | a route sends to a Service that doesn't exist (critical), or that no pod or workload matches (warning) | |
| `tool_stopped` | a known tool is at zero replicas (Trivy Operator, Kyverno, cert-manager, Velero…) | warning |
| `alert` | an active Alertmanager alert | from its `severity` |

Claims that share their node's disk (local-path) are one `disk_full` on the node, not one incident each.
Alerts come from Alertmanager, or from the metrics database (`ALERTS`) when it doesn't answer: silences are then
unknown. Those whose job is to always fire (Watchdog, InfoInhibitor) and `info` ones are left out.

Tools read: Velero, K8up, CloudNativePG, Longhorn, VolumeSnapshot, Alertmanager. They are listed every
minute, only while a view is open; disks every 5 minutes, from the kubelet through the API server.

## A page per product

One page per plugin the cluster has, listed in the sidebar; none for a product that isn't there. A page has figures,
tables, the detail of the selected row and actions. The plugins with `area = "security"` also show their figures in
Security's overview, which says how old they are and how much of the cluster they cover.

- A plugin declares; it holds no code. It can't read Secrets, and changes only objects of its own product's API groups.
- An action is asked for in three steps: its options, what exactly would be sent, then the usual confirmation.
- Argo CD goes through Kubernetes, not through its server: no password, and the user's own rights apply. Its server's
  administration (accounts, tokens) is out of scope.

## Not in this version

Silencing an incident; Triage rules written in a plugin; pages for products with no object in Kubernetes (Grafana, Vault).
