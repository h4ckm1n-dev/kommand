# Compared with other tools

*December 2026, from each project's README, and for k9s from its source too. These projects move fast: check theirs before you choose.*

## Kommand and k9s

| | k9s | Kommand |
|---|---|---|
| Starts from | A table of objects | The list of problems, with their causes |
| Runs in | Any terminal, also over SSH | A macOS window, with real terminals inside |
| A crash loop | Status and restart count; you read on from there | Cause, workload, Argo CD app, and the changes made before it |
| An application | Objects by kind, `:xray` for a tree | Grouped by Argo CD app, Helm release or labels, from host to storage |
| History | Rollout and Helm revisions | The same, plus a timeline with diffs, kept 14 days, completed from Argo CD, git and Helm |
| Edit | `kubectl edit` in your editor | Server dry run and diff first; what is applied is the text you saw. nvim works too |
| Delete | `ctrl-d` confirms, `ctrl-k` doesn't | Always confirmed; on production you type the name |
| Read-only mode | Yes, global or per cluster | Yes, per cluster, enforced by the daemon |
| Drain | Options, then drain | A plan first: who leaves, what is lost, what can't start elsewhere |
| Secrets | Decoded on demand | Masked in YAML, editor, diffs and Helm values; revealed on demand |
| Logs | Per pod or workload | Also a whole application, namespace or cluster, with filters, levels and an error chart |
| Extending it | Plugins, aliases, hotkeys, views, jumps | Actions, aliases, keys, columns, jumps in one file; [plugins](plugins.md) that give a product its page, without code |
| Argo CD, Trivy, Kyverno, Velero… | Their objects, as tables | A page each, found by itself: figures, tables and actions |
| Platforms | Linux, macOS, Windows | macOS |

**Keep k9s** over SSH, on Linux or Windows, or for the lightest tool.

Left out of Kommand on purpose: HTTP benchmarks, skins, screen dumps, node shells over SSH, and deleting without a confirmation.

## Kommand and the graphical tools

- **[Freelens](https://github.com/freelensapp/freelens)** is a general Kubernetes interface for macOS, Windows and Linux. Kommand is narrower: operations, by keyboard, starting from problems.
- **[Radar](https://github.com/skyhook-io/radar)** is the closest in intent: issues, topology, timeline and GitOps, also local and with nothing to install in the cluster. It goes further on Flux, network traffic, cost, GPUs, AI agents and shared team access, and it runs on three systems. Kommand's bets are different: production guards on every change, a Vim keyboard with real terminals, a timeline kept on disk by default and rebuilt for the hours your Mac was off, and no AI in the app.

## Which one

| You want | Take |
|---|---|
| A fast table of everything, in any terminal | k9s |
| A general interface, on every system | Freelens |
| Issues, topology and shared team access | Radar |
| The cause and what changed, by keyboard, with guards on production, on a Mac | Kommand |
