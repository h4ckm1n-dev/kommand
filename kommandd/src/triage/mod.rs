//! Triage: one session per context watches the kinds the rules need (pods,
//! nodes, jobs, cert-manager certificates, Argo CD applications), recomputes
//! the incidents on change, and answers `/v1/incidents` by long poll on `rev`.
//! The same session watches what the application model needs (`crate::apps`) and
//! answers `/v1/apps` on its own `rev`. A session opens on the first request and stops after `IDLE` without one.

pub mod cron;
pub mod overload;
pub mod rules;
pub mod steady;
pub mod tools;
mod upkeep;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use k8s_openapi::api::{
    apps::v1::{DaemonSet, Deployment, StatefulSet},
    autoscaling::v2::HorizontalPodAutoscaler,
    batch::v1::{CronJob, Job},
    core::v1::{
        ConfigMap, Event as ClusterEvent, Node, PersistentVolumeClaim, Pod, Secret, Service,
    },
    networking::v1::{Ingress, NetworkPolicy},
    rbac::v1::{ClusterRole, ClusterRoleBinding, Role, RoleBinding},
};
use kube::{
    api::{Api, DynamicObject},
    runtime::watcher::{self, watcher, Event},
    Resource,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use tokio::sync::{watch, Notify};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::apps::{self, App};
use crate::discovery;
use crate::history::{self, History, Recorder};
use crate::kube::{classify, Failure, Kube, DISCOVERY_TIMEOUT};
use crate::metrics::{self, Metrics};
use rules::{Incident, Severity, Snapshot};

pub const IDLE: Duration = Duration::from_secs(600);
/// Watch events within this window make one recomputation.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// Time-based rules (pending for a minute, cert expiry) need a clock tick.
const TICK: Duration = Duration::from_secs(30);
/// The recorder's question to the cluster, given up after.
const ANSWER: Duration = Duration::from_secs(5);
/// After a failed login: as often as the watches would try it.
const RELOGIN: Duration = Duration::from_secs(285);
const RETRY_MIN: Duration = Duration::from_millis(800);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// What the cluster refuses, or doesn't have, is asked for again this often: rights and CRDs come later.
const RETRY_ABSENT: Duration = Duration::from_secs(300);
/// A CRD that went is looked up again after this: its new version may take a moment.
const RETRY_CRD: Duration = Duration::from_secs(5);
/// Nobody asked for this long: the rules run on the clock tick only.
const REST: Duration = Duration::from_secs(60);
/// Long-poll ceiling: the mod's `fetch` gives up at 30 s.
pub const MAX_WAIT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Loading,
    Ok,
    /// The CRD is not installed: nothing to watch, not an error.
    Absent,
    Error,
}

/// How one watched kind is doing, for the UI ("Certificate: access denied").
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SourceStatus {
    pub kind: &'static str,
    pub state: SourceState,
    pub message: Option<String>,
    pub raw: Option<String>,
    /// Not worth waiting for: read once, known to give nothing (absent, access refused), or
    /// failing without being `NEEDED`.
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct Counts {
    pub critical: usize,
    pub warning: usize,
    /// Pods in scope that no incident names.
    pub ok: usize,
    pub pods: PodCounts,
}

/// The pods in scope, each once, at its worst severity.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct PodCounts {
    pub critical: usize,
    pub warning: usize,
    pub ok: usize,
}

/// Body of `GET /v1/incidents`.
#[derive(Debug, Serialize)]
pub struct IncidentsResponse {
    pub rev: u64,
    /// Every source has listed once (or is absent).
    pub complete: bool,
    pub incidents: Vec<Incident>,
    pub counts: Counts,
    pub sources: Vec<SourceStatus>,
}

/// The sources, in this order (indexes into `sources`).
const POD: usize = 0;
const NODE: usize = 1;
const JOB: usize = 2;
const CERT: usize = 3;
const APP: usize = 4;
const DEPLOY: usize = 5;
const STATEFUL: usize = 6;
const DAEMON: usize = 7;
const CRON: usize = 8;
const SERVICE: usize = 9;
const INGRESS: usize = 10;
const CLAIM: usize = 11;
const TRAEFIK: usize = 12;
const HTTPROUTE: usize = 13;
/// What Triage says it checked: all that its rules look at. One stays quiet when what it needs can't be read.
const TRIAGE: std::ops::Range<usize> = 0..APP_KINDS;
/// What a route leads to: one not read, and every route would seem to lead nowhere.
const BEHIND: [usize; 5] = [POD, DEPLOY, STATEFUL, DAEMON, SERVICE];
/// Without these the applications would be wrong (other groups, all healthy), not just short of a
/// layer: they are waited for as long as they fail. The others then show as a note.
const NEEDED: [usize; 6] = [POD, APP, DEPLOY, STATEFUL, DAEMON, CRON];
/// The last ones only feed the history, and are watched only when it records.
const APP_KINDS: usize = 14;
const CONFIGMAP: usize = 14;
const SECRET: usize = 15;
const EVENT: usize = 16;
const NETPOL: usize = 17;
const HPA: usize = 18;
const ROLE: usize = 19;
const BINDING: usize = 20;
const CLUSTER_ROLE: usize = 21;
const CLUSTER_BINDING: usize = 22;
const SEALED: usize = 23;
const KINDS: [&str; 24] = [
    "Pod",
    "Node",
    "Job",
    "Certificate",
    "Application",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "CronJob",
    "Service",
    "Ingress",
    "PersistentVolumeClaim",
    "IngressRoute",
    "HTTPRoute",
    "ConfigMap",
    "Secret",
    "Event",
    "NetworkPolicy",
    "HorizontalPodAutoscaler",
    "Role",
    "RoleBinding",
    "ClusterRole",
    "ClusterRoleBinding",
    "SealedSecret",
];
/// (slot, API group, kind) of the CRD sources, found by discovery.
const CRDS: [(usize, &str, &str); 5] = [
    (CERT, "cert-manager.io", "Certificate"),
    (APP, "argoproj.io", "Application"),
    (TRAEFIK, "traefik.io", "IngressRoute"),
    (HTTPROUTE, "gateway.networking.k8s.io", "HTTPRoute"),
    (SEALED, "bitnami.com", "SealedSecret"),
];

type Store<V> = RwLock<HashMap<String, V>>;

#[derive(Default)]
struct Stores {
    pods: Store<Pod>,
    nodes: Store<Node>,
    jobs: Store<Job>,
    certs: Store<Value>,
    apps: Store<Value>,
    deployments: Store<apps::Workload>,
    statefulsets: Store<apps::Workload>,
    daemonsets: Store<apps::Workload>,
    cronjobs: Store<apps::Workload>,
    services: Store<apps::Service>,
    ingresses: Store<apps::Route>,
    traefik: Store<apps::Route>,
    httproutes: Store<apps::Route>,
    claims: Store<apps::Claim>,
    /// The history has their content: here, only which exist.
    configmaps: Store<()>,
    secrets: Store<()>,
    events: Store<Option<overload::LateProbe>>,
    policies: Store<()>,
    scalers: Store<()>,
    roles: Store<()>,
    bindings: Store<()>,
    cluster_roles: Store<()>,
    cluster_bindings: Store<()>,
    sealed: Store<()>,
}

/// Body of `GET /v1/apps`.
#[derive(Debug, Serialize)]
pub struct AppsResponse {
    pub rev: u64,
    pub complete: bool,
    pub apps: Vec<App>,
    /// What the app asked for (`app=<id>`) is made of; absent when it is gone.
    pub detail: Option<apps::Detail>,
    pub sources: Vec<SourceStatus>,
    /// Whether there are CPU and memory figures, and why not.
    pub metrics: metrics::Note,
}

