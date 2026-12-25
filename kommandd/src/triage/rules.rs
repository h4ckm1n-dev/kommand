//! Triage rules: cluster state in, ranked incidents out. Pure (no I/O), so
//! every rule is tested on YAML fixtures (`tests/triage_rules.rs`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{ContainerStatus, Node, Pod};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{ObjectMeta, Time};
use k8s_openapi::jiff::Timestamp;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use super::{overload, steady, tools::Found, upkeep};
use crate::apps::{Claim, Route, Service, Workload};

/// A pod waiting to be scheduled for longer than this is an incident.
pub const PENDING_AFTER_S: i64 = 60;
/// A container that runs but isn't ready for longer than this is an incident: long enough for a
/// slow start or a rolling update.
pub const NOT_READY_AFTER_S: i64 = 600;
/// An OOM kill this recent is worth a warning even if the container runs again.
pub const RECENT_OOM_S: i64 = 3600;
/// A container restarted this often, last stopped in error this recently, is crash looping
/// even while it runs for a moment between back-offs.
pub const CRASH_RESTARTS: i32 = 3;
pub const CRASH_WINDOW_S: i64 = 600;
pub const CERT_WARN_DAYS: i64 = 14;
pub const CERT_CRITICAL_DAYS: i64 = 3;
/// Names listed in a cause before "…".
const LIST_MAX: usize = 5;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Critical,
    Warning,
}

/// An object the UI can open: `res` is the discovery id (`apps/v1/deployments`),
/// `None` for things that are not API objects (a git repo).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Ref {
    pub kind: String,
    pub res: Option<String>,
    pub namespace: Option<String>,
    pub name: String,
}

/// One step of a cause chain: an object and what it has to do with the problem.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Link {
    #[serde(flatten)]
    pub obj: Ref,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Incident {
    /// Stable across recomputations: `<rule>:<kind>:<ns>/<name>`.
    pub id: String,
    pub rule: &'static str,
    pub severity: Severity,
    /// "web keeps crashing".
    pub title: String,
    /// The cause, in one plain sentence.
    pub cause: String,
    /// What the incident is about (the workload, not each of its pods).
    pub subject: Ref,
    /// The pod that logs and shell act on, if any.
    pub target: Option<Ref>,
    pub chain: Vec<Link>,
    /// Pods affected (1 for non-pod incidents).
    pub count: usize,
    /// Those pods, to count each once however many incidents name it.
    #[serde(skip)]
    pub pods: Vec<Ref>,
    /// When it started, Unix seconds, when the cluster says so; the engine
    /// fills in first-seen otherwise.
    pub since: Option<i64>,
    /// `since` is when we first saw it: the cluster gives no start.
    pub seen_only: bool,
    /// The status text as the cluster wrote it.
    pub raw: String,
    /// The namespaces it hurts (empty: the whole cluster, e.g. a node). An
    /// Argo app counts for the namespaces it deploys to, not only its own.
    pub namespaces: Vec<String>,
    /// The incident of a node it began or comes with, when there is one.
    pub due_to: Option<String>,
    /// What began then and there may come from it.
    #[serde(skip)]
    pub reach: Option<steady::Reach>,
}

/// What the rules look at. CRD objects (cert-manager, Argo CD) stay JSON.
#[derive(Default)]
pub struct Snapshot<'a> {
    pub pods: Vec<&'a Pod>,
    pub nodes: Vec<&'a Node>,
    pub jobs: Vec<&'a Job>,
    pub certificates: Vec<&'a Value>,
    pub applications: Vec<&'a Value>,
    /// Deployments, StatefulSets, DaemonSets and CronJobs, slimmed down.
    pub workloads: Vec<&'a Workload>,
    pub services: Vec<&'a Service>,
    /// Empty while what they lead to isn't all read: a Service not listed yet isn't missing.
    pub routes: Vec<&'a Route>,
    pub claims: Vec<&'a Claim>,
    pub found: Arc<Found>,
    /// What happened to the nodes, as recorded.
    pub past: Vec<steady::Moment>,
    /// The probes without an answer in time, of the last hour; none when events aren't followed.
    pub late: Vec<overload::LateProbe>,
}

/// Every incident, most urgent first.
pub fn evaluate(s: &Snapshot, now: i64) -> Vec<Incident> {
    let argo = ArgoIndex::new(&s.applications);
    let jobs: HashMap<(&str, &str), &Job> = s
        .jobs
        .iter()
        .filter_map(|j| {
            Some((
                (
                    j.metadata.namespace.as_deref()?,
                    j.metadata.name.as_deref()?,
                ),
                *j,
            ))
        })
        .collect();
    let mut out = pods(s, now, &jobs, &argo);
    out.extend(s.nodes.iter().flat_map(|n| node(n)));
    out.extend(failed_jobs(s, &argo));
    out.extend(s.certificates.iter().filter_map(|c| certificate(c, now)));
    out.extend(s.applications.iter().flat_map(|a| application(a)));
    let past = steady::rules(s, now);
    out.extend(past);
    let slow = overload::rules(s, now, &jobs, &argo, &out);
    out.extend(slow);
    let more = upkeep::rules(s, now, &argo, &out);
    out.extend(more);
    out.sort_by(|a, b| {
        (a.severity, std::cmp::Reverse(a.count), &a.title).cmp(&(
            b.severity,
            std::cmp::Reverse(b.count),
            &b.title,
        ))
    });
    out
}

