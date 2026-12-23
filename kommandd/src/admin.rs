//! What ⌘K's command language adds to the keys: a one-field change proposed to the editor, operations on one
//! exact object (its uid), the clean-up of a namespace, commands and copies in a terminal, and three questions
//! (who uses it, what made it, its address).
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path as FsPath, PathBuf};
use std::time::Duration;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures::StreamExt;
use k8s_openapi::api::{
    batch::v1::{CronJob, Job},
    certificates::v1::CertificateSigningRequest,
    core::v1::{Namespace, Pod},
    policy::v1::PodDisruptionBudget,
    storage::v1::StorageClass,
};
use k8s_openapi::jiff::Timestamp;
use kube::api::{
    Api, DeleteParams, DynamicObject, EvictParams, ListParams, Patch, PostParams, Preconditions,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    custom::{pick, steps, Jump},
    discovery::ResourceInfo,
    metrics::quantity,
    nodes::{budget_of, by_budget, info, main_container, refusal, valid_image},
    objects::{
        api_failure, api_for, label, list_all, not_found, plain, tool, valid_input, valid_label,
        valid_subdomain, valid_target, API_TIMEOUT,
    },
    ops::{by_kommand, timeout_failure, visible, MANAGER, MAX_REPLICAS},
    policy::{check, resolve, ActionKind, ConfirmGiven, Mode, Refusal},
    secrets,
    server::{bad_request, failure, find_resource, known_ctx, AppState},
    triage::rules::str_at,
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/propose", post(propose))
        .route("/v1/acts/{act}", get(plan).post(act))
        .route("/v1/cleanup", get(cleanup).post(clean))
        .route("/v1/namespaces", post(create_namespace))
        .route("/v1/actions/exec", post(exec))
        .route("/v1/actions/copy", post(copy))
        .route("/v1/relations", get(relations))
}

pub(crate) fn refuse(message: impl Into<String>) -> Response {
    bad_request(message.into()).into_response()
}

fn conflict(message: &str) -> Response {
    plain(StatusCode::CONFLICT, message, message)
}

pub(crate) async fn timed<T>(
    f: impl Future<Output = kube::Result<T>>,
) -> Result<kube::Result<T>, Response> {
    tokio::time::timeout(API_TIMEOUT, f)
        .await
        .map_err(|_| timeout_failure())
}

/// A failed call on one object, in plain words.
pub(crate) fn failed(
    e: kube::Error,
    verb: &str,
    res: &ResourceInfo,
    ns: &str,
    name: &str,
) -> Response {
    match e {
        kube::Error::Api(st) if st.code == 404 => {
            not_found(format!("Not found: {}", label(res, ns, name)))
        }
        e => api_failure(e, verb, res, ns),
    }
}

/// `once`: a refusal is an answer, not to be asked again for minutes.
pub(crate) async fn client(state: &AppState, ctx: &str) -> Result<kube::Client, Response> {
    known_ctx(state, ctx)?;
    state
        .kube
        .client_once(ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))
}

fn allowed(
    state: &AppState,
    ctx: &str,
    kind: ActionKind,
    name: &str,
    confirm: &ConfirmGiven,
) -> Result<(), Response> {
    let policy = resolve(ctx, state.config().clusters.get(ctx));
    check(&policy, kind, name, confirm).map_err(IntoResponse::into_response)
}

// ---- a one-field change ------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Bound {
    Limits,
    Requests,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Notes {
    Labels,
    Annotations,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "do", rename_all = "lowercase")]
pub enum Change {
    Image {
        #[serde(default)]
        container: Option<String>,
        image: String,
    },
    /// A Deployment's rollout.
    Pause {
        on: bool,
    },
    /// A CronJob or a Job.
    Suspend {
        on: bool,
    },
    Env {
        #[serde(default)]
        container: Option<String>,
        #[serde(default)]
        set: BTreeMap<String, String>,
        #[serde(default)]
        unset: Vec<String>,
    },
    Resources {
        which: Bound,
        #[serde(default)]
        container: Option<String>,
        #[serde(default)]
        set: BTreeMap<String, String>,
        #[serde(default)]
        unset: Vec<String>,
    },
    Hpa {
        #[serde(default)]
        min: Option<i32>,
        #[serde(default)]
        max: Option<i32>,
    },
    Meta {
        what: Notes,
        #[serde(default)]
        set: BTreeMap<String, String>,
        #[serde(default)]
        unset: Vec<String>,
    },
    Storage {
        size: String,
    },
}

const TEMPLATED: [&str; 4] = ["Deployment", "StatefulSet", "DaemonSet", "CronJob"];

impl Change {
    fn suits(&self, res: &ResourceInfo) -> bool {
        let kind = res.kind.as_str();
        let own = |group: &str, kinds: &[&str]| res.group == group && kinds.contains(&kind);
        match self {
            Change::Image { .. } | Change::Env { .. } | Change::Resources { .. } => {
                own("apps", &TEMPLATED[..3]) || own("batch", &TEMPLATED[3..])
            }
            Change::Pause { .. } => own("apps", &["Deployment"]),
            Change::Suspend { .. } => own("batch", &["CronJob", "Job"]),
            Change::Hpa { .. } => own("autoscaling", &["HorizontalPodAutoscaler"]),
            Change::Meta { .. } => true,
            Change::Storage { .. } => own("", &["PersistentVolumeClaim"]),
        }
    }
}

/// The container named, or the only one.
fn container<'a>(
    o: &'a mut Value,
    kind: &str,
    want: Option<&str>,
) -> Result<&'a mut Value, String> {
    let spec = match kind {
        "CronJob" => "/spec/jobTemplate/spec/template/spec",
        _ => "/spec/template/spec",
    };
    let spec = o.pointer_mut(spec).ok_or("No pod template")?;
    let names = |list: &Value| -> Vec<String> {
        let all = list.as_array().into_iter().flatten();
        all.filter_map(|c| Some(c["name"].as_str()?.to_string()))
            .collect()
    };
    let (main, init) = (names(&spec["containers"]), names(&spec["initContainers"]));
    let (list, at) = match want.filter(|w| !w.is_empty()) {
        None if main.len() == 1 => ("containers", 0),
        None => {
            return Err(format!(
                "Several containers: name one of {}",
                main.join(", ")
            ))
        }
        Some(w) => {
            let find = |l: &[String]| l.iter().position(|n| n == w);
            match (find(&main), find(&init)) {
                (Some(i), _) => ("containers", i),
                (_, Some(i)) => ("initContainers", i),
                _ => {
                    let all: Vec<String> = main.into_iter().chain(init).collect();
                    return Err(format!("No container {w:?}: there is {}", all.join(", ")));
                }
            }
        }
    };
    Ok(&mut spec[list][at])
}

/// The object at `key`, made when absent.
fn entries<'a>(
    o: &'a mut Value,
    key: &str,
) -> Result<&'a mut serde_json::Map<String, Value>, String> {
    if o[key].is_null() {
        o[key] = json!({});
    }
    o[key]
        .as_object_mut()
        .ok_or_else(|| format!("{key}: not a map"))
}

fn merge(
    o: &mut Value,
    key: &str,
    set: &BTreeMap<String, String>,
    unset: &[String],
) -> Result<(), String> {
    let m = entries(o, key)?;
    for k in unset {
        m.remove(k).ok_or(format!("No {k} in its {key}"))?;
    }
    for (k, v) in set {
        m.insert(k.clone(), v.clone().into());
    }
    if m.is_empty() {
        o.as_object_mut().and_then(|o| o.remove(key));
    }
    Ok(())
}

