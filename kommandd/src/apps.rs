//! The application model: which workloads make one application, and what each
//! needs (ingress → service → workload → config, certificate, storage). Pure:
//! the watches live in `triage`, whose session holds these objects slimmed
//! down to what the model reads.
//!
//! A workload belongs to: the Argo CD app that manages it (or manages its
//! owner, e.g. an operator's custom resource) › its Helm release › its
//! `app.kubernetes.io/*` labels › its namespace.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use k8s_openapi::api::core::v1::Pod;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::actions::selector_of;
use crate::triage::rules::{
    builtin_res, crd_res, r, str_at, sync_failed, time_at, Incident, Ref, Severity,
};

/// What the grouping reads of any object.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub ns: String,
    pub name: String,
    pub(crate) labels: BTreeMap<String, String>,
    /// Unix seconds.
    pub(crate) created: Option<i64>,
    /// The Helm release's (namespace, name): it may put objects in other namespaces.
    release: Option<(String, String)>,
    /// The controller owner's (kind, name).
    owner: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workload {
    pub(crate) kind: &'static str,
    pub(crate) meta: Meta,
    /// `None` for a CronJob: it runs on a schedule.
    pub(crate) replicas: Option<(i64, i64)>,
    /// Of its pods, `k=v,…`; `None` for a CronJob.
    selector: Option<String>,
    /// How a restart goes: `Recreate`, `OnDelete`, `RollingUpdate` (or unset).
    strategy: Option<String>,
    pub(crate) schedule: Option<String>,
    pub(crate) suspended: bool,
    /// What a CronJob did so far.
    pub(crate) runs: Runs,
    pub(crate) images: Vec<String>,
    pub(crate) pod_labels: BTreeMap<String, String>,
    configmaps: BTreeSet<String>,
    secrets: BTreeSet<String>,
    claims: BTreeSet<String>,
    /// StatefulSet `volumeClaimTemplates`: claims named `<template>-<name>-<n>`.
    claim_templates: Vec<String>,
}

/// Times are Unix seconds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Runs {
    pub(crate) zone: Option<String>,
    pub(crate) last: Option<i64>,
    pub(crate) last_good: Option<i64>,
    /// The Jobs still going.
    pub(crate) active: Vec<String>,
    /// A run waits for the one before it to end.
    pub(crate) forbid: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Service {
    pub(crate) meta: Meta,
    pub(crate) selector: BTreeMap<String, String>,
    pub(crate) ports: Vec<i64>,
}

impl Service {
    fn takes(&self, labels: &BTreeMap<String, String>) -> bool {
        !self.selector.is_empty() && self.selector.iter().all(|(k, v)| labels.get(k) == Some(v))
    }

    pub(crate) fn selects(&self, x: &Workload) -> bool {
        x.meta.ns == self.meta.ns && self.takes(&x.pod_labels)
    }

    /// It selects pods, and neither a pod nor a workload matches. The pods too: an operator's have
    /// no workload here, a StatefulSet's have labels of their own.
    pub(crate) fn dangling(&self, workloads: &[&Workload], pods: &[&Pod]) -> bool {
        !self.selector.is_empty()
            && !pods.is_empty() // none at all: they could not be read
            && !workloads.iter().any(|x| self.selects(x))
            && !pods.iter().any(|p| {
                p.metadata.namespace.as_deref() == Some(&self.meta.ns)
                    && p.metadata.labels.as_ref().is_some_and(|l| self.takes(l))
            })
    }
}

/// An Ingress, a Traefik IngressRoute or a Gateway API HTTPRoute.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub(crate) kind: String,
    pub(crate) res: Option<String>,
    pub(crate) meta: Meta,
    pub(crate) hosts: BTreeSet<String>,
    /// (namespace, service)
    pub(crate) services: BTreeSet<(String, String)>,
    tls: bool,
    tls_secrets: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    pub(crate) meta: Meta,
    pub(crate) phase: String,
    capacity: Option<String>,
    class: Option<String>,
}

// ---- cluster objects → the slim ones above -----------------------------------------------------

fn str_map(v: Option<&Value>) -> BTreeMap<String, String> {
    v.and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect()
}

