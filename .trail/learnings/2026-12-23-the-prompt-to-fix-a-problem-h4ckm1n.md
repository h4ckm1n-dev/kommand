---
title: "The prompt to fix a problem masks before it compares or cuts, and bulk actions check each object's identity"
author: H4ckm1n
date: 2026-12-23
branch: feat/k9s-parity
cost: { minutes: 76, tokens: 832384 }
id: l-82065060
scope: repo
status: active
src: agent
touches:
  - kommandd/src/eco.rs
  - kommandd/src/triage/mod.rs
  - mods/kommand/views/frame.js
  - kommandd/src/shell.rs
  - kommandd/src/many.rs
  - mods/kommand/views/confirm.js
  - kommandd/tests/it_ops.rs
  - kommandd/Cargo.toml
---

## Decided
- Text that leaves the app is masked before two versions are compared and before a long line is cut, because a diff parts a value from its name, and half a value is no longer recognised.
- Every Secret a pod uses is read, with no cap, because a Secret not read is one whose values can't be hidden. When one can't be read, the warning says so instead of promising masking.
- A bulk restart, scale or cordon compares each object's uid first, because an object recreated under the same name is not the one that was marked.
- A cluster renamed or taken out of the kubeconfig closes its open sessions, because its old name may soon mean another cluster.
- Files are applied through a small kubeconfig that only names the cluster and a default namespace, put before the user's own. Reason: `kubectl -n shop` refuses every object that names another namespace, so a file for two namespaces could never be applied from the table of one of them.
- In a confirmation, the name to type stays outside the part that scrolls. Reason: a list of objects pushed it out of sight, and the disabled button then looked broken.

In the code: `overlaid()` in `kommandd/src/shell.rs`, used by `files()` in `kommandd/src/many.rs`; `c-typed` in `mods/kommand/views/confirm.js`; the check is in `kommandd/tests/it_ops.rs`.

## Tried and ruled out
- Masking the finished diff by field names: it still leaked, because the + and - signs stand between the name and the value.
- Masking only the known Secret values before cutting a line: a password in JSON or in a URL still leaked, because its closing quote or @ was cut off.
- Dropping `-n` alone: objects that name no namespace then land in the one of the user's kubeconfig, not in the one shown on screen.
- Making the dialog taller only: a longer list hides the field again.

## Watch out
- Test keys through the frame, not through a view alone: 530 tests passed while `go` and one ctrl-d did nothing, because the frame renamed the key before the view saw it.

In the code: `excerpt`, `masked_drift`, `Hidden::hide` in kommandd/src/brief.rs; `differences` in kommandd/src/eco.rs; `same` in kommandd/src/many.rs; `forget` in kommandd/src/triage/mod.rs and tables/mod.rs; `go` and `readsOnly` in mods/kommand/views/frame.js.
- Both bugs passed every unit test. They were seen while taking screenshots on a real cluster: open a new dialog with a long list and on a production cluster before calling it done.
- CI runs the latest stable clippy, newer than a developer's: a lint can fail there only. `result_large_err` is allowed in `kommandd/Cargo.toml` because axum's `Response` is the error type of every handler.