/// Changes exactly what is asked in `o`; answers what the diff doesn't say, if anything.
/// Never quotes a value in an error: it may be a secret typed by mistake.
pub fn change(o: &mut Value, kind: &str, c: &Change) -> Result<Option<String>, String> {
    let before = o.clone();
    let rolls = (kind != "CronJob").then(|| "The pods are replaced to apply it.".to_string());
    let note = match c {
        Change::Image {
            container: name,
            image,
        } => {
            if !valid_image(image) {
                return Err(format!("Invalid image: {image:?}"));
            }
            container(o, kind, name.as_deref())?["image"] = image.clone().into();
            rolls
        }
        Change::Pause { on } => {
            let spec = entries(o, "spec")?;
            match on {
                true => spec.insert("paused".into(), true.into()),
                false => spec.remove("paused"),
            };
            Some(match on {
                true => "Changes to its pods wait until it is resumed.".into(),
                false => "Changes made during the pause roll out at once.".into(),
            })
        }
        Change::Suspend { on } => {
            if kind == "Job" && finished(o).is_some() {
                return Err("This Job is finished".into());
            }
            let spec = entries(o, "spec")?;
            if spec.get("suspend").and_then(Value::as_bool) != Some(*on)
                && (*on || spec.contains_key("suspend"))
            {
                spec.insert("suspend".into(), (*on).into());
            }
            Some(
                match (kind, on) {
                    ("Job", true) => "Its running pods are stopped; what they were doing is lost.",
                    ("Job", false) => "Its pods start again from the beginning.",
                    (_, true) => "Jobs already started go on.",
                    (_, false) => "A run missed meanwhile may start at once.",
                }
                .into(),
            )
        }
        Change::Env {
            container: name,
            set,
            unset,
        } => {
            let c = container(o, kind, name.as_deref())?;
            if c["env"].is_null() {
                c["env"] = json!([]);
            }
            let env = c["env"].as_array_mut().ok_or("env: not a list")?;
            for k in unset {
                let had = env.len();
                env.retain(|e| e["name"] != k.as_str());
                if env.len() == had {
                    return Err(format!("No variable {k} written in this container"));
                }
            }
            for (k, v) in set {
                if secrets::looks_secret(k, v) {
                    return Err(format!("{k} looks like a secret: anyone who can read the workload would read it. Put it in a Secret, sealed (ctrl-k), and refer to it"));
                }
                match env.iter_mut().find(|e| e["name"] == k.as_str()) {
                    Some(e) if !e["valueFrom"].is_null() => return Err(format!("{k} comes from another object (a Secret, a ConfigMap…): change it there, or remove it first with {k}-")),
                    Some(e) => e["value"] = v.clone().into(),
                    None => env.push(json!({"name": k, "value": v})),
                }
            }
            if env.is_empty() {
                c.as_object_mut().and_then(|c| c.remove("env"));
            }
            rolls
        }
        Change::Resources {
            which,
            container: name,
            set,
            unset,
        } => {
            for (k, v) in set {
                let n = quantity(v).filter(|n| *n > 0.0);
                if n.is_none() {
                    return Err(format!("Invalid quantity: {k}={v}"));
                }
                if k == "memory" && v.ends_with('m') {
                    return Err(format!(
                        "memory={v} is in thousandths of a byte: Mi for mebibytes"
                    ));
                }
            }
            if let Some(k) = set
                .keys()
                .chain(unset)
                .find(|k| !["cpu", "memory"].contains(&k.as_str()))
            {
                return Err(format!("Only cpu and memory, not {k:?}"));
            }
            let c = container(o, kind, name.as_deref())?;
            entries(c, "resources")?;
            let which = match which {
                Bound::Limits => "limits",
                Bound::Requests => "requests",
            };
            merge(&mut c["resources"], which, set, unset)?;
            rolls
        }
        Change::Hpa { min, max } => {
            let spec = entries(o, "spec")?;
            for (k, v) in [("minReplicas", min), ("maxReplicas", max)] {
                if let Some(v) = v {
                    if !(1..=MAX_REPLICAS).contains(v) {
                        return Err(format!("{k}: from 1 to {MAX_REPLICAS}"));
                    }
                    spec.insert(k.into(), (*v).into());
                }
            }
            let n = |k: &str| spec.get(k).and_then(Value::as_i64);
            if n("minReplicas").unwrap_or(1) > n("maxReplicas").unwrap_or(i64::MAX) {
                return Err("The minimum would be above the maximum".into());
            }
            None
        }
        Change::Meta { what, set, unset } => {
            let what = match what {
                Notes::Labels => "labels",
                Notes::Annotations => "annotations",
            };
            merge(&mut o["metadata"], what, set, unset)?;
            (kind == "Pod" && what == "labels").then(|| "A pod whose labels no longer match leaves its Service and its controller, which makes another.".into())
        }
        Change::Storage { size } => {
            let at = "/spec/resources/requests/storage";
            let now = str_at(o, at).ok_or("Its size is not known")?.to_string();
            let (Some(old), Some(new)) = (quantity(&now), quantity(size)) else {
                return Err(format!("Invalid size: {size:?}"));
            };
            if new <= old {
                return Err(format!("It asks for {now} already: a volume can't shrink"));
            }
            if str_at(o, "/status/phase") != Some("Bound") {
                return Err("This claim has no volume yet: nothing to grow".into());
            }
            o["spec"]["resources"]["requests"]["storage"] = size.clone().into();
            Some("A volume can't shrink afterwards.".into())
        }
    };
    if *o == before {
        return Err("Nothing to change: it is already so".into());
    }
    Ok(note)
}

#[derive(Deserialize)]
struct ProposeBody {
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
    /// The object the user chose: another one made since under its name is refused.
    #[serde(default)]
    uid: Option<String>,
    change: Change,
}

/// The live object and the same with one change, for the editor, whose dry run, diff and policy
/// (`ops::apply`) come next. Changes nothing.
async fn propose(
    State(state): State<AppState>,
    Json(b): Json<ProposeBody>,
) -> Result<Json<Value>, Response> {
    if resolve(&b.ctx, state.config().clusters.get(&b.ctx)).mode == Mode::ReadOnly {
        return Err(Refusal::ReadOnly.into_response());
    }
    valid_input(&b.ns, &b.name)?;
    let res = find_resource(&state, &b.ctx, &b.res).await?;
    valid_target(&res, &b.ns, &b.name)?;
    if !b.change.suits(&res) {
        return Err(refuse(format!("Not possible on a {} object", res.kind)));
    }
    let client = client(&state, &b.ctx).await?;
    let mut live = timed(api_for(client.clone(), &res, &b.ns)?.get(&b.name))
        .await?
        .map_err(|e| failed(e, "read", &res, &b.ns, &b.name))?;
    same(live.metadata.uid.as_deref(), b.uid.as_deref())?;
    live.metadata.managed_fields = None;
    if secrets::is_secret(&res) {
        live = secrets::mask(live, &[]);
    }
    let bad = |e: serde_json::Error| failure(StatusCode::INTERNAL_SERVER_ERROR, &e.into());
    let mut edit = serde_json::to_value(&live).map_err(bad)?;
    let mut note = change(&mut edit, &res.kind, &b.change).map_err(refuse)?;
    if let Change::Storage { .. } = b.change {
        note = Some(expandable(client, &edit, note).await?);
    }
    let edit: DynamicObject = serde_json::from_value(edit).map_err(bad)?;
    let yaml = |o: &DynamicObject| {
        serde_yaml::to_string(o).map_err(|e| failure(StatusCode::INTERNAL_SERVER_ERROR, &e.into()))
    };
    Ok(Json(
        json!({"base": yaml(&live)?, "yaml": yaml(&edit)?, "note": note}),
    ))
}

/// Refuses a claim whose StorageClass doesn't let it grow; says so when that can't be read.
async fn expandable(
    client: kube::Client,
    claim: &Value,
    note: Option<String>,
) -> Result<String, Response> {
    let note = note.unwrap_or_default();
    let Some(class) = str_at(claim, "/spec/storageClassName").filter(|c| !c.is_empty()) else {
        return Err(refuse(
            "This claim has no StorageClass: its volume can't grow",
        ));
    };
    match timed(Api::<StorageClass>::all(client).get(class)).await? {
        Ok(c) if c.allow_volume_expansion == Some(true) => Ok(note),
        Ok(_) => Err(refuse(format!(
            "The StorageClass {class} doesn't let volumes grow (allowVolumeExpansion)"
        ))),
        Err(_) => Ok(format!(
            "{note} The StorageClass {class} could not be read: it may not let volumes grow."
        )),
    }
}

fn same(live: Option<&str>, asked: Option<&str>) -> Result<(), Response> {
    match asked {
        Some(u) if live != Some(u) => Err(conflict(
            "Another object has taken this name since: look at it again before acting",
        )),
        _ => Ok(()),
    }
}

// ---- operations on one object ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Act {
    /// A Job from a CronJob's template.
    Run,
    Evict,
    /// Deletes a pod that its controller makes again.
    Restart,
    /// Forgets a pod stuck in Terminating.
    Kill,
    Approve,
    Deny,
}

/// One more thing the dialog says.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    pub text: String,
    pub warn: bool,
}
fn says(text: impl Into<String>) -> Line {
    Line {
        text: visible(&text.into(), false),
        warn: false,
    }
}
fn warns(text: impl Into<String>) -> Line {
    Line {
        warn: true,
        ..says(text)
    }
}

#[derive(Deserialize)]
struct ActQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
    name: String,
}

#[derive(Deserialize)]
struct ActBody {
    ctx: String,
    #[serde(default)]
    ns: String,
    name: String,
    /// The object the dialog was about.
    uid: String,
    #[serde(default)]
    confirm: ConfirmGiven,
}

enum Subject {
    Pod(Box<Pod>),
    Cron(Box<CronJob>),
    Csr(Box<CertificateSigningRequest>),
}

impl Subject {
    fn uid(&self) -> Option<&str> {
        match self {
            Subject::Pod(o) => o.metadata.uid.as_deref(),
            Subject::Cron(o) => o.metadata.uid.as_deref(),
            Subject::Csr(o) => o.metadata.uid.as_deref(),
        }
    }
}

impl Act {
    fn on(self) -> ResourceInfo {
        let (group, kind, plural) = match self {
            Act::Run => ("batch", "CronJob", "cronjobs"),
            Act::Approve | Act::Deny => (
                "certificates.k8s.io",
                "CertificateSigningRequest",
                "certificatesigningrequests",
            ),
            _ => return info("Pod", "pods", true),
        };
        ResourceInfo {
            id: format!("{group}/v1/{plural}"),
            group: group.into(),
            ..info(kind, plural, group == "batch")
        }
    }
}

