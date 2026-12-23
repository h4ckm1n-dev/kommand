//! CPU and memory. While a triage session is open, `poll` reads metrics.k8s.io
//! (pods and nodes) and keeps a short series of each in memory, with what the
//! percentages are measured against: the pod's requests and limits, the node's
//! allocatable. `/v1/table` (pods, nodes) and `/v1/apps` (workloads) carry the
//! figures of the rows they answer, so they share their paging and long poll;
//! `/v1/metrics` gives one object's series, or its Prometheus history when the
//! cluster has a `prometheus` in kommandd.toml. A cluster without metrics-server
//! is a normal one: it is said, nothing fails.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{LazyLock, RwLock, Weak};
use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::api::core::v1::{Node, Pod, ResourceRequirements};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    kube::{classify, CONNECT_TIMEOUT},
    objects::{valid_input, valid_label},
    server::{bad_request, failure, AppState},
    triage::{now_s, Inner, SourceState, IDLE},
};

/// metrics-server measures every 15 to 60 s.
pub const EVERY: Duration = Duration::from_secs(30);
/// How often to look again for a metrics-server that isn't installed.
const ABSENT_EVERY: Duration = Duration::from_secs(300);
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// Samples kept per pod and node: 20 minutes.
pub const KEEP: usize = 40;
/// A figure older than this is not "now" any more.
const STALE_S: i64 = 150;
/// Samples sent with a table row or a workload, for its sparkline.
pub const SPARK: usize = 12;

pub const PODS: usize = 0;
pub const NODES: usize = 1;

/// [CPU in cores, memory in bytes].
pub type Pair = [f64; 2];
pub(crate) type Bounds = [Option<f64>; 2];
/// (namespace, or "" for a node; name)
pub type Key = (String, String);
pub type Specs = HashMap<Key, Spec>;

/// A Kubernetes quantity ("250m", "9176341n", "1.5Gi", "1e3") as a number.
pub fn quantity(s: &str) -> Option<f64> {
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '+' | '-')))
        .unwrap_or(s.len());
    let (n, unit) = s.split_at(end);
    let by = match unit {
        "" => 1.0,
        "n" => 1e-9,
        "u" => 1e-6,
        "m" => 1e-3,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        "Ki" => 1024.0,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        "Pi" => 1024f64.powi(5),
        "Ei" => 1024f64.powi(6),
        _ => 10f64.powi(unit.strip_prefix(['e', 'E'])?.parse().ok()?),
    };
    Some(n.parse::<f64>().ok()? * by)
}

/// What an object's use is measured against, and the workload it counts for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spec {
    /// (kind, name)
    pub owner: Option<(String, String)>,
    pub request: Bounds,
    pub limit: Bounds,
    pub allocatable: Bounds,
}

pub(crate) fn bounds(m: Option<&BTreeMap<String, Quantity>>) -> Bounds {
    ["cpu", "memory"].map(|k| quantity(&m?.get(k)?.0))
}

/// Requests and limits add up over the containers that run together (sidecars
/// included), and exist only when every one of them has one: a percentage of a part
/// would mislead, and a pod with one container unlimited isn't capped.
/// Pod-level resources, when set, win.
pub fn pod_spec(pod: &Pod, owner: Option<(String, String)>) -> Spec {
    let Some(spec) = &pod.spec else {
        return Spec::default();
    };
    let sidecars = spec
        .init_containers
        .iter()
        .flatten()
        .filter(|c| c.restart_policy.as_deref() == Some("Always"));
    let all: Vec<Option<&ResourceRequirements>> = spec
        .containers
        .iter()
        .chain(sidecars)
        .map(|c| c.resources.as_ref())
        .collect();
    let own = spec.resources.as_ref();
    let own_req = bounds(own.and_then(|r| r.requests.as_ref()));
    let own_lim = bounds(own.and_then(|r| r.limits.as_ref()));
    let req: Vec<Bounds> = all
        .iter()
        .map(|r| bounds(r.and_then(|r| r.requests.as_ref())))
        .collect();
    let lim: Vec<Bounds> = all
        .iter()
        .map(|r| bounds(r.and_then(|r| r.limits.as_ref())))
        .collect();
    Spec {
        owner,
        request: [0, 1].map(|i| own_req[i].or_else(|| req.iter().map(|b| b[i]).sum())),
        limit: [0, 1].map(|i| own_lim[i].or_else(|| lim.iter().map(|b| b[i]).sum())),
        allocatable: [None; 2],
    }
}

pub fn node_spec(node: &Node) -> Spec {
    Spec {
        allocatable: bounds(node.status.as_ref().and_then(|s| s.allocatable.as_ref())),
        ..Default::default()
    }
}

