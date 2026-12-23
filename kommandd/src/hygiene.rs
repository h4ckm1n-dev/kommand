//! Hygiene: what works today and will hurt one day. Pure rules on the workloads' pod templates (no
//! requests or memory limit, floating image tag, no probe, privileges) and on the API versions objects
//! were written with. Results by application, the riskiest first, each with its fix.
//!
//! A missing CPU limit is not reported: throttling hurts more than it protects, and many leave it out
//! on purpose. The containers of a pod made by hand or by an operator are not looked at.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::Response,
    Json,
};
use kube::api::{ApiResource, GroupVersionKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    apps::App,
    objects::{list_all, valid_label, API_TIMEOUT},
    server::{failure, known_ctx, AppState},
    triage::rules::{builtin_res, r, str_at, Ref},
};

/// How long the application model may take to be read before the results are grouped by namespace.
const MODEL_WAIT: Duration = Duration::from_secs(12);
/// Where Kubernetes' own components live: privileges are how they work.
const SYSTEM: &str = "kube-system";

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Privileged,
    HostPath,
    HostNamespace,
    RemovedApi,
    AgingApi,
    FloatingImage,
    NoMemoryLimit,
    NoRequests,
    NoProbe,
    NoReadiness,
}

impl Rule {
    /// (title, why it matters and how to fix it)
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Rule::Privileged => ("Privileged container", "It has every right on the node: whoever gets into it controls the machine. Remove privileged, and add only the capability it needs."),
            Rule::HostPath => ("Access to the node's disk", "The container reads or writes files of the node (hostPath). Prefer a PersistentVolumeClaim, or a read-only mount."),
            Rule::HostNamespace => ("Node network or processes shared", "The pod sees the node's whole network or processes and escapes NetworkPolicies. Remove hostNetwork, hostPID and hostIPC, and expose a Service."),
            Rule::RemovedApi => ("Removed API version", "Kubernetes no longer knows this version: the original manifest will be refused at the next deployment. Change its apiVersion."),
            Rule::AgingApi => ("API version removed soon", "This cluster still accepts it, but the Kubernetes version that removes it does not. Change the manifest's apiVersion before upgrading the cluster."),
            Rule::FloatingImage => ("Image without a fixed version", "A restart may start another version without warning, and going back is impossible. Pin a version tag, or a digest."),
            Rule::NoMemoryLimit => ("No memory limit", "A memory leak can bring down the other pods of the node. Add resources.limits.memory."),
            Rule::NoRequests => ("No reserved resources", "The node can be overloaded, and this pod is among the first evicted. Add resources.requests (cpu and memory)."),
            Rule::NoProbe => ("No probe", "Kubernetes can't see whether the application is stuck or not ready yet. Add a readinessProbe, and a livenessProbe if a restart fixes it."),
            Rule::NoReadiness => ("No readiness probe", "Traffic arrives before the application is ready: errors at each deployment. Add a readinessProbe."),
        }
    }
}

/// One rule broken by one object.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub rule: Rule,
    pub risk: Risk,
    pub obj: Ref,
    /// Which containers, paths or versions.
    pub detail: String,
}

// ---- API versions ------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Removed {
    /// The Kubernetes version that no longer has it.
    pub gone: &'static str,
    pub now: &'static str,
}