// ---- helpers -------------------------------------------------------------------------------

pub(crate) fn r(kind: &str, res: Option<&str>, ns: Option<&str>, name: &str) -> Ref {
    Ref {
        kind: kind.into(),
        res: res.map(Into::into),
        namespace: ns.map(Into::into),
        name: name.into(),
    }
}

pub(super) fn link(obj: Ref, note: Option<String>) -> Link {
    Link { obj, note }
}

fn ts(t: &Time) -> i64 {
    t.0.as_second()
}

fn parse_ts(v: &Value) -> Option<i64> {
    v.as_str()?.parse::<Timestamp>().ok().map(|t| t.as_second())
}

pub(crate) fn str_at<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    v.pointer(path)?.as_str().filter(|s| !s.is_empty())
}

pub(crate) fn time_at(v: &Value, path: &str) -> Option<i64> {
    parse_ts(v.pointer(path)?)
}

pub(super) fn names(list: &[String]) -> String {
    let mut s = list
        .iter()
        .take(LIST_MAX)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if list.len() > LIST_MAX {
        s.push_str(&format!(" and {} more", list.len() - LIST_MAX));
    }
    s
}

pub(super) fn plural(n: impl Into<i64>, one: &str, many: &str) -> String {
    let n = n.into();
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The API id of a built-in kind the UI may open.
pub(crate) fn builtin_res(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "Pod" => "v1/pods",
        "Node" => "v1/nodes",
        "Secret" => "v1/secrets",
        "ConfigMap" => "v1/configmaps",
        "Deployment" => "apps/v1/deployments",
        "ReplicaSet" => "apps/v1/replicasets",
        "StatefulSet" => "apps/v1/statefulsets",
        "DaemonSet" => "apps/v1/daemonsets",
        "Job" => "batch/v1/jobs",
        "CronJob" => "batch/v1/cronjobs",
        "Service" => "v1/services",
        "Ingress" => "networking.k8s.io/v1/ingresses",
        "PersistentVolumeClaim" => "v1/persistentvolumeclaims",
        "NetworkPolicy" => "networking.k8s.io/v1/networkpolicies",
        "HorizontalPodAutoscaler" => "autoscaling/v2/horizontalpodautoscalers",
        "Role" => "rbac.authorization.k8s.io/v1/roles",
        "RoleBinding" => "rbac.authorization.k8s.io/v1/rolebindings",
        "ClusterRole" => "rbac.authorization.k8s.io/v1/clusterroles",
        "ClusterRoleBinding" => "rbac.authorization.k8s.io/v1/clusterrolebindings",
        _ => return None,
    })
}

/// The discovery id of a CRD object: `<group>/<version>/<plural>`.
pub(crate) fn crd_res(obj: &Value, plural: &str) -> Option<String> {
    Some(format!("{}/{plural}", str_at(obj, "/apiVersion")?))
}

fn controller(m: &ObjectMeta) -> Option<(&str, &str)> {
    m.owner_references
        .as_ref()?
        .iter()
        .find(|o| o.controller == Some(true))
        .map(|o| (o.kind.as_str(), o.name.as_str()))
}

// ---- Argo CD: which app manages an object ----------------------------------------------------

pub(super) struct ArgoIndex<'a> {
    by_object: HashMap<(String, String, String), &'a Value>,
}

impl<'a> ArgoIndex<'a> {
    fn new(apps: &[&'a Value]) -> Self {
        let mut by_object = HashMap::new();
        for app in apps {
            for res in app
                .pointer("/status/resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let get = |k| res.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                by_object.insert((get("kind"), get("namespace"), get("name")), *app);
            }
        }
        ArgoIndex { by_object }
    }

    /// The Argo app and its git source, as chain links.
    pub(super) fn links(&self, subject: &Ref) -> Vec<Link> {
        let key = (
            subject.kind.clone(),
            subject.namespace.clone().unwrap_or_default(),
            subject.name.clone(),
        );
        self.by_object
            .get(&key)
            .map(|a| argo_links(a))
            .unwrap_or_default()
    }
}

/// `[Application, Git]` for an Argo app.
fn argo_links(app: &Value) -> Vec<Link> {
    let name = str_at(app, "/metadata/name").unwrap_or("?");
    let mut out = vec![link(
        r(
            "Application",
            crd_res(app, "applications").as_deref(),
            str_at(app, "/metadata/namespace"),
            name,
        ),
        Some("Argo CD application".into()),
    )];
    let src = app
        .pointer("/spec/source")
        .or_else(|| app.pointer("/spec/sources/0"));
    if let Some(repo) = src.and_then(|s| str_at(s, "/repoURL")) {
        let path = src.and_then(|s| str_at(s, "/path")).unwrap_or(".");
        let branch = src
            .and_then(|s| str_at(s, "/targetRevision"))
            .unwrap_or("HEAD");
        let mut note = format!("{path} on {branch}");
        if let Some(rev) = str_at(app, "/status/sync/revision") {
            note.push_str(&format!(" @ {}", &rev[..rev.len().min(7)]));
        }
        out.push(link(r("Git", None, None, repo), Some(note)));
    }
    out
}

// ---- pods ---------------------------------------------------------------------------------

/// What is wrong with one pod, before pods are grouped by workload.
struct Finding {
    rule: &'static str,
    severity: Severity,
    verb: &'static str,
    cause: String,
    raw: String,
    since: Option<i64>,
    extra: Vec<Link>,
}

static MISSING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\b(secret|configmap) "([^"]+)" not found"#).unwrap());
static MISSING_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"couldn't find key (\S+) in (Secret|ConfigMap) ([^/\s]+)/(\S+)").unwrap()
});