// ---- what is kept ------------------------------------------------------------------------------

#[derive(Default)]
struct Series {
    spec: Spec,
    samples: VecDeque<(i64, Pair)>,
}

/// Why there are figures or not, in plain words.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Note {
    pub state: SourceState,
    pub message: Option<String>,
    pub raw: Option<String>,
}

struct Kept {
    note: Note,
    /// When the last good answer came (Unix seconds).
    last: i64,
    series: HashMap<Key, Series>,
}

impl Default for Kept {
    fn default() -> Self {
        Kept {
            note: Note {
                state: SourceState::Loading,
                message: None,
                raw: None,
            },
            last: 0,
            series: HashMap::new(),
        }
    }
}

impl Kept {
    /// The latest figures of `s`, unless it is gone or they are old.
    fn now(&self, s: &Series, now: i64) -> Option<Pair> {
        let (at, v) = s.samples.back()?;
        (*at == self.last && now - at <= STALE_S).then_some(*v)
    }
}

/// One resource's use: the current figure, what it is measured against, the trend.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Amount {
    pub now: f64,
    pub request: Option<f64>,
    pub limit: Option<f64>,
    pub allocatable: Option<f64>,
    pub pct_request: Option<u64>,
    pub pct_limit: Option<u64>,
    pub pct_allocatable: Option<u64>,
    pub spark: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Usage {
    pub cpu: Amount,
    pub mem: Amount,
}

fn pct(now: f64, of: Option<f64>) -> Option<u64> {
    of.filter(|m| *m > 0.0)
        .map(|m| (now / m * 100.0).round() as u64)
}

/// Millicores and whole bytes are precise enough, and short in JSON.
fn short(i: usize, v: f64) -> f64 {
    if i == 0 {
        (v * 1000.0).round() / 1000.0
    } else {
        v.round()
    }
}

fn usage(now: Pair, spec: &Spec, samples: &[Pair]) -> Usage {
    let [cpu, mem] = [0, 1].map(|i| Amount {
        now: short(i, now[i]),
        request: spec.request[i],
        limit: spec.limit[i],
        allocatable: spec.allocatable[i],
        pct_request: pct(now[i], spec.request[i]),
        pct_limit: pct(now[i], spec.limit[i]),
        pct_allocatable: pct(now[i], spec.allocatable[i]),
        spark: samples.iter().map(|s| short(i, s[i])).collect(),
    });
    Usage { cpu, mem }
}

fn last<T: Clone>(v: &[T], n: usize) -> &[T] {
    &v[v.len().saturating_sub(n)..]
}

/// A pod-owning workload: (namespace, kind, name).
pub type Owner = (String, String, String);
/// (Unix seconds, figures), oldest first.
pub type Points = Vec<(i64, Pair)>;

#[derive(Default)]
pub struct Metrics {
    kinds: RwLock<[Kept; 2]>,
}

/// Why a read of metrics.k8s.io gave nothing.
type Read = Result<Vec<(Key, Pair)>, Note>;

impl Metrics {
    /// One answer of metrics.k8s.io for `kind` (PODS or NODES) at `at`.
    pub fn record(&self, kind: usize, at: i64, read: Read, mut specs: Specs) {
        let k = &mut self.kinds.write().unwrap()[kind];
        let items = match read {
            Ok(items) => items,
            Err(note) => {
                k.note = note;
                return;
            }
        };
        k.note = Note {
            state: SourceState::Ok,
            message: None,
            raw: None,
        };
        k.last = at;
        // a pod that is gone still counts in its workload's trend for a while; after a pause, what
        // came before it isn't the trend any more
        let oldest = at - (KEEP as i64) * EVERY.as_secs() as i64;
        for (key, v) in items {
            let spec = specs.remove(&key);
            let s = k.series.entry(key).or_default();
            if let Some(spec) = spec {
                s.spec = spec;
            }
            s.samples.push_back((at, v));
            if s.samples.len() > KEEP {
                s.samples.pop_front();
            }
        }
        k.series.retain(|_, s| {
            s.samples.retain(|(t, _)| *t >= oldest);
            !s.samples.is_empty()
        });
    }

    pub fn note(&self, kind: usize) -> Note {
        self.kinds.read().unwrap()[kind].note.clone()
    }

    /// Current figures of every pod or node, to sort a table on. `None` when there are none.
    pub fn all(&self, kind: usize, now: i64) -> Option<HashMap<Key, Pair>> {
        let k = &self.kinds.read().unwrap()[kind];
        let m: HashMap<Key, Pair> = k
            .series
            .iter()
            .filter_map(|(key, s)| Some((key.clone(), k.now(s, now)?)))
            .collect();
        (!m.is_empty()).then_some(m)
    }