/// What requests read: written only by the engine.
struct View {
    rev: u64,
    incidents: Vec<Incident>,
    sources: Vec<SourceStatus>,
    /// Live pods per namespace, for `Counts::ok`.
    pods_per_ns: HashMap<String, usize>,
    apps_rev: u64,
    apps: Vec<App>,
}

pub struct Inner {
    stores: Stores,
    sources: Mutex<Vec<SourceStatus>>,
    view: RwLock<View>,
    rev: watch::Sender<u64>,
    apps_rev: watch::Sender<u64>,
    changed: Notify,
    /// What the cluster's own tools say.
    found: RwLock<Arc<tools::Found>>,
    /// What the history says happened to the nodes, read again with `found`.
    past: RwLock<Vec<steady::Moment>>,
    /// First time each incident id was seen, for incidents the cluster gives no start time.
    first_seen: Mutex<HashMap<String, (i64, bool)>>,
    pub metrics: Metrics,
    recorder: Option<Recorder>,
    /// The login failed the last time the clock asked the cluster.
    expired: AtomicBool,
    /// The last request, and the end of a rest without any.
    last_seen: Mutex<Instant>,
    looked_at: Notify,
}

pub(crate) fn now_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Inner {
    fn new() -> Inner {
        // `rev` starts at the clock (ms): a `since` from an older session never matches by accident.
        let base = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let sources: Vec<SourceStatus> = KINDS
            .iter()
            .map(|k| SourceStatus {
                kind: k,
                state: SourceState::Loading,
                message: None,
                raw: None,
                settled: false,
            })
            .collect();
        Inner {
            stores: Stores::default(),
            sources: Mutex::new(sources.clone()),
            view: RwLock::new(View {
                rev: base,
                incidents: Vec::new(),
                sources,
                pods_per_ns: HashMap::new(),
                apps_rev: base,
                apps: Vec::new(),
            }),
            rev: watch::channel(base).0,
            apps_rev: watch::channel(base).0,
            changed: Notify::new(),
            found: RwLock::default(),
            past: RwLock::default(),
            first_seen: Mutex::new(HashMap::new()),
            metrics: Metrics::default(),
            recorder: None,
            expired: AtomicBool::new(false),
            last_seen: Mutex::new(Instant::now()),
            looked_at: Notify::new(),
        }
    }

    pub(crate) fn idle_for(&self) -> Duration {
        self.last_seen.lock().unwrap().elapsed()
    }

    fn look(&self) {
        let rested = std::mem::replace(&mut *self.last_seen.lock().unwrap(), Instant::now());
        if rested.elapsed() >= REST {
            self.looked_at.notify_one();
        }
    }

    // ---- what the history asks for ----

    /// Hands an object of the watches to the recorder.
    fn record<K: Serialize + 'static>(&self, slot: usize, o: &K, listed: bool) {
        let Some(r) = &self.recorder else { return };
        let now = now_s();
        if let Some(p) = (o as &dyn std::any::Any).downcast_ref::<Pod>() {
            r.restarts(p, now);
            if p.metadata.owner_references.is_some() {
                return; // its workload's business: not worth turning into JSON
            }
        }
        let o = json(o);
        if slot == EVENT {
            let uid = o.pointer("/involvedObject/uid").and_then(Value::as_str);
            let pods = self.stores.pods.read().unwrap();
            r.event(&o, uid.and_then(|u| pods.get(u)), now);
        } else {
            r.observe(KINDS[slot], &o, listed, now);
        }
    }

    /// Everything the history follows is being followed. A route or certificate CRD that fails
    /// is only noted: it would otherwise empty the whole history.
    fn watching(&self) -> bool {
        let s = self.sources.lock().unwrap();
        s.iter().enumerate().all(|(i, s)| match s.state {
            SourceState::Ok | SourceState::Absent => true,
            SourceState::Loading => false,
            SourceState::Error => {
                [CERT, TRAEFIK, HTTPROUTE, SEALED].contains(&i)
                    || s.message.as_ref().is_some_and(|m| m.contains(REFUSED))
            }
        })
    }

    pub fn recording(&self) -> bool {
        self.recorder.as_ref().is_some_and(Recorder::recording) && self.watching()
    }

    /// The kinds whose changes are written, of those this cluster has.
    pub fn recorded_kinds(&self) -> Vec<&'static str> {
        let s = self.sources.lock().unwrap();
        s.iter()
            .filter(|s| self.recorder.is_some() && s.state == SourceState::Ok && s.kind != "Event")
            .map(|s| s.kind)
            .collect()
    }

    pub fn source_statuses(&self) -> Vec<SourceStatus> {
        self.sources.lock().unwrap().clone()
    }

    /// Argo CD's apps were read, or there are none to read.
    pub fn argo_known(&self) -> bool {
        self.sources.lock().unwrap()[APP].settled
    }

    pub fn argo_present(&self) -> bool {
        self.sources.lock().unwrap()[APP].state == SourceState::Ok
    }

    pub fn with_apps<T>(&self, f: impl FnOnce(&[App], &HashMap<String, Value>) -> T) -> T {
        let argo = self.stores.apps.read().unwrap();
        f(&self.view.read().unwrap().apps, &argo)
    }

    fn set_source(
        &self,
        slot: usize,
        state: SourceState,
        message: Option<String>,
        raw: Option<String>,
    ) {
        let mut s = self.sources.lock().unwrap();
        s[slot].settled |= match state {
            SourceState::Ok | SourceState::Absent => true,
            SourceState::Error => {
                !NEEDED.contains(&slot) || message.as_ref().is_some_and(|m| m.contains(REFUSED))
            }
            SourceState::Loading => false,
        };
        s[slot].state = state;
        s[slot].message = message;
        s[slot].raw = raw;
        drop(s);
        self.changed.notify_one();
    }

    fn refused(&self, slot: usize) -> bool {
        let s = &self.sources.lock().unwrap()[slot];
        s.state == SourceState::Error && s.message.as_ref().is_some_and(|m| m.contains(REFUSED))
    }

    /// Re-run the rules; bump `rev` if anything a client sees changed.
    pub fn recompute(&self, now: i64) {
        // before the stores: a source marked read here has its objects in what follows
        let mut sources = self.sources.lock().unwrap().clone();
        let found = self.found.read().unwrap().clone();
        let routed = BEHIND.iter().all(|i| sources[*i].state == SourceState::Ok);
        sources.extend(found.sources.iter().cloned());
        let pods = self.stores.pods.read().unwrap();
        let nodes = self.stores.nodes.read().unwrap();
        let jobs = self.stores.jobs.read().unwrap();
        let certs = self.stores.certs.read().unwrap();
        let apps = self.stores.apps.read().unwrap();
        let mut incidents = {
            // let go before `model`, which reads the same stores
            let s = &self.stores;
            let w = [&s.deployments, &s.statefulsets, &s.daemonsets, &s.cronjobs]
                .map(|x| x.read().unwrap());
            let r = [&s.ingresses, &s.traefik, &s.httproutes].map(|x| x.read().unwrap());
            let services = s.services.read().unwrap();
            let claims = s.claims.read().unwrap();
            let routes = r.iter().flat_map(|m| m.values());
            rules::evaluate(
                &Snapshot {
                    pods: pods.values().collect(),
                    nodes: nodes.values().collect(),
                    jobs: jobs.values().collect(),
                    certificates: certs.values().collect(),
                    applications: apps.values().collect(),
                    workloads: w.iter().flat_map(|m| m.values()).collect(),
                    services: services.values().collect(),
                    routes: routes.filter(|_| routed).collect(),
                    claims: claims.values().collect(),
                    found,
                    past: self.past.read().unwrap().clone(),
                    late: s
                        .events
                        .read()
                        .unwrap()
                        .values()
                        .flatten()
                        .cloned()
                        .collect(),
                },
                now,
            )
        };
        let mut pods_per_ns: HashMap<String, usize> = HashMap::new();
        for p in pods.values() {
            *pods_per_ns
                .entry(p.metadata.namespace.clone().unwrap_or_default())
                .or_default() += 1;
        }
        let model = self.model(&pods, &certs, &apps, &incidents);

        let mut seen = self.first_seen.lock().unwrap();
        seen.retain(|id, _| incidents.iter().any(|i| &i.id == id));
        for i in &mut incidents {
            // a crash loop is read differently while it runs and while it waits: its earliest start stands
            let looping =
                matches!(i.rule, "crash_loop" | "oom_killed") && i.severity == Severity::Critical;
            if i.since.is_some() && !looping {
                seen.remove(&i.id);
                continue;
            }
            let start = (i.since.unwrap_or(now), i.since.is_none());
            let first = seen.entry(i.id.clone()).or_insert(start);
            *first = start.min(*first);
            (i.since, i.seen_only) = (Some(first.0), first.1);
        }
        drop(seen);
        steady::tie(&mut incidents, &pods.values().collect::<Vec<_>>());
        drop((pods, nodes, jobs, certs, apps));

        let mut v = self.view.write().unwrap();
        if v.apps != model || v.sources != sources {
            v.apps = model;
            v.apps_rev += 1;
            self.apps_rev.send_replace(v.apps_rev);
        }
        if v.incidents != incidents || v.sources != sources || v.pods_per_ns != pods_per_ns {
            v.incidents = incidents;
            v.sources = sources;
            v.pods_per_ns = pods_per_ns;
            v.rev += 1;
            self.rev.send_replace(v.rev);
        }
    }

    fn nodes_and_services_settled(&self) -> bool {
        let s = self.sources.lock().unwrap();
        s[NODE].settled && s[SERVICE].settled
    }

    /// The nodes to ask for their disks, and where alerts can be read.
    fn tool_places(&self) -> (Vec<String>, Vec<(tools::Speaks, String)>) {
        let nodes = self.stores.nodes.read().unwrap();
        let services = self.stores.services.read().unwrap();
        (
            nodes
                .values()
                .filter_map(|n| n.metadata.name.clone())
                .collect(),
            tools::alert_sources(&services.values().collect::<Vec<_>>()),
        )
    }

    /// Writes the starts the history doesn't have yet, and reads what it knows of the nodes.
    fn record_starts(&self, starts: &[steady::Started]) {
        let Some(r) = &self.recorder else { return };
        let now = now_s();
        {
            let nodes = self.stores.nodes.read().unwrap();
            for s in starts {
                let is = |n: &&Node| n.metadata.name.as_deref() == Some(&s.node);
                if let Some(n) = nodes.values().find(is) {
                    r.started(n, s, now);
                }
            }
        }
        *self.past.write().unwrap() = r.node_moments(now - steady::COUNTED_S - 86_400);
    }

    fn set_found(&self, found: tools::Found) {
        *self.found.write().unwrap() = Arc::new(found);
        self.changed.notify_one();
    }

    /// The pods have been read once (or can't be).
    pub(crate) fn pods_settled(&self) -> bool {
        self.sources.lock().unwrap()[POD].settled
    }

    /// What the use of each pod and node is measured against, now.
    pub(crate) fn specs(&self) -> (metrics::Specs, metrics::Specs) {
        let jobs = self.stores.jobs.read().unwrap();
        let by_name: HashMap<(&str, &str), &Job> = jobs
            .values()
            .filter_map(|j| {
                let m = &j.metadata;
                Some(((m.namespace.as_deref()?, m.name.as_deref()?), j))
            })
            .collect();
        let key = |m: &k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta| {
            (
                m.namespace.clone().unwrap_or_default(),
                m.name.clone().unwrap_or_default(),
            )
        };
        let pods = self.stores.pods.read().unwrap();
        let nodes = self.stores.nodes.read().unwrap();
        (
            pods.values()
                .map(|p| {
                    let top = rules::workload(p, &by_name).0;
                    let spec = metrics::pod_spec(p, Some((top.kind, top.name)));
                    (key(&p.metadata), spec)
                })
                .collect(),
            nodes
                .values()
                .map(|n| (key(&n.metadata), metrics::node_spec(n)))
                .collect(),
        )
    }

    /// Nodes ready, cordoned, and all of them.
    pub(crate) fn nodes(&self) -> [usize; 3] {
        let nodes = self.stores.nodes.read().unwrap();
        let ready = |n: &&Node| {
            let all = n.status.as_ref().and_then(|s| s.conditions.as_ref());
            all.is_some_and(|l| l.iter().any(|c| c.type_ == "Ready" && c.status == "True"))
        };
        let shut = |n: &&Node| n.spec.as_ref().and_then(|s| s.unschedulable) == Some(true);
        [
            nodes.values().filter(ready).count(),
            nodes.values().filter(shut).count(),
            nodes.len(),
        ]
    }

    /// What the pods not yet over ask for, and what the nodes can give.
    pub(crate) fn capacity(&self) -> (metrics::Bounds, metrics::Bounds) {
        let (mut pods, nodes) = self.specs();
        for p in self.stores.pods.read().unwrap().values() {
            let phase = p.status.as_ref().and_then(|s| s.phase.as_deref());
            if matches!(phase, Some("Succeeded" | "Failed")) {
                let m = &p.metadata;
                pods.remove(&(
                    m.namespace.clone().unwrap_or_default(),
                    m.name.clone().unwrap_or_default(),
                ));
            }
        }
        let sum = |l: Vec<metrics::Bounds>| {
            [0, 1].map(|i| l.iter().filter_map(|b| b[i]).reduce(|a, b| a + b))
        };
        (
            sum(pods.values().map(|s| s.request).collect()),
            sum(nodes.values().map(|s| s.allocatable).collect()),
        )
    }

    /// Node debug pods still there, `(namespace, name, node, phase)`: kubectl never deletes the ones it makes.
    pub fn debug_pods(&self) -> Vec<(String, String, String, String)> {
        let pods = self.stores.pods.read().unwrap();
        let mut l: Vec<_> = pods
            .values()
            .filter(|p| p.metadata.deletion_timestamp.is_none())
            .filter_map(|p| {
                let name = p.metadata.name.clone()?;
                name.starts_with("node-debugger-").then(|| {
                    (
                        p.metadata.namespace.clone().unwrap_or_default(),
                        name,
                        p.spec
                            .as_ref()
                            .and_then(|s| s.node_name.clone())
                            .unwrap_or_default(),
                        p.status
                            .as_ref()
                            .and_then(|s| s.phase.clone())
                            .unwrap_or_default(),
                    )
                })
            })
            .collect();
        l.sort();
        l
    }

    /// The application model of what is stored now.
    fn model(
        &self,
        pods: &HashMap<String, Pod>,
        certs: &HashMap<String, Value>,
        argo: &HashMap<String, Value>,
        incidents: &[Incident],
    ) -> Vec<App> {
        let s = &self.stores;
        let w = [&s.deployments, &s.statefulsets, &s.daemonsets, &s.cronjobs]
            .map(|x| x.read().unwrap());
        let r = [&s.ingresses, &s.traefik, &s.httproutes].map(|x| x.read().unwrap());
        let services = s.services.read().unwrap();
        let claims = s.claims.read().unwrap();
        // the stores are hash maps: sorted, so the same state always gives the same answer
        fn sorted<'a, V>(maps: impl IntoIterator<Item = &'a HashMap<String, V>>) -> Vec<&'a V> {
            let mut all: Vec<(&String, &V)> = maps.into_iter().flatten().collect();
            all.sort_by_key(|(uid, _)| *uid);
            all.into_iter().map(|(_, v)| v).collect()
        }
        apps::build(&apps::World {
            pods: pods.values().collect(),
            workloads: sorted(w.iter().map(|m| &**m)),
            services: sorted([&*services]),
            routes: sorted(r.iter().map(|m| &**m)),
            claims: sorted([&*claims]),
            certificates: sorted([certs]),
            applications: sorted([argo]),
            incidents,
        })
    }

    /// Long-poll, then the applications present in `ns` ("" = all), with what `app` is made of.
    pub async fn respond_apps(
        &self,
        ns: &str,
        app: &str,
        since: Option<u64>,
        wait: Duration,
    ) -> AppsResponse {
        if let Some(since) = since {
            let mut rx = self.apps_rev.subscribe();
            let _ = tokio::time::timeout(wait.min(MAX_WAIT), rx.wait_for(|r| *r != since)).await;
        }
        let v = self.view.read().unwrap();
        // Half read, the model is wrong rather than partial (Argo's apps still missing: their
        // workloads would show under other names, all healthy): nothing until all is read.
        let sources = &v.sources[..APP_KINDS];
        let complete = sources.iter().all(|s| s.settled);
        let apps: &[App] = if complete { &v.apps } else { &[] };
        AppsResponse {
            rev: v.apps_rev,
            complete,
            apps: apps
                .iter()
                .filter(|a| ns.is_empty() || a.namespaces.contains(ns))
                .cloned()
                .collect(),
            detail: apps
                .iter()
                .find(|a| a.id == app)
                .map(|a| self.measured(a.detail.clone())),
            sources: sources.to_vec(),
            metrics: self.metrics.note(metrics::PODS),
        }
    }

    /// The detail with its workloads' CPU and memory.
    fn measured(&self, mut d: apps::Detail) -> apps::Detail {
        let owners: Vec<metrics::Owner> = d
            .workloads
            .iter()
            .map(|w| {
                let o = &w.obj;
                (
                    o.namespace.clone().unwrap_or_default(),
                    o.kind.clone(),
                    o.name.clone(),
                )
            })
            .collect();
        let use_of = self.metrics.workloads(&owners, now_s(), metrics::SPARK);
        for (w, (usage, _)) in d.workloads.iter_mut().zip(use_of) {
            w.usage = usage;
        }
        d
    }

    /// Long-poll (`since` = the client's rev) then the incidents of `ns` ("" = all).
    pub async fn respond(&self, ns: &str, since: Option<u64>, wait: Duration) -> IncidentsResponse {
        if let Some(since) = since {
            let mut rx = self.rev.subscribe();
            let _ = tokio::time::timeout(wait.min(MAX_WAIT), rx.wait_for(|r| *r != since)).await;
        }
        let v = self.view.read().unwrap();
        let incidents: Vec<Incident> = v
            .incidents
            .iter()
            .filter(|i| {
                ns.is_empty() || i.namespaces.is_empty() || i.namespaces.iter().any(|n| n == ns)
            })
            .cloned()
            .collect();
        let pods = if ns.is_empty() {
            v.pods_per_ns.values().sum()
        } else {
            v.pods_per_ns.get(ns).copied().unwrap_or(0)
        };
        let mut hurt: HashMap<(Option<&str>, &str), bool> = HashMap::new();
        for i in &incidents {
            for p in &i.pods {
                *hurt.entry((p.namespace.as_deref(), &p.name)).or_default() |=
                    i.severity == Severity::Critical;
            }
        }
        let critical = hurt.values().filter(|c| **c).count();
        let pods = PodCounts {
            critical,
            warning: hurt.len() - critical,
            ok: pods.saturating_sub(hurt.len()),
        };
        let counts = Counts {
            critical: incidents
                .iter()
                .filter(|i| i.severity == Severity::Critical)
                .count(),
            warning: incidents
                .iter()
                .filter(|i| i.severity == Severity::Warning)
                .count(),
            ok: pods.ok,
            pods,
        };
        let tools = v.sources[KINDS.len()..].iter();
        let sources: Vec<SourceStatus> = v.sources[TRIAGE].iter().chain(tools).cloned().collect();
        IncidentsResponse {
            rev: v.rev,
            // the tools come later, listed as loading: a slow one must not hold back what is known
            complete: v.sources[TRIAGE]
                .iter()
                .all(|s| s.state != SourceState::Loading),
            incidents,
            counts,
            sources,
        }
    }
}