fn config_kind(word: &str) -> (&'static str, &'static str) {
    if word.eq_ignore_ascii_case("secret") {
        ("Secret", "The Secret")
    } else {
        ("ConfigMap", "The ConfigMap")
    }
}

/// `CreateContainerConfigError`: name the missing object or key, plainly.
fn config_error(ns: &str, msg: &str) -> (String, Vec<Link>) {
    if let Some(c) = MISSING_KEY.captures(msg) {
        let (kind, the) = config_kind(&c[2]);
        return (
            format!("{the} \"{}\" has no key \"{}\"", &c[4], &c[1]),
            vec![link(
                r(kind, builtin_res(kind), Some(&c[3]), &c[4]),
                Some(format!("key \"{}\" missing", &c[1])),
            )],
        );
    }
    if let Some(c) = MISSING.captures(msg) {
        let (kind, the) = config_kind(&c[1]);
        return (
            format!("{the} \"{}\" was not found", &c[2]),
            vec![link(
                r(kind, builtin_res(kind), Some(ns), &c[2]),
                Some("not found".into()),
            )],
        );
    }
    (
        format!("Invalid container configuration: {msg}"),
        Vec::new(),
    )
}

fn memory_limit(pod: &Pod, container: &str) -> Option<String> {
    let spec = pod.spec.as_ref()?;
    let all = spec.init_containers.iter().flatten();
    let c = all.chain(&spec.containers).find(|c| c.name == container)?;
    Some(
        c.resources
            .as_ref()?
            .limits
            .as_ref()?
            .get("memory")?
            .0
            .clone(),
    )
}

fn running_since(cs: &ContainerStatus) -> Option<i64> {
    let run = cs.state.as_ref()?.running.as_ref()?;
    Some(run.started_at.as_ref().map_or(0, ts))
}

