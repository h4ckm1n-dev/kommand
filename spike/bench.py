#!/usr/bin/env python3
"""Latency bench of kommandd /v1/table against the kwok spike (stdlib only)."""
import json, os, statistics, subprocess, sys, threading, time, urllib.parse, urllib.request

BASE = "http://127.0.0.1:47391"
TOKEN = os.environ["KOMMANDD_TOKEN"]
CTX, NS = "orbstack", "kommand-spike"
RUNS = int(os.environ.get("RUNS", "50"))
COLD = int(os.environ.get("COLD", "20"))
BIN, CFG = sys.argv[1], sys.argv[2]
daemon = None


def get(extra, timeout=40):
    q = {"ctx": CTX, "res": "v1/pods", "ns": NS, **extra}
    req = urllib.request.Request(BASE + "/v1/table?" + urllib.parse.urlencode(q),
                                 headers={"Authorization": "Bearer " + TOKEN})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        body = r.read()
    return json.loads(body), len(body)


def start():
    global daemon
    daemon = subprocess.Popen([BIN, "serve", "--config", CFG], env=os.environ,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        try:
            urllib.request.urlopen(urllib.request.Request(BASE + "/v1/resources?ctx=" + CTX,
                                   headers={"Authorization": "Bearer " + TOKEN}), timeout=2).read()
            return
        except Exception:
            time.sleep(0.1)
    raise SystemExit("kommandd did not start")


def stop():
    daemon.terminate(); daemon.wait()


def rss_mib():
    out = subprocess.check_output(["ps", "-o", "rss=", "-p", str(daemon.pid)]).strip()
    return int(out) / 1024


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p / 100 * (len(xs) - 1))))]


def summ(name, xs, unit="ms"):
    print(f"{name}: n={len(xs)} min={min(xs):.1f} p50={pct(xs,50):.1f} p95={pct(xs,95):.1f} max={max(xs):.1f} {unit}")
    return dict(n=len(xs), min=min(xs), p50=pct(xs, 50), p95=pct(xs, 95), max=max(xs))


def kubectl(*a):
    return subprocess.run(["kubectl", "--context", CTX, *a], capture_output=True, text=True)


res = {}
# 1. cold initial load of 5,000 rows (restart the daemon each run: fresh session)
loads, rss, firsts = [], [], []
for i in range(COLD):
    start()
    t0 = time.perf_counter()
    d, _ = get({"limit": "500"})            # first request waits for the first page
    firsts.append((time.perf_counter() - t0) * 1000)
    while not d["complete"] or d["total"] < 5000 - int(os.environ.get("MISSING", "0")):
        if time.perf_counter() - t0 > 60:
            raise SystemExit(f"cold load timeout: total={d['total']} complete={d['complete']}")
        d, _ = get({"limit": "500", "since": str(d["rev"]), "wait": "5"})
    loads.append((time.perf_counter() - t0) * 1000)
    time.sleep(1.0)
    rss.append(rss_mib())
    stop()
    print(f"cold {i}: total={d['total']} first_page={firsts[-1]:.0f}ms complete={loads[-1]:.0f}ms rss={rss[-1]:.0f}MiB", flush=True)
res["cold_first_response_ms"] = summ("cold first response (until complete? no: first page)", firsts)
res["initial_load_5000_ms"] = summ("initial load complete 5,000 rows", loads)
res["rss_after_load_mib"] = summ("RSS after load", rss, "MiB")

# 2. warm first page (200 rows)
start()
d, _ = get({"limit": "500"})
t_w = time.perf_counter()
while not d["complete"]:
    if time.perf_counter() - t_w > 60:
        raise SystemExit("warm load timeout")
    d, _ = get({"limit": "500", "since": str(d["rev"]), "wait": "5"})
total0 = d["total"]
time.sleep(1)
for name, extra in [("warm first page, default order", {"limit": "200"}),
                    ("warm first page, sort Name desc", {"limit": "200", "sort": "Name", "desc": "1"}),
                    ("warm first page, filter spike-004 + 200", {"limit": "200", "filter": "spike-004"})]:
    xs = []
    for _ in range(RUNS):
        t0 = time.perf_counter(); get(extra); xs.append((time.perf_counter() - t0) * 1000)
    res[name] = summ(name, xs)
sizes = [get({"limit": "500"})[1] for _ in range(RUNS)]
res["body_500_bytes"] = dict(min=min(sizes), max=max(sizes))
print(f"500-row body: {min(sizes)}..{max(sizes)} bytes = {max(sizes)/1048576:.3f} MiB")
res["rss_warm_mib"] = rss_mib(); print("RSS warm:", res["rss_warm_mib"])