const REFUSED: &str = "access denied";

/// Plain words for a failed watch of `kind`; `None` for `410 Gone`, which the
/// watcher repairs by itself by re-listing.
fn watch_error(kind: &str, e: &watcher::Error) -> Option<(String, String)> {
    let refused = |verb: &str| format!("{kind}: {REFUSED} ({verb} in the whole cluster)");
    let message = match e {
        watcher::Error::WatchError(st) if st.code == 410 => return None,
        watcher::Error::WatchError(st) if st.code == 403 => refused("watch"),
        watcher::Error::WatchError(_) => format!("{kind}: {}", Failure::Unreachable.message()),
        watcher::Error::InitialListFailed(k)
        | watcher::Error::WatchStartFailed(k)
        | watcher::Error::WatchFailed(k) => match k {
            kube::Error::Api(st) if st.code == 403 => {
                refused(if matches!(e, watcher::Error::InitialListFailed(_)) {
                    "list"
                } else {
                    "watch"
                })
            }
            _ => format!("{kind}: {}", classify(k).message()),
        },
        watcher::Error::NoResourceVersion => format!("{kind}: live updates are not possible"),
    };
    Some((message, e.to_string()))
}

/// The API of a watched kind isn't there any more: its CRD was removed, or serves another version.
fn api_gone(e: &watcher::Error) -> bool {
    match e {
        watcher::Error::WatchError(st) => st.code == 404,
        watcher::Error::InitialListFailed(kube::Error::Api(st))
        | watcher::Error::WatchStartFailed(kube::Error::Api(st))
        | watcher::Error::WatchFailed(kube::Error::Api(st)) => st.code == 404,
        _ => false,
    }
}