fn container_finding(pod: &Pod, ns: &str, cs: &ContainerStatus, now: i64) -> Option<Finding> {
    let waiting = cs.state.as_ref().and_then(|s| s.waiting.as_ref());
    let reason = waiting.and_then(|w| w.reason.as_deref()).unwrap_or("");
    let wmsg = waiting.and_then(|w| w.message.clone()).unwrap_or_default();
    // the latest termination: the current state's while it is down, else the previous one
    let last = cs
        .state
        .as_ref()
        .and_then(|s| s.terminated.as_ref())
        .or(cs.last_state.as_ref().and_then(|s| s.terminated.as_ref()));
    // Between back-offs a crash-looping container is briefly Running or Terminated, not
    // CrashLoopBackOff: count it as crashing too, or the incident flickers and miscounts pods.
    let crashing = reason == "CrashLoopBackOff"
        || (reason.is_empty()
            && cs.restart_count >= CRASH_RESTARTS
            && last.is_some_and(|t| {
                // an app stopped by its liveness probe may well exit 0
                (t.exit_code != 0 || (!cs.ready && running_since(cs).is_some()))
                    && t.finished_at
                        .as_ref()
                        .is_some_and(|f| now - ts(f) < CRASH_WINDOW_S)
            }));
    let restarts = plural(cs.restart_count, "restart", "restarts");
    let oom = last.and_then(|t| t.reason.as_deref()) == Some("OOMKilled");
    let oom_cause = || {
        match memory_limit(pod, &cs.name) {
        Some(l) => format!(
            "The container \"{}\" exceeds its memory limit ({l}) and is killed (OOMKilled)",
            cs.name
        ),
        None => format!(
            "The container \"{}\" is killed for lack of memory (OOMKilled, with no limit: the node was short of memory)",
            cs.name
        ),
    }
    };
    match reason {
        _ if crashing && oom => Some(Finding {
            rule: "oom_killed",
            severity: Severity::Critical,
            verb: "is killed for lack of memory",
            cause: format!("{}: {restarts}.", oom_cause()),
            raw: wmsg,
            since: None,
            extra: Vec::new(),
        }),
        _ if crashing => {
            let exit = last
                .map(|t| match t.reason.as_deref() {
                    Some(r) if r != "Error" => format!(" (code {}, {r})", t.exit_code),
                    _ => format!(" (code {})", t.exit_code),
                })
                .unwrap_or_default();
            let tail = last.and_then(|t| t.message.clone()).unwrap_or_default();
            Some(Finding {
                rule: "crash_loop",
                severity: Severity::Critical,
                verb: "keeps crashing",
                cause: format!(
                    "The container \"{}\" stops{exit} and restarts in a loop: {restarts}.",
                    cs.name
                ),
                raw: [wmsg, tail].join("\n").trim().to_string(),
                since: None,
                extra: Vec::new(),
            })
        }
        "ErrImagePull" | "ImagePullBackOff" | "InvalidImageName" | "ErrImageNeverPull" => {
            let low = wmsg.to_lowercase();
            let why = if low.contains("not found") || low.contains("manifest unknown") {
                ": the image or its tag does not exist"
            } else if [
                "unauthorized",
                "denied",
                "authentication",
                "authorize",
                "forbidden",
            ]
            .iter()
            .any(|w| low.contains(w))
            {
                ": the registry refuses access (imagePullSecrets?)"
            } else if reason == "InvalidImageName" {
                ": invalid image name"
            } else {
                ""
            };
            Some(Finding {
                rule: "image_pull",
                severity: Severity::Critical,
                verb: "can't pull its image",
                cause: format!("Could not pull the image \"{}\"{why}.", cs.image),
                raw: wmsg,
                since: None,
                extra: Vec::new(),
            })
        }
        "CreateContainerConfigError" => {
            let (cause, extra) = config_error(ns, &wmsg);
            Some(Finding {
                rule: "config",
                severity: Severity::Critical,
                verb: "does not start: missing configuration",
                cause: format!("{cause}."),
                raw: wmsg,
                since: None,
                extra,
            })
        }
        _ if oom => {
            let at = last.and_then(|t| t.finished_at.as_ref()).map(ts)?;
            (now - at < RECENT_OOM_S).then(|| Finding {
                rule: "oom_killed",
                severity: Severity::Warning,
                verb: "was killed for lack of memory",
                cause: format!("{}: {restarts}.", oom_cause()),
                raw: last.and_then(|t| t.message.clone()).unwrap_or_default(),
                since: Some(at),
                extra: Vec::new(),
            })
        }
        _ => None,
    }
}

/// Whether a crash loop began when the pod stopped being Ready. Without a readiness probe a pod can be Ready
/// in each run, and that time is then only the last crash: its last run must have begun after it, and all its
/// restarts must fit since, with the kubelet's back-off (10 s, doubled each time, 5 min at most).
fn down_since_first_crash(cs: &ContainerStatus, not_ready: Option<i64>, now: i64) -> bool {
    let ended = |s: &Option<k8s_openapi::api::core::v1::ContainerState>| {
        let t = s.as_ref()?.terminated.as_ref()?;
        t.started_at.as_ref().map(ts)
    };
    let (Some(down), Some(run)) = (not_ready, ended(&cs.state).or(ended(&cs.last_state))) else {
        return false;
    };
    let n = i64::from(cs.restart_count - 1).max(0);
    let waited: i64 = (0..n.min(5)).map(|k| 10 << k).sum::<i64>() + (n - 5).max(0) * 300;
    down <= run && now - down >= waited
}