/// The object as it is now, and what the dialog says of the act; refused when it makes no sense.
async fn ready(
    client: &kube::Client,
    act: Act,
    ns: &str,
    name: &str,
) -> Result<(Subject, Vec<Line>), Response> {
    let res = act.on();
    let bad = |e| failed(e, "read", &res, ns, name);
    match act {
        Act::Run => {
            let api = Api::<CronJob>::namespaced(client.clone(), ns);
            let cron = timed(api.get(name)).await?.map_err(bad)?;
            let lines = run_lines(&cron);
            Ok((Subject::Cron(cron.into()), lines))
        }
        Act::Approve | Act::Deny => {
            let api = Api::<CertificateSigningRequest>::all(client.clone());
            let csr = timed(api.get(name)).await?.map_err(bad)?;
            if let Some(c) = decided(&csr) {
                return Err(conflict(&format!("This request is already {c}")));
            }
            let mut lines = csr_lines(&csr);
            lines.push(subject_of(&csr.spec.request.0).await);
            Ok((Subject::Csr(csr.into()), lines))
        }
        Act::Evict | Act::Restart | Act::Kill => {
            let api = Api::<Pod>::namespaced(client.clone(), ns);
            let pod = timed(api.get(name)).await?.map_err(bad)?;
            let lines = match act {
                Act::Kill => kill_lines(&pod, Timestamp::now()).map_err(refuse)?,
                Act::Restart => restart_lines(client, &pod, ns).await?,
                _ => evict_lines(client, &pod, ns).await?,
            };
            Ok((Subject::Pod(pod.into()), lines))
        }
    }
}

fn valid_act(act: Act, ns: &str, name: &str) -> Result<(), Response> {
    valid_subdomain("name", name)?;
    if act.on().namespaced {
        valid_label("Namespace", ns)?;
    }
    Ok(())
}

/// What the dialog says before asking. Changes nothing.
async fn plan(
    State(state): State<AppState>,
    Path(act): Path<Act>,
    Query(q): Query<ActQuery>,
) -> Result<Json<Value>, Response> {
    valid_act(act, &q.ns, &q.name)?;
    let client = client(&state, &q.ctx).await?;
    let (subject, lines) = ready(&client, act, &q.ns, &q.name).await?;
    Ok(Json(json!({"uid": subject.uid(), "lines": lines})))
}

fn deletes(uid: &str) -> DeleteParams {
    DeleteParams {
        preconditions: Some(Preconditions {
            uid: Some(uid.into()),
            resource_version: None,
        }),
        ..DeleteParams::background()
    }
}

async fn act(
    State(state): State<AppState>,
    Path(act): Path<Act>,
    Json(b): Json<ActBody>,
) -> Result<Json<Value>, Response> {
    let tag = match act {
        Act::Run => ActionKind::Write,
        _ => ActionKind::Danger,
    };
    allowed(&state, &b.ctx, tag, &b.name, &b.confirm)?;
    valid_act(act, &b.ns, &b.name)?;
    let client = client(&state, &b.ctx).await?;
    // asked again: the pod may have lost its controller since the dialog opened
    let (subject, _) = ready(&client, act, &b.ns, &b.name).await?;
    same(subject.uid(), Some(&b.uid))?;
    let (res, name, ctx) = (act.on(), b.name.as_str(), b.ctx.as_str());
    let what = label(&res, &b.ns, name);
    let bad = |verb: &'static str| {
        let (res, ns) = (&res, &b.ns);
        move |e| failed(e, verb, res, ns, name)
    };
    let pods = Api::<Pod>::namespaced(client.clone(), &b.ns);
    let message = match (act, subject) {
        (Act::Run, Subject::Cron(cron)) => {
            let job = job_from(&cron, &format!("{:x}", Timestamp::now().as_millisecond()))
                .ok_or_else(|| refuse("This CronJob has no template"))?;
            let pp = PostParams {
                field_manager: Some(MANAGER.into()),
                ..Default::default()
            };
            let api = Api::<Job>::namespaced(client, &b.ns);
            let made = timed(api.create(&pp, &job)).await?.map_err(bad("run"))?;
            let job = made.metadata.name.unwrap_or_default();
            format!("Started: Job {}/{job}, from {name}, on {ctx}", b.ns)
        }
        (Act::Evict, _) => {
            let ep = EvictParams {
                delete_options: Some(DeleteParams {
                    propagation_policy: None,
                    ..deletes(&b.uid)
                }),
                ..Default::default()
            };
            match timed(pods.evict(name, &ep)).await? {
                Ok(_) => format!("Evicted: {what} on {ctx}"),
                Err(kube::Error::Api(st)) if st.code == 429 => {
                    let why = match by_budget(&st) {
                        true => format!("Not evicted: {}", refusal(&st)),
                        false => {
                            "Not evicted: the API server is overloaded, try again later".into()
                        }
                    };
                    return Err(plain(StatusCode::CONFLICT, &why, &st.message));
                }
                Err(e) => return Err(bad("evict")(e)),
            }
        }
        (Act::Approve | Act::Deny, Subject::Csr(csr)) => {
            let (kind, reason) = match act {
                Act::Approve => ("Approved", "KommandApprove"),
                _ => ("Denied", "KommandDeny"),
            };
            let conditions = csr.status.as_ref().and_then(|s| s.conditions.clone());
            let mut conditions = json!(conditions.unwrap_or_default());
            if let Some(l) = conditions.as_array_mut() {
                l.push(json!({"type": kind, "status": "True", "reason": reason,
                    "message": "Decided in Kommand", "lastUpdateTime": Timestamp::now().to_string()}));
            }
            // the version read: a request changed since is refused
            let body = json!({"metadata": {"uid": b.uid, "resourceVersion": csr.metadata.resource_version},
                "status": {"conditions": conditions}});
            let api = Api::<CertificateSigningRequest>::all(client);
            let patch = Patch::Merge(&body);
            timed(api.patch_approval(name, &by_kommand(), &patch))
                .await?
                .map_err(bad("decide"))?;
            format!("{kind}: {what} on {ctx}")
        }
        (Act::Restart | Act::Kill, _) => {
            let mut dp = deletes(&b.uid);
            if act == Act::Kill {
                dp.grace_period_seconds = Some(0);
            }
            timed(pods.delete(name, &dp))
                .await?
                .map_err(bad("delete"))?;
            match act {
                Act::Kill => format!("Forgotten by the cluster: {what} on {ctx}"),
                _ => format!("Stopping: {what} on {ctx}. Its controller makes another."),
            }
        }
        _ => return Err(refuse("Not possible on this object")),
    };
    Ok(Json(json!({ "message": message })))
}

/// What `kubectl create job --from` makes. `tail` makes its name unique.
pub fn job_from(cron: &CronJob, tail: &str) -> Option<Job> {
    let name = cron.metadata.name.as_deref()?;
    let t = &cron.spec.job_template;
    let from = t.metadata.clone().unwrap_or_default();
    let mut annotations = from.annotations.unwrap_or_default();
    annotations.insert("cronjob.kubernetes.io/instantiate".into(), "manual".into());
    // a Job's name is a label of its pods: 63 characters
    let end = format!("-manual-{tail}");
    let head: String = name
        .chars()
        .take(63usize.saturating_sub(end.len()))
        .collect();
    serde_json::from_value(json!({
        "metadata": {
            "name": format!("{}{end}", head.trim_end_matches(['-', '.'])),
            "namespace": cron.metadata.namespace, "labels": from.labels, "annotations": annotations,
            // its history limits then count it
            "ownerReferences": [{"apiVersion": "batch/v1", "kind": "CronJob", "name": name, "uid": cron.metadata.uid, "controller": true}],
        },
        "spec": t.spec,
    }))
    .ok()
}

fn run_lines(cron: &CronJob) -> Vec<Line> {
    let mut lines = vec![says(
        "A Job is made from its template, on top of its schedule.",
    )];
    let spec = &cron.spec;
    let active = cron.status.as_ref().and_then(|s| s.active.as_ref());
    let active = active.map_or(0, Vec::len);
    if active > 0 {
        let forbids = spec.concurrency_policy.as_deref() == Some("Forbid");
        let end = match forbids {
            true => ", and it forbids two at once: this one would start all the same.",
            false => ".",
        };
        lines.push(warns(format!("{active} of its Jobs already running{end}")));
    }
    if spec.suspend == Some(true) {
        lines.push(says("It is suspended, and stays so: only this run starts."));
    }
    lines
}

fn decided(csr: &CertificateSigningRequest) -> Option<&'static str> {
    let all = csr.status.as_ref()?.conditions.as_ref()?;
    let has = |t: &str| all.iter().any(|c| c.type_ == t);
    (has("Approved").then_some("approved"))
        .or(has("Denied").then_some("denied"))
        .or(has("Failed").then_some("failed"))
}