    pub fn one(&self, kind: usize, key: &Key, now: i64, points: usize) -> Option<Usage> {
        let k = &self.kinds.read().unwrap()[kind];
        let s = k.series.get(key)?;
        let samples: Vec<Pair> = s.samples.iter().map(|(_, v)| *v).collect();
        Some(usage(k.now(s, now)?, &s.spec, last(&samples, points)))
    }

    /// What all the nodes use together, at each of the last `points` readings every one of them is in; empty when the figures are old.
    pub fn nodes_trend(&self, now: i64, points: usize) -> Vec<Pair> {
        let k = &self.kinds.read().unwrap()[NODES];
        if now - k.last > STALE_S {
            return Vec::new();
        }
        let live: Vec<&Series> = k
            .series
            .values()
            .filter(|s| k.now(s, now).is_some())
            .collect();
        let mut at: BTreeMap<i64, (usize, Pair)> = BTreeMap::new();
        for (t, v) in live.iter().flat_map(|s| &s.samples) {
            let e = at.entry(*t).or_default();
            *e = (e.0 + 1, [e.1[0] + v[0], e.1[1] + v[1]]);
        }
        let all: Vec<Pair> = at
            .into_values()
            .filter(|(n, _)| *n == live.len())
            .map(|(_, v)| v)
            .collect();
        last(&all, points).to_vec()
    }