fn pod_findings(pod: &Pod, now: i64) -> Vec<Finding> {
    let ns = pod.metadata.namespace.as_deref().unwrap_or("");
    let Some(st) = pod.status.as_ref() else {
        return Vec::new();
    };
    let mut out: Vec<Finding> = Vec::new();
    // the start of what has no time of its own
    let not_ready = st
        .conditions
        .iter()
        .flatten()
        .find(|c| c.type_ == "Ready" && c.status != "True")
        .and_then(|c| c.last_transition_time.as_ref())
        .map(ts);
    for cs in st
        .init_container_statuses
        .iter()
        .flatten()
        .chain(st.container_statuses.iter().flatten())
    {
        if let Some(mut f) = container_finding(pod, ns, cs, now) {
            let crash = f.rule == "crash_loop" || f.rule == "oom_killed";
            if f.since.is_none() && (!crash || down_since_first_crash(cs, not_ready, now)) {
                f.since = not_ready;
            }
            if !out.iter().any(|o| o.rule == f.rule) {
                out.push(f);
            }
        }
    }
    // only when nothing above explains it (a past OOM, a warning, doesn't)
    if st.phase.as_deref() == Some("Running")
        && out.iter().all(|f| f.severity != Severity::Critical)
    {
        // an init container still running in a Running pod is a sidecar
        let init = st.init_container_statuses.iter().flatten();
        let stuck = init
            .chain(st.container_statuses.iter().flatten())
            .filter(|cs| !cs.ready)
            .find_map(|cs| {
                let started = running_since(cs)?;
                // the pod's clock also counts pulling images and init containers; after a
                // restart it is the right one, or each restart would hide the problem
                let since = match cs.restart_count {
                    0 => not_ready?.max(started),
                    _ => not_ready?,
                };
                (now - since >= NOT_READY_AFTER_S).then_some((cs, since))
            });
        if let Some((cs, since)) = stuck {
            let probe = match cs.started {
                Some(false) => "startup probe (startupProbe)",
                _ => "readiness probe (readinessProbe)",
            };
            out.push(Finding {
                rule: "not_ready",
                severity: Severity::Warning,
                verb: "is running but not ready",
                cause: format!(
                    "The container \"{}\" is running, but its {probe} does not succeed: services normally send it no traffic. See its logs, and the pod's events for the probe's answer.",
                    cs.name
                ),
                raw: st
                    .conditions
                    .iter()
                    .flatten()
                    .find(|c| c.type_ == "Ready")
                    .and_then(|c| c.message.clone())
                    .unwrap_or_default(),
                since: Some(since),
                extra: Vec::new(),
            });
        }
    }
    if st.phase.as_deref() == Some("Pending") {
        let unsched = st
            .conditions
            .iter()
            .flatten()
            .find(|c| c.type_ == "PodScheduled" && c.status == "False");
        if let Some(c) = unsched {
            let since = c
                .last_transition_time
                .as_ref()
                .or(pod.metadata.creation_timestamp.as_ref())
                .map(ts);
            if since.is_some_and(|t| now - t >= PENDING_AFTER_S) {
                let msg = c.message.clone().unwrap_or_default();
                out.push(Finding {
                    rule: "unschedulable",
                    severity: Severity::Warning,
                    verb: "is waiting for a node",
                    cause: format!("No node can take the pod: {msg}"),
                    raw: msg,
                    since,
                    extra: Vec::new(),
                });
            }
        }
    }
    out
}

/// The workload a pod belongs to, and the chain from the pod up to it.
pub(crate) fn workload(pod: &Pod, jobs: &HashMap<(&str, &str), &Job>) -> (Ref, Vec<Link>) {
    let ns = pod.metadata.namespace.as_deref();
    let name = pod.metadata.name.as_deref().unwrap_or("?");
    let pod_ref = r("Pod", Some("v1/pods"), ns, name);
    let mut chain = vec![link(pod_ref.clone(), None)];
    let Some((kind, owner)) = controller(&pod.metadata) else {
        return (pod_ref, chain);
    };
    let (kind, owner) = match kind {
        // web-5d9f8b7c4 with pod-template-hash 5d9f8b7c4 → Deployment web
        "ReplicaSet" => {
            let hash = pod
                .metadata
                .labels
                .as_ref()
                .and_then(|l| l.get("pod-template-hash"));
            match hash.and_then(|h| owner.strip_suffix(&format!("-{h}"))) {
                Some(d) => ("Deployment", d),
                None => ("ReplicaSet", owner),
            }
        }
        k => (k, owner),
    };
    let mut top = r(kind, builtin_res(kind), ns, owner);
    chain.push(link(top.clone(), None));
    if kind == "Job" {
        if let Some((ck, cn)) = ns
            .and_then(|n| jobs.get(&(n, owner)))
            .and_then(|j| controller(&j.metadata))
        {
            top = r(ck, builtin_res(ck), ns, cn);
            chain.push(link(top.clone(), None));
        }
    }
    (top, chain)
}

/// The finding of a group's first pod, the subject, its chain, the pods.
type Group = (Finding, Ref, Vec<Link>, Vec<Ref>);

fn pods(
    s: &Snapshot,
    now: i64,
    jobs: &HashMap<(&str, &str), &Job>,
    argo: &ArgoIndex,
) -> Vec<Incident> {
    // (rule, subject) → (finding of the first pod, its chain, the pods)
    let mut groups: BTreeMap<(String, String), Group> = BTreeMap::new();
    let mut sorted: Vec<&Pod> = s
        .pods
        .iter()
        .copied()
        .filter(|p| p.metadata.deletion_timestamp.is_none())
        .collect();
    sorted.sort_by(|a, b| a.metadata.name.cmp(&b.metadata.name));
    for pod in sorted {
        let findings = pod_findings(pod, now);
        if findings.is_empty() {
            continue;
        }
        let (subject, chain) = workload(pod, jobs);
        let pod_ref = chain[0].obj.clone();
        for f in findings {
            let key = (
                f.rule.to_string(),
                format!(
                    "{}/{}/{}",
                    subject.kind,
                    subject.namespace.as_deref().unwrap_or(""),
                    subject.name
                ),
            );
            match groups.get_mut(&key) {
                Some(g) => {
                    g.3.push(pod_ref.clone());
                    // one whose start isn't known may be the first
                    g.0.since = g.0.since.zip(f.since).map(|(a, b)| a.min(b));
                }
                None => {
                    groups.insert(
                        key,
                        (f, subject.clone(), chain.clone(), vec![pod_ref.clone()]),
                    );
                }
            }
        }
    }
    groups
        .into_values()
        .map(|(f, subject, mut chain, pods)| {
            chain.extend(f.extra);
            chain.extend(argo.links(&subject));
            let n = pods.len();
            let title = if subject.kind == "Pod" {
                format!("{} {}", subject.name, f.verb)
            } else if n > 1 {
                format!("{}: {n} pods — {}", subject.name, f.verb)
            } else {
                format!("{} {}", subject.name, f.verb)
            };
            Incident {
                seen_only: false,
                due_to: None,
                reach: None,
                id: format!(
                    "{}:{}:{}/{}",
                    f.rule,
                    subject.kind,
                    subject.namespace.as_deref().unwrap_or(""),
                    subject.name
                ),
                rule: f.rule,
                severity: f.severity,
                title,
                cause: f.cause,
                target: pods.first().cloned(),
                chain,
                count: n,
                pods,
                since: f.since,
                raw: f.raw,
                namespaces: subject.namespace.iter().cloned().collect(),
                subject,
            }
        })
        .collect()
}