/// Keeps `store` equal to the cluster's objects of one kind. A failure shows in
/// the source's status and restarts from a fresh list (kube's watcher would
/// only retry the watch, never re-list: see the live-tables learning). Ends only for a CRD that
/// is no longer served as it was found.
async fn follow<K, V>(
    api: Api<K>,
    inner: Weak<Inner>,
    slot: usize,
    store: fn(&Stores) -> &Store<V>,
    convert: fn(K) -> V,
) where
    K: Resource + Clone + DeserializeOwned + Serialize + std::fmt::Debug + Send + 'static,
{
    follow_some(api, watcher::Config::default(), inner, slot, store, convert).await
}

/// `follow`, for the objects `cfg` selects.
async fn follow_some<K, V>(
    api: Api<K>,
    cfg: watcher::Config,
    inner: Weak<Inner>,
    slot: usize,
    store: fn(&Stores) -> &Store<V>,
    convert: fn(K) -> V,
) where
    K: Resource + Clone + DeserializeOwned + Serialize + std::fmt::Debug + Send + 'static,
{
    let kind = KINDS[slot];
    let mut backoff = RETRY_MIN;
    let mut relist = inner
        .upgrade()
        .and_then(|i| i.recorder.as_ref().map(Recorder::relists));
    loop {
        if let Some(r) = &mut relist {
            r.borrow_and_update();
        }
        let mut stream = std::pin::pin!(watcher(api.clone(), cfg.clone()));
        let mut fresh: Option<HashMap<String, V>> = None;
        loop {
            let ev = tokio::select! {
                ev = stream.next() => ev,
                // the history missed something: from a full list again, at once
                Some(Ok(())) = async { Some(relist.as_mut()?.changed().await) } => {
                    backoff = Duration::ZERO;
                    break;
                }
            };
            let Some(ev) = ev else { break };
            let Some(me) = inner.upgrade() else { return };
            if let (Some(r), Ok(Event::InitApply(_) | Event::InitDone)) = (&me.recorder, &ev) {
                if let Err(e) = r.identify(api.clone().into_client()).await {
                    tracing::warn!(kind, error = %e, "triage: cluster not identified");
                    let message = format!("{kind}: {}", classify(&e).message());
                    me.set_source(slot, SourceState::Error, Some(message), Some(e.to_string()));
                    r.lost(kind);
                    break;
                }
            }
            let uid = |o: &K| o.meta().uid.clone().unwrap_or_default();
            match ev {
                Ok(Event::Init) => fresh = Some(HashMap::new()),
                Ok(Event::InitApply(o)) => {
                    me.record(slot, &o, true);
                    if let Some(f) = fresh.as_mut() {
                        f.insert(uid(&o), convert(o));
                    }
                }
                Ok(Event::InitDone) => {
                    if let Some(f) = fresh.take() {
                        if let Some(r) = &me.recorder {
                            r.listed(kind, |uid| f.contains_key(uid), now_s());
                        }
                        *store(&me.stores).write().unwrap() = f;
                    }
                    backoff = RETRY_MIN;
                    me.set_source(slot, SourceState::Ok, None, None);
                }
                Ok(Event::Apply(o)) => {
                    me.record(slot, &o, false);
                    store(&me.stores)
                        .write()
                        .unwrap()
                        .insert(uid(&o), convert(o));
                    me.changed.notify_one();
                }
                Ok(Event::Delete(o)) => {
                    if let Some(r) = &me.recorder {
                        r.forget(&uid(&o));
                        r.deleted(&uid(&o), now_s());
                    }
                    store(&me.stores).write().unwrap().remove(&uid(&o));
                    me.changed.notify_one();
                }
                Err(e) if api_gone(&e) && CRDS.iter().any(|(s, ..)| *s == slot) => {
                    store(&me.stores).write().unwrap().clear();
                    if let Some(r) = &me.recorder {
                        r.lost(kind);
                    }
                    return me.set_source(slot, SourceState::Loading, None, None);
                }
                Err(e) => match watch_error(kind, &e) {
                    None => tracing::debug!(kind, error = %e, "triage: watch"),
                    Some((message, raw)) => {
                        tracing::warn!(kind, error = %e, "triage: watch failed");
                        me.set_source(slot, SourceState::Error, Some(message), Some(raw));
                        if let Some(r) = &me.recorder {
                            r.lost(kind);
                        }
                        break;
                    }
                },
            }
        }
        let refused = inner.upgrade().is_some_and(|me| me.refused(slot));
        tokio::time::sleep(if refused { RETRY_ABSENT } else { backoff }).await;
        backoff = (backoff * 2).clamp(RETRY_MIN, RETRY_MAX);
    }
}

