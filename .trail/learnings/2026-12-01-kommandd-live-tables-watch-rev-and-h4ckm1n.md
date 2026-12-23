---
title: "kommandd live tables: watch, rev and sort choices"
author: H4ckm1n
date: 2026-12-01
branch: feat/m0
cost: { minutes: 137, tokens: 477939 }
id: l-c4bff0d5
scope: repo
status: active
src: agent
touches:
  - kommandd/src/kube.rs
  - mods/kommand/views/resources.js
  - scripts/install.sh
---

## Decided
- kube 5.2 deprecates `metadata_watcher`; `source::follow` uses `watcher(Api::<PartialObjectMeta<DynamicObject>>, cfg)`, which sends the same metadata-only list/watch.
- The watcher re-lists on every (re)start. `follow` compares each object's resourceVersion with the stored row (`Shared::is_stale`) and only re-fetches the ones that differ. If more than 100 differ, it re-lists in pages and swaps the result in. Without this, every start would re-fetch all 5,000 pods one by one and bump `rev` with no real change.
- `rev` starts at the current time in ms (`Shared::new`), so a client's `since` left over from an older session or daemon run can't match the new `rev` by chance and wait 25 s for nothing.
- `Kube::client` sets `cfg.connect_timeout = Some(CONNECT_TIMEOUT)` (5 s). kube-client 5.2 defaults to 30 s, so a blackholed apiserver (SYNs dropped, e.g. Tailscale down) made the first `/v1/table` wait for the 20 s `DISCOVERY_TIMEOUT` instead of failing in 5 s. Measured: 20.0 s before, 5.00 s after (`discovery_gives_up_on_a_blackholed_server_after_the_connect_timeout`, ignored test, 10.255.255.1:443).
- `/v1/clusters` answers from `Kube::status` (10 s per-context cache, stale entries answered at once while one background probe refreshes; `warm()` at startup). The mod reads `/v1/clusters` on its own pace in Ressources (`refreshClusters`), never inside the table's long poll: before, `Promise.all` made every table request on a healthy cluster wait for the dead context's 5 s probe.
- install.sh swaps the bundle whole (`scripts/swap-bundle.py`, `renamex_np(RENAME_SWAP)`), since an `mv` inside the installed .app can get EPERM from macOS App Management and leave half a bundle.

## Watch out
- `rows::Key::cmp` puts numbers before text on purpose. Comparing numerically only when both cells are numbers, and as text otherwise, is not a total order ("10" < "1x" < "9" < "10"), and Rust's sort may panic on that.
- kube-runtime's `watcher` handles a failed watch call (`WatchStartFailed`, e.g. 403 on `watch` while `list` is allowed) by retrying only the watch from `InitListed`. It never re-lists, and once the watch works again on a quiet resource it sends nothing, so success can't be detected. That is why `source::follow` drops the watcher on any non-410 error, puts it in the session's `error`, and restarts from a fresh list with its own 0.8–30 s backoff. A finished re-list with no new error for 3 s clears the error. 410 Gone is not a failure: the watcher re-lists by itself.
- The clients built by `Kube::client` (`from_custom_kubeconfig`) have no read timeout. Every table list or GET therefore goes through `Source::send`, with a 15 s ceiling. When kube's watcher times out an idle or hung watch, it reconnects silently and never yields an error. So `watch_until_failure` caps each item at 15 s while listing, and once the watch has been quiet for 60 s it checks liveness with a `limit=1` list. Don't add a client-wide read timeout instead: it would cut long-lived streams such as `logs -f`.
- `Age` cells are re-rendered at response time (`rows::refresh_age`, using kubectl's `HumanDuration`, so 2 h shows as "120m"). Unchanged objects are never re-fetched, so the server's text would otherwise freeze.
- The very first `/v1/clusters` after kommandd starts can still take 5 s on a dead context (the warm probe is in flight and nothing is cached yet).
- Don't add a client read timeout to fix slowness: it would cut `logs -f` and watches (see the live-tables learning). Connect timeout only.
- The base branch is `main` (no `master`): CI's push trigger is on main.