# 3. single delete -> long-poll sees it
def wait_for(rev, expect_total, out, key):
    """Long-poll until total == expect_total; record first rev change and the final time."""
    first = None
    while True:
        d, _ = get({"limit": "1", "since": str(rev), "wait": "25"}, timeout=40)
        now = time.perf_counter()
        if d["rev"] != rev and first is None:
            first = now
        rev = d["rev"]
        if d["total"] <= expect_total:
            out[key] = (first or now, now); return


def run_delete(args, expect, timeout=120):
    d, _ = get({"limit": "1"})
    rev = d["rev"]
    out = {}
    th = threading.Thread(target=wait_for, args=(rev, expect, out, "k")); th.start()
    time.sleep(0.3)                         # the poll is waiting
    t0 = time.perf_counter()
    kubectl("delete", "pod", "-n", NS, *args)
    t_k = time.perf_counter()
    th.join(timeout)
    first, done = out["k"]
    return (first - t0) * 1000, (done - t0) * 1000, (t_k - t0) * 1000


cur = total0
firsts, dones, kms = [], [], []
for i in range(RUNS):
    name = f"spike-{i*100+7:05d}"
    cur -= 1
    f, dn, k = run_delete([name, "--wait=false"], cur)
    firsts.append(f); dones.append(dn); kms.append(k)
    print(f"single {i}: first_change={f:.0f}ms removed={dn:.0f}ms (kubectl returned at {k:.0f}ms)", flush=True)
    time.sleep(0.5)
res["single_first_change_ms"] = summ("single delete: first change visible (from kubectl start)", firsts)
res["single_removed_ms"] = summ("single delete: row removed (from kubectl start)", dones)
res["single_kubectl_ms"] = summ("kubectl delete return", kms)
adj = [d - k for d, k in zip(dones, kms)]
res["single_removed_after_kubectl_ms"] = summ("single delete: removed, measured from kubectl return", [max(a, 0) for a in adj])

# 4. mass delete: 500 pods (one shard) at once
mass = []
for shard in os.environ.get("SHARDS", "3,4,5").split(","):
    n = int(kubectl("get", "pods", "-n", NS, "-l", f"shard={shard}", "--no-headers").stdout.count("\n"))
    cur -= n
    f, dn, k = run_delete(["-l", f"shard={shard}", "--wait=false"], cur, timeout=200)
    mass.append(dict(shard=shard, pods=n, first_ms=f, removed_ms=dn, kubectl_ms=k, lag_after_kubectl_ms=dn - k))
    print(f"mass shard={shard} pods={n}: first_change={f:.0f}ms all_removed={dn:.0f}ms kubectl={k:.0f}ms lag_after_kubectl={dn-k:.0f}ms rss={rss_mib():.0f}MiB", flush=True)
    time.sleep(2)
res["mass"] = mass

# 5. mass add: recreate 500 pods at once (each new object is re-fetched as a Table GET)
def run_apply(shard, expect):
    d, _ = get({"limit": "1"})
    out = {}
    th = threading.Thread(target=wait_for_total, args=(d["rev"], expect, out)); th.start()
    time.sleep(0.3)
    t0 = time.perf_counter()
    gen = subprocess.run([os.path.join(os.path.dirname(os.path.abspath(__file__)), "kwok", "pods.sh"), "pods", shard],
                         capture_output=True, text=True, check=True).stdout
    subprocess.run(["kubectl", "--context", CTX, "apply", "--server-side", "-f", "-"], input=gen, capture_output=True, text=True, check=True)
    t_k = time.perf_counter()
    th.join(200)
    return (out["k"][0] - t0) * 1000, (out["k"][1] - t0) * 1000, (t_k - t0) * 1000


def wait_for_total(rev, expect_total, out):
    first = None
    while True:
        d, _ = get({"limit": "1", "since": str(rev), "wait": "25"}, timeout=40)
        now = time.perf_counter()
        if d["rev"] != rev and first is None:
            first = now
        rev = d["rev"]
        if d["total"] >= expect_total:
            out["k"] = (first or now, now); return


adds = []
for shard in os.environ.get("SHARDS", "3,4,5").split(","):
    n = 500
    cur += n
    f, dn, k = run_apply(shard, cur)
    adds.append(dict(shard=shard, pods=n, first_ms=f, all_visible_ms=dn, kubectl_ms=k, lag_after_kubectl_ms=dn - k))
    print(f"mass add shard={shard} pods={n}: first_change={f:.0f}ms all_visible={dn:.0f}ms apply_returned={k:.0f}ms lag_after_apply={dn-k:.0f}ms rss={rss_mib():.0f}MiB", flush=True)
    time.sleep(2)
res["mass_add"] = adds
res["rss_end_mib"] = rss_mib()
stop()
json.dump(res, open(os.environ.get("OUT", "bench-result.json"), "w"), indent=1)