/// Pods without what the rules never read (managedFields, annotations): memory at 5,000 pods.
fn slim_pod(mut p: Pod) -> Pod {
    p.metadata.managed_fields = None;
    p.metadata.annotations = None;
    p
}

fn slim<K: Resource>(mut o: K) -> K {
    o.meta_mut().managed_fields = None;
    o
}

fn json(o: impl Serialize) -> Value {
    serde_json::to_value(o).unwrap_or(Value::Null)
}

fn to_json(mut o: DynamicObject) -> Value {
    o.metadata.managed_fields = None;
    serde_json::to_value(o).unwrap_or(Value::Null)
}

pub struct Session {
    pub inner: Arc<Inner>,
    /// The last hour a view asked for it.
    hour: std::sync::atomic::AtomicI64,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        for t in self.tasks.lock().unwrap().iter() {
            t.abort();
        }
    }
}

/// Whether the cluster answers now. The lightest request there is: neither its database nor its
/// permissions are involved, and a refusal is an answer too.
async fn answers(client: &kube::Client) -> Result<(), Failure> {
    match tokio::time::timeout(ANSWER, client.apiserver_version()).await {
        Ok(Ok(_)) => Ok(()),
        // these three come from what stands before a server that is not reached
        Ok(Err(kube::Error::Api(e))) if !matches!(e.code, 502..=504) => Ok(()),
        Ok(Err(e)) => Err(classify(&e)),
        Err(_) => Err(Failure::Unreachable),
    }
}

impl Session {
    fn spawn(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        self.tasks
            .lock()
            .unwrap()
            .push(tokio::spawn(f).abort_handle());
    }

    fn first_look_of_the_hour(&self) -> bool {
        let hour = now_s() / 3600;
        self.hour.swap(hour, std::sync::atomic::Ordering::Relaxed) != hour
    }

    /// Whether to go on with no view open: it records, and its login still works (a retry with an
    /// expired one could open a login page).
    fn keeps_on(&self) -> bool {
        let expired = Failure::Credentials.message();
        self.inner.recorder.as_ref().is_some_and(Recorder::keeps_on)
            && !self.inner.expired.load(Relaxed)
            && !self
                .inner
                .source_statuses()
                .iter()
                .any(|s| s.message.as_ref().is_some_and(|m| m.contains(expired)))
    }