fn csr_lines(csr: &CertificateSigningRequest) -> Vec<Line> {
    let s = &csr.spec;
    let list = |l: &Option<Vec<String>>| l.clone().unwrap_or_default().join(", ");
    vec![
        says(format!(
            "Asked by {} (groups: {})",
            s.username.as_deref().unwrap_or("?"),
            list(&s.groups)
        )),
        says(format!(
            "Signer {}, for: {}",
            s.signer_name,
            list(&s.usages)
        )),
    ]
}

/// Who the certificate would be: the user the cluster would then obey.
async fn subject_of(pem: &[u8]) -> Line {
    let unread = || {
        warns("Whom the certificate is for could not be read: look at the request before deciding.")
    };
    let args = ["req", "-noout", "-subject"].map(String::from);
    let Ok(pem) = std::str::from_utf8(pem) else {
        return unread();
    };
    let out = tool(
        "openssl",
        &args,
        Some(pem),
        Duration::from_secs(5),
        "openssl",
    )
    .await;
    let Some(out) = out.ok().filter(|o| o.status.success()) else {
        return unread();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim().trim_start_matches("subject=").trim();
    match text.contains("system:masters") {
        true => warns(format!(
            "For {text}: system:masters may do everything on the cluster."
        )),
        false => says(format!("For {text}")),
    }
}

fn controller(o: &Value) -> Option<&Value> {
    let refs = o.pointer("/metadata/ownerReferences")?.as_array()?;
    refs.iter().find(|r| r["controller"] == true)
}

/// Whether `owner`, the live controller of a pod, makes another once it is deleted, and how many it keeps.
pub fn recreates(owner: &Value, kind: &str) -> Result<Option<i64>, String> {
    let name = str_at(owner, "/metadata/name").unwrap_or("?");
    if owner.pointer("/metadata/deletionTimestamp").is_some() {
        return Err(format!(
            "Its {kind} {name} is being deleted: nothing would make another"
        ));
    }
    if kind == "DaemonSet" {
        return Ok(None);
    }
    let int = |p: &str| owner.pointer(p).and_then(Value::as_i64);
    let (wanted, has) = (int("/spec/replicas").unwrap_or(1), int("/status/replicas"));
    if wanted < 1 || has.is_some_and(|h| h > wanted) {
        return Err(format!(
            "Its {kind} {name} is going down to {wanted}: nothing would make another"
        ));
    }
    Ok(Some(wanted))
}

async fn restart_lines(client: &kube::Client, pod: &Pod, ns: &str) -> Result<Vec<Line>, Response> {
    if pod.metadata.deletion_timestamp.is_some() {
        return Err(refuse(
            "This pod is already stopping. If it is stuck, kill it",
        ));
    }
    let v = serde_json::to_value(pod).unwrap_or_default();
    let Some(owner) = controller(&v) else {
        return Err(refuse(
            "Nothing would make this pod again: it has no controller",
        ));
    };
    let (kind, name) = (
        str_at(owner, "/kind").unwrap_or(""),
        str_at(owner, "/name").unwrap_or(""),
    );
    let api = str_at(owner, "/apiVersion").unwrap_or("");
    let plural = match (api, kind) {
        ("apps/v1", "ReplicaSet") => "replicasets",
        ("apps/v1", "StatefulSet") => "statefulsets",
        ("apps/v1", "DaemonSet") => "daemonsets",
        (_, "Job") => {
            return Err(refuse(format!(
            "Its Job {name} would count it as a failure, and may give up: restart the Job instead"
        )))
        }
        (_, "Node") => {
            return Err(refuse(
                "A static pod: the kubelet runs it from a file on its node",
            ))
        }
        _ => {
            return Err(refuse(format!(
                "It belongs to {kind} {name}: Kommand can't tell whether that makes another"
            )))
        }
    };
    valid_subdomain("name", name)?;
    let res = ResourceInfo {
        id: format!("apps/v1/{plural}"),
        group: "apps".into(),
        ..info(kind, plural, true)
    };
    let live = timed(api_for(client.clone(), &res, ns)?.get(name))
        .await?
        .map_err(|e| failed(e, "read", &res, ns, name))?;
    if live.metadata.uid.as_deref() != str_at(owner, "/uid") {
        return Err(refuse(format!(
            "Its {kind} {name} is gone: nothing would make another"
        )));
    }
    let live = serde_json::to_value(&live).unwrap_or_default();
    let wanted = recreates(&live, kind).map_err(refuse)?;
    let mut lines = vec![says(format!("{kind} {name} makes another one."))];
    if wanted == Some(1) {
        lines.push(warns(
            "It is the only one: what it serves stops until the next is ready.",
        ));
    }
    lines.extend(lost(pod));
    lines.push(says(
        "PodDisruptionBudgets are not looked at; evict respects them.",
    ));
    Ok(lines)
}

fn lost(pod: &Pod) -> Option<Line> {
    let volumes = pod.spec.as_ref()?.volumes.as_ref()?;
    let has = volumes.iter().any(|v| v.empty_dir.is_some());
    has.then(|| warns("It has temporary volumes (emptyDir): what they hold is lost."))
}

async fn evict_lines(client: &kube::Client, pod: &Pod, ns: &str) -> Result<Vec<Line>, Response> {
    let v = serde_json::to_value(pod).unwrap_or_default();
    let mut lines = vec![match controller(&v) {
        Some(o) => says(format!(
            "It belongs to {} {}.",
            str_at(o, "/kind").unwrap_or("?"),
            str_at(o, "/name").unwrap_or("?")
        )),
        None => warns("It has no controller: nothing makes it again."),
    }];
    lines.extend(lost(pod));
    let api = Api::<PodDisruptionBudget>::namespaced(client.clone(), ns);
    lines.push(match timed(api.list(&ListParams::default())).await? {
        Ok(l) => match budget_of(pod, &l.items) {
            (Some(b), true) => warns(format!("PodDisruptionBudget {b}. It should be refused.")),
            (Some(b), false) => says(format!("PodDisruptionBudget {b}.")),
            _ => says("No PodDisruptionBudget covers it."),
        },
        Err(_) => warns("The PodDisruptionBudgets could not be read; the cluster applies them."),
    });
    Ok(lines)
}

/// Only for a pod already told to stop.
fn kill_lines(pod: &Pod, now: Timestamp) -> Result<Vec<Line>, String> {
    let m = &pod.metadata;
    let Some(by) = &m.deletion_timestamp else {
        return Err(
            "This pod is not stopping: kill is for one that is stuck. Restart or evict it".into(),
        );
    };
    let mut lines = vec![warns("The cluster forgets this pod without checking that it has stopped: on a node cut off, its containers may still run.")];
    let owners = m.owner_references.iter().flatten();
    if owners.clone().any(|o| o.kind == "StatefulSet") {
        lines.push(warns("Its StatefulSet then starts a second one with the same name and the same volume: if the first still runs, both write, and data can be corrupted. Make sure the node is off."));
    }
    let left = by.0.as_second() - now.as_second();
    if left > 0 {
        lines.push(warns(format!(
            "It still has {left} s to stop by itself: it may not be stuck."
        )));
    }
    if m.finalizers.as_ref().is_some_and(|f| !f.is_empty()) {
        lines.push(warns(
            "Finalizers hold it: it stays until what set them removes them.",
        ));
    }
    Ok(lines)
}

// ---- cleaning a namespace ----------------------------------------------------------------------

/// At most this many at a time: the answer waits for all of them.
const CLEAN: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finished {
    /// `Kind/name/uid`, sent back as confirmed.
    pub id: String,
    pub text: String,
}

/// "Complete" or "Failed", for a Job that is over.
fn finished(job: &Value) -> Option<&str> {
    let all = job.pointer("/status/conditions")?.as_array()?;
    all.iter().filter(|c| c["status"] == "True").find_map(|c| {
        c["type"]
            .as_str()
            .filter(|t| ["Complete", "Failed"].contains(t))
    })
}

/// The pods and Jobs that are over, and how many are left alone because something else keeps count of
/// them (a workflow, an operator). A Job's pods go with it, and are only counted in its line.
pub fn finished_in(pods: &[Value], jobs: &[Value]) -> (Vec<Finished>, usize) {
    let at = |o: &Value, p: &str| str_at(o, p).unwrap_or("").to_string();
    let going = |o: &&Value| o.pointer("/metadata/deletionTimestamp").is_none();
    let one = |kind: &str, o: &Value, how: String| {
        let name = at(o, "/metadata/name");
        Finished {
            id: format!("{kind}/{name}/{}", at(o, "/metadata/uid")),
            text: visible(&format!("{kind} {name} · {how}"), false),
        }
    };
    let (mut out, mut left) = (Vec::new(), 0);
    for j in jobs.iter().filter(going) {
        let Some(end) = finished(j) else { continue };
        if controller(j).is_some_and(|c| c["kind"] != "CronJob") {
            left += 1;
            continue;
        }
        let uid = &j["metadata"]["uid"];
        let own = |p: &&Value| controller(p).is_some_and(|c| c["uid"] == *uid);
        let n = pods.iter().filter(own).count();
        let with = match n {
            0 => String::new(),
            1 => ", with its pod".into(),
            n => format!(", with its {n} pods"),
        };
        out.push(one("Job", j, format!("{end}{with}")));
    }
    for p in pods.iter().filter(going) {
        let end = match str_at(p, "/status/phase") {
            Some("Succeeded") => "Completed",
            Some("Failed") => str_at(p, "/status/reason").unwrap_or("Failed"),
            _ => continue,
        };
        match controller(p).and_then(|c| c["kind"].as_str()) {
            Some("Job") => continue,
            None | Some("ReplicaSet" | "StatefulSet" | "DaemonSet" | "ReplicationController") => {
                out.push(one("Pod", p, end.into()))
            }
            Some(_) => left += 1,
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    (out, left)
}

async fn over(client: &kube::Client, ns: &str) -> Result<(Vec<Finished>, usize), Response> {
    let pods = info("Pod", "pods", true).api_resource();
    let jobs = ResourceInfo {
        group: "batch".into(),
        ..info("Job", "jobs", true)
    }
    .api_resource();
    let (pods, jobs) = tokio::try_join!(
        list_all(client.clone(), &pods, ns, false),
        list_all(client.clone(), &jobs, ns, false)
    )?;
    Ok(finished_in(&pods, &jobs))
}

#[derive(Deserialize)]
struct NsQuery {
    ctx: String,
    name: String,
}

async fn cleanup(
    State(state): State<AppState>,
    Query(q): Query<NsQuery>,
) -> Result<Json<Value>, Response> {
    valid_label("Namespace", &q.name)?;
    let (mut items, left) = over(&client(&state, &q.ctx).await?, &q.name).await?;
    let more = items.len().saturating_sub(CLEAN);
    items.truncate(CLEAN);
    Ok(Json(json!({"items": items, "more": more, "left": left})))
}

#[derive(Deserialize)]
struct CleanBody {
    ctx: String,
    name: String,
    /// The `id` of each thing listed in the dialog.
    items: BTreeSet<String>,
    #[serde(default)]
    confirm: ConfirmGiven,
}

/// Deletes the list confirmed, each by its uid; nothing when it is no longer that list.
async fn clean(
    State(state): State<AppState>,
    Json(b): Json<CleanBody>,
) -> Result<Json<Value>, Response> {
    allowed(&state, &b.ctx, ActionKind::Danger, &b.name, &b.confirm)?;
    valid_label("Namespace", &b.name)?;
    let client = client(&state, &b.ctx).await?;
    let (mut now, _) = over(&client, &b.name).await?;
    now.truncate(CLEAN);
    if now.is_empty() {
        return Err(refuse(format!("{}: nothing is finished", b.name)));
    }
    if now.iter().map(|f| f.id.clone()).collect::<BTreeSet<_>>() != b.items {
        return Err(conflict(&format!("What is finished in {} has changed since the dialog was opened: nothing was deleted. Close it and start again", b.name)));
    }
    let (pods, jobs) = (
        Api::<Pod>::namespaced(client.clone(), &b.name),
        Api::<Job>::namespaced(client, &b.name),
    );
    let one = |id: String| {
        let (pods, jobs) = (pods.clone(), jobs.clone());
        async move {
            let mut p = id.splitn(3, '/');
            let (kind, name, uid) = (
                p.next().unwrap_or(""),
                p.next().unwrap_or(""),
                p.next().unwrap_or(""),
            );
            let dp = deletes(uid);
            let r = tokio::time::timeout(API_TIMEOUT, async {
                match kind {
                    "Job" => jobs.delete(name, &dp).await.map(|_| ()),
                    _ => pods.delete(name, &dp).await.map(|_| ()),
                }
            });
            match r.await {
                Ok(Ok(())) => None,
                Ok(Err(kube::Error::Api(st))) if st.code == 404 => None, // gone already
                Ok(Err(e)) => Some(format!("{kind} {name}: {e}")),
                Err(_) => Some(format!("{kind} {name}: timed out after 15 s")),
            }
        }
    };
    let total = now.len();
    let failed: Vec<String> = futures::stream::iter(now.into_iter().map(|f| one(f.id)))
        .buffer_unordered(8)
        .filter_map(std::future::ready)
        .collect()
        .await;
    if failed.len() == total {
        let m = format!("Nothing could be deleted in {}", b.name);
        return Err(plain(StatusCode::BAD_GATEWAY, &m, &failed.join("\n")));
    }
    Ok(Json(json!({
        "message": format!("Deleted: {} of {total} finished in {} on {}", total - failed.len(), b.name, b.ctx),
        "warning": (!failed.is_empty()).then(|| format!("Not deleted: {}", failed.join("; "))),
    })))
}

#[derive(Deserialize)]
struct NsBody {
    ctx: String,
    name: String,
    #[serde(default)]
    confirm: ConfirmGiven,
}

async fn create_namespace(
    State(state): State<AppState>,
    Json(b): Json<NsBody>,
) -> Result<Json<Value>, Response> {
    allowed(&state, &b.ctx, ActionKind::Write, &b.name, &b.confirm)?;
    valid_label("Namespace", &b.name)?;
    let api = Api::<Namespace>::all(client(&state, &b.ctx).await?);
    let ns = Namespace {
        metadata: kube::api::ObjectMeta {
            name: Some(b.name.clone()),
            ..Default::default()
        },
        ..Default::default()
    };
    let pp = PostParams {
        field_manager: Some(MANAGER.into()),
        ..Default::default()
    };
    match timed(api.create(&pp, &ns)).await? {
        Ok(_) => Ok(Json(
            json!({"message": format!("Created: Namespace {} on {}", b.name, b.ctx)}),
        )),
        Err(kube::Error::Api(st)) if st.code == 409 => Err(conflict(&format!(
            "The namespace {} already exists",
            b.name
        ))),
        Err(e) => Err(api_failure(
            e,
            "create",
            &info("Namespace", "namespaces", false),
            "",
        )),
    }
}

// ---- in a terminal -----------------------------------------------------------------------------

/// $1 a key, then the command and its arguments. Runs it, then says how it ended and waits for Esc or q, so that
/// what it printed can be read. The end is also in the terminal's title, `<key> <exit code> <seconds>`, for the
/// window around it: the program in the pod can set a title too, but doesn't know the key. A full-screen
/// program cut short leaves its modes on: they are put back.
const HELD: &str = r#"
key=$1; shift
trap : INT
from=$(date +%s)
"$@"
code=$?
took=$(($(date +%s) - from))
printf '\033[0m\033[?1047l\033[?25h\033[?1000l\033[?1002l\033[?1003l\033[?1006l\033[?2004l'
stty -icanon -echo min 0 time 5 2>/dev/null
printf '\033[6n'
at=$(dd bs=32 count=1 2>/dev/null)
case $at in *'[1;1R'*) printf 'Finished, nothing printed.' ;; esac
if [ "$code" = 0 ]; then printf '\n\033[2m[finished after %s s · Esc or q closes]\033[0m' "$took"
else printf '\n\033[31m[exit code %s after %s s · Esc or q closes]\033[0m' "$code" "$took"; fi
printf '\033]2;%s %s %s\007' "$key" "$code" "$took"
stty min 1 time 0 2>/dev/null
esc=$(printf '\033')
while k=$(dd bs=1 count=1 2>/dev/null) && [ -n "$k" ]; do
  case $k in q | "$esc") exit ;; esac
done
"#;

pub(crate) fn random_key() -> Result<String, Response> {
    let mut key = [0u8; 16];
    getrandom::fill(&mut key).map_err(|e| {
        let e = anyhow::anyhow!("no random key: {e}");
        failure(StatusCode::INTERNAL_SERVER_ERROR, &e)
    })?;
    Ok(key.iter().map(|b| format!("{b:02x}")).collect())
}

/// What the window of a command needs: its argv, held open, and the key of its end.
fn held(argv: Vec<String>, container: &str) -> Result<Json<Value>, Response> {
    let key = random_key()?;
    let head = ["sh", "-c", HELD, "sh", &key].map(String::from);
    let argv: Vec<String> = head.into_iter().chain(argv).collect();
    Ok(Json(
        json!({"argv": argv, "key": key, "container": container}),
    ))
}

#[derive(Deserialize)]
pub(crate) struct InPod {
    pub(crate) ctx: String,
    pub(crate) ns: String,
    pub(crate) name: String,
    #[serde(default)]
    uid: Option<String>,
    #[serde(default)]
    container: Option<String>,
    #[serde(default)]
    confirm: ConfirmGiven,
}

/// The container to act in, whether it is the only one, and whether its main process reads what is typed.
pub(crate) struct Entered {
    pub(crate) container: String,
    pub(crate) alone: bool,
    pub(crate) stdin: bool,
    pub(crate) tty: bool,
}

/// Policy, then the pod: this very one, running, with that container.
pub(crate) async fn enter(state: &AppState, t: &InPod) -> Result<Entered, Response> {
    allowed(state, &t.ctx, ActionKind::Terminal, &t.name, &t.confirm)?;
    valid_label("Namespace", &t.ns)?;
    valid_subdomain("Pod", &t.name)?;
    let api = Api::<Pod>::namespaced(client(state, &t.ctx).await?, &t.ns);
    let pod = timed(api.get(&t.name))
        .await?
        .map_err(|e| failed(e, "read", &info("Pod", "pods", true), &t.ns, &t.name))?;
    same(pod.metadata.uid.as_deref(), t.uid.as_deref())?;
    if pod.status.as_ref().and_then(|s| s.phase.as_deref()) != Some("Running") {
        return Err(refuse("This pod is not running"));
    }
    let alone = pod.spec.as_ref().is_some_and(|s| s.containers.len() == 1);
    let container: String = match t.container.as_deref().filter(|c| !c.is_empty()) {
        None => main_container(&pod).ok_or_else(|| refuse("Pod without a container"))?,
        Some(c) => {
            let all = pod.spec.iter().flat_map(|s| s.containers.iter());
            let names: Vec<&str> = all.map(|c| c.name.as_str()).collect();
            match names.contains(&c) {
                true => c.into(),
                false => {
                    return Err(refuse(format!(
                        "No container {c:?}: there is {}",
                        names.join(", ")
                    )))
                }
            }
        }
    };
    let all = pod.spec.iter().flat_map(|s| s.containers.iter());
    let listens = all.filter(|c| c.name == container);
    let mut listens = listens.map(|c| (c.stdin == Some(true), c.tty == Some(true)));
    let (stdin, tty) = listens.next().unwrap_or_default();
    Ok(Entered {
        container,
        alone,
        stdin,
        tty,
    })
}

#[derive(Deserialize)]
struct ExecBody {
    #[serde(flatten)]
    t: InPod,
    /// The program and its arguments, as they are: no shell reads them on this side.
    command: Vec<String>,
}

pub fn exec_argv(
    ctx: &str,
    ns: &str,
    pod: &str,
    container: &str,
    command: &[String],
) -> Vec<String> {
    #[rustfmt::skip]
    let head = ["kubectl", "--context", ctx, "-n", ns, "exec", "-it", pod, "-c", container, "--"];
    let argv = head.iter().map(|s| s.to_string());
    argv.chain(command.iter().cloned()).collect()
}

async fn exec(
    State(state): State<AppState>,
    Json(b): Json<ExecBody>,
) -> Result<Json<Value>, Response> {
    allowed(
        &state,
        &b.t.ctx,
        ActionKind::Terminal,
        &b.t.name,
        &b.t.confirm,
    )?;
    let size: usize = b.command.iter().map(String::len).sum();
    if b.command.first().is_none_or(|c| c.is_empty())
        || size > 8192
        || b.command.iter().any(|c| c.contains('\0'))
    {
        return Err(refuse("Type the command to run"));
    }
    let container = enter(&state, &b.t).await?.container;
    let t = &b.t;
    held(
        exec_argv(&t.ctx, &t.ns, &t.name, &container, &b.command),
        &container,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    Download,
    Upload,
}

#[derive(Deserialize)]
struct CopyBody {
    #[serde(flatten)]
    t: InPod,
    way: Way,
    /// In the pod.
    remote: String,
    /// On this Mac; for a download, Downloads by default.
    #[serde(default)]
    local: Option<String>,
}

/// The path on this Mac: absolute, never over a file that is there.
pub fn local_path(
    home: &FsPath,
    way: Way,
    remote: &str,
    local: Option<&str>,
) -> Result<PathBuf, String> {
    if !remote.starts_with('/') || remote.contains([':', '\0']) {
        return Err("The path in the pod starts with / and has no :".into());
    }
    let given = local.filter(|l| !l.is_empty());
    let mut path = match given {
        Some(l) => match l.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(l),
        },
        None if way == Way::Upload => return Err("Which file of this Mac?".into()),
        None => home.join("Downloads"),
    };
    if !path.is_absolute() || path.to_string_lossy().contains([':', '\0']) {
        return Err("The path on this Mac starts with / or ~/ and has no :".into());
    }
    if way == Way::Upload {
        return match path.exists() {
            true => Ok(path),
            false => Err(format!("Not on this Mac: {}", path.display())),
        };
    }
    if path.is_dir() {
        let name = FsPath::new(remote).file_name();
        path.push(name.ok_or("Which file of the pod?")?);
    }
    if path.symlink_metadata().is_ok() {
        return Err(format!(
            "{} is already there: type another place",
            path.display()
        ));
    }
    match path.parent().is_some_and(FsPath::is_dir) {
        true => Ok(path),
        false => Err(format!("No such folder for {}", path.display())),
    }
}

async fn copy(
    State(state): State<AppState>,
    Json(b): Json<CopyBody>,
) -> Result<Json<Value>, Response> {
    let t = &b.t;
    allowed(&state, &t.ctx, ActionKind::Terminal, &t.name, &t.confirm)?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let home = home.ok_or_else(|| refuse("HOME is not set"))?;
    let local = local_path(&home, b.way, &b.remote, b.local.as_deref()).map_err(refuse)?;
    let local = local.to_string_lossy().into_owned();
    let container = enter(&state, t).await?.container;
    let remote = format!("{}:{}", t.name, b.remote);
    let (from, to) = match b.way {
        Way::Download => (remote, local),
        Way::Upload => (local, remote),
    };
    #[rustfmt::skip]
    let argv = ["kubectl", "--context", &t.ctx, "-n", &t.ns, "cp", "-c", &container, &from, &to];
    held(argv.map(String::from).into(), &container)
}

// ---- three questions ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Ask {
    /// The workloads, pods, Ingresses and ServiceAccounts that name a ConfigMap, a Secret or a claim.
    Uses,
    /// What made an object, up to the first cause.
    Owner,
    /// Where an Ingress answers.
    Urls,
    /// The table an object leads to: a workload's pods, a Certificate's Secret…
    Down,
    /// What made it, as a row of a table.
    Up,
    /// The node a pod runs on.
    Node,
}