fn list<'a>(v: &'a Value, path: &str) -> impl Iterator<Item = &'a Value> {
    v.pointer(path)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn meta(o: &Value) -> Meta {
    let mut labels = str_map(o.pointer("/metadata/labels"));
    labels.retain(|k, _| k.starts_with("app.kubernetes.io/"));
    Meta {
        ns: str_at(o, "/metadata/namespace").unwrap_or("").into(),
        name: str_at(o, "/metadata/name").unwrap_or("?").into(),
        labels,
        created: time_at(o, "/metadata/creationTimestamp"),
        release: str_at(o, "/metadata/annotations/meta.helm.sh~1release-name").map(|name| {
            let ns = str_at(o, "/metadata/annotations/meta.helm.sh~1release-namespace")
                .or(str_at(o, "/metadata/namespace"));
            (ns.unwrap_or("").into(), name.into())
        }),
        owner: list(o, "/metadata/ownerReferences")
            .find(|r| r["controller"] == true)
            .and_then(|r| Some((str_at(r, "/kind")?.into(), str_at(r, "/name")?.into()))),
    }
}

impl Workload {
    /// Asked to run nothing, and running nothing.
    pub fn off(&self) -> bool {
        match self.replicas {
            Some((ready, want)) => want == 0 && ready == 0,
            None => self.suspended && self.runs.active.is_empty(),
        }
    }
}

pub fn workload(kind: &'static str, o: &Value) -> Workload {
    let cron = kind == "CronJob";
    let template = if cron {
        "/spec/jobTemplate/spec/template"
    } else {
        "/spec/template"
    };
    let t = o.pointer(template).unwrap_or(&Value::Null);
    let int = |p: &str| o.pointer(p).and_then(Value::as_i64);
    let mut w = Workload {
        kind,
        meta: meta(o),
        replicas: match kind {
            "CronJob" => None,
            "DaemonSet" => Some((
                int("/status/numberReady").unwrap_or(0),
                int("/status/desiredNumberScheduled").unwrap_or(0),
            )),
            _ => Some((
                int("/status/readyReplicas").unwrap_or(0),
                int("/spec/replicas").unwrap_or(1),
            )),
        },
        selector: if cron { None } else { selector_of(o) },
        strategy: str_at(o, "/spec/strategy/type")
            .or_else(|| str_at(o, "/spec/updateStrategy/type"))
            .map(Into::into),
        schedule: str_at(o, "/spec/schedule").map(Into::into),
        suspended: o.pointer("/spec/suspend") == Some(&Value::Bool(true)),
        runs: Runs {
            zone: str_at(o, "/spec/timeZone").map(Into::into),
            last: time_at(o, "/status/lastScheduleTime"),
            last_good: time_at(o, "/status/lastSuccessfulTime"),
            active: list(o, "/status/active")
                .filter_map(|j| str_at(j, "/name").map(Into::into))
                .collect(),
            forbid: str_at(o, "/spec/concurrencyPolicy") == Some("Forbid"),
        },
        images: Vec::new(),
        pod_labels: str_map(t.pointer("/metadata/labels")),
        configmaps: BTreeSet::new(),
        secrets: BTreeSet::new(),
        claims: BTreeSet::new(),
        claim_templates: list(o, "/spec/volumeClaimTemplates")
            .filter_map(|c| str_at(c, "/metadata/name").map(Into::into))
            .collect(),
    };
    let mut add = |set: Which, v: &Value, path: &str| {
        if let Some(n) = str_at(v, path) {
            match set {
                Which::Config => w.configmaps.insert(n.into()),
                Which::Secret => w.secrets.insert(n.into()),
                Which::Claim => w.claims.insert(n.into()),
            };
        }
    };
    for c in list(t, "/spec/initContainers").chain(list(t, "/spec/containers")) {
        for e in list(c, "/env") {
            add(Which::Config, e, "/valueFrom/configMapKeyRef/name");
            add(Which::Secret, e, "/valueFrom/secretKeyRef/name");
        }
        for e in list(c, "/envFrom") {
            add(Which::Config, e, "/configMapRef/name");
            add(Which::Secret, e, "/secretRef/name");
        }
    }
    for v in list(t, "/spec/volumes") {
        add(Which::Config, v, "/configMap/name");
        add(Which::Secret, v, "/secret/secretName");
        add(Which::Claim, v, "/persistentVolumeClaim/claimName");
        for p in list(v, "/projected/sources") {
            add(Which::Config, p, "/configMap/name");
            add(Which::Secret, p, "/secret/name");
        }
    }
    for s in list(t, "/spec/imagePullSecrets") {
        add(Which::Secret, s, "/name");
    }
    w.images = list(t, "/spec/containers")
        .filter_map(|c| str_at(c, "/image").map(Into::into))
        .collect();
    w
}

