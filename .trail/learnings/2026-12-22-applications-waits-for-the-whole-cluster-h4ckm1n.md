---
title: "Applications waits for the whole cluster to be read, and kommandd stops within launchd's five seconds"
author: H4ckm1n
date: 2026-12-22
branch: feat/m2
cost: { minutes: 175, tokens: 1780825 }
id: l-87d81543
scope: repo
status: active
src: agent
touches:
  - kommandd/src/apps.rs
  - kommandd/src/triage/mod.rs
  - kommandd/src/discovery.rs
  - kommandd/src/main.rs
  - kommandd/src/agent.rs
  - mods/kommand/views/apps.js
  - kommandd/src/triage/rules.rs
  - kommandd/tests/triage_rules.rs
  - Cargo.lock
---

## Decided
The Applications view shows nothing until pods, workloads and Argo CD's apps have been read once; a refused or absent kind counts as read, any other failing kind only leaves a note (or one broken CRD would blank the view for good). Triage can show partial results (a missing source only hides incidents), but the application model cannot: before the Argo CD apps arrive, their workloads group under other names and all look healthy.
In the code: `respond_apps` in kommandd/src/triage/mod.rs, field `complete`, list `NEEDED`.

kommandd leaves on its own 2 s after being asked to stop.
In the code: `SHUTDOWN_GRACE` in kommandd/src/main.rs, `BOOTSTRAP_TRIES` in agent.rs.
kommandd masks a Secret's values, not the UI, so no screen can forget to. An edit sends the marks back and the daemon puts the live values in their place; it refuses any mark it does not recognise.
In the code: kommandd/src/secrets.rs, used by objects.rs and `apply` in ops.rs.
The window is 80 % opaque by default (the user's choice). herdr-app v0.1.18 can't do it, so the installer applies one patch, ported from the user's open upstream pull request and its focused-terminal follow-up. Drop the patch once a pinned release has the setting.
In the code: app/patches/window-opacity.patch, scripts/install.sh, `window_opacity` in layouts/kommand.json (upstream PR herdrdev/herdr-app#1007).
Reading and editing in nvim runs our own command in a terminal, which asks the daemon for the text, because the daemon is where Secrets are masked and where the diff, confirmation and policy live.
In the code: kommandd/src/editor.rs.
The plan checks each pod against the other open nodes (its volumes, selectors, affinity, taints and room), because on a small cluster with local volumes most pods stay down until the node reopens. The daemon wants each loss accepted, and refuses if a new pod or loss has appeared since.
A taint that evicts at once can't be added, neither from its dialog nor by editing the node, because it empties a node without plan or disruption budgets.
In the code: kommandd/src/placement.rs, kommandd/src/nodes.rs, kommandd/src/ops.rs (evicts_more).
The installer no longer reopens the app after an install, because the closings we blamed on it were not its doing: in macOS' own log each one follows, by 1 to 2 seconds, the opening of the app's menu in the Dock, and the app ends with status 0.

A state the app has not read is never drawn green, in tables as elsewhere, because an operator stops looking at what is green. It gets "?" and the reason.
Whatever helm says of a failure is treated as able to quote a secret, because the cluster puts the refused value in its error, and helm then keeps that sentence in the release's history. A failed revision is listed without its reason, and every change (upgrade, rollback, uninstall) reads the values first to mask them in its error.

A failed change is told as perhaps half applied, unless helm says it never began, because "refused" makes one believe nothing moved.

## Tried and ruled out
Waiting for open requests to finish on stop: a long poll lasts up to 25 s, launchd kills after 5 s. The kill can leave `kubectl port-forward` children running, and the installer gave up starting the new version after 3 s ("Bootstrap failed: 5: Input/output error").
Accepting new base64 values under `data`: clear text such as "password" is valid base64, so it was stored as garbage, and the masked diff looked the same as a correct edit. New values go in clear under `stringData` only.

Masking only kubectl's last-applied annotation: kapp and Rancher keep copies of the object too, and any annotation may quote a value.
Refusing any modified source, as before: the patched sources stay in the cache between installs (patching again would rebuild herdr-app each time), so the installer compares a patch id instead and undoes only what it applied itself.
`kubectl edit`, because it has no diff and no policy, and puts Secret values on screen and on disk.
Turning undo files off only before nvim's own config loads: it fails because LazyVim turns them back on, and a Secret typed in the editor was then kept in clear in nvim's undo folder. It is set again after the config.
Comparing only total room: it was wrong both ways, because it counted pods that can't move and nodes that take none of them.
Trusting the dialog's own state after a drain: it fails because the old plan stayed armed once the drain left the list, so the key that closes started a second one.
Reopening the window when it was gone after an install: it fixed nothing, and would bring back a window someone had just closed.
Putting kubectl's words for a failed pod in the colour rule all kinds share: it turned healthy objects of other kinds red, since "Shutdown" is a normal end for some.
Masking by the object's kind alone: a typed list (SecretList) may leave its items without a kind, and helm still creates the Secrets.
Masking only the answer to the upgrade: the same value came back in clear in the history.

## Watch out
The cached API discovery skips a group that fails to answer, so a kind missing from it is not proof the cluster lacks it: ask for the group directly.
In the code: `find_kind` in kommandd/src/discovery.rs.

A screenshot of the Kommand window while it is in the background can be an old frame that looks like a stuck view. Switch tabs (`tab.select`) before `shot`, and compare with the daemon's answer before looking for a bug.
In a diff, mask each side with the values of both: after an edit, an annotation can still quote the old value.
Marks change when kommandd restarts: an edit in progress is then refused as out of date.
Theme colours that mark a state (selected row, borders, inputs) must be tints of white, not solid colours: over a mid-grey desktop the blended window becomes exactly the old solid selection colour and the selected row vanishes.
/Applications may hold an older copy of Kommand than ~/Applications: check which one runs before judging what is on screen.
Anything that fails between the editor and the apply must keep the typed text, otherwise a dropped connection costs the whole edit. Other editors than vim keep their own backup files.
Replacing the installed app closes a running Kommand; the cause is unknown, so the installer opens it again.
Before blaming a build for an app that vanished, read how it ended, otherwise a workaround hides nothing at all.

In the code: `log show --predicate 'process == "runningboardd" AND eventMessage CONTAINS "dev.kommand.app"'` (look for "termination reported by launchd" and "com.apple.Dock.agent"); `podState` in mods/kommand/logic/tables/pods.js, `nodeState` in logic/tables/nodes.js.
A uninstall can fail with a value too: a delete hook is created only then, otherwise unseen until that day.
trivy and grype look at local images before the registry, so a local build of the same name was scanned instead of what the cluster runs.

In the code: `half_done`, `without_reason`, `docs_of` in kommandd/src/helm.rs; `scan_args` in kommandd/src/scan.rs; the "leak" release in tests/it_helm.rs.