#[derive(Deserialize)]
struct RelationQuery {
    ask: Ask,
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
}

async fn relations(
    State(state): State<AppState>,
    Query(q): Query<RelationQuery>,
) -> Result<Json<Value>, Response> {
    valid_input(&q.ns, &q.name)?;
    let res = find_resource(&state, &q.ctx, &q.res).await?;
    valid_target(&res, &q.ns, &q.name)?;
    let client = client(&state, &q.ctx).await?;
    if q.ask == Ask::Uses {
        let named = [
            "ConfigMap",
            "Secret",
            "PersistentVolumeClaim",
            "ServiceAccount",
            "PriorityClass",
        ];
        let group = if res.kind == "PriorityClass" {
            "scheduling.k8s.io"
        } else {
            ""
        };
        if res.group != group || !named.contains(&res.kind.as_str()) {
            return Err(refuse(format!(
                "Who uses it: {}, not a {}",
                named.join(", "),
                res.kind
            )));
        }
        return uses(&client, &res, &q.ns, &q.name).await;
    }
    let live = timed(api_for(client.clone(), &res, &q.ns)?.get(&q.name))
        .await?
        .map_err(|e| failed(e, "read", &res, &q.ns, &q.name))?;
    let live = serde_json::to_value(live).unwrap_or_default();
    if q.ask == Ask::Owner {
        return owner(&state, &client, &q.ctx, res, live).await;
    }
    let config = state.config();
    let jump = config.jumps.iter().find(|j| j.from == res.id);
    if let (Ask::Down, Some(j)) = (q.ask, jump) {
        let to = find_resource(&state, &q.ctx, &j.to).await?;
        let (ns, only) = jumped(j, &live, &q.name).map_err(refuse)?;
        let ns = if to.namespaced {
            ns.unwrap_or(q.ns)
        } else {
            String::new()
        };
        return Ok(Json(
            json!({"res": to.id, "kind": to.kind, "namespaced": to.namespaced, "ns": ns, "only": only}),
        ));
    }
    if matches!(q.ask, Ask::Down | Ask::Up | Ask::Node) {
        let (api, kind, only) = match q.ask {
            Ask::Down => leads_to(&res, &live),
            Ask::Up => made_by(&live),
            _ => runs_on(&res, &live),
        }
        .map_err(refuse)?;
        let all = state.kube.resources(&q.ctx, false).await;
        let all = all.map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
        let to = all
            .iter()
            .find(|r| r.kind == kind && r.api_resource().api_version == api)
            .ok_or_else(|| refuse(format!("This cluster doesn't list any {kind} ({api})")))?;
        // a Namespace leads inside itself, a Node to every namespace
        let ns = match (to.namespaced, res.kind.as_str()) {
            (false, _) => "",
            (true, "Namespace") if res.group.is_empty() => &q.name,
            _ => &q.ns,
        };
        return Ok(Json(
            json!({"res": to.id, "kind": to.kind, "namespaced": to.namespaced, "ns": ns, "only": only}),
        ));
    }
    if res.group != "networking.k8s.io" || res.kind != "Ingress" {
        return Err(refuse(format!("Only an Ingress, not a {}", res.kind)));
    }
    match urls(&live) {
        l if l.is_empty() => Err(refuse("This Ingress has no address a browser can open")),
        l => Ok(Json(json!({ "urls": l }))),
    }
}