/// Whether Kubernetes removed this version of its own API, and what replaces it.
pub fn removed(api_version: &str, kind: &str) -> Option<Removed> {
    let (gone, now) = match (api_version, kind) {
        ("extensions/v1beta1", "Ingress") => ("1.22", "networking.k8s.io/v1"),
        ("extensions/v1beta1", "NetworkPolicy") => ("1.16", "networking.k8s.io/v1"),
        ("extensions/v1beta1" | "policy/v1beta1", "PodSecurityPolicy") => {
            ("1.25", "Pod Security Admission")
        }
        ("extensions/v1beta1" | "apps/v1beta1" | "apps/v1beta2", _) => ("1.16", "apps/v1"),
        ("networking.k8s.io/v1beta1", "Ingress" | "IngressClass") => {
            ("1.22", "networking.k8s.io/v1")
        }
        ("rbac.authorization.k8s.io/v1alpha1" | "rbac.authorization.k8s.io/v1beta1", _) => {
            ("1.22", "rbac.authorization.k8s.io/v1")
        }
        ("apiextensions.k8s.io/v1beta1", _) => ("1.22", "apiextensions.k8s.io/v1"),
        ("apiregistration.k8s.io/v1beta1", _) => ("1.22", "apiregistration.k8s.io/v1"),
        (
            "admissionregistration.k8s.io/v1beta1",
            "MutatingWebhookConfiguration" | "ValidatingWebhookConfiguration",
        ) => ("1.22", "admissionregistration.k8s.io/v1"),
        ("certificates.k8s.io/v1beta1", "CertificateSigningRequest") => {
            ("1.22", "certificates.k8s.io/v1")
        }
        ("coordination.k8s.io/v1beta1", "Lease") => ("1.22", "coordination.k8s.io/v1"),
        ("scheduling.k8s.io/v1beta1", "PriorityClass") => ("1.22", "scheduling.k8s.io/v1"),
        ("storage.k8s.io/v1beta1", "CSIStorageCapacity") => ("1.27", "storage.k8s.io/v1"),
        (
            "storage.k8s.io/v1beta1",
            "CSIDriver" | "CSINode" | "StorageClass" | "VolumeAttachment",
        ) => ("1.22", "storage.k8s.io/v1"),
        ("batch/v1beta1", "CronJob") => ("1.25", "batch/v1"),
        ("discovery.k8s.io/v1beta1", "EndpointSlice") => ("1.25", "discovery.k8s.io/v1"),
        ("events.k8s.io/v1beta1", "Event") => ("1.25", "events.k8s.io/v1"),
        ("policy/v1beta1", "PodDisruptionBudget") => ("1.25", "policy/v1"),
        ("node.k8s.io/v1beta1", "RuntimeClass") => ("1.25", "node.k8s.io/v1"),
        ("autoscaling/v2beta1", _) => ("1.25", "autoscaling/v2"),
        ("autoscaling/v2beta2", _) => ("1.26", "autoscaling/v2"),
        ("flowcontrol.apiserver.k8s.io/v1beta1", _) => ("1.26", "flowcontrol.apiserver.k8s.io/v1"),
        ("flowcontrol.apiserver.k8s.io/v1beta2", _) => ("1.29", "flowcontrol.apiserver.k8s.io/v1"),
        ("flowcontrol.apiserver.k8s.io/v1beta3", _) => ("1.32", "flowcontrol.apiserver.k8s.io/v1"),
        _ => return None,
    };
    Some(Removed { gone, now })
}

/// The versions an object was written with, and by whom: the API server gives every object in its
/// current version, only `managedFields` and kubectl's copy remember the manifest's.
fn written_with(o: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let fields = o.pointer("/metadata/managedFields");
    for f in fields.and_then(Value::as_array).into_iter().flatten() {
        // a status is written by a controller, not from a manifest
        if str_at(f, "/subresource").is_none() {
            if let (Some(v), Some(m)) = (str_at(f, "/apiVersion"), str_at(f, "/manager")) {
                out.push((v.into(), m.into()));
            }
        }
    }
    let copy = "/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration";
    if let Some(v) = str_at(o, copy)
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|c| str_at(&c, "/apiVersion").map(String::from))
    {
        out.push((v, "kubectl apply".into()));
    }
    out
}

/// `1.30` or `1.30+` → (1, 30).
pub fn version(major: &str, minor: &str) -> Option<(u32, u32)> {
    let n = |s: &str| {
        s.trim_end_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .ok()
    };
    Some((n(major)?, n(minor)?))
}