// ---- nodes --------------------------------------------------------------------------------

fn node(n: &Node) -> Vec<Incident> {
    let name = n.metadata.name.as_deref().unwrap_or("?");
    let subject = r("Node", Some("v1/nodes"), None, name);
    let conds = n
        .status
        .as_ref()
        .and_then(|s| s.conditions.as_ref())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut out = Vec::new();
    let mk = |rule: &'static str, sev, title: String, cause: String, raw: String, since| Incident {
        seen_only: false,
        due_to: None,
        reach: None,
        id: format!("{rule}:Node:/{name}"),
        rule,
        severity: sev,
        title,
        cause,
        subject: subject.clone(),
        target: None,
        chain: vec![link(subject.clone(), None)],
        count: 1,
        pods: Vec::new(),
        since,
        raw,
        namespaces: Vec::new(),
    };
    if let Some(c) = conds
        .iter()
        .find(|c| c.type_ == "Ready" && c.status != "True")
    {
        let msg = c.message.clone().unwrap_or_default();
        let why = if c.status == "Unknown" {
            "the kubelet has stopped reporting".to_string()
        } else {
            format!("Ready = False ({})", c.reason.as_deref().unwrap_or("?"))
        };
        out.push(mk(
            "node_not_ready",
            Severity::Critical,
            format!("{name} is not ready"),
            format!("The node {name} no longer accepts pods: {why}."),
            msg,
            c.last_transition_time.as_ref().map(ts),
        ));
    }
    let pressures: Vec<&str> = conds
        .iter()
        .filter(|c| c.status == "True")
        .filter_map(|c| match c.type_.as_str() {
            "MemoryPressure" => Some("memory"),
            "DiskPressure" => Some("disk"),
            "PIDPressure" => Some("processes (PID)"),
            _ => None,
        })
        .collect();
    if !pressures.is_empty() {
        let since = conds
            .iter()
            .filter(|c| c.status == "True" && c.type_.ends_with("Pressure"))
            .filter_map(|c| c.last_transition_time.as_ref().map(ts))
            .min();
        let raw = conds
            .iter()
            .filter(|c| c.status == "True" && c.type_.ends_with("Pressure"))
            .map(|c| format!("{}: {}", c.type_, c.message.as_deref().unwrap_or("")))
            .collect::<Vec<_>>()
            .join("\n");
        out.push(mk(
            "node_pressure",
            Severity::Warning,
            format!("{name} is short of resources"),
            format!(
                "The node {name} is short of {}: the kubelet may evict pods.",
                pressures.join(" and ")
            ),
            raw,
            since,
        ));
    }
    out
}

// ---- jobs ---------------------------------------------------------------------------------