    /// Watches + engine for one context.
    fn start(client: kube::Client, once: kube::Client, recorder: Option<Recorder>) -> Arc<Session> {
        let mut inner = Inner::new();
        inner.recorder = recorder;
        inner.found = RwLock::new(Arc::new(tools::Found::unread()));
        let inner = Arc::new(inner);
        let s = Arc::new(Session {
            inner: inner.clone(),
            hour: Default::default(),
            tasks: Mutex::new(Vec::new()),
        });
        let w = Arc::downgrade(&inner);
        s.spawn(metrics::poll(once.clone(), w.clone()));
        s.spawn(tools::poll(once, w.clone()));
        s.spawn(follow(
            Api::<Pod>::all(client.clone()),
            w.clone(),
            POD,
            |s| &s.pods,
            slim_pod,
        ));
        s.spawn(follow(
            Api::<Node>::all(client.clone()),
            w.clone(),
            NODE,
            |s| &s.nodes,
            slim,
        ));
        s.spawn(follow(
            Api::<Job>::all(client.clone()),
            w.clone(),
            JOB,
            |s| &s.jobs,
            slim,
        ));
        macro_rules! app_source {
            ($kind:ty, $slot:expr, $store:ident, $convert:expr) => {
                s.spawn(follow(
                    Api::<$kind>::all(client.clone()),
                    w.clone(),
                    $slot,
                    |s| &s.$store,
                    |o| $convert(&json(o)),
                ))
            };
        }
        app_source!(Deployment, DEPLOY, deployments, |o| apps::workload(
            KINDS[DEPLOY],
            o
        ));
        app_source!(StatefulSet, STATEFUL, statefulsets, |o| apps::workload(
            KINDS[STATEFUL],
            o
        ));
        app_source!(DaemonSet, DAEMON, daemonsets, |o| apps::workload(
            KINDS[DAEMON],
            o
        ));
        app_source!(CronJob, CRON, cronjobs, |o| apps::workload(KINDS[CRON], o));
        app_source!(Service, SERVICE, services, apps::service);
        app_source!(Ingress, INGRESS, ingresses, apps::ingress);
        app_source!(PersistentVolumeClaim, CLAIM, claims, apps::claim);

        if inner.recorder.is_some() {
            // Helm's own storage is left out by the server: megabytes, and the values of charts.
            // Normal events tell what the changes already say.
            let some = |f: &str, l: &str| watcher::Config::default().fields(f).labels(l);
            s.spawn(follow_some(
                Api::<ConfigMap>::all(client.clone()),
                some("", "owner!=helm"),
                w.clone(),
                CONFIGMAP,
                |s| &s.configmaps,
                |_| (),
            ));
            s.spawn(follow_some(
                Api::<Secret>::all(client.clone()),
                some("type!=helm.sh/release.v1", "owner!=helm"),
                w.clone(),
                SECRET,
                |s| &s.secrets,
                |_| (),
            ));
            let events = follow_some(
                Api::<ClusterEvent>::all(client.clone()),
                some("type!=Normal", ""),
                w.clone(),
                EVENT,
                |s| &s.events,
                |e| overload::late_probe(&e),
            );
            macro_rules! history_source {
                ($kind:ty, $slot:expr, $store:ident) => {
                    s.spawn(follow(
                        Api::<$kind>::all(client.clone()),
                        w.clone(),
                        $slot,
                        |s| &s.$store,
                        |_| (),
                    ))
                };
            }
            history_source!(NetworkPolicy, NETPOL, policies);
            history_source!(HorizontalPodAutoscaler, HPA, scalers);
            history_source!(Role, ROLE, roles);
            history_source!(RoleBinding, BINDING, bindings);
            history_source!(ClusterRole, CLUSTER_ROLE, cluster_roles);
            history_source!(ClusterRoleBinding, CLUSTER_BINDING, cluster_bindings);
            let (clock, api) = (w.clone(), client.clone());
            s.spawn(async move {
                let mut open = false;
                let mut next = Instant::now() + history::TICK;
                loop {
                    let wait = if open {
                        history::TICK
                    } else {
                        Duration::from_secs(1)
                    };
                    tokio::time::sleep_until(next.min(Instant::now() + wait)).await;
                    // one at a time: asked again only once this one answered or was given up
                    let asked = if Instant::now() >= next {
                        next = Instant::now() + history::TICK;
                        Some(answers(&api).await)
                    } else {
                        None
                    };
                    let Some(me) = clock.upgrade() else { return };
                    let Some(r) = &me.recorder else { return };
                    if let Some(a) = asked {
                        r.answered(a.is_ok());
                        // asking again would run the login again, and could open its page
                        let expired = a == Err(Failure::Credentials);
                        me.expired.store(expired, Relaxed);
                        if expired {
                            next += RELOGIN;
                        }
                    }
                    open = r.tick(me.watching(), now_s());
                }
            });
            let pods = w.clone();
            s.spawn(async move {
                // an event names a pod; the pod, once read, names its workload
                while pods
                    .upgrade()
                    .is_some_and(|i| i.source_statuses()[POD].state == SourceState::Loading)
                {
                    tokio::time::sleep(DEBOUNCE).await;
                }
                events.await
            });
        }

        for (slot, group, kind) in CRDS {
            if slot == SEALED && inner.recorder.is_none() {
                continue;
            }
            let (w, client) = (w.clone(), client.clone());
            s.spawn(async move {
                let mut backoff = RETRY_MIN;
                loop {
                    let ri = loop {
                        let found = tokio::time::timeout(
                            DISCOVERY_TIMEOUT,
                            discovery::find_kind(&client, group, kind),
                        )
                        .await
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("timed out")));
                        let Some(me) = w.upgrade() else { return };
                        match found {
                            Ok(Some(ri)) => break ri,
                            Ok(None) => {
                                me.set_source(slot, SourceState::Absent, None, None);
                                drop(me);
                                tokio::time::sleep(RETRY_ABSENT).await;
                                continue;
                            }
                            Err(e) => me.set_source(
                                slot,
                                SourceState::Error,
                                Some(match e.downcast_ref::<kube::Error>() {
                                    Some(kube::Error::Api(st)) if st.code == 403 => {
                                        format!("{kind}: {REFUSED} (API discovery)")
                                    }
                                    _ => format!("{kind}: {}", classify(e.as_ref()).message()),
                                }),
                                Some(format!("{e:#}")),
                            ),
                        }
                        drop(me);
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(RETRY_MAX);
                    };
                    let api = Api::<DynamicObject>::all_with(client.clone(), &ri.api_resource());
                    match slot {
                        CERT => follow(api, w.clone(), slot, |s| &s.certs, to_json).await,
                        APP => follow(api, w.clone(), slot, |s| &s.apps, to_json).await,
                        SEALED => follow(api, w.clone(), slot, |s| &s.sealed, |_| ()).await,
                        TRAEFIK => {
                            let convert = |o| apps::ingress_route(&to_json(o));
                            follow(api, w.clone(), slot, |s| &s.traefik, convert).await
                        }
                        _ => {
                            let convert = |o| apps::http_route(&to_json(o));
                            follow(api, w.clone(), slot, |s| &s.httproutes, convert).await
                        }
                    }
                    tokio::time::sleep(RETRY_CRD).await;
                }
            });
        }

        let w = Arc::downgrade(&inner);
        s.spawn(async move {
            loop {
                tokio::select! {
                    _ = async { w.upgrade()?.changed.notified().await; Some(()) } => {
                        tokio::time::sleep(DEBOUNCE).await
                    }
                    _ = tokio::time::sleep(TICK) => {}
                }
                let Some(me) = w.upgrade() else { return };
                // recording with nobody looking: the rules can wait for the next tick
                if me.idle_for() >= REST {
                    tokio::select! {
                        _ = me.looked_at.notified() => {}
                        _ = tokio::time::sleep(TICK) => {}
                    }
                }
                me.recompute(now_s());
            }
        });
        s
    }
}

/// Session registry, one per context.
pub struct Triage {
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    idle: Duration,
    reaper: std::sync::atomic::AtomicBool,
    /// Or why there is none.
    history: Result<Arc<History>, String>,
}

impl Default for Triage {
    fn default() -> Self {
        Triage {
            sessions: Arc::default(),
            idle: IDLE,
            reaper: Default::default(),
            history: Err("not started".into()),
        }
    }
}

impl Triage {
    /// With the history that records the sessions, or why it can't.
    pub fn recorded(history: Result<Arc<History>, String>) -> Triage {
        Triage {
            history,
            ..Triage::default()
        }
    }

    pub fn history(&self) -> Result<Arc<History>, String> {
        self.history.clone()
    }

    /// Records again the contexts looked at lately, without counting as a look.
    pub async fn resume(&self, kube: &Arc<Kube>) {
        let Ok(h) = &self.history else { return };
        for ctx in h.recent() {
            if kube.contexts().contains(&ctx) {
                if let Err(e) = self.session(kube, &ctx).await {
                    tracing::warn!(ctx, "history: resume failed: {e:#}");
                }
            }
        }
    }

    /// The context was renamed or taken out: its name may soon mean another cluster.
    pub fn forget(&self, ctx: &str) {
        let old = self.sessions.lock().unwrap().remove(ctx);
        drop(old); // not under the lock
    }

    /// Starts every session anew: whether they record has changed.
    pub async fn restart(&self, kube: &Arc<Kube>) {
        let old = std::mem::take(&mut *self.sessions.lock().unwrap());
        drop(old); // not under the lock
        self.resume(kube).await;
    }

