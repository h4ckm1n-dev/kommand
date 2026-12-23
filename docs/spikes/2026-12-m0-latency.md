# M0 latency spike: 5,000 pods through kommandd

Date 2026-12-01. Decision: **GO, no change to page size or row shape.** Every criterion passes by a wide margin.

## Setup

- Cluster: context `orbstack` only (the scripts refuse any other `current-context` and pass `--context orbstack` on every kubectl call). kwok v0.8.0 (`kwok.yaml` + `stage-fast.yaml`), 20 fake nodes (`type=kwok`, taint `kwok.x-k8s.io/node=fake:NoSchedule`), 5,000 pods in `kommand-spike` with `nodeSelector type=kwok` and a matching toleration, so no real workload schedules there.
- kommandd: `cargo build --release`, foreground, temp home, `127.0.0.1:47391`, test token via `KOMMANDD_TOKEN` (Keychain untouched). Table requests: `res=v1/pods&ns=kommand-spike`.
- Client: `spike/bench.py` (stdlib), run on the same Mac, loopback. Hardware: Apple Silicon Mac, orbstack single-node apiserver.
- Runs: 20 cold loads (daemon restarted each time, so a fresh session and fresh RSS), 50 warm first pages per variant, 50 single deletes, 3 mass deletes and 3 mass adds of 500 pods.
- Raw output: `spike/bench-result.json`.

## Results

| Criterion | Target | Measured (p50 / p95) | Result |
|---|---|---|---|
| First page, 200 rows, warm | p95 < 100 ms | 0.9 ms / 2.8 ms (sort Name desc: 0.9 / 1.2; filter: 1.1 / 1.2) | pass |
| 500-row body | < 1 MiB | 96,835 bytes = 0.092 MiB | pass |
| Single pod delete visible to a waiting long-poll | < 1 s | first change 65 ms / 84 ms; row gone 71 ms / 97 ms (from `kubectl delete` start); 10 ms / 20 ms after kubectl returns | pass |
| Initial load of 5,000 rows (cold session, until `complete` and total 5,000) | < 5 s | 170 ms / 195 ms (first page after 32 / 41 ms) | pass |
| kommandd RSS | record | 37 MiB after one full load (max 40), 39 MiB warm, 39 MiB at end after mass churn | recorded |

Mass change (informs the decision, not a criterion), 500 pods at once, 3 runs each:

| Change | First visible | All visible | Lag after kubectl returns |
|---|---|---|---|
| Delete 500 pods | 154 to 159 ms | 1.34 to 1.37 s | 0 to 7 ms |
| Create 500 pods (server-side apply, includes ~1 s of manifest generation in the script) | ~1.5 s | 2.66 to 2.72 s | ~0 ms |

For mass deletes, the all-visible time equals the time kubectl takes to issue the 500 DELETEs (about 1.3 s); kommandd is done within a few ms of the last one. For mass adds (the path that runs one Table GET per new object, 16 concurrent) the long-poll again completes at the moment `kubectl apply` returns, so the per-object GET fan-out is not the bottleneck at this size. The first-change time for adds is dominated by the client-side script, not by kommandd.

## Notes and limits

- kwok pods have no grace period and are removed at once, so these numbers measure kommandd's watch and re-fetch path, not real kubelet termination. Real pods show `Terminating` first (a modification, so a Table GET) and then disappear.
- Loopback, local apiserver (sub-ms RTT). **Remote clusters are an open risk for bursts.** Each changed object costs one Table GET, 16 at a time: 500 changes is about 32 rounds, so about 32 x RTT (about 3.1 s at 100 ms RTT; already about 1 s at 30 ms). Bursts of hundreds of changes on high-RTT clusters (the real target) can therefore break the 1 s budget; this is not a margin. Single changes cost about one RTT plus a few ms and are fine. Not measured remotely.
- Mass churn was 500 objects at once; larger bursts (thousands) were not tried.
- Warm first page is served from memory, so it does not depend on cluster size beyond sort/filter cost.

## Decision

Keep Task 4's design as is: paged Table list at 500, metadata watch, per-object Table GET at 16 concurrent, server-side filter/sort/page. Default page 200 and max 500 stay. Proceed to Task 8. Follow-up: M1 should evaluate a Table-format watch (`kubectl get -w` style) to remove the per-object GETs, and measure a burst on a remote cluster before relying on the 1 s figure there.

## Reproduce

```
spike/kwok/setup.sh      # kwok + 20 nodes + 5,000 pods (orbstack only)
spike/bench.sh           # builds release, runs kommandd on :47391, writes spike/bench-result.json
spike/kwok/teardown.sh   # removes kommand-spike, fake nodes, kwok
```

The orbstack node can carry a `disk-pressure` taint when the host disk is nearly full (it did during this spike); `setup.sh` refuses to run in that state because the kwok controller would be evicted in a loop.

## Code change

`kommandd serve` can take its token from `KOMMANDD_TOKEN` (at least 16 characters, logged as a warning), compiled in only with the cargo feature `test-token`; the default build ignores the variable (unit test `default_build_ignores_env_token`). `spike/bench.sh` builds with `--features test-token`, so the bench never touches the Keychain items `Kommand`/`kommandd-token`.
