---
title: "Editing an object always shows the cluster's diff first, and Escape never drops an edit silently"
author: H4ckm1n
date: 2026-12-22
branch: feat/m1
cost: { minutes: 18, tokens: 300810 }
id: l-ce50904b
scope: repo
status: active
src: agent
touches:
  - mods/kommand/logic/keys.js
---

## Decided
Editing goes through two steps in one dialog: the editor, then the server-side dry-run diff; what is applied is exactly the text that was diffed. The dialog binds Escape itself so an unapplied edit is never dropped silently.

## Watch out
- The host app closes the top dialog on Escape before the mod sees the key. Handling it in on_key_down does nothing; it takes a key binding in a context of its own.
- Previous logs of a crashing container are often gone while it shows Terminated (the node purged them, and kubectl still exits 0); they come back in CrashLoopBackOff.
- A CRD can share a core kind name (Knative Service), so kind-bound keys check the API group too.

In the code: mods/kommand/views/edit.js (cx.bind_keys + key_context "KommandEdit"), mods/kommand/logic/keys.js (coreKind). The app can be checked without keystrokes: HERDR_APP_HOME=~/.config/kommand Kommand do tab.new with mod and props, then Kommand shot.