    /// The context's session, started if needed. Errors when no client can be
    /// built (bad kubeconfig entry): an unreachable cluster opens a session
    /// whose sources report the failure.
    pub async fn open(&self, kube: &Arc<Kube>, ctx: &str) -> anyhow::Result<Arc<Session>> {
        let s = self.session(kube, ctx).await?;
        if let (Ok(h), true) = (&self.history, s.first_look_of_the_hour()) {
            h.used(ctx); // once an hour is enough to know it
        }
        s.inner.look();
        Ok(s)
    }

    async fn session(&self, kube: &Arc<Kube>, ctx: &str) -> anyhow::Result<Arc<Session>> {
        if let Some(s) = self.sessions.lock().unwrap().get(ctx) {
            return Ok(s.clone());
        }
        let (client, at) = kube.client_at(ctx).await?;
        let once = kube.client_once(ctx).await?;
        self.start_reaper();
        let recorder = || {
            let h = self.history.as_ref().ok()?;
            Some(h.recorder(ctx)?.at(&at))
        };
        let mut map = self.sessions.lock().unwrap();
        let s = map
            .entry(ctx.to_string())
            .or_insert_with(|| Session::start(client, once, recorder()));
        Ok(s.clone())
    }

    pub fn len(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    /// The Argo CD app managing an object, and whether it self-heals, from the
    /// context's open session (none open: unknown, `None`).
    pub fn argo_app(&self, ctx: &str, kind: &str, ns: &str, name: &str) -> Option<(String, bool)> {
        let app = self.argo_object(ctx, kind, ns, name)?;
        let heal = app.pointer("/spec/syncPolicy/automated/selfHeal") == Some(&Value::Bool(true));
        let name = app.pointer("/metadata/name").and_then(Value::as_str);
        Some((name.unwrap_or("?").to_string(), heal))
    }

    /// That app's `Application`, whole (its git source is there).
    fn argo_object(&self, ctx: &str, kind: &str, ns: &str, name: &str) -> Option<Value> {
        let s = self.sessions.lock().unwrap().get(ctx)?.clone();
        let apps = s.inner.stores.apps.read().unwrap();
        let manages = |app: &&Value| {
            app.pointer("/status/resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|r| {
                    let get = |k| r.get(k).and_then(Value::as_str).unwrap_or("");
                    get("kind") == kind && get("namespace") == ns && get("name") == name
                })
        };
        apps.values().find(manages).cloned()
    }

    /// The context's session if one is open, not kept alive by this.
    pub fn peek(&self, ctx: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(ctx).cloned()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn start_reaper(&self) {
        if self.reaper.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let sessions = Arc::downgrade(&self.sessions);
        let idle = self.idle;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let Some(sessions) = sessions.upgrade() else {
                    return;
                };
                // dropped outside the lock; `Drop` aborts the session's tasks
                // not under the lock either: a recording session asks the history
                let idle: Vec<(String, Arc<Session>)> = {
                    let map = sessions.lock().unwrap();
                    map.iter()
                        .filter(|(_, s)| s.inner.idle_for() >= idle)
                        .map(|(k, s)| (k.clone(), s.clone()))
                        .collect()
                };
                let expired: Vec<Arc<Session>> = {
                    let gone: Vec<String> = idle
                        .into_iter()
                        .filter(|(_, s)| !s.keeps_on())
                        .map(|(k, _)| k)
                        .collect();
                    let mut map = sessions.lock().unwrap();
                    gone.iter().filter_map(|k| map.remove(k)).collect()
                };
                drop(expired);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pod(ns: &str, name: &str, crash: bool) -> Pod {
        let state = if crash {
            r#"{"waiting": {"reason": "CrashLoopBackOff"}}"#
        } else {
            r#"{"running": {}}"#
        };
        serde_json::from_str(&format!(
            r#"{{"metadata": {{"name": "{name}", "namespace": "{ns}", "uid": "{ns}-{name}"}},
               "status": {{"phase": "Running", "containerStatuses": [{{"name": "app", "image": "x",
               "imageID": "", "ready": false, "restartCount": 3, "state": {state}}}]}}}}"#
        ))
        .unwrap()
    }

    fn put(inner: &Inner, p: Pod) {
        let uid = p.metadata.uid.clone().unwrap();
        inner.stores.pods.write().unwrap().insert(uid, p);
    }

