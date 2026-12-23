---
title: "Screens stay flat, and what we only read is coloured by us, not by the editor"
author: H4ckm1n
date: 2026-12-22
branch: feat/english-design
cost: { minutes: 200, tokens: 3085324 }
id: l-40c203e5
scope: repo
status: active
src: agent
touches:
  - README.md
  - kommandd/src/app_ops.rs
  - kommandd/src/kube.rs
  - kommandd/src/lib.rs
  - kommandd/src/logs.rs
  - kommandd/src/logs/filter.rs
  - kommandd/src/logs/fuzzy.rs
  - kommandd/src/logs/text.rs
  - kommandd/src/server.rs
---

## Decided
- No cards: the user saw every screen in cards and asked for the flat version back. Areas are parted by thin lines; the only boxes are the objects of an application's map.
- Main buttons are see-through tints of the accent, never solid: the window is 80 % opaque.
- Red, yellow and green only say a state, and what was not read is never green.
- YAML is drawn by our own colouring wherever it is read; the editor shows only while one types.
- The command center never runs raw kubectl, chains or wildcards: each would skip the confirmation.
The terminal window makes its requests from its timer, never while it is being created. It returns the keyboard to its terminal by opening again, because the host gives it back to the window's frame only.
The user first wanted every pod's logs by default, then preferred not to: it is much to read, and too mixed to be useful. With a namespace selected its logs open at once; without one the namespaces are asked first and nothing is read before the choice. "All namespaces" is a line one must go to: Enter alone never takes it.
A workload can be chosen as well as a pod, because a chosen pod disappears at the next rollout.
200 containers are followed at most in that view. Measured on a local cluster: about 5% of a core for the daemon, a quarter of a core and 110 MB more for the API server. Not measured on a remote cluster.
- Each problem has its duration bar on one time axis shared by the whole list, instead of a list and a separate chart of dots: what began together is seen without matching two drawings.
- Under the list, the selected problem shows the changes made before it began, with how long before. The page never says a change is the cause: close in time is no proof.
- With nothing wrong the page shows the latest changes, not only a green ring.
- The time scale is not linear: the last hour takes as much room as the last week, since incidents are minutes or weeks old.
- Flat, no cards, as decided before.
- The Assistant page, its MCP server, the GitOps pull requests and the agents' alerts are gone: they brought little to someone running clusters. Don't bring them back unasked.
- The keyboard is Vim's: `g` goes somewhere, `ctrl-w` is for the panels, `gf` puts a letter on what only a click reached. Anything new that can be clicked gets a key or a letter.
- ⌘W closes a window or the logs, never a page nor a shell; only ⌘⇧W ends a shell. A key that used to hide must not start to kill.
- ⌘K is called Kommander. The top bar shows only its name: a box there looked like a field, and the field is in the window.

## Tried and ruled out
- Colouring YAML with the editor alone: its grammar gives keys and texts one token, so everything is one colour. Other grammars were probed one by one; Ruby is the closest, but one apostrophe miscolours the lines after it.
- Giving each opening its own props: the requests were still lost.
- `pane.focus` with the terminal's address: "no such pane" for a terminal shown in a dialog.
- Clickable marks on a row's bar: the host refuses click handlers inside a virtual list's rows and then draws no row at all. The unit tests don't see it, only the app's log does.
- Deciding which shell a key ends from what our own code last showed: it killed a shell hidden behind a logs window. Look at what is on top, then at what has the keyboard.
- Adding keys alone: pages stayed deaf after any window closed, until a click. The host has to hand the keyboard to the page.

## Watch out
- A preview of the app reads the real clusters. An agent testing keys opened a delete confirmation on production (never confirmed). Pin a preview to a local cluster and block writes before sending it keys.
- Going to a line selects it whole: collapse the selection before typing, or the first key replaces the line.

In the code: mods/kommand/views/look.js, views/reader.js, logic/yamlpaint.js, logic/language.js, kommandd/src/admin.rs.
When a dialog is closed and another opened in the same turn, a request made in the new one after an `await` never answers and never fails: whatever waits for it hangs. The first opening works, so it only shows when switching.
In the code: `mods/kommand/views/term.js` (`init`, `tick`, `refocus`).
launchd gives a program 256 open files, and each followed container holds a connection: the agent asks for more, so an agent installed before this change must be installed again.
Running the tests rebuilds the debug daemon without its test token: a trial then says the daemon is not answering. Build it again with that feature first.
In the code: kommandd/src/logs.rs (WIDE_STREAMS, Scope), kommandd/src/agent.rs, mods/kommand/views/logtabs.js; cargo build --features test-token.
- An incident whose start the cluster doesn't give must not be compared with changes: the date is when Kommand first saw it.

In the code: mods/kommand/views/triage.js (track, changes, calm), logic/triage.js (changesQuery, changesBefore). The history's cursor accepts "<unix time>@" to read from any moment.
- 41 of the host's own tests fail, all about features of the original app we removed. Compare the names of the failures with the version before, not their count with zero.
- A macOS app copied over while it runs is killed at its next start (exit 137): delete the file first, then copy.

In the code: `aim()` in views/bar.js, `focus_shown_pane` in our patch, `link()` in views/links.js, `kommand_page_keys` in the host's tests.
