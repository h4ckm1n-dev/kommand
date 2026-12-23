---
title: "Triage rules must not rely on a single kubelet state: crash loops flicker between back-offs"
author: H4ckm1n
date: 2026-12-07
branch: feat/m1
cost: { minutes: 27, tokens: 644792 }
id: l-b8906d9e
scope: repo
status: active
src: agent
touches:
  - README.md
  - kommandd/src/triage/rules.rs
  - kommandd/tests/triage_rules.rs
  - mods/kommand/logic/triage.js
  - mods/kommand/test/triage.test.js
  - mods/kommand/views/triage.js
  - mods/kommand/main.js
  - mods/kommand/mod.json
  - mods/kommand/test/views.test.js
---

## Decided
- A container counts as crash looping when it waits in CrashLoopBackOff, or when it is not waiting at all but has restarted at least 3 times and last stopped with a non-zero exit under 10 minutes ago. Between back-offs the kubelet shows it Terminated or Running for a moment; matching CrashLoopBackOff alone made the incident flicker and miscount the pods of a Deployment (seen on orbstack: 1 of 2 pods).
- An incident's start time comes from the cluster when it has one: the pod's Ready=False transition, Argo's health.lastTransitionTime, node/job condition times. The daemon's first-seen time is only a fallback; it said "à l'instant" for an image broken 5 days earlier.
- Views are tabs found by their tab name ("Triage", "Ressources"), since panes() does not expose a mod pane's props.

## Watch out
- Argo CD can mark an app Degraded without naming any degraded resource in status.resources; the cause must still say something.
- Registry refusals come as "failed to authorize ... 403 Forbidden" (ghcr), not only "unauthorized"/"denied".
- The herdr-app on PATH (~/.local/bin, 0.1.15) is older than the pinned v0.1.18 and fails `check` on `checking`; check with ~/Applications/Kommand.app/Contents/MacOS/Kommand.

In the code: kommandd/src/triage/rules.rs (CRASH_RESTARTS, CRASH_WINDOW_S, container_finding), mods/kommand/views/nav.js