/// Which rows of a table: those with these labels, the one of this name (or with it in a column, as a
/// pod's node), the jobs of this CronJob, or all.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Only {
    Labels(String),
    Name(String),
    Cron(String),
    All,
}
/// (apiVersion, kind, rows)
type Lead = (String, String, Only);

/// A label selector as the API takes it in a query; `None` when it is empty or not understood.
pub fn selector_text(s: &Value) -> Option<String> {
    let list = |v: &Value| -> Option<String> {
        let l: Option<Vec<_>> = v.as_array()?.iter().map(Value::as_str).collect();
        l.filter(|l| !l.is_empty()).map(|l| l.join(","))
    };
    let expressions = s["matchExpressions"].as_array();
    let nested = s["matchLabels"].is_object() || expressions.is_some();
    let labels = if nested { &s["matchLabels"] } else { s }; // a Service's are bare
    let mut out = Vec::new();
    for (k, v) in labels.as_object().into_iter().flatten() {
        out.push(format!("{k}={}", v.as_str()?));
    }
    for e in expressions.into_iter().flatten() {
        let k = e["key"].as_str()?;
        out.push(match e["operator"].as_str()? {
            "In" => format!("{k} in ({})", list(&e["values"])?),
            "NotIn" => format!("{k} notin ({})", list(&e["values"])?),
            "Exists" => k.to_string(),
            "DoesNotExist" => format!("!{k}"),
            _ => return None, // left out, it would show rows that aren't its own
        });
    }
    (!out.is_empty()).then(|| out.join(","))
}