    fn points(&self, kind: usize, key: &Key) -> Points {
        let k = &self.kinds.read().unwrap()[kind];
        k.series
            .get(key)
            .map(|s| s.samples.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The pods of each workload added up. A percentage is given only when every
    /// running pod has the request or limit it is measured against.
    pub fn workloads(
        &self,
        wanted: &[Owner],
        now: i64,
        points: usize,
    ) -> Vec<(Option<Usage>, Points)> {
        #[derive(Default)]
        struct Sum {
            now: Option<Pair>,
            specs: Vec<Spec>,
            at: BTreeMap<i64, Pair>,
        }
        let index: HashMap<(&str, &str, &str), usize> = wanted
            .iter()
            .enumerate()
            .map(|(i, (ns, k, n))| ((ns.as_str(), k.as_str(), n.as_str()), i))
            .collect();
        let mut sums: Vec<Sum> = wanted.iter().map(|_| Sum::default()).collect();
        let k = &self.kinds.read().unwrap()[PODS];
        for ((ns, _), s) in &k.series {
            let Some(i) =
                s.spec.owner.as_ref().and_then(|(kind, name)| {
                    index.get(&(ns.as_str(), kind.as_str(), name.as_str()))
                })
            else {
                continue;
            };
            let sum = &mut sums[*i];
            for (t, v) in &s.samples {
                let e = sum.at.entry(*t).or_default();
                *e = [e[0] + v[0], e[1] + v[1]];
            }
            if let Some(v) = k.now(s, now) {
                let e = sum.now.get_or_insert([0.0; 2]);
                *e = [e[0] + v[0], e[1] + v[1]];
                sum.specs.push(s.spec.clone());
            }
        }
        sums.into_iter()
            .map(|s| {
                let total = |f: fn(&Spec) -> &Bounds| -> Bounds {
                    [0, 1].map(|i| s.specs.iter().map(|x| f(x)[i]).sum())
                };
                let spec = Spec {
                    owner: None,
                    request: total(|x| &x.request),
                    limit: total(|x| &x.limit),
                    allocatable: [None; 2],
                };
                let samples: Vec<Pair> = s.at.values().copied().collect();
                (
                    s.now.map(|n| usage(n, &spec, last(&samples, points))),
                    s.at.into_iter().collect(),
                )
            })
            .collect()
    }
}

// ---- metrics.k8s.io ----------------------------------------------------------------------------

#[derive(Deserialize)]
struct List {
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    metadata: ItemMeta,
    /// A node's.
    usage: Option<HashMap<String, String>>,
    /// A pod's.
    #[serde(default)]
    containers: Vec<ItemContainer>,
}

#[derive(Deserialize)]
struct ItemMeta {
    name: String,
    #[serde(default)]
    namespace: String,
}

#[derive(Deserialize)]
struct ItemContainer {
    usage: HashMap<String, String>,
}

/// A metrics.k8s.io list (PodMetricsList or NodeMetricsList) as figures.
pub fn parse(text: &str) -> serde_json::Result<Vec<(Key, Pair)>> {
    let l: List = serde_json::from_str(text)?;
    Ok(l.items
        .into_iter()
        .map(|i| {
            let mut v = [0.0; 2];
            for u in i.usage.iter().chain(i.containers.iter().map(|c| &c.usage)) {
                for (n, k) in ["cpu", "memory"].iter().enumerate() {
                    v[n] += u.get(*k).and_then(|q| quantity(q)).unwrap_or(0.0);
                }
            }
            ((i.metadata.namespace, i.metadata.name), v)
        })
        .collect())
}

/// Plain words for a failed read of metrics.k8s.io.
pub fn refusal(e: &kube::Error, what: &str) -> Note {
    let (state, message) = match e {
        kube::Error::Api(st) if st.code == 404 => (
            SourceState::Absent,
            "metrics-server is not installed on this cluster: no CPU or memory to show."
                .to_string(),
        ),
        kube::Error::Api(st) if st.code == 403 => (
            SourceState::Error,
            format!("CPU and memory: access denied to the metrics of {what} (metrics.k8s.io)."),
        ),
        kube::Error::Api(st) if matches!(st.code, 500..=599) => (
            SourceState::Error,
            "CPU and memory: metrics-server is declared but is not answering.".to_string(),
        ),
        _ => (
            SourceState::Error,
            format!("CPU and memory: {}.", classify(e).message().to_lowercase()),
        ),
    };
    Note {
        state,
        message: Some(message),
        raw: Some(e.to_string()),
    }
}

async fn fetch(client: &kube::Client, res: &str, what: &str) -> Read {
    let req = http::Request::get(format!("/apis/metrics.k8s.io/v1beta1/{res}"))
        .body(Vec::new())
        .expect("static request");
    let late = |raw: String| Note {
        state: SourceState::Error,
        message: Some("CPU and memory: metrics-server did not answer in time.".into()),
        raw: Some(raw),
    };
    let text = tokio::time::timeout(FETCH_TIMEOUT, client.request_text(req))
        .await
        .map_err(|_| late("timeout 15 s".into()))?
        .map_err(|e| refusal(&e, what))?;
    parse(&text).map_err(|e| Note {
        state: SourceState::Error,
        message: Some("CPU and memory: unexpected answer from metrics-server.".into()),
        raw: Some(e.to_string()),
    })
}

/// Reads the figures for as long as the session lives and is looked at. `client` must not retry by
/// itself: a metrics-server that is down answers 503, which is an answer.
pub async fn poll(client: kube::Client, inner: Weak<Inner>) {
    // requests, limits and owners come from the session's pods: let them be read first
    for _ in 0..40 {
        let Some(me) = inner.upgrade() else { return };
        if me.pods_settled() {
            break;
        }
        drop(me);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    loop {
        // the history keeps a session alive with no view open: nobody reads the figures then
        let Some(me) = inner.upgrade() else { return };
        if me.idle_for() >= IDLE {
            drop(me);
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        drop(me);
        let (pods, nodes) = futures::join!(
            fetch(&client, "pods", "pods"),
            fetch(&client, "nodes", "nodes")
        );
        let Some(me) = inner.upgrade() else { return };
        let absent = [&pods, &nodes]
            .iter()
            .all(|r| matches!(r, Err(n) if n.state == SourceState::Absent));
        for r in [&pods, &nodes] {
            if let Err(n) = r {
                tracing::debug!(raw = n.raw, "metrics.k8s.io");
            }
        }
        let (pod_specs, node_specs) = me.specs();
        let at = now_s();
        me.metrics.record(PODS, at, pods, pod_specs);
        me.metrics.record(NODES, at, nodes, node_specs);
        drop(me);
        tokio::time::sleep(if absent { ABSENT_EVERY } else { EVERY }).await;
    }
}

// ---- Prometheus (optional) ---------------------------------------------------------------------

/// Where a cluster's Prometheus (or anything with its query API) answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prometheus {
    /// Path prefix on the API server (service proxy).
    Proxy(String),
    Direct(http::Uri),
}

/// `namespace/service:port[/path]` (through the API server, with the admin's own
/// rights) or `http(s)://host:port[/path]`.
pub fn prometheus(s: &str) -> Result<Prometheus, String> {
    static PROXY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([a-z0-9-]+)/((?:https?:)?[a-z0-9-]+:[a-z0-9-]+)((?:/[A-Za-z0-9_-]+)*)/?$")
            .unwrap()
    });
    let bad = || {
        format!("invalid `prometheus`: {s:?} (expected \"namespace/service:port\" or \"http://host:port\")")
    };
    if s.starts_with("http://") || s.starts_with("https://") {
        let uri: http::Uri = s.parse().map_err(|_| bad())?;
        let plain =
            uri.query().is_none() && !uri.authority().is_some_and(|a| a.as_str().contains('@'));
        return plain.then_some(Prometheus::Direct(uri)).ok_or_else(bad);
    }
    let c = PROXY.captures(s).ok_or_else(bad)?;
    Ok(Prometheus::Proxy(format!(
        "/api/v1/namespaces/{}/services/{}/proxy{}",
        &c[1], &c[2], &c[3]
    )))
}

/// PromQL for [CPU, memory], on the kubelet's (cAdvisor) series. A workload's pods
/// are found by the names Kubernetes gives them.
pub fn queries(kind: &str, ns: &str, name: &str) -> [String; 2] {
    // the letters Kubernetes makes suffixes of: else `web-migrate` would count as `web`
    let id = "[bcdfghjklmnpqrstvwxz2456789]";
    let n = regex::escape(name);
    let pods = match kind {
        "Node" => {
            // the kubelet's own total (`node` when the scrape config sets it, else the
            // address label), which many setups drop: then node-exporter's
            let root = |m: &str| {
                let by = |sel: String| format!("sum({})", m.replace("SEL", &sel));
                let host = format!("{n}(:[0-9]+)?");
                format!(
                    "{} or {}",
                    by(format!("id=\"/\",node={name:?}")),
                    by(format!("id=\"/\",instance=~{host:?}"))
                )
            };
            let host = |m: &str| {
                format!("sum({m} * on(instance) group_left() node_uname_info{{nodename={name:?}}})")
            };
            return [
                format!(
                    "{} or {}",
                    root("rate(container_cpu_usage_seconds_total{SEL}[5m])"),
                    host("rate(node_cpu_seconds_total{mode!=\"idle\"}[5m])")
                ),
                format!(
                    "{} or {}",
                    root("container_memory_working_set_bytes{SEL}"),
                    host("(node_memory_MemTotal_bytes - node_memory_MemAvailable_bytes)")
                ),
            ];
        }
        "Pod" => n,
        "Deployment" => format!("{n}-{id}{{6,10}}-{id}{{5}}"),
        "StatefulSet" => format!("{n}-[0-9]+"),
        _ => format!("{n}-{id}{{5}}"),
    };
    // {:?} doubles the backslashes, as a PromQL string wants
    let sel = format!("namespace={ns:?},pod=~{pods:?},container!=\"\"");
    [
        format!("sum(rate(container_cpu_usage_seconds_total{{{sel}}}[5m]))"),
        format!("sum(container_memory_working_set_bytes{{{sel}}})"),
    ]
}

/// The first series of a `query_range` answer.
pub fn range_values(body: &Value) -> Result<Vec<(i64, f64)>, String> {
    if body["status"] != "success" {
        return Err(body["error"].as_str().unwrap_or("unexpected answer").into());
    }
    Ok(body
        .pointer("/data/result/0/values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let v: f64 = p[1].as_str()?.parse().ok()?;
            v.is_finite().then_some((p[0].as_f64()? as i64, v))
        })
        .collect())
}