fn failed_jobs(s: &Snapshot, argo: &ArgoIndex) -> Vec<Incident> {
    let jobs = &s.jobs;
    // the newest job of each CronJob: an older failure is history, not an incident
    let mut newest: HashMap<(&str, &str), (&Time, &str)> = HashMap::new();
    for j in jobs {
        let (Some(ns), Some(name), Some(t)) = (
            j.metadata.namespace.as_deref(),
            j.metadata.name.as_deref(),
            j.metadata.creation_timestamp.as_ref(),
        ) else {
            continue;
        };
        if let Some(("CronJob", cj)) = controller(&j.metadata) {
            let e = newest.entry((ns, cj)).or_insert((t, name));
            if (t, name) > *e {
                *e = (t, name);
            }
        }
    }
    let mut out = Vec::new();
    for j in jobs {
        let ns = j.metadata.namespace.as_deref().unwrap_or("");
        let name = j.metadata.name.as_deref().unwrap_or("?");
        let failed = j
            .status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .and_then(|c| c.iter().find(|c| c.type_ == "Failed" && c.status == "True"));
        let Some(c) = failed else { continue };
        let job = r("Job", Some("batch/v1/jobs"), Some(ns), name);
        let mut chain = vec![link(job.clone(), None)];
        let mut subject = job.clone();
        let mut last_good = String::new();
        if upkeep::owned_by_a_backup(j) {
            continue; // told by the backup itself, whose latest run counts
        }
        if let Some(("CronJob", cj)) = controller(&j.metadata) {
            if newest.get(&(ns, cj)).map(|e| e.1) != Some(name) {
                continue;
            }
            subject = r("CronJob", Some("batch/v1/cronjobs"), Some(ns), cj);
            chain.push(link(subject.clone(), Some("last run".into())));
            last_good = upkeep::last_good_backup(&s.workloads, ns, cj);
        }
        chain.extend(argo.links(&subject));
        let msg = c.message.clone().unwrap_or_default();
        let why = match c.reason.as_deref() {
            Some("BackoffLimitExceeded") => "too many failures (backoffLimit reached)".to_string(),
            Some("DeadlineExceeded") => "timed out (activeDeadlineSeconds)".to_string(),
            Some(r) => r.to_string(),
            None => msg.clone(),
        };
        out.push(Incident {
            seen_only: false,
            due_to: None,
            reach: None,
            id: format!("job_failed:Job:{ns}/{name}"),
            rule: "job_failed",
            severity: Severity::Warning,
            title: format!("{name} failed"),
            cause: format!("The job {name} failed: {why}.{last_good}"),
            subject: job,
            target: None,
            chain,
            count: 1,
            pods: Vec::new(),
            since: c.last_transition_time.as_ref().map(ts),
            raw: msg,
            namespaces: vec![ns.to_string()],
        });
    }
    out
}

// ---- cert-manager -------------------------------------------------------------------------

fn certificate(c: &Value, now: i64) -> Option<Incident> {
    let name = str_at(c, "/metadata/name")?;
    let ns = str_at(c, "/metadata/namespace");
    let subject = r(
        "Certificate",
        crd_res(c, "certificates").as_deref(),
        ns,
        name,
    );
    let ready = c
        .pointer("/status/conditions")
        .and_then(Value::as_array)
        .and_then(|l| l.iter().find(|x| str_at(x, "/type") == Some("Ready")));
    let not_ready = ready.filter(|x| str_at(x, "/status") == Some("False"));
    let not_after = c.pointer("/status/notAfter").and_then(parse_ts);
    let days = not_after.map(|t| (t - now).div_euclid(86_400));
    let expiring = days.filter(|d| *d < CERT_WARN_DAYS);
    if not_ready.is_none() && expiring.is_none() {
        return None;
    }

    let mut chain = vec![link(subject.clone(), None)];
    if let Some(secret) = str_at(c, "/spec/secretName") {
        chain.push(link(
            r("Secret", Some("v1/secrets"), ns, secret),
            Some("holds the certificate".into()),
        ));
    }
    if let Some(issuer) = str_at(c, "/spec/issuerRef/name") {
        let kind = str_at(c, "/spec/issuerRef/kind").unwrap_or("Issuer");
        let (res, ins) = if kind == "ClusterIssuer" {
            ("cert-manager.io/v1/clusterissuers", None)
        } else {
            ("cert-manager.io/v1/issuers", ns)
        };
        chain.push(link(r(kind, Some(res), ins, issuer), Some("issuer".into())));
    }

    let date = |p: &str| str_at(c, p).map(|s| s[..s.len().min(10)].to_string());
    let expiry = days.map(|d| match d {
        d if d < 0 => format!(
            "expired on {}",
            date("/status/notAfter").unwrap_or_default()
        ),
        d => format!(
            "expires on {} (in {})",
            date("/status/notAfter").unwrap_or_default(),
            plural(d, "day", "days")
        ),
    });
    let late_renewal = c
        .pointer("/status/renewalTime")
        .and_then(parse_ts)
        .filter(|t| *t < now)
        .map(|_| {
            format!(
                "the renewal planned on {} did not happen",
                date("/status/renewalTime").unwrap_or_default()
            )
        });

    let (rule, severity, title, mut cause, raw, since) = match not_ready {
        Some(x) => (
            "cert_not_ready",
            Severity::Critical,
            format!("{name} is not valid"),
            format!(
                "The certificate {name} is not ready: {}",
                str_at(x, "/message").unwrap_or("unknown reason")
            ),
            str_at(x, "/message").unwrap_or("").to_string(),
            x.get("lastTransitionTime").and_then(parse_ts),
        ),
        None => {
            let d = expiring.unwrap_or(0);
            (
                "cert_expiry",
                if d < CERT_CRITICAL_DAYS {
                    Severity::Critical
                } else {
                    Severity::Warning
                },
                if d < 0 {
                    format!("{name} has expired")
                } else {
                    format!("{name} expires soon")
                },
                format!(
                    "The certificate {name} {}",
                    expiry.clone().unwrap_or_default()
                ),
                ready
                    .and_then(|x| str_at(x, "/message"))
                    .unwrap_or("")
                    .to_string(),
                None,
            )
        }
    };
    if not_ready.is_some() {
        if let Some(e) = expiry.filter(|_| expiring.is_some()) {
            cause.push_str(&format!("; it {e}"));
        }
    }
    if let Some(l) = late_renewal {
        cause.push_str(&format!("; {l}"));
    }
    cause.push('.');
    Some(Incident {
        seen_only: false,
        due_to: None,
        reach: None,
        id: format!("{rule}:Certificate:{}/{name}", ns.unwrap_or("")),
        rule,
        severity,
        title,
        cause,
        subject,
        target: None,
        chain,
        count: 1,
        pods: Vec::new(),
        since,
        raw,
        namespaces: ns.iter().map(|n| n.to_string()).collect(),
    })
}

