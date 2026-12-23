---
title: "Work on the interface by hot reload, never by rebuilding the app"
author: H4ckm1n
date: 2026-12-23
branch: feat/integrations
cost: { minutes: 136, tokens: 952976 }
id: l-2f3a6194
scope: repo
status: active
src: agent
touches:
  - app/patches/kommand.patch
  - scripts/install.sh
  - kommandd/src/plugins/mod.rs
  - kommandd/src/plugins/act.rs
  - kommandd/src/triage/cron.rs
  - CHANGELOG.md
  - CONTRIBUTING.md
  - Cargo.lock
  - README.md
  - docs/README.md
---

## Decided
- The interface is changed by copying its files into a running app, because the app reloads a mod as soon as its files change. The user asked for this: a rebuild takes minutes and shows nothing more.
- The daemon alone is rebuilt and restarted when Rust changes, because the app only talks to it over HTTP. The app itself is rebuilt only for a change to its own patch.

In the code: `mods/kommand/` is hot-reloaded from the `mods/` folder of the app's home (`~/.config/kommand`, or `HERDR_APP_HOME`); `kommandd/` needs `cargo build`; `app/patches/kommand.patch` needs `scripts/install.sh`.
- The limits of a plugin are checked on the resolved kind, when it is read and again when it is sent, because checks on the file's text were bypassed twice: `secrets.` passed a test for `secrets`, and an `apiVersion` made of an option's value passed the group test and created a cluster-admin binding on a test cluster.
- A user's file with actions holds one API group, can't act on products that create other objects (Argo CD, Velero, Kyverno...), and all it does is marked danger, because a kind listed in `[detect]` was enough to gain the right to change it.
- What is sent must be what the dialog showed, compared as text by the daemon, because the plugin file or the object may change between the dialog and the click.
- The kinds of a cluster are read with the client that does not retry, and each API group has its own time limit. Kube's default client retries a 503 for longer than the whole discovery may take, so one dead aggregated API (KEDA's metrics, metrics-server) made Kommand say "Cluster unreachable" while kubectl worked.
- A group that did not answer is remembered as silent: the list is kept 60 s instead of 5 min, and a tool page says it is incomplete, because a missing kind would otherwise read as "nothing there".
- A plugin's `does` sentence is checked against the product's own code or a real controller. The review found six that promised something false (pausing a Flux source does not keep changes made by hand; Velero can refuse a deletion after accepting the request).
- In the code: `list` and `GROUP_TIMEOUT` in `kommandd/src/discovery.rs`, `silent` and `PARTIAL_TTL` in `kommandd/src/kube.rs`, `kommandd/plugins/*.toml`.

## Tried and ruled out
- Running `scripts/install.sh` after each interface change: it builds the app and the daemon again, otherwise unchanged.
- Read-only user plugins: safer, but the point is that the community can add products one can act on.
- Deducing the clock of a CronJob without `timeZone` as UTC: on k3s it is the host's, so every daily job looked late for hours.
- Reading KEDA's Paused condition for a ScaledJob: with KEDA 2.21 it stays True after a resume. The annotation is what KEDA obeys, so `keda.toml` reads that.
- A button to switch the primary of a CloudNativePG database: `kubectl cnpg promote` checks that the pod is ready and not fenced first, which a plugin file can't do.

## Watch out
- Preview in a separate app home, with its own daemon and a local cluster, because the installed app is in use, often on production, and a new view may call routes its daemon doesn't have yet.
- The list of powerful groups can't be complete; the guide says so. Add to it when a new product turns up.
In the code: `guard`, `may_change`, `kind` in `kommandd/src/plugins/mod.rs`; `shown` in `kommandd/src/plugins/act.rs`; `due` in `kommandd/src/triage/cron.rs`.
- k3s installs the Gateway API kinds on every cluster: a page found by its kinds alone would show everywhere. `used = true` in `[detect]` asks for an object.
