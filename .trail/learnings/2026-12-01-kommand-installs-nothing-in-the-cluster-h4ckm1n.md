---
title: "Kommand installs nothing in the cluster, like k9s: the daemon runs only on the admin's Mac with their own credentials"
author: H4ckm1n
date: 2026-12-01
branch: main
cost: { minutes: 23, tokens: 231996 }
id: l-b13f9487
scope: repo
status: active
src: agent
touches:
  - docs/superpowers/specs/2026-12-01-kommand-design.md
---

## Decided
Kommand is a pure client, like k9s. Its Rust daemon (kommandd) runs only on the admin's Mac, binds 127.0.0.1, and every read and change uses the admin's own kubeconfig, so RBAC and audit logs see the real person. The Chronologie gets its history from what already exists: Argo sync history plus the git log of the Argo source repo, Helm revisions, ReplicaSet/ControllerRevision history, events, the local recorder while the Mac runs, and drift against git.
During development, acceptance on the production cluster is limited to: reads everywhere; mutating actions (scale, restart, edit, delete, Argo sync) only inside a dedicated test namespace. Everything, deletions included, is tested on orbstack.

## Tried and ruled out
- An in-cluster copy of kommandd recording history 24/7 (first chosen as "B then C"). The owner dropped it for security: a cluster-wide reader is a prime target (its token and history DB map the whole cluster), and RBAC can't grant Secret metadata without the values.
- An optional, hardened in-cluster recorder decided at M4: also declined ("same as k9s").
- Read-only on production: would leave mutating features unchecked on a real k3s + Argo setup.
- Everything allowed with strict confirmation: too risky on a production cluster.

## Watch out
- History has gaps while the Mac is off. The Chronologie must mark ranges with no live recording instead of implying nothing happened.
- Never store Secret values in the local SQLite history: key names + hash only.

In the code: docs/superpowers/specs/2026-12-01-kommand-design.md §4, §5.1, §7, §11
- Never drain or cordon a production node to test: it disrupts real workloads.
- Create the sandbox namespace before the first mutating test; don't reuse an app namespace.

In the code: docs/superpowers/specs/2026-12-01-kommand-design.md §11 (namespace `kommand-sandbox`)
