---
title: "Triage writes a prompt for a coding agent instead of running a model, and one key keeps one meaning"
author: H4ckm1n
date: 2026-12-23
branch: feat/k9s-parity
cost: { minutes: 109, tokens: 1818373 }
id: l-3af63851
scope: repo
status: active
src: agent
touches:
  - mods/kommand/views/bar.js
  - kommandd/src/server.rs
---

## Decided
- AI functions were removed from Kommand, yet Triage has a prompt to copy. The two agree: no model runs in the app and nothing is sent; the administrator reads the text, then pastes it into the agent of their choice.
- Secret values are masked in that prompt by the daemon, before the page sees them.
- Bypassing disruption budgets in a drain is left out on purpose: it is what the drain plan protects from.
- A theme tied to a cluster only applies when it is of the half (light or dark) on screen. The other half would rewrite the person's own appearance setting, which could not be given back reliably.
- In "All workloads", kinds that can't be read are named under the rows, never silently missing.

## Tried and ruled out
- Saving a table with ctrl-s: that key already syncs an Argo CD application. It is ⌘S, as in Logs.
- "+" to create an object: it means the period in Timeline. It is ctrl-y.
- Filtering before opening a kind from an alias: opening a kind clears the filter, so the filter must be set after.

## Watch out
- A second Rust build folder takes about 9 GB. On a nearly full Mac it filled the disk, and OrbStack's machine stopped with every container in it. Check free space first, and build trials without debug info or incremental files.

In the code: kommandd/src/brief.rs, mods/kommand/views/bar.js (dress), kommandd/src/server.rs (workloads), CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0.