// ---- Argo CD ------------------------------------------------------------------------------

/// The last sync of this Argo CD application failed.
pub(crate) fn sync_failed(app: &Value) -> bool {
    matches!(
        str_at(app, "/status/operationState/phase"),
        Some("Failed" | "Error")
    )
}

fn application(app: &Value) -> Vec<Incident> {
    let Some(name) = str_at(app, "/metadata/name") else {
        return Vec::new();
    };
    let ns = str_at(app, "/metadata/namespace");
    let subject = r(
        "Application",
        crd_res(app, "applications").as_deref(),
        ns,
        name,
    );
    let chain = argo_links(app);
    let resources: Vec<&Value> = app
        .pointer("/status/resources")
        .and_then(Value::as_array)
        .map(|l| l.iter().collect())
        .unwrap_or_default();
    let mut namespaces: Vec<String> = resources
        .iter()
        .filter_map(|x| str_at(x, "/namespace"))
        .chain(str_at(app, "/spec/destination/namespace"))
        .map(String::from)
        .collect();
    namespaces.sort();
    namespaces.dedup();
    let label = |x: &Value| {
        format!(
            "{} {}",
            str_at(x, "/kind").unwrap_or("?"),
            str_at(x, "/name").unwrap_or("?")
        )
    };
    let mk = |rule: &'static str, severity, title: String, cause: String, raw: String| Incident {
        seen_only: false,
        due_to: None,
        reach: None,
        id: format!("{rule}:Application:{}/{name}", ns.unwrap_or("")),
        rule,
        severity,
        title,
        cause,
        subject: subject.clone(),
        target: None,
        chain: chain.clone(),
        count: 1,
        pods: Vec::new(),
        since: None,
        raw,
        namespaces: namespaces.clone(),
    };
    let mut out = Vec::new();

    let health = str_at(app, "/status/health/status").unwrap_or("");
    if matches!(health, "Degraded" | "Missing") {
        let bad: Vec<String> = resources
            .iter()
            .filter(|x| str_at(x, "/health/status") == Some(health))
            .map(|x| label(x))
            .collect();
        let msg = str_at(app, "/status/health/message")
            .unwrap_or("")
            .to_string();
        let (sev, word) = if health == "Degraded" {
            (Severity::Critical, "degraded")
        } else {
            (Severity::Warning, "incomplete (missing resources)")
        };
        let what = if !bad.is_empty() {
            format!("at fault: {}", names(&bad))
        } else if !msg.is_empty() {
            msg.clone()
        } else if namespaces.is_empty() {
            "Argo CD does not name the resource at fault".to_string()
        } else {
            format!(
                "Argo CD does not name the resource at fault; see the incidents of {}",
                names(&namespaces)
            )
        };
        let mut i = mk(
            "argo_health",
            sev,
            format!("{name} is {}", word.split(' ').next().unwrap_or(word)),
            format!("The Argo CD application {name} is {word}: {what}."),
            msg,
        );
        i.since = app
            .pointer("/status/health/lastTransitionTime")
            .and_then(parse_ts);
        out.push(i);
    }

    let op_failed = sync_failed(app);
    if str_at(app, "/status/sync/status") == Some("OutOfSync") || op_failed {
        let diff: Vec<String> = resources
            .iter()
            .filter(|x| str_at(x, "/status") == Some("OutOfSync"))
            .map(|x| label(x))
            .collect();
        let op_msg = str_at(app, "/status/operationState/message").unwrap_or("");
        let mut cause = if op_failed {
            format!("The last sync of {name} failed: {op_msg}")
        } else {
            format!("The state of the cluster differs from git for {name}")
        };
        if !diff.is_empty() {
            cause.push_str(&format!("; different from git: {}", names(&diff)));
        }
        cause.push('.');
        out.push(mk(
            "argo_sync",
            if op_failed {
                Severity::Critical
            } else {
                Severity::Warning
            },
            if op_failed {
                format!("{name}: sync failed")
            } else {
                format!("{name} is not in sync")
            },
            cause,
            op_msg.to_string(),
        ));
    }
    out
}