#[derive(Clone, Copy)]
enum Which {
    Config,
    Secret,
    Claim,
}

pub fn service(o: &Value) -> Service {
    Service {
        meta: meta(o),
        selector: str_map(o.pointer("/spec/selector")),
        ports: list(o, "/spec/ports")
            .filter_map(|p| p["port"].as_i64())
            .collect(),
    }
}

pub fn claim(o: &Value) -> Claim {
    Claim {
        meta: meta(o),
        phase: str_at(o, "/status/phase").unwrap_or("?").into(),
        capacity: str_at(o, "/status/capacity/storage")
            .or_else(|| str_at(o, "/spec/resources/requests/storage"))
            .map(Into::into),
        class: str_at(o, "/spec/storageClassName").map(Into::into),
    }
}

pub fn ingress(o: &Value) -> Route {
    let m = meta(o);
    let paths = list(o, "/spec/rules").flat_map(|r| list(r, "/http/paths"));
    let services = paths
        .filter_map(|p| str_at(p, "/backend/service/name"))
        .chain(str_at(o, "/spec/defaultBackend/service/name"))
        .map(|s| (m.ns.clone(), s.to_string()))
        .collect();
    Route {
        kind: "Ingress".into(),
        res: builtin_res("Ingress").map(Into::into),
        hosts: list(o, "/spec/rules")
            .filter_map(|r| str_at(r, "/host").map(Into::into))
            .collect(),
        services,
        tls: list(o, "/spec/tls").next().is_some(),
        tls_secrets: list(o, "/spec/tls")
            .filter_map(|t| str_at(t, "/secretName").map(Into::into))
            .collect(),
        meta: m,
    }
}

/// Traefik: hosts are in the rule text, ``Host(`a.com`) || Host(`b.com`, `c.com`)``.
pub fn ingress_route(o: &Value) -> Route {
    static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Host\(([^)]*)\)").unwrap());
    let m = meta(o);
    let mut hosts = BTreeSet::new();
    for rule in list(o, "/spec/routes").filter_map(|r| str_at(r, "/match")) {
        for args in HOST.captures_iter(rule) {
            hosts.extend(
                args[1]
                    .split(',')
                    .map(|h| h.trim().trim_matches(['`', '"']).to_string())
                    .filter(|h| !h.is_empty()),
            );
        }
    }
    Route {
        kind: "IngressRoute".into(),
        res: crd_res(o, "ingressroutes"),
        hosts,
        services: list(o, "/spec/routes")
            .flat_map(|r| list(r, "/services"))
            .filter(|s| str_at(s, "/kind").is_none_or(|k| k == "Service"))
            .filter_map(|s| {
                let ns = str_at(s, "/namespace").unwrap_or(&m.ns);
                Some((ns.to_string(), str_at(s, "/name")?.to_string()))
            })
            .collect(),
        tls: o.pointer("/spec/tls").is_some_and(|t| !t.is_null()),
        tls_secrets: str_at(o, "/spec/tls/secretName")
            .map(Into::into)
            .into_iter()
            .collect(),
        meta: m,
    }
}

/// Gateway API. TLS is the Gateway's business: unknown here.
pub fn http_route(o: &Value) -> Route {
    let m = meta(o);
    Route {
        kind: "HTTPRoute".into(),
        res: crd_res(o, "httproutes"),
        hosts: list(o, "/spec/hostnames")
            .filter_map(|h| h.as_str().map(Into::into))
            .collect(),
        services: list(o, "/spec/rules")
            .flat_map(|r| list(r, "/backendRefs"))
            .filter(|s| str_at(s, "/kind").is_none_or(|k| k == "Service"))
            .filter_map(|s| {
                let ns = str_at(s, "/namespace").unwrap_or(&m.ns);
                Some((ns.to_string(), str_at(s, "/name")?.to_string()))
            })
            .collect(),
        tls: false,
        tls_secrets: BTreeSet::new(),
        meta: m,
    }
}

// ---- the answer --------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Critical,
    Warning,
    Ok,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Argo,
    Helm,
    Label,
    Namespace,
}