/// `server`: the cluster's version. Unknown, a removed API counts as already gone: a needless check
/// costs less than a refused deployment.
pub fn api_findings(kind: &str, o: &Value, server: Option<(u32, u32)>) -> Vec<Finding> {
    let (mut gone, mut aging) = (Vec::new(), Vec::new());
    for (v, by) in written_with(o) {
        let Some(g) = removed(&v, kind) else { continue };
        let at = g.gone.split_once('.').and_then(|(a, b)| version(a, b));
        let still = server.is_some_and(|s| Some(s) < at);
        let (list, word) = if still {
            (&mut aging, "to be removed in")
        } else {
            (&mut gone, "removed in")
        };
        list.push(format!(
            "written in {v} by {by}, {word} {}, use {}",
            g.gone, g.now
        ));
    }
    [
        (Rule::RemovedApi, Risk::Medium, gone),
        (Rule::AgingApi, Risk::Low, aging),
    ]
    .into_iter()
    .filter(|(_, _, l)| !l.is_empty())
    .map(|(rule, risk, mut l)| {
        l.sort();
        l.dedup();
        Finding {
            rule,
            risk,
            obj: object(kind, o),
            detail: l.join("; "),
        }
    })
    .collect()
}

// ---- pod templates -----------------------------------------------------------------------------

fn object(kind: &str, o: &Value) -> Ref {
    let ns = str_at(o, "/metadata/namespace");
    r(
        kind,
        builtin_res(kind),
        ns,
        str_at(o, "/metadata/name").unwrap_or("?"),
    )
}

/// What a namespace's LimitRange gives to containers that ask for nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Defaults {
    pub requests: bool,
    pub memory_limit: bool,
}

pub fn defaults(limit_ranges: &[Value]) -> HashMap<String, Defaults> {
    let mut out: HashMap<String, Defaults> = HashMap::new();
    for lr in limit_ranges {
        let d = out
            .entry(str_at(lr, "/metadata/namespace").unwrap_or("").into())
            .or_default();
        let limits = lr.pointer("/spec/limits").and_then(Value::as_array);
        for l in limits.into_iter().flatten() {
            if l["type"] == "Container" {
                let has = |p: &str| l.pointer(p).is_some();
                d.memory_limit |= has("/default/memory");
                // a default limit is also the default request
                d.requests |= (has("/defaultRequest/memory") || has("/default/memory"))
                    && (has("/defaultRequest/cpu") || has("/default/cpu"));
            }
        }
    }
    out
}

/// No tag, or `latest`; a digest always fixes the version.
pub fn floating(image: &str) -> bool {
    if image.contains('@') {
        return false;
    }
    // a colon before the last slash is a registry's port
    match image.rsplit('/').next().unwrap_or("").split_once(':') {
        Some((_, tag)) => tag == "latest",
        None => true,
    }
}

const ADMIN_CAPS: [&str; 3] = ["ALL", "SYS_ADMIN", "SYS_MODULE"];
/// A hostPath that gives the node away: its root, its configuration, its container runtime.
fn takes_the_node(path: &str) -> bool {
    let p = path.trim_end_matches('/');
    p.is_empty()
        || [
            "/etc",
            "/root",
            "/var/lib/kubelet",
            "/var/lib/rancher",
            "/proc",
            "/boot",
        ]
        .iter()
        .any(|x| p == *x || p.starts_with(&format!("{x}/")))
        || p == "/var"
        || p == "/var/lib"
        || p == "/run"
        || p == "/var/run"
        || p.ends_with(".sock")
}