/// Where the user's own ↵ leads: the namespace its field says, and the rows.
pub fn jumped(j: &Jump, live: &Value, name: &str) -> Result<(Option<String>, Only), String> {
    let field = |p: &str| {
        let steps = steps(p).unwrap_or_default();
        pick(live, &steps).first().copied().cloned()
    };
    let said = |p: &str| match field(p) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s),
        _ => Err(format!(
            "This {} says nothing in {p}",
            str_at(live, "/kind").unwrap_or("object")
        )),
    };
    let ns = j.ns.as_deref().map(said).transpose()?;
    let only = match (&j.labels, &j.name) {
        (Some(p), _) if p.starts_with('.') => Only::Labels(
            field(p)
                .and_then(|v| match v {
                    Value::String(s) => Some(s),
                    v => selector_text(&v),
                })
                .filter(|s| !s.is_empty())
                .ok_or(format!("No labels in {p}"))?,
        ),
        (Some(l), _) => Only::Labels(l.replace("{name}", name)),
        (_, Some(p)) => Only::Name(said(p)?),
        _ => Only::All,
    };
    Ok((ns, only))
}

fn leads_to(res: &ResourceInfo, live: &Value) -> Result<Lead, String> {
    let name = str_at(live, "/metadata/name").unwrap_or("").to_string();
    let pods = |only| Ok(("v1".into(), "Pod".into(), only));
    let secret = |name: &str| Ok(("v1".into(), "Secret".into(), Only::Name(name.into())));
    match (res.group.as_str(), res.kind.as_str()) {
        ("apps", "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet")
        | ("batch", "Job")
        | ("", "Service" | "ReplicationController") => {
            match selector_text(&live["spec"]["selector"]) {
                Some(l) => pods(Only::Labels(l)),
                None => Err(format!("This {} chooses no pod by labels", res.kind)),
            }
        }
        ("", "Node") => pods(Only::Name(name)),
        ("", "Namespace") => pods(Only::All),
        ("batch", "CronJob") => Ok(("batch/v1".into(), "Job".into(), Only::Cron(name))),
        ("autoscaling", "HorizontalPodAutoscaler") => {
            let to = &live["spec"]["scaleTargetRef"];
            let of = |k: &str| to[k].as_str().map(str::to_string);
            match (of("apiVersion"), of("kind"), of("name")) {
                (Some(a), Some(k), Some(n)) => Ok((a, k, Only::Name(n))),
                _ => Err("This autoscaler doesn't say what it scales".into()),
            }
        }
        ("cert-manager.io", "Certificate") => match str_at(live, "/spec/secretName") {
            Some(s) => secret(s),
            None => Err("This Certificate names no Secret".into()),
        },
        ("bitnami.com", "SealedSecret") => secret(&name),
        _ => Err(format!("A {} leads to no table", res.kind)),
    }
}

fn made_by(live: &Value) -> Result<Lead, String> {
    let refs = live.pointer("/metadata/ownerReferences");
    let refs = refs.and_then(Value::as_array).map_or(&[][..], |l| l);
    let by = refs.iter().find(|r| r["controller"] == true);
    let by = by.or(refs.first()).ok_or("Made by no other object")?;
    let of = |k: &str| by[k].as_str().unwrap_or("").to_string();
    Ok((of("apiVersion"), of("kind"), Only::Name(of("name"))))
}

fn runs_on(res: &ResourceInfo, live: &Value) -> Result<Lead, String> {
    if !res.group.is_empty() || res.kind != "Pod" {
        return Err(format!("Only a pod runs on a node, not a {}", res.kind));
    }
    let node = str_at(live, "/spec/nodeName").ok_or("This pod is on no node yet")?;
    Ok(("v1".into(), "Node".into(), Only::Name(node.into())))
}

/// How a pod's spec names `name`: "variable A", "volume conf"…
pub fn names(spec: &Value, kind: &str, name: &str) -> Vec<String> {
    fn list<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
        v[k].as_array().into_iter().flatten()
    }
    let is = |v: &Value, p: &str| str_at(v, p) == Some(name);
    match kind {
        "ServiceAccount" => {
            let its = spec["serviceAccountName"].as_str().unwrap_or("default") == name;
            return if its && spec.is_object() {
                vec!["runs as it".into()]
            } else {
                Vec::new()
            };
        }
        "PriorityClass" => {
            let its = is(spec, "/priorityClassName");
            return if its {
                vec!["has this priority".into()]
            } else {
                Vec::new()
            };
        }
        _ => {}
    }
    let (key, from, volume, projected) = match kind {
        "ConfigMap" => (
            "/valueFrom/configMapKeyRef/name",
            "/configMapRef/name",
            "/configMap/name",
            "/configMap/name",
        ),
        "Secret" => (
            "/valueFrom/secretKeyRef/name",
            "/secretRef/name",
            "/secret/secretName",
            "/secret/name",
        ),
        _ => ("", "", "/persistentVolumeClaim/claimName", ""),
    };
    let mut out = BTreeSet::new();
    let containers = ["initContainers", "containers", "ephemeralContainers"];
    for c in containers.iter().flat_map(|k| list(spec, k)) {
        if kind == "PersistentVolumeClaim" {
            break;
        }
        for e in list(c, "env").filter(|e| is(e, key)) {
            out.insert(format!("variable {}", e["name"].as_str().unwrap_or("?")));
        }
        if list(c, "envFrom").any(|e| is(e, from)) {
            out.insert("all its keys as variables".into());
        }
    }
    for v in list(spec, "volumes") {
        let inside = kind != "PersistentVolumeClaim"
            && list(&v["projected"], "sources").any(|s| is(s, projected));
        if is(v, volume) || inside {
            out.insert(format!("volume {}", v["name"].as_str().unwrap_or("?")));
        }
    }
    if kind == "Secret" && list(spec, "imagePullSecrets").any(|s| is(s, "/name")) {
        out.insert("to pull its images".into());
    }
    out.into_iter().collect()
}

/// Lines drawn of one kind.
const SHOWN: usize = 200;