    fn node(name: &str) -> Node {
        serde_json::from_value(serde_json::json!({
            "metadata": {"name": name, "uid": name},
            "status": {"conditions": [{"type": "Ready", "status": "False", "reason": "KubeletNotReady"}]}
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_crash_loops_start_never_moves_and_is_only_said_when_known() {
        const T0: i64 = 1_767_225_600; // 2026-01-01T00:00:00Z
        let at = |s: i64| {
            format!(
                "2026-01-01T{:02}:{:02}:{:02}Z",
                s / 3600,
                s / 60 % 60,
                s % 60
            )
        };
        // down: when the pod stopped being Ready (None: Ready, it runs between two crashes); run: when its last run began
        let step = |down: Option<i64>, run: i64, restarts: i32| -> Pod {
            let mut p = serde_json::to_value(pod("a", "web", down.is_some())).unwrap();
            let c = &mut p["status"]["containerStatuses"][0];
            c["restartCount"] = restarts.into();
            c["ready"] = down.is_none().into();
            c["lastState"] = serde_json::json!({"terminated": {"exitCode": 1, "startedAt": at(run), "finishedAt": at(run + 1)}});
            if let Some(d) = down {
                p["status"]["conditions"] = serde_json::json!([{"type": "Ready", "status": "False", "lastTransitionTime": at(d)}]);
            }
            serde_json::from_value(p).unwrap()
        };
        async fn starts(steps: Vec<(Pod, i64)>) -> Vec<Option<(i64, bool)>> {
            let inner = Inner::new();
            let mut out = Vec::new();
            for (p, now) in steps {
                put(&inner, p);
                inner.recompute(T0 + now);
                let r = inner.respond("", None, Duration::ZERO).await;
                let i = r.incidents.iter().find(|i| i.rule == "crash_loop");
                out.push(i.map(|i| (i.since.unwrap() - T0, i.seen_only)));
            }
            out
        }
        // never Ready since the first crash: known, whatever the pod does next; over, then again: another one
        let known = starts(vec![
            (step(Some(100), 140, 3), 150),
            (step(None, 190, 4), 200),
            (step(Some(260), 200, 5), 270),
            (pod("a", "web", false), 300),
            (step(Some(5000), 5100, 3), 5110),
        ]);
        let first = Some((100, false));
        assert_eq!(
            known.await,
            [first, first, first, None, Some((5000, false))]
        );
        // Ready in each run: that time is only the last crash
        let flapping = starts(vec![
            (step(Some(1000), 900, 3), 1030),
            (step(None, 1040, 4), 1050),
        ]);
        assert_eq!(flapping.await, [Some((1030, true)); 2]);
        // that is enough to tie it to a k3s that restarted just before
        let inner = Inner::new();
        let mut up = serde_json::to_value(node("n1")).unwrap();
        up["metadata"]["creationTimestamp"] = "2025-01-01T00:00:00Z".into();
        up["status"]["conditions"] = serde_json::json!([{"type": "Ready", "status": "True", "lastTransitionTime": "2025-01-01T00:00:00Z"}]);
        let up = serde_json::from_value(up).unwrap();
        inner.stores.nodes.write().unwrap().insert("n1".into(), up);
        *inner.past.write().unwrap() = vec![steady::Moment {
            node: "n1".into(),
            what: steady::What::Agent,
            at: T0 + 900,
            until: None,
        }];
        for (down, run, now) in [(Some(1000), 900, 1030), (None, 5000, 5010)] {
            let mut p = step(down, run, 3);
            p.spec = Some(
                serde_json::from_value(serde_json::json!({"nodeName": "n1", "containers": []}))
                    .unwrap(),
            );
            put(&inner, p);
            inner.recompute(T0 + now);
            let r = inner.respond("", None, Duration::ZERO).await;
            let of = |rule| r.incidents.iter().find(|i| i.rule == rule).unwrap();
            let (crash, start) = (of("crash_loop"), of("node_agent_restarted"));
            assert_eq!(crash.due_to.as_ref(), Some(&start.id), "at {now}");
            assert_eq!(start.chain.last().unwrap().obj.name, "web");
        }
        // found with more restarts than fit since then
        let old = starts(vec![(step(Some(1000), 1010, 812), 1060)]);
        assert_eq!(old.await, [Some((1060, true))]);
    }

    #[tokio::test]
    async fn incidents_by_namespace_with_counts_and_first_seen() {
        let inner = Inner::new();
        put(&inner, pod("a", "web", true));
        put(&inner, pod("a", "ok1", false));
        put(&inner, pod("b", "api", true));
        put(&inner, pod("b", "ok2", false));
        inner
            .stores
            .nodes
            .write()
            .unwrap()
            .insert("n".into(), node("node-1"));
        inner.recompute(1000);

        let all = inner.respond("", None, Duration::ZERO).await;
        assert_eq!(all.incidents.len(), 3);
        assert_eq!(
            all.counts,
            Counts {
                critical: 3,
                warning: 0,
                ok: 2,
                pods: PodCounts {
                    critical: 2,
                    warning: 0,
                    ok: 2
                }
            }
        );
        assert!(
            all.incidents.iter().all(|i| i.since == Some(1000)),
            "first seen"
        );
        assert!(all.incidents.iter().all(|i| i.seen_only));
        assert!(!all.complete, "sources still loading");

        let a = inner.respond("a", None, Duration::ZERO).await;
        let ids: Vec<_> = a.incidents.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids.len(), 2, "{ids:?}");
        assert!(
            ids.contains(&"node_not_ready:Node:/node-1"),
            "cluster-wide kept"
        );
        assert!(ids.contains(&"crash_loop:Pod:a/web"));
        assert_eq!(a.counts.ok, 1);

        // named by a second, milder incident, a pod still counts once, at its worst
        {
            let mut v = inner.view.write().unwrap();
            let mut twice = v
                .incidents
                .iter()
                .find(|i| !i.pods.is_empty())
                .unwrap()
                .clone();
            twice.severity = Severity::Warning;
            v.incidents.push(twice);
        }
        let c = inner.respond("", None, Duration::ZERO).await.counts;
        assert_eq!((c.critical, c.warning), (3, 1), "incidents");
        assert_eq!((c.pods.critical, c.pods.warning, c.pods.ok), (2, 0, 2));
        inner.view.write().unwrap().incidents.pop();

        // first seen sticks; a later recompute with no change keeps rev
        inner.recompute(2000);
        let again = inner.respond("", None, Duration::ZERO).await;
        assert_eq!(again.rev, all.rev);
        assert!(again.incidents.iter().all(|i| i.since == Some(1000)));
    }

    #[tokio::test]
    async fn long_poll_wakes_on_a_new_incident_only() {
        let inner = Arc::new(Inner::new());
        inner.recompute(1000);
        let rev = inner.respond("", None, Duration::ZERO).await.rev;

        let t = Instant::now();
        let r = inner
            .respond("", Some(rev), Duration::from_millis(200))
            .await;
        assert_eq!(r.rev, rev);
        assert!(t.elapsed() >= Duration::from_millis(200));

        let i2 = inner.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            put(&i2, pod("a", "web", true));
            i2.recompute(1001);
        });
        let t = Instant::now();
        let r = inner.respond("", Some(rev), Duration::from_secs(10)).await;
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(r.rev, rev + 1);
        assert_eq!(r.incidents.len(), 1);
    }

    #[tokio::test]
    async fn sources_report_state_and_complete_when_none_is_loading() {
        let inner = Inner::new();
        for slot in TRIAGE {
            inner.set_source(slot, SourceState::Ok, None, None);
        }
        inner.set_source(CERT, SourceState::Absent, None, None);
        inner.set_source(
            APP,
            SourceState::Error,
            Some("Application: access denied".into()),
            None,
        );
        inner.recompute(1);
        let r = inner.respond("", None, Duration::ZERO).await;
        assert!(r.complete);
        assert_eq!(
            r.sources[APP].message.as_deref(),
            Some("Application: access denied")
        );
        assert_eq!(
            serde_json::to_value(&r.sources[CERT]).unwrap()["state"],
            "absent"
        );
    }

    #[tokio::test]
    async fn applications_wait_for_a_first_read_of_every_source_then_filter_and_long_poll() {
        let inner = Arc::new(Inner::new());
        let add = |ns: &str| {
            let o = serde_json::json!({"metadata": {"name": "web", "namespace": ns}});
            let w = apps::workload("Deployment", &o);
            inner
                .stores
                .deployments
                .write()
                .unwrap()
                .insert(ns.into(), w);
        };
        add("shop");
        add("blog");
        for slot in (0..KINDS.len()).filter(|s| ![APP, HTTPROUTE].contains(s)) {
            inner.set_source(slot, SourceState::Ok, None, None);
        }
        // never blocks the view for good
        inner.set_source(
            HTTPROUTE,
            SourceState::Error,
            Some("HTTPRoute: unreachable".into()),
            None,
        );
        let get = |ns: &'static str, since| {
            let inner = inner.clone();
            async move {
                inner
                    .respond_apps(ns, "ns:shop", since, Duration::from_secs(5))
                    .await
            }
        };
        inner.set_source(
            APP,
            SourceState::Error,
            Some("Application: unreachable".into()),
            None,
        );
        inner.recompute(1);
        let r = get("", None).await;
        assert!(
            !r.complete && r.apps.is_empty() && r.detail.is_none(),
            "failed, never read"
        );
        assert!(!r.sources[APP].settled && r.sources[HTTPROUTE].settled);

        inner.set_source(
            APP,
            SourceState::Error,
            Some(format!("Application: {REFUSED}")),
            None,
        );
        inner.recompute(2);
        let r = get("", Some(r.rev)).await;
        assert!(
            r.complete && r.detail.is_some(),
            "refused: nothing more will come"
        );
        assert_eq!(r.apps.len(), 2);
        assert_eq!(get("blog", None).await.apps.len(), 1);

        inner.set_source(
            POD,
            SourceState::Error,
            Some("Pod: unreachable".into()),
            None,
        );
        inner.recompute(3);
        assert!(
            get("", None).await.complete,
            "read once: still shown when the watch drops"
        );
    }

    #[test]
    fn watch_errors_in_plain_words_and_410_is_not_one() {
        let status = |code| {
            let mut st = kube::core::Status::failure("x", "y");
            st.code = code;
            Box::new(st)
        };
        assert!(watch_error("Pod", &watcher::Error::WatchError(status(410))).is_none());
        let (m, _) = watch_error(
            "Job",
            &watcher::Error::InitialListFailed(kube::Error::Api(status(403))),
        )
        .unwrap();
        assert_eq!(m, "Job: access denied (list in the whole cluster)");
        let (m, _) = watch_error("Pod", &watcher::Error::WatchError(status(403))).unwrap();
        assert_eq!(m, "Pod: access denied (watch in the whole cluster)");
    }
}
