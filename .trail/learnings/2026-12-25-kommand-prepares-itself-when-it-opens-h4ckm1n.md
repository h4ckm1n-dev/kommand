---
title: "Kommand prepares itself when it opens, so a disk image is enough to install it"
author: H4ckm1n
date: 2026-12-25
branch: feat/dmg
cost: { minutes: 1, tokens: 3329 }
id: l-3d16a099
scope: repo
status: active
src: agent
touches:
  - kommandd/src/setup.rs
  - app/patches/kommand.patch
  - scripts/bundle.sh
  - scripts/make-dmg.sh
  - mods/kommand/views/emblem.js
---

## Decided
- The app does its own setup the first time it opens and after each update, because a Mac that only downloads it has no Python and no build tools. The install from source runs the same code, so there is one version of that logic.
- The bundle holds no path of the Mac it was built on: the app finds its home by itself.
- A setup that fails says why and the app still opens; only an app opened from the disk image refuses, because launchd would keep a path that disappears.
- The interactive shell is asked for PATH and KUBECONFIG, because most people set them in ~/.zshrc. If it hangs, it is killed with all it started and the values already in place stay.
- A release image is refused from changes that are not committed, because the app says which commit it is.
- Every wait shows the emblem of Triage, or a small arc in a line, and its point is mauve there: the logo's own point is exactly the red of errors.
In the code: `kommandd/src/setup.rs`, `kommand_home` in `app/patches/kommand.patch`, `scripts/bundle.sh`, `scripts/make-dmg.sh`, `waitPage` and `waitLine` in `mods/kommand/views/emblem.js`.

## Tried and ruled out
- LSEnvironment in Info.plist for the app's home: it can't hold "~", so the bundle worked for one user only.
- Stopping the app on any setup error: one broken shared.json would have closed it at every start.
- The comet icon at 14 px: its line is too thin to be seen.

## Watch out
- An import taken from the wrong host module is invisible to the interface tests, because one stub plays both modules, and it stops the whole interface in the real app. Open the app after adding an import.
- spctl accepts anything on a Mac where Gatekeeper is off ("override=security disabled"): only another Mac proves that an image opens.
