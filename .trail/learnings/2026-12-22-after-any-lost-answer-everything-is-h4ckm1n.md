---
title: "After any lost answer, everything is listed again before time counts as recorded"
author: H4ckm1n
date: 2026-12-22
cost: { minutes: 62, tokens: 741165 }
id: l-f170b58d
scope: repo
status: active
src: agent
touches:
  - kommandd/src/history/mod.rs
  - kommandd/src/lib.rs
  - scripts/install.sh
---

## Decided
However short the network loss, the history closes its recorded range and lists every kind again, because a change of Wi-Fi or VPN leaves the watches dead without an error while new requests work: otherwise changes found minutes later get a false time inside a range shown as recorded.
A window waits for the answer of a change before it closes, because the app cancels a closed window's work, otherwise the result is never told.
Search matches are placed by the daemon and never searched again in the view, because the view's regex engine backtracks and an ordinary log line could freeze it.

## Tried and ruled out
Testing a network cut only with bytes held back then delivered: it hid the bug, because the watches survive it. The test needs connections that stay dead while new ones work.
Clearing the doubt after two good answers: they come on new connections and say nothing of the watches.

## Watch out
With one build folder shared by several worktrees, cargo can link another worktree's library without a word, because it compares only file times: touch the library's root file right before each build or test, otherwise results are about other code.
A footer hint for the close-pane shortcut must depend on what has the keyboard, otherwise it closes the page itself.

In the code: `answered` and `range` in kommandd/src/history/mod.rs, tests/it_cut.rs, `touch kommandd/src/lib.rs` in scripts/install.sh, `waitFirst` in mods/kommand/views/frame.js, `marks` in kommandd/src/logs/filter.rs.