/// Where the app comes from in git, as Argo CD says.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Git {
    pub app: Ref,
    pub sync: Option<String>,
    pub health: Option<String>,
    /// The last sync failed: `sync` alone may still say `Synced`.
    pub failed: bool,
    pub repo: Option<String>,
    pub path: Option<String>,
    pub branch: Option<String>,
    pub revision: Option<String>,
    /// `Kind name` of what differs from git: a sync would apply it.
    pub drift: Vec<String>,
    /// What git no longer has: a sync without prune leaves it.
    pub prune: Vec<String>,
    /// Jobs and the like that every sync runs again.
    pub hooks: Vec<String>,
}

/// `Git` in short, for the list.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GitState {
    pub sync: Option<String>,
    pub health: Option<String>,
    pub failed: bool,
}

/// One application in the list.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub origin: Origin,
    pub level: Level,
    /// Why it is not ok, in plain words.
    pub reason: Option<String>,
    pub namespaces: BTreeSet<String>,
    /// Those that run or should: one set to 0, or suspended, doesn't count.
    pub workloads: usize,
    /// Workloads with every wanted replica ready.
    pub ready: usize,
    pub hosts: BTreeSet<String>,
    /// Null when Argo CD does not manage it.
    pub git: Option<GitState>,
    #[serde(skip)]
    pub detail: Detail,
}