async fn history(
    state: &AppState,
    ctx: &str,
    at: &Prometheus,
    queries: [String; 2],
    span: i64,
) -> anyhow::Result<Points> {
    let (client, prefix) = match at {
        Prometheus::Proxy(p) => (state.kube.client_once(ctx).await?, p.as_str()),
        Prometheus::Direct(uri) => {
            // no kubeconfig credentials here: they are the API server's
            let mut cfg = kube::Config::new(uri.clone());
            cfg.connect_timeout = Some(CONNECT_TIMEOUT);
            cfg.default_retry = false;
            (kube::Client::try_from(cfg)?, "")
        }
    };
    let end = now_s();
    let one = |q: String| {
        let client = client.clone();
        async move {
            let qs = serde_urlencoded::to_string([
                ("query", q),
                ("start", (end - span).to_string()),
                ("end", end.to_string()),
                ("step", (span / 120).to_string()),
            ])?;
            let req =
                http::Request::get(format!("{prefix}/api/v1/query_range?{qs}")).body(Vec::new())?;
            let body: Value = tokio::time::timeout(FETCH_TIMEOUT, client.request(req)).await??;
            range_values(&body).map_err(anyhow::Error::msg)
        }
    };
    let [cpu, mem] = queries;
    let (cpu, mem) = futures::try_join!(one(cpu), one(mem))?;
    let mut out: BTreeMap<i64, Pair> = BTreeMap::new();
    for (i, l) in [cpu, mem].into_iter().enumerate() {
        for (t, v) in l {
            out.entry(t).or_default()[i] = v;
        }
    }
    Ok(out.into_iter().collect())
}

// ---- GET /v1/metrics ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct MetricsQuery {
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
    /// Seconds of Prometheus history; absent: what kommandd has kept.
    span: Option<i64>,
}