async fn uses(
    client: &kube::Client,
    of: &ResourceInfo,
    ns: &str,
    name: &str,
) -> Result<Json<Value>, Response> {
    #[rustfmt::skip]
    let kinds = [("apps", "Deployment", "deployments"), ("apps", "StatefulSet", "statefulsets"), ("apps", "DaemonSet", "daemonsets"),
        ("batch", "CronJob", "cronjobs"), ("batch", "Job", "jobs"), ("", "Pod", "pods"), ("networking.k8s.io", "Ingress", "ingresses"), ("", "ServiceAccount", "serviceaccounts")];
    let secret = of.kind == "Secret";
    let (mut text, mut warnings) = (String::new(), Vec::new());
    for (group, kind, plural) in kinds {
        if !secret && ["Ingress", "ServiceAccount"].contains(&kind) {
            continue;
        }
        let ar = ResourceInfo {
            group: group.into(),
            ..info(kind, plural, true)
        };
        let Ok(all) = list_all(client.clone(), &ar.api_resource(), ns, false).await else {
            warnings.push(format!("The {plural} could not be read."));
            continue;
        };
        let mut lines = Vec::new();
        for o in &all {
            let how = match kind {
                "Ingress" => {
                    let tls = o.pointer("/spec/tls").and_then(Value::as_array);
                    let mut tls = tls.into_iter().flatten();
                    let its = tls.any(|t| t["secretName"] == name);
                    its.then(|| "its certificate".to_string())
                        .into_iter()
                        .collect()
                }
                "ServiceAccount" => {
                    let l = |k: &str| o[k].as_array().into_iter().flatten();
                    let its = l("secrets")
                        .chain(l("imagePullSecrets"))
                        .any(|s| s["name"] == name);
                    its.then(|| "listed in the account".to_string())
                        .into_iter()
                        .collect()
                }
                _ => {
                    let at = match kind {
                        "Pod" => "/spec",
                        "CronJob" => "/spec/jobTemplate/spec/template/spec",
                        _ => "/spec/template/spec",
                    };
                    names(o.pointer(at).unwrap_or(&Value::Null), &of.kind, name)
                }
            };
            if !how.is_empty() {
                let who = str_at(o, "/metadata/name").unwrap_or("?");
                let from = str_at(o, "/metadata/namespace").filter(|_| ns.is_empty());
                let from = from.map(|n| format!("{n}/")).unwrap_or_default();
                lines.push(format!("{kind} {from}{who}: {}\n", how.join(", ")));
            }
        }
        if lines.len() > SHOWN {
            warnings.push(format!("{} more {plural}, not shown.", lines.len() - SHOWN));
        }
        text.extend(lines.into_iter().take(SHOWN));
    }
    warnings
        .push("Not looked at: custom resources, and programs that read it through the API.".into());
    Ok(Json(
        json!({"text": visible(&text, false), "warnings": warnings}),
    ))
}

async fn owner(
    state: &AppState,
    client: &kube::Client,
    ctx: &str,
    mut res: ResourceInfo,
    mut live: Value,
) -> Result<Json<Value>, Response> {
    let mut text = String::new();
    let mut warnings = Vec::new();
    for depth in 0..8 {
        let (ns, name) = (
            str_at(&live, "/metadata/namespace")
                .unwrap_or("")
                .to_string(),
            str_at(&live, "/metadata/name").unwrap_or("?").to_string(),
        );
        let made = if depth == 0 { "" } else { "made by " };
        text.push_str(&format!("{made}{}\n", label(&res, &ns, &name)));
        if let Some(r) = str_at(&live, "/metadata/annotations/meta.helm.sh~1release-name") {
            text.push_str(&format!("in the Helm release {r}\n"));
        }
        if let Some((app, _)) = state.triage.argo_app(ctx, &res.kind, &ns, &name) {
            text.push_str(&format!("managed by the Argo CD application {app}\n"));
        }
        let refs = live.pointer("/metadata/ownerReferences");
        let refs = refs.and_then(Value::as_array).cloned().unwrap_or_default();
        let next = refs
            .iter()
            .find(|r| r["controller"] == true)
            .or(refs.first());
        let Some(next) = next else {
            if depth == 0 {
                text.push_str("made by no other object of the cluster\n");
            }
            break;
        };
        let get = |k: &str| next[k].as_str().unwrap_or("").to_string();
        let (api, kind, name, uid) = (get("apiVersion"), get("kind"), get("name"), get("uid"));
        valid_input(&ns, &name)?;
        let all = state.kube.resources(ctx, false).await;
        let all = all.map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
        let known = all
            .iter()
            .find(|r| r.kind == kind && r.api_resource().api_version == api);
        // named all the same when it can't be read
        let up = match known {
            Some(r) => {
                let at = if r.namespaced { ns.as_str() } else { "" };
                timed(api_for(client.clone(), r, at)?.get(&name))
                    .await?
                    .ok()
            }
            None => None,
        };
        match (known, up) {
            (Some(r), Some(o)) if o.metadata.uid.as_deref() == Some(&uid) => {
                (res, live) = (r.clone(), serde_json::to_value(o).unwrap_or_default());
            }
            _ => {
                text.push_str(&format!("made by {kind} {name}\n"));
                warnings.push(format!(
                    "{kind} {name} is gone or could not be read: what made it is unknown."
                ));
                break;
            }
        }
    }
    if state.triage.peek(ctx).is_none() {
        warnings.push("Argo CD's applications have not been read: open Triage first to know which one manages it.".into());
    }
    Ok(Json(
        json!({"text": visible(&text, false), "warnings": warnings}),
    ))
}

/// The addresses of an Ingress a browser can open, https where it has a certificate.
pub fn urls(o: &Value) -> Vec<String> {
    let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
    let tls = list(o.pointer("/spec/tls"));
    // its text goes to the system's `open`: a plain host only
    let host_ok = |h: &str| {
        !h.is_empty()
            && h.starts_with(|c: char| c.is_ascii_alphanumeric())
            && h.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
    };
    let secure = |h: &str| {
        tls.iter().any(|t| {
            let hosts = list(t.get("hosts"));
            hosts.is_empty()
                || hosts.iter().filter_map(Value::as_str).any(|x| {
                    let under = x.strip_prefix('*').zip(h.split_once('.'));
                    x == h || under.is_some_and(|(x, (_, rest))| x.strip_prefix('.') == Some(rest))
                })
        })
    };
    let given = list(o.pointer("/status/loadBalancer/ingress"));
    let given = given
        .iter()
        .find_map(|i| i["hostname"].as_str().or(i["ip"].as_str()));
    let mut out = Vec::new();
    for r in list(o.pointer("/spec/rules")) {
        let Some(host) = r["host"].as_str().or(given).filter(|h| host_ok(h)) else {
            continue;
        };
        let paths = list(r.pointer("/http/paths"));
        let mut paths = paths.iter().map(|p| p["path"].as_str().unwrap_or("/"));
        let first = paths.next().unwrap_or("/");
        // the root if it answers; a pattern is no address
        let plain = |p: &str| {
            p.starts_with('/')
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "/-_.~".contains(c))
        };
        let path = match first == "/" || paths.any(|p| p == "/") || !plain(first) {
            true => "/",
            false => first,
        };
        let scheme = if secure(host) { "https" } else { "http" };
        let url = format!("{scheme}://{host}{path}");
        if !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[test]
    fn a_command_ends_with_its_code_and_stays_until_a_key() {
        let run = |script: &str, at: &str| {
            let mut sh = Command::new("sh")
                .args(["-c", HELD, "sh", "k1", "sh", "-c", script, "x"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut keys = sh.stdin.take().unwrap();
            keys.write_all(at.as_bytes()).unwrap(); // the terminal's answer
            std::thread::sleep(Duration::from_millis(700));
            assert!(sh.try_wait().unwrap().is_none(), "it closed by itself");
            keys.write_all(b"q").unwrap();
            let out = sh.wait_with_output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let t = run("echo out; exit 3", "\x1b[2;1R");
        assert!(
            t.starts_with("out\n") && t.contains("[exit code 3"),
            "{t:?}"
        );
        assert!(t.contains("\x1b]2;k1 3 "), "{t:?}");
        let t = run("exit 0", "\x1b[1;1R");
        assert!(
            t.contains("Finished, nothing printed.") && t.contains("[finished"),
            "{t:?}"
        );
    }

    #[test]
    fn a_copy_never_lands_on_a_file_that_is_there() {
        let dir = std::env::temp_dir().join(format!("kommand-copy-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Downloads")).unwrap();
        std::fs::write(dir.join("Downloads/old"), "").unwrap();
        let down =
            |remote: &str, local: Option<&str>| local_path(&dir, Way::Download, remote, local);
        assert_eq!(down("/a/new", None).unwrap(), dir.join("Downloads/new"));
        assert!(down("/a/old", None).unwrap_err().contains("already there"));
        for (remote, local) in [
            ("a", None),
            ("/a:b", None),
            ("/", None),
            ("/..", None),
            ("/a", Some("x")),
            ("/a", Some("~/no/where")),
        ] {
            assert!(down(remote, local).is_err(), "{remote} {local:?}");
        }
        let up = |local| local_path(&dir, Way::Upload, "/a", local);
        assert!(up(Some("~/Downloads/old")).is_ok());
        assert!(up(Some("~/Downloads/none")).is_err() && up(None).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_users_own_jump_reads_labels_or_a_name() {
        let j = |labels: Option<&str>, name: Option<&str>| Jump {
            from: "a/v1/b".into(),
            to: "v1/pods".into(),
            labels: labels.map(Into::into),
            name: name.map(Into::into),
            ns: Some(".spec.ns".into()),
        };
        let o = json!({"kind": "Thing", "spec": {"ns": "shop", "sel": {"matchLabels": {"app": "x"}}, "secret": "s"}});
        let of = |j: Jump| jumped(&j, &o, "n");
        let shop = Some("shop".to_string());
        assert_eq!(
            of(j(Some(".spec.sel"), None)),
            Ok((shop.clone(), Only::Labels("app=x".into())))
        );
        assert_eq!(
            of(j(Some("app={name}"), None)),
            Ok((shop.clone(), Only::Labels("app=n".into())))
        );
        assert_eq!(
            of(j(None, Some(".spec.secret"))),
            Ok((shop, Only::Name("s".into())))
        );
        assert!(of(j(None, Some(".spec.none")))
            .unwrap_err()
            .contains(".spec.none"));
    }
}