/// What it is made of, layer by layer; names in `services`, `workloads`,
/// `certificates`… are the edges to the next layer.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Detail {
    pub git: Option<Git>,
    pub incidents: Vec<Problem>,
    pub routes: Vec<RouteOut>,
    pub services: Vec<ServiceOut>,
    pub workloads: Vec<WorkloadOut>,
    pub config: Vec<ConfigOut>,
    pub certificates: Vec<CertOut>,
    pub storage: Vec<ClaimOut>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Problem {
    pub id: String,
    pub severity: Severity,
    pub title: String,
    pub cause: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RouteOut {
    #[serde(flatten)]
    pub obj: Ref,
    pub hosts: BTreeSet<String>,
    pub tls: bool,
    /// `namespace/name`: a route may send to another namespace.
    pub services: Vec<String>,
    /// Services it names that the cluster doesn't have, likewise.
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ServiceOut {
    #[serde(flatten)]
    pub obj: Ref,
    pub ports: Vec<i64>,
    /// `kind/name` of this app's workloads it sends to.
    pub workloads: Vec<String>,
    /// It selects pods, and neither a pod nor a workload of the cluster matches.
    pub dangling: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WorkloadOut {
    #[serde(flatten)]
    pub obj: Ref,
    pub ready: Option<i64>,
    pub desired: Option<i64>,
    pub schedule: Option<String>,
    pub suspended: bool,
    pub images: Vec<String>,
    pub strategy: Option<String>,
    #[serde(skip)]
    pub selector: Option<String>,
    /// CPU and memory, filled when answering (not part of the model).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::metrics::Usage>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ConfigOut {
    #[serde(flatten)]
    pub obj: Ref,
    pub workloads: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CertOut {
    #[serde(flatten)]
    pub obj: Ref,
    pub ready: bool,
    /// RFC 3339, as cert-manager writes it.
    pub not_after: Option<String>,
    /// The routes it serves.
    pub routes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ClaimOut {
    #[serde(flatten)]
    pub obj: Ref,
    pub phase: String,
    pub capacity: Option<String>,
    pub class: Option<String>,
    pub workloads: Vec<String>,
}

/// What the model is built from.
#[derive(Default)]
pub struct World<'a> {
    pub pods: Vec<&'a Pod>,
    pub workloads: Vec<&'a Workload>,
    pub services: Vec<&'a Service>,
    pub routes: Vec<&'a Route>,
    pub claims: Vec<&'a Claim>,
    pub certificates: Vec<&'a Value>,
    pub applications: Vec<&'a Value>,
    pub incidents: &'a [Incident],
}

struct Group<'a> {
    origin: Origin,
    name: String,
    argo: Option<&'a Value>,
    workloads: Vec<&'a Workload>,
}

fn argo_id(app: &Value) -> String {
    let at = |p| str_at(app, p).unwrap_or("?");
    format!(
        "argo:{}/{}",
        at("/metadata/namespace"),
        at("/metadata/name")
    )
}

/// The group an object names by itself, without Argo CD: its release, its labels, its namespace.
fn named_group(m: &Meta) -> (String, Origin, String) {
    let label = |k: &str| m.labels.get(&format!("app.kubernetes.io/{k}"));
    if let Some((ns, rel)) = &m.release {
        (format!("helm:{ns}/{rel}"), Origin::Helm, rel.clone())
    } else if let Some(l) = label("part-of").or(label("instance")).or(label("name")) {
        (format!("label:{}/{l}", m.ns), Origin::Label, l.clone())
    } else {
        (format!("ns:{}", m.ns), Origin::Namespace, m.ns.clone())
    }
}

/// The (id, name) of the group an object says it is in, for one that is gone from the model.
/// `argo:?/<name>`: Argo CD's mark on it does not give the app's namespace.
pub fn own_group(o: &Value) -> (String, String) {
    let tracked = str_at(o, "/metadata/annotations/argocd.argoproj.io~1tracking-id");
    if let Some((app, _)) = tracked.and_then(|t| t.split_once(':')) {
        let app = app.rsplit('_').next().unwrap_or(app); // `<namespace>_<app>` outside Argo's own
        return (format!("argo:?/{app}"), app.into());
    }
    let (id, _, name) = named_group(&meta(o));
    (id, name)
}

/// (kind, namespace, name) → the Argo CD app that manages it.
type Managed<'a> = HashMap<(&'a str, &'a str, &'a str), &'a Value>;

/// Every application: those with a problem first, whatever they are made of, and
/// the healthy ones without a workload last.
pub fn build(w: &World) -> Vec<App> {
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut managed: Managed = HashMap::new();
    for app in w.applications.iter().copied() {
        for o in list(app, "/status/resources") {
            let at = |p| str_at(o, p).unwrap_or("");
            managed.insert((at("/kind"), at("/namespace"), at("/name")), app);
        }
        groups.insert(
            argo_id(app),
            Group {
                origin: Origin::Argo,
                name: str_at(app, "/metadata/name").unwrap_or("?").into(),
                argo: Some(app),
                workloads: Vec::new(),
            },
        );
    }
    for wl in w.workloads.iter().copied() {
        let m = &wl.meta;
        let argo = managed
            .get(&(wl.kind, m.ns.as_str(), m.name.as_str()))
            .or_else(|| {
                let (k, n) = m.owner.as_ref()?;
                managed.get(&(k.as_str(), m.ns.as_str(), n.as_str()))
            });
        let (id, origin, name) = if let Some(app) = argo {
            (argo_id(app), Origin::Argo, String::new()) // the group exists already
        } else {
            named_group(m)
        };
        groups
            .entry(id)
            .or_insert_with(|| Group {
                origin,
                name,
                argo: None,
                workloads: Vec::new(),
            })
            .workloads
            .push(wl);
    }
    let mut out: Vec<App> = groups
        .into_iter()
        .map(|(id, g)| app(w, &managed, id, g))
        .collect();
    out.sort_by(|a, b| {
        let idle = |x: &App| x.workloads == 0 && x.level == Level::Ok;
        (idle(a), a.level, &a.name, &a.id).cmp(&(idle(b), b.level, &b.name, &b.id))
    });
    out
}

fn builtin(kind: &str, m: &Meta) -> Ref {
    r(kind, builtin_res(kind), Some(&m.ns), &m.name)
}

fn slug(w: &Workload) -> String {
    format!("{}/{}", w.kind, w.meta.name)
}

fn app(w: &World, managed: &Managed, id: String, mut g: Group) -> App {
    g.workloads.sort_by(|a, b| {
        (&a.meta.ns, &a.meta.name, a.kind).cmp(&(&b.meta.ns, &b.meta.name, b.kind))
    });
    let wls = &g.workloads;
    let users = |f: &dyn Fn(&Workload) -> bool| -> Vec<String> {
        wls.iter().filter(|x| f(x)).map(|x| slug(x)).collect()
    };

    let mut services = Vec::new();
    let mut served: BTreeSet<(String, String)> = BTreeSet::new();
    for s in &w.services {
        let hit = users(&|x| s.selects(x));
        let declared = g.argo.is_some_and(|a| {
            managed
                .get(&("Service", s.meta.ns.as_str(), s.meta.name.as_str()))
                .is_some_and(|m| std::ptr::eq(*m, a))
        });
        if hit.is_empty() && !declared {
            continue;
        }
        served.insert((s.meta.ns.clone(), s.meta.name.clone()));
        services.push(ServiceOut {
            obj: builtin("Service", &s.meta),
            ports: s.ports.clone(),
            dangling: s.dangling(&w.workloads, &w.pods),
            workloads: hit,
        });
    }

    let known: BTreeSet<(&str, &str)> = w
        .services
        .iter()
        .map(|s| (s.meta.ns.as_str(), s.meta.name.as_str()))
        .collect();
    let slash = |(ns, name): &(String, String)| format!("{ns}/{name}");
    let mut routes: Vec<RouteOut> = Vec::new();
    let mut tls: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for rt in w.routes.iter().filter(|rt| {
        let key = (rt.kind.as_str(), rt.meta.ns.as_str(), rt.meta.name.as_str());
        let declared = g
            .argo
            .is_some_and(|a| managed.get(&key).is_some_and(|m| std::ptr::eq(*m, a)));
        declared || !rt.services.is_disjoint(&served)
    }) {
        for secret in &rt.tls_secrets {
            tls.entry((rt.meta.ns.clone(), secret.clone()))
                .or_default()
                .push(rt.meta.name.clone());
        }
        routes.push(RouteOut {
            obj: r(
                &rt.kind,
                rt.res.as_deref(),
                Some(&rt.meta.ns),
                &rt.meta.name,
            ),
            hosts: rt.hosts.clone(),
            tls: rt.tls,
            services: rt
                .services
                .iter()
                .filter(|s| served.contains(*s))
                .map(slash)
                .collect(),
            missing: rt
                .services
                .iter()
                .filter(|(ns, n)| !known.is_empty() && !known.contains(&(ns.as_str(), n.as_str())))
                .map(slash)
                .collect(),
        });
    }

    let mut config = Vec::new();
    for (kind, names) in [
        (
            "ConfigMap",
            (|x| &x.configmaps) as fn(&Workload) -> &BTreeSet<String>,
        ),
        ("Secret", |x| &x.secrets),
    ] {
        let all: BTreeSet<(&str, &str)> = wls
            .iter()
            .flat_map(|x| names(x).iter().map(|n| (x.meta.ns.as_str(), n.as_str())))
            .collect();
        config.extend(all.into_iter().map(|(ns, n)| ConfigOut {
            obj: r(kind, builtin_res(kind), Some(ns), n),
            workloads: users(&|x| x.meta.ns == ns && names(x).contains(n)),
        }));
    }

    let storage: Vec<ClaimOut> = w
        .claims
        .iter()
        .filter_map(|c| {
            let workloads = users(&|x| x.meta.ns == c.meta.ns && claims(x, &c.meta.name));
            (!workloads.is_empty()).then(|| ClaimOut {
                obj: builtin("PersistentVolumeClaim", &c.meta),
                phase: c.phase.clone(),
                capacity: c.capacity.clone(),
                class: c.class.clone(),
                workloads,
            })
        })
        .collect();

    let certificates: Vec<CertOut> = w
        .certificates
        .iter()
        .filter_map(|c| {
            let (ns, secret) = (
                str_at(c, "/metadata/namespace")?,
                str_at(c, "/spec/secretName")?,
            );
            let routes = tls.get(&(ns.to_string(), secret.to_string()))?.clone();
            Some(CertOut {
                routes,
                obj: r(
                    "Certificate",
                    crd_res(c, "certificates").as_deref(),
                    Some(ns),
                    str_at(c, "/metadata/name").unwrap_or("?"),
                ),
                ready: list(c, "/status/conditions")
                    .any(|k| k["type"] == "Ready" && k["status"] == "True"),
                not_after: str_at(c, "/status/notAfter").map(Into::into),
            })
        })
        .collect();

    let git = g.argo.map(git);
    let is_mine = |o: &Ref| {
        git.as_ref().is_some_and(|x| {
            x.app.kind == o.kind && x.app.name == o.name && x.app.namespace == o.namespace
        }) || certificates
            .iter()
            .any(|c| c.obj.kind == o.kind && c.obj.name == o.name && c.obj.namespace == o.namespace)
            || wls.iter().any(|x| {
                x.kind == o.kind
                    && x.meta.name == o.name
                    && o.namespace.as_deref() == Some(&x.meta.ns)
            })
    };
    let incidents: Vec<Problem> = w
        .incidents
        .iter()
        .filter(|i| is_mine(&i.subject) || i.chain.iter().any(|l| is_mine(&l.obj)))
        .map(|i| Problem {
            id: i.id.clone(),
            severity: i.severity,
            title: i.title.clone(),
            cause: i.cause.clone(),
        })
        .collect();

    let short: Vec<&&Workload> = wls
        .iter()
        .filter(|x| x.replicas.is_some_and(|(ready, want)| ready < want))
        .collect();
    let lost = routes.iter().find_map(|x| {
        let to = x.missing.first()?;
        Some(format!("{}: service {to} not found", x.obj.name))
    });
    let missing = short.first().map(|x| {
        let (ready, want) = x.replicas.unwrap_or_default();
        let more = match short.len() {
            1 => String::new(),
            n => format!(" (and {} more)", n - 1),
        };
        format!("{}: {ready}/{want} ready{more}", x.meta.name)
    });
    let (level, reason) = match incidents.first() {
        Some(i) => {
            let level = match i.severity {
                Severity::Critical => Level::Critical,
                _ => Level::Warning,
            };
            // Argo CD's "degraded" names no resource: the missing replicas often do
            let about_app = w
                .incidents
                .iter()
                .any(|x| x.id == i.id && x.subject.kind == "Application");
            let more = missing.filter(|_| about_app).map(|m| format!(" · {m}"));
            (level, Some(i.title.clone() + &more.unwrap_or_default()))
        }
        None if missing.is_some() => (Level::Warning, missing),
        None if lost.is_some() => (Level::Warning, lost),
        None => (Level::Ok, None),
    };

    let mut namespaces: BTreeSet<String> = wls.iter().map(|x| x.meta.ns.clone()).collect();
    if let Some(a) = g.argo {
        namespaces.extend(
            list(a, "/status/resources").filter_map(|o| str_at(o, "/namespace").map(Into::into)),
        );
        namespaces.extend(str_at(a, "/spec/destination/namespace").map(Into::into));
    }
    let up = wls.iter().filter(|x| !x.off()).count();
    App {
        id,
        origin: g.origin,
        level,
        reason,
        namespaces,
        workloads: up,
        ready: up - short.len().min(up),
        hosts: routes
            .iter()
            .flat_map(|x| x.hosts.iter().cloned())
            .collect(),
        git: git.as_ref().map(|x| GitState {
            sync: x.sync.clone(),
            health: x.health.clone(),
            failed: x.failed,
        }),
        detail: Detail {
            git,
            incidents,
            routes,
            services,
            workloads: wls
                .iter()
                .map(|x| WorkloadOut {
                    obj: builtin(x.kind, &x.meta),
                    ready: x.replicas.map(|p| p.0),
                    desired: x.replicas.map(|p| p.1),
                    schedule: x.schedule.clone(),
                    suspended: x.suspended,
                    images: x.images.clone(),
                    strategy: x.strategy.clone(),
                    selector: x.selector.clone(),
                    usage: None,
                })
                .collect(),
            config,
            certificates,
            storage,
        },
        name: g.name,
    }
}

fn claims(w: &Workload, claim: &str) -> bool {
    w.claims.contains(claim)
        || w.claim_templates.iter().any(|t| {
            claim
                .strip_prefix(&format!("{t}-{}-", w.meta.name))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn git(a: &Value) -> Git {
    let src = a
        .pointer("/spec/source")
        .or_else(|| a.pointer("/spec/sources/0"))
        .unwrap_or(&Value::Null);
    let own = |v: &Value, p: &str| str_at(v, p).map(String::from);
    let off = |o: &Value| o["status"] == "OutOfSync" && o["hook"] != true;
    let pick = |f: &dyn Fn(&Value) -> bool| {
        list(a, "/status/resources")
            .filter(|o| f(o))
            .map(|o| {
                let at = |p| str_at(o, p).unwrap_or("?");
                format!("{} {}", at("/kind"), at("/name"))
            })
            .collect()
    };
    Git {
        app: r(
            "Application",
            crd_res(a, "applications").as_deref(),
            str_at(a, "/metadata/namespace"),
            str_at(a, "/metadata/name").unwrap_or("?"),
        ),
        drift: pick(&|o| off(o) && o["requiresPruning"] != true),
        prune: pick(&|o| off(o) && o["requiresPruning"] == true),
        hooks: pick(&|o| o["hook"] == true),
        sync: own(a, "/status/sync/status"),
        health: own(a, "/status/health/status"),
        failed: sync_failed(a),
        repo: own(src, "/repoURL"),
        path: own(src, "/path").or_else(|| own(src, "/chart")),
        branch: own(src, "/targetRevision"),
        revision: own(a, "/status/sync/revision").or_else(|| own(a, "/status/sync/revisions/0")),
    }
}