const KINDS: [(&str, &str); 5] = [
    ("v1/pods", "Pod"),
    ("v1/nodes", "Node"),
    ("apps/v1/deployments", "Deployment"),
    ("apps/v1/statefulsets", "StatefulSet"),
    ("apps/v1/daemonsets", "DaemonSet"),
];

/// One object's use and its series. A history that can't be read leaves `error`
/// beside the current figures.
pub async fn object(
    State(state): State<AppState>,
    Query(q): Query<MetricsQuery>,
) -> Result<Json<Value>, Response> {
    valid_input(&q.ns, &q.name)?;
    if !state.kube.contexts().contains(&q.ctx) {
        return Err(bad_request(format!("Unknown context: {}", q.ctx)).into_response());
    }
    let Some((_, kind)) = KINDS.iter().find(|(id, _)| *id == q.res) else {
        return Err(bad_request(format!("No metrics for {}", q.res)).into_response());
    };
    if *kind != "Node" {
        valid_label("Namespace", &q.ns)?;
    }
    if q.span.is_some_and(|s| !(600..=7 * 86400).contains(&s)) {
        return Err(bad_request("Invalid period (10 min to 7 days)".into()).into_response());
    }
    let session = state
        .triage
        .open(&state.kube, &q.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let m = &session.inner.metrics;
    let now = now_s();
    let slot = if *kind == "Node" { NODES } else { PODS };
    let (usage, mut points) = if matches!(*kind, "Pod" | "Node") {
        let ns = if *kind == "Node" { "" } else { &q.ns };
        let key = (ns.to_string(), q.name.clone());
        (m.one(slot, &key, now, KEEP), m.points(slot, &key))
    } else {
        let owner = (q.ns.clone(), kind.to_string(), q.name.clone());
        m.workloads(&[owner], now, KEEP).remove(0)
    };
    let at = state
        .config()
        .clusters
        .get(&q.ctx)
        .and_then(|c| c.prometheus.as_deref())
        .and_then(|p| prometheus(p).ok());
    let mut error = None;
    if let (Some(span), Some(at)) = (q.span, &at) {
        match history(&state, &q.ctx, at, queries(kind, &q.ns, &q.name), span).await {
            Ok(p) => points = p,
            Err(e) => {
                points.clear();
                error = Some(json!({
                    "message": "Prometheus history unreadable",
                    "raw": format!("{e:#}"),
                }));
            }
        }
    }
    let points: Vec<Value> = points
        .into_iter()
        .map(|(t, v)| json!([t, short(0, v[0]), short(1, v[1])]))
        .collect();
    Ok(Json(json!({
        "usage": usage,
        "note": m.note(slot),
        "points": points,
        "prometheus": at.is_some(),
        "error": error,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pod(json: Value) -> Pod {
        serde_json::from_value(
            json!({"metadata": {"name": "web-1", "namespace": "shop"}, "spec": json}),
        )
        .unwrap()
    }
    fn key(ns: &str, n: &str) -> Key {
        (ns.into(), n.into())
    }
    const MI: f64 = 1024.0 * 1024.0;

    #[test]
    fn quantities_as_metrics_server_and_specs_write_them() {
        for (s, v) in [
            ("827739614n", 0.827739614),
            ("250m", 0.25),
            ("2", 2.0),
            ("0.5", 0.5),
            ("79804Ki", 79804.0 * 1024.0),
            ("1.5Gi", 1.5 * 1024.0 * MI),
            ("128M", 128e6),
            ("1e3", 1000.0),
            ("2E", 2e18),
        ] {
            let got = quantity(s).unwrap();
            assert!((got - v).abs() <= v * 1e-9, "{s}: {got}");
        }
        for s in ["", "abc", "1x", "1e", "Mi"] {
            assert_eq!(quantity(s), None, "{s}");
        }
    }

    #[test]
    fn a_pod_is_capped_only_when_every_container_is_and_sidecars_count() {
        let c = |r: Value| json!({"name": "c", "resources": r});
        let s = pod_spec(
            &pod(json!({"containers": [
                c(json!({"requests": {"cpu": "100m", "memory": "64Mi"}, "limits": {"cpu": "1", "memory": "128Mi"}})),
                c(json!({"requests": {"cpu": "50m"}, "limits": {"memory": "128Mi"}}))],
              "initContainers": [
                {"name": "side", "restartPolicy": "Always", "resources": {"requests": {"cpu": "50m"}, "limits": {"memory": "64Mi"}}},
                {"name": "once", "resources": {"requests": {"cpu": "4"}}}]})),
            None,
        );
        assert!((s.request[0].unwrap() - 0.2).abs() < 1e-9, "{s:?}");
        assert_eq!(s.request[1], None, "one container asks for no memory");
        assert_eq!(s.limit, [None, Some(320.0 * MI)]);
        let s = pod_spec(&pod(json!({"containers": [c(json!({}))]})), None);
        assert_eq!((s.request, s.limit), ([None; 2], [None; 2]));
        let s = pod_spec(
            &pod(
                json!({"resources": {"limits": {"cpu": "2"}}, "containers": [c(json!({"limits": {"cpu": "1"}}))]}),
            ),
            None,
        );
        assert_eq!(s.limit[0], Some(2.0), "pod-level wins");
    }

    fn spec(owner: &str, req: f64, lim: Option<f64>) -> Spec {
        Spec {
            owner: Some(("Deployment".into(), owner.into())),
            request: [Some(req), None],
            limit: [lim, Some(200.0 * MI)],
            allocatable: [None; 2],
        }
    }

    #[test]
    fn percentages_trend_and_a_pod_that_is_gone() {
        let m = Metrics::default();
        assert_eq!(m.note(PODS).state, SourceState::Loading);
        let web = key("shop", "web-1");
        let specs = || HashMap::from([(web.clone(), spec("web", 0.2, Some(1.0)))]);
        m.record(
            PODS,
            1000,
            Ok(vec![(web.clone(), [0.1, 50.0 * MI])]),
            specs(),
        );
        m.record(
            PODS,
            1030,
            Ok(vec![(web.clone(), [0.25, 100.0 * MI])]),
            specs(),
        );
        let u = m.one(PODS, &web, 1031, SPARK).unwrap();
        assert_eq!(
            (u.cpu.now, u.cpu.pct_request, u.cpu.pct_limit),
            (0.25, Some(125), Some(25))
        );
        assert_eq!((u.mem.pct_request, u.mem.pct_limit), (None, Some(50)));
        assert_eq!(u.cpu.spark, [0.1, 0.25]);
        // a failed read keeps the last figures for a while, then they are not "now" any more
        let e = kube::Error::Api(Box::new(
            kube::core::Status::failure("x", "x").with_code(503),
        ));
        m.record(PODS, 1060, Err(refusal(&e, "pods")), HashMap::new());
        assert!(m.one(PODS, &web, 1061, SPARK).is_some());
        assert!(m.one(PODS, &web, 1030 + STALE_S + 1, SPARK).is_none());
        assert_eq!(m.note(PODS).state, SourceState::Error);
        // read again after a pause: what came before it is not its trend
        let later = 1030 + 8 * 3600;
        m.record(PODS, later, Ok(vec![(web.clone(), [0.3, 0.0])]), specs());
        let u = m.one(PODS, &web, later, SPARK).unwrap();
        assert_eq!(u.cpu.spark, [0.3]);
        // absent from the next answer: gone, its series only counts for its workload
        m.record(PODS, later + 30, Ok(vec![]), HashMap::new());
        assert!(m.one(PODS, &web, later + 30, SPARK).is_none());
        assert_eq!(m.all(PODS, later + 30), None);
        let gone = later + (KEEP as i64 + 1) * 30;
        m.record(PODS, gone, Ok(vec![]), HashMap::new());
        assert!(m.points(PODS, &web).is_empty(), "forgotten in the end");
    }

    #[test]
    fn a_workload_adds_its_pods_and_its_trend_survives_a_rollout() {
        let m = Metrics::default();
        let (a, b, c) = (
            key("shop", "web-a"),
            key("shop", "web-b"),
            key("blog", "web-c"),
        );
        let s = |k: &Key, lim| (k.clone(), spec("web", 0.1, lim));
        m.record(
            PODS,
            1000,
            Ok(vec![(a.clone(), [0.1, MI]), (c.clone(), [9.0, MI])]),
            HashMap::from([s(&a, Some(1.0)), s(&c, Some(1.0))]),
        );
        m.record(
            PODS,
            1030,
            Ok(vec![(a.clone(), [0.1, MI]), (b.clone(), [0.2, MI])]),
            HashMap::from([s(&a, Some(1.0)), s(&b, Some(1.0))]),
        );
        let web = [(
            "shop".to_string(),
            "Deployment".to_string(),
            "web".to_string(),
        )];
        let u = m.workloads(&web, 1031, SPARK).remove(0).0.unwrap();
        assert_eq!(
            (u.cpu.now, u.cpu.limit, u.cpu.pct_limit),
            (0.3, Some(2.0), Some(15))
        );
        assert_eq!(
            u.cpu.spark,
            [0.1, 0.3],
            "the other namespace's web is not counted"
        );
        // `a` replaced by `b`, which has no limit: no percentage of a limit, the trend stays
        m.record(
            PODS,
            1060,
            Ok(vec![(b.clone(), [0.2, MI])]),
            HashMap::from([s(&b, None)]),
        );
        let u = m.workloads(&web, 1060, SPARK).remove(0).0.unwrap();
        assert_eq!((u.cpu.limit, u.cpu.pct_request), (None, Some(200)));
        assert_eq!(u.cpu.spark, [0.1, 0.3, 0.2]);
        let none = [(
            "shop".to_string(),
            "Deployment".to_string(),
            "nope".to_string(),
        )];
        assert!(m.workloads(&none, 1060, SPARK)[0].0.is_none());
    }

    #[test]
    fn metrics_lists_and_node_allocatable() {
        let pods = parse(r#"{"items":[{"metadata":{"name":"a","namespace":"n"},"containers":[
            {"name":"x","usage":{"cpu":"100m","memory":"1Mi"}},{"name":"y","usage":{"cpu":"9176341n","memory":"1024Ki"}}]}]}"#).unwrap();
        assert_eq!(pods[0].0, key("n", "a"));
        assert!((pods[0].1[0] - 0.109176341).abs() < 1e-9);
        assert_eq!(pods[0].1[1], 2.0 * MI);
        let nodes =
            parse(r#"{"items":[{"metadata":{"name":"n1"},"usage":{"cpu":"2","memory":"4Gi"}}]}"#)
                .unwrap();
        let node: Node = serde_json::from_value(
            json!({"metadata": {"name": "n1"}, "status": {"allocatable": {"cpu": "8", "memory": "16Gi"}}}),
        )
        .unwrap();
        let m = Metrics::default();
        let k = key("", "n1");
        m.record(
            NODES,
            5,
            Ok(nodes),
            HashMap::from([(k.clone(), node_spec(&node))]),
        );
        let u = m.one(NODES, &k, 5, SPARK).unwrap();
        assert_eq!(
            (
                u.cpu.pct_allocatable,
                u.mem.pct_allocatable,
                u.cpu.pct_limit
            ),
            (Some(25), Some(25), None)
        );
    }

    #[test]
    fn no_metrics_server_is_absent_and_said_plainly() {
        let api =
            |c| kube::Error::Api(Box::new(kube::core::Status::failure("x", "x").with_code(c)));
        let n = refusal(&api(404), "pods");
        assert_eq!(n.state, SourceState::Absent);
        assert!(n
            .message
            .unwrap()
            .starts_with("metrics-server is not installed"));
        assert!(refusal(&api(403), "nodes")
            .message
            .unwrap()
            .contains("access denied"));
        assert!(refusal(&api(503), "pods")
            .message
            .unwrap()
            .contains("is not answering"));
    }

    #[test]
    fn prometheus_address_queries_and_answer() {
        assert_eq!(
            prometheus("monitoring/prom:9090/select").unwrap(),
            Prometheus::Proxy(
                "/api/v1/namespaces/monitoring/services/prom:9090/proxy/select".into()
            )
        );
        assert!(matches!(
            prometheus("http://127.0.0.1:9090"),
            Ok(Prometheus::Direct(_))
        ));
        for bad in [
            "",
            "prom:9090",
            "a/b",
            "a/../b:1",
            "a/b:1/../../x",
            "http://u:p@h:1",
            "a/b:1?x",
        ] {
            assert!(prometheus(bad).is_err(), "{bad}");
        }
        let [cpu, mem] = queries("Deployment", "shop", "web.x");
        assert_eq!(
            cpu,
            r#"sum(rate(container_cpu_usage_seconds_total{namespace="shop",pod=~"web\\.x-[bcdfghjklmnpqrstvwxz2456789]{6,10}-[bcdfghjklmnpqrstvwxz2456789]{5}",container!=""}[5m]))"#
        );
        assert!(mem.starts_with("sum(container_memory_working_set_bytes{"));
        let [node, _] = queries("Node", "", "node-1");
        assert!(
            node.contains(r#"{id="/",node="node-1"}"#) && node.contains(" or "),
            "{node}"
        );
        let ok = json!({"status": "success", "data": {"result": [{"values": [[1, "0.5"], [61, "NaN"], [121, "1"]]}]}});
        assert_eq!(range_values(&ok).unwrap(), [(1, 0.5), (121, 1.0)]);
        assert_eq!(
            range_values(&json!({"status": "success", "data": {"result": []}})).unwrap(),
            []
        );
        assert_eq!(
            range_values(&json!({"status": "error", "error": "bad"})).unwrap_err(),
            "bad"
        );
    }
}