/// What one workload breaks.
pub fn workload_findings(kind: &str, o: &Value, def: Defaults) -> Vec<Finding> {
    let cron = kind == "CronJob";
    let spec = o
        .pointer(if cron {
            "/spec/jobTemplate/spec/template/spec"
        } else {
            "/spec/template/spec"
        })
        .unwrap_or(&Value::Null);
    let list = |v: &Value, p: &str| -> Vec<Value> {
        v.pointer(p)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let main = list(spec, "/containers");
    let mut all = list(spec, "/initContainers");
    // a sidecar is an init container that keeps running
    let lasting: Vec<&Value> = main
        .iter()
        .chain(all.iter().filter(|c| c["restartPolicy"] == "Always"))
        .collect();
    let named = |l: &mut dyn Iterator<Item = &Value>| -> Vec<String> {
        l.map(|c| str_at(c, "/name").unwrap_or("?").to_string())
            .collect()
    };
    let asks = |c: &Value, what: &str| c.pointer(what).is_some() || spec.pointer(what).is_some();

    let limit = named(
        &mut lasting
            .iter()
            .copied()
            .filter(|c| !def.memory_limit && !asks(c, "/resources/limits/memory")),
    );
    // a limit alone is also a request
    let requests = named(&mut lasting.iter().copied().filter(|c| {
        !def.requests
            && !["cpu", "memory"].iter().all(|k| {
                asks(c, &format!("/resources/requests/{k}"))
                    || asks(c, &format!("/resources/limits/{k}"))
            })
    }));
    let served = |c: &&Value| !cron && c.pointer("/readinessProbe").is_none();
    let alive = |c: &&Value| c.get("livenessProbe").is_some() || c.get("startupProbe").is_some();
    let no_probe = named(&mut main.iter().filter(|c| served(c) && !alive(c)));
    let no_ready = named(&mut main.iter().filter(|c| served(c) && alive(c)));

    all.extend(main.iter().cloned());
    let images: Vec<String> = all
        .iter()
        .filter_map(|c| str_at(c, "/image"))
        .filter(|i| floating(i))
        .map(String::from)
        .collect();
    let privileged = named(&mut all.iter().filter(|c| {
        let caps = list(c, "/securityContext/capabilities/add");
        c.pointer("/securityContext/privileged") == Some(&Value::Bool(true))
            || caps
                .iter()
                .filter_map(Value::as_str)
                .any(|x| ADMIN_CAPS.contains(&x.trim_start_matches("CAP_")))
    }));
    let paths: Vec<String> = list(spec, "/volumes")
        .iter()
        .filter_map(|v| str_at(v, "/hostPath/path").map(String::from))
        .collect();
    let host: Vec<String> = ["hostNetwork", "hostPID", "hostIPC"]
        .iter()
        .filter(|k| spec[**k] == true)
        .map(|k| k.to_string())
        .collect();

    let obj = object(kind, o);
    let system = obj.namespace.as_deref() == Some(SYSTEM);
    let node = |risk| if system { Risk::Low } else { risk };
    let path_risk = if paths.iter().any(|p| takes_the_node(p)) {
        Risk::High
    } else {
        Risk::Medium
    };
    [
        (Rule::Privileged, node(Risk::High), privileged),
        (Rule::HostPath, node(path_risk), paths),
        (Rule::HostNamespace, node(Risk::High), host),
        (Rule::FloatingImage, Risk::Medium, images),
        (Rule::NoMemoryLimit, Risk::Medium, limit),
        (Rule::NoRequests, Risk::Medium, requests),
        (Rule::NoProbe, Risk::Low, no_probe),
        (Rule::NoReadiness, Risk::Low, no_ready),
    ]
    .into_iter()
    .filter(|(_, _, hit)| !hit.is_empty())
    .map(|(rule, risk, mut hit)| {
        hit.sort();
        hit.dedup();
        Finding {
            rule,
            risk,
            obj: obj.clone(),
            detail: hit.join(", "),
        }
    })
    .collect()
}

// ---- by application ----------------------------------------------------------------------------

#[derive(Debug, Serialize, PartialEq)]
pub struct Where {
    #[serde(flatten)]
    pub obj: Ref,
    pub detail: String,
}

/// A rule an application breaks, wherever it does.
#[derive(Debug, Serialize, PartialEq)]
pub struct Point {
    pub rule: Rule,
    pub risk: Risk,
    pub title: &'static str,
    pub fix: &'static str,
    #[serde(rename = "where")]
    pub places: Vec<Where>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct AppReport {
    pub id: String,
    pub name: String,
    /// Points per risk: high, medium, low.
    pub counts: [usize; 3],
    pub points: Vec<Point>,
}

type ByObject = HashMap<(String, String, String), (String, String)>;

/// (kind, namespace, name) → the application's id and name.
fn index(apps: &[App]) -> ByObject {
    let mut m = HashMap::new();
    for a in apps {
        let objs = a.detail.workloads.iter().map(|w| &w.obj);
        for o in objs.chain(a.detail.routes.iter().map(|r| &r.obj)) {
            let key = (
                o.kind.clone(),
                o.namespace.clone().unwrap_or_default(),
                o.name.clone(),
            );
            m.insert(key, (a.id.clone(), a.name.clone()));
        }
    }
    m
}

/// An application's points, in the order they are shown.
type Points = BTreeMap<(Risk, Rule), Vec<Where>>;

/// The findings of each application, those with the most serious ones first.
pub fn report(findings: Vec<Finding>, apps: &[App]) -> Vec<AppReport> {
    let idx = index(apps);
    let mut by: BTreeMap<(String, String), Points> = BTreeMap::new();
    for f in findings {
        let ns = f.obj.namespace.clone().unwrap_or_default();
        let app = idx
            .get(&(f.obj.kind.clone(), ns.clone(), f.obj.name.clone()))
            .cloned()
            .unwrap_or_else(|| (format!("ns:{ns}"), ns));
        by.entry(app)
            .or_default()
            .entry((f.risk, f.rule))
            .or_default()
            .push(Where {
                obj: f.obj,
                detail: f.detail,
            });
    }
    let mut out: Vec<AppReport> = by
        .into_iter()
        .map(|((id, name), points)| {
            let mut counts = [0; 3];
            let points = points
                .into_iter()
                .map(|((risk, rule), places)| {
                    counts[risk as usize] += 1;
                    let (title, fix) = rule.words();
                    Point {
                        rule,
                        risk,
                        title,
                        fix,
                        places,
                    }
                })
                .collect();
            AppReport {
                id,
                name,
                counts,
                points,
            }
        })
        .collect();
    out.sort_by(|a, b| b.counts.cmp(&a.counts).then_with(|| a.name.cmp(&b.name)));
    out
}

// ---- the request -------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct HygieneQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
}

fn api(group: &str, version: &str, kind: &str) -> ApiResource {
    ApiResource::from_gvk(&GroupVersionKind::gvk(group, version, kind))
}

pub async fn hygiene(
    State(state): State<AppState>,
    Query(q): Query<HygieneQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    if !q.ns.is_empty() {
        valid_label("Namespace", &q.ns)?;
    }
    let down = |e: anyhow::Error| failure(StatusCode::BAD_GATEWAY, &e);
    let session = state.triage.open(&state.kube, &q.ctx).await.map_err(down)?;
    let client = state.kube.client(&q.ctx).await.map_err(down)?;
    const WORKLOADS: [(&str, &str); 4] = [
        ("apps", "Deployment"),
        ("apps", "StatefulSet"),
        ("apps", "DaemonSet"),
        ("batch", "CronJob"),
    ];
    const OTHERS: [(&str, &str, &str); 3] = [
        ("networking.k8s.io", "v1", "Ingress"),
        ("policy", "v1", "PodDisruptionBudget"),
        ("autoscaling", "v2", "HorizontalPodAutoscaler"),
    ];
    let model = async {
        // half read, it groups wrongly: wait for all of it, within reason
        let t0 = Instant::now();
        let mut since = None;
        loop {
            let left = MODEL_WAIT.saturating_sub(t0.elapsed());
            let r = session.inner.respond_apps("", "", since, left).await;
            if r.complete || left.is_zero() {
                return r;
            }
            since = Some(r.rev);
        }
    };
    let workloads = futures::future::join_all(WORKLOADS.map(|(g, k)| {
        let (c, ns) = (client.clone(), &q.ns);
        async move { list_all(c, &api(g, "v1", k), ns, true).await }
    }));
    let others = futures::future::join_all(OTHERS.map(|(g, v, k)| {
        let (c, ns) = (client.clone(), &q.ns);
        async move { list_all(c, &api(g, v, k), ns, true).await }
    }));
    let limits = api("", "v1", "LimitRange");
    let server = tokio::time::timeout(API_TIMEOUT, client.apiserver_version());
    let (model, server, workloads, others, limits) = tokio::join!(
        model,
        server,
        workloads,
        others,
        list_all(client.clone(), &limits, &q.ns, false)
    );
    // without the LimitRanges, a default they give would be reported as missing: said, not hidden
    let mut notes: Vec<String> = Vec::new();
    let def = match limits {
        Ok(l) => defaults(&l),
        Err(_) => {
            notes.push(
                "LimitRanges unreadable: resources given by default may be reported as missing"
                    .into(),
            );
            HashMap::new()
        }
    };
    let server = server.ok().and_then(Result::ok);
    let server = server.and_then(|v| version(&v.major, &v.minor));
    if server.is_none() {
        notes.push(
            "Cluster version unknown: an API still accepted may be reported as removed".into(),
        );
    }
    let (mut findings, mut checked) = (Vec::new(), 0);
    for ((_, kind), objs) in WORKLOADS.iter().zip(workloads) {
        for o in objs? {
            checked += 1;
            let ns = str_at(&o, "/metadata/namespace").unwrap_or("");
            let d = def.get(ns).copied().unwrap_or_default();
            findings.extend(workload_findings(kind, &o, d));
            findings.extend(api_findings(kind, &o, server));
        }
    }
    for ((_, _, kind), objs) in OTHERS.iter().zip(others) {
        match objs {
            Ok(objs) => findings.extend(objs.iter().flat_map(|o| api_findings(kind, o, server))),
            Err(_) => notes.push(format!(
                "{kind} unreadable: their API versions are not checked"
            )),
        }
    }
    if !model.complete {
        notes.push("Applications not read yet: grouped by namespace".into());
    }
    Ok(Json(json!({
        "apps": report(findings, &model.apps),
        "checked": checked,
        "notes": notes,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn y(s: &str) -> Value {
        serde_yaml::from_str(s).unwrap()
    }
    fn rules(f: &[Finding]) -> Vec<(Rule, Risk)> {
        f.iter().map(|f| (f.rule, f.risk)).collect()
    }

    const GOOD: &str = r#"
metadata: {name: web, namespace: shop}
spec: {template: {spec: {containers: [{name: web, image: "nginx:1.29", readinessProbe: {}, livenessProbe: {},
  resources: {requests: {cpu: 10m, memory: 10Mi}, limits: {memory: 20Mi}}}]}}}
"#;

    #[test]
    fn a_careful_workload_has_nothing_to_report() {
        assert_eq!(
            workload_findings("Deployment", &y(GOOD), Defaults::default()),
            []
        );
    }

    #[test]
    fn a_careless_one_gets_every_point_with_its_containers() {
        let o = y(r#"
metadata: {name: web, namespace: shop}
spec: {template: {spec: {hostNetwork: true, volumes: [{name: s, hostPath: {path: /var/run/docker.sock}}],
  initContainers: [{name: init, image: "busybox:1.36"}],
  containers: [{name: a, image: nginx, securityContext: {privileged: true}}, {name: b, image: "x:1", livenessProbe: {}, securityContext: {capabilities: {add: [CAP_SYS_ADMIN]}}}]}}}
"#);
        let f = workload_findings("Deployment", &o, Defaults::default());
        assert_eq!(
            rules(&f),
            [
                (Rule::Privileged, Risk::High),
                (Rule::HostPath, Risk::High),
                (Rule::HostNamespace, Risk::High),
                (Rule::FloatingImage, Risk::Medium),
                (Rule::NoMemoryLimit, Risk::Medium),
                (Rule::NoRequests, Risk::Medium),
                (Rule::NoProbe, Risk::Low),
                (Rule::NoReadiness, Risk::Low),
            ]
        );
        assert_eq!(f[0].detail, "a, b");
        assert_eq!(
            f[4].detail, "a, b",
            "an init container that ends needs no limit"
        );
    }

    #[test]
    fn a_limit_range_or_the_pod_itself_gives_the_resources() {
        let bare = y("{metadata: {name: a, namespace: n}, spec: {template: {spec: {containers: [{name: a, image: 'x:1', readinessProbe: {}}]}}}}");
        let lr = y("{metadata: {namespace: n}, spec: {limits: [{type: Container, default: {memory: 1Gi, cpu: '1'}}]}}");
        let d = defaults(&[lr])["n"];
        assert_eq!(workload_findings("Deployment", &bare, d), []);
        let mut pod = bare.clone();
        pod["spec"]["template"]["spec"]["resources"] =
            json!({"limits": {"memory": "1Gi", "cpu": "1"}});
        assert_eq!(
            workload_findings("Deployment", &pod, Defaults::default()),
            []
        );
        assert_eq!(
            rules(&workload_findings("Deployment", &bare, Defaults::default())).len(),
            2
        );
    }

    #[test]
    fn a_job_needs_no_probe_and_system_components_their_privileges() {
        let cron = y("{metadata: {name: c, namespace: n}, spec: {jobTemplate: {spec: {template: {spec: {containers: [{name: c, image: 'x:1'}]}}}}}}");
        let f = workload_findings("CronJob", &cron, Defaults::default());
        assert_eq!(
            rules(&f),
            [
                (Rule::NoMemoryLimit, Risk::Medium),
                (Rule::NoRequests, Risk::Medium)
            ]
        );
        let cni = y("{metadata: {name: cni, namespace: kube-system}, spec: {template: {spec: {hostNetwork: true, containers: []}}}}");
        let f = workload_findings("DaemonSet", &cni, Defaults::default());
        assert_eq!(rules(&f), [(Rule::HostNamespace, Risk::Low)]);
    }

    #[test]
    fn an_image_floats_without_a_tag_or_digest() {
        for i in [
            "nginx",
            "nginx:latest",
            "localhost:5000/nginx",
            "ghcr.io/a/b",
        ] {
            assert!(floating(i), "{i}");
        }
        for i in [
            "nginx:1",
            "localhost:5000/nginx:1",
            "a/b@sha256:0",
            "a/b:latest@sha256:0",
        ] {
            assert!(!floating(i), "{i}");
        }
    }

    #[test]
    fn an_old_api_version_is_found_where_the_manifest_left_it() {
        let o = json!({"metadata": {"name": "p", "namespace": "n", "managedFields": [
            {"manager": "argocd", "apiVersion": "policy/v1beta1"},
            {"manager": "kube-controller-manager", "apiVersion": "policy/v1beta1", "subresource": "status"}],
            "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{\"apiVersion\":\"policy/v1\"}"}}});
        let at = |minor: &str| api_findings("PodDisruptionBudget", &o, version("1", minor));
        let f = &at("25+")[0];
        assert_eq!((f.rule, f.risk), (Rule::RemovedApi, Risk::Medium));
        assert_eq!(
            at("24")[0].rule,
            Rule::AgingApi,
            "this cluster still takes it"
        );
        assert!(at("24")[0].detail.contains("to be removed in 1.25"));
        assert_eq!(at("x")[0].rule, Rule::RemovedApi, "unknown version");
        assert_eq!(
            f.detail,
            "written in policy/v1beta1 by argocd, removed in 1.25, use policy/v1"
        );
        assert_eq!(
            api_findings("ConfigMap", &json!({"metadata": {"name": "x"}}), None),
            vec![]
        );
        assert_eq!(
            removed("extensions/v1beta1", "Deployment").unwrap().now,
            "apps/v1"
        );
        assert_eq!(
            removed("extensions/v1beta1", "Ingress").unwrap().gone,
            "1.22"
        );
        assert_eq!(
            removed("cert-manager.io/v1beta1", "Certificate"),
            None,
            "a CRD"
        );
        assert_eq!(removed("apps/v1", "Deployment"), None);
    }

    #[test]
    fn the_report_groups_by_rule_and_puts_the_riskiest_first() {
        let f = |rule, risk, ns: &str, name: &str| Finding {
            rule,
            risk,
            obj: r("Deployment", builtin_res("Deployment"), Some(ns), name),
            detail: "c".into(),
        };
        let rep = report(
            vec![
                f(Rule::NoProbe, Risk::Low, "a", "x"),
                f(Rule::NoProbe, Risk::Low, "a", "y"),
                f(Rule::NoRequests, Risk::Medium, "a", "x"),
                f(Rule::Privileged, Risk::High, "b", "z"),
            ],
            &[],
        );
        assert_eq!(
            rep.iter()
                .map(|a| (a.name.as_str(), a.counts))
                .collect::<Vec<_>>(),
            [("b", [1, 0, 0]), ("a", [0, 1, 1])]
        );
        assert_eq!(rep[1].points[0].rule, Rule::NoRequests);
        assert_eq!(rep[1].points[1].places.len(), 2);
    }
}
