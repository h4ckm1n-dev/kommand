---
title: "A node that mends itself, and one that is overloaded, are told from what the kubelet already says"
author: H4ckm1n
date: 2026-12-24
branch: feat/node-stability
cost: { minutes: 49, tokens: 566958 }
id: l-1d4c3509
scope: repo
status: active
src: agent
touches:
  - CHANGELOG.md
  - CONTRIBUTING.md
  - Cargo.lock
  - README.md
  - docs/README.md
  - docs/compare.md
  - docs/configuration.md
  - docs/faq.md
  - docs/keyboard.md
  - docs/plugins.md
---

## Decided
- Problems that are over stay in Triage for 24 hours, and never hide an alert that fires now on the same node.
- What is broken now gives a problem its title; the past restart it began with comes after "since".
- An autoscaler whose application is at 0 replicas is asleep, not stuck.
- A node is short of CPU from half of the time spent waiting: at 60 % a node that really was saturated kept crossing the line.

## Tried and ruled out
- Reading a machine restart from the node's Ready condition: it can't tell a reboot, a k3s restart and a network cut apart.
- Tying crashes to a restart inside the rules: a pod without a readiness probe has no start there, only once the engine has noted when it first saw it.
- Matching an upgrade to a restart by time alone: a laptop that slept dates the upgrade at its wake-up.

## Watch out
- The kubelet tells only its last start; the count over 7 days is what Kommand saw.
- An overloaded cluster may take over 15 s to answer for its nodes: the source is then shown in error, not as healthy.
- In the code: `/api/v1/nodes/<n>/proxy/stats/summary` has `node.startTime` (machine), the `kubelet` system container's `startTime` (k3s), and `node.cpu.psi`. HPA reason `ScalingDisabled` is the asleep case.
