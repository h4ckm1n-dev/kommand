//! Node upkeep: cordon, taints, drain, and debug shells (`kubectl debug`).
//!
//! A drain is a task of kommandd, started by one request and followed by others
//! (`/v1/nodes/activity`): it can last far longer than a mod's `fetch`. It goes
//! through the Eviction API, so PodDisruptionBudgets hold; it evicts only
//! the pods of the plan sent back to it, with the losses that plan announced. It lives as
//! long as kommandd: stopped halfway, the node stays cordoned and the rest runs on.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::api::{
    core::v1::{Node, PersistentVolume, PersistentVolumeClaim, Pod, Taint},
    policy::v1::PodDisruptionBudget,
};
use kube::api::{Api, DeleteParams, EvictParams, ListParams, Patch, Preconditions};
use kube::core::{Selector, SelectorExt};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::time::Instant;

use crate::{
    config::DebugSettings,
    discovery::ResourceInfo,
    objects::{api_failure, not_found, plain, valid_label, valid_subdomain, API_TIMEOUT},
    ops::by_kommand,
    placement::{Again, Around, Placement, Room},
    policy::{check, resolve, ActionKind, ConfirmGiven},
    server::{bad_request, failure, AppState},
    triage::now_s,
};

/// Between two looks at the node's pods during a drain.
const STEP: Duration = Duration::from_secs(2);
/// A refused eviction is asked again this often.
const RETRY: Duration = Duration::from_secs(5);
/// A drain still blocked after this gives up, and says by what.
const GIVE_UP: Duration = Duration::from_secs(3600);
/// Finished drains kept for the UI.
const KEPT: usize = 10;

pub(crate) fn info(kind: &str, plural: &str, namespaced: bool) -> ResourceInfo {
    ResourceInfo {
        id: format!("v1/{plural}"),
        group: String::new(),
        version: "v1".into(),
        kind: kind.into(),
        plural: plural.into(),
        namespaced,
        verbs: vec![],
        short_names: vec![],
        scalable: false,
    }
}

fn node_failure(e: kube::Error, verb: &str, name: &str) -> Response {
    match e {
        kube::Error::Api(st) if st.code == 404 => not_found(format!("Not found: Node {name}")),
        e => api_failure(e, verb, &info("Node", "nodes", false), ""),
    }
}

async fn timed<T>(f: impl Future<Output = kube::Result<T>>) -> Result<kube::Result<T>, Response> {
    tokio::time::timeout(API_TIMEOUT, f).await.map_err(|_| {
        failure(
            StatusCode::GATEWAY_TIMEOUT,
            &anyhow::anyhow!("timed out after 15 s"),
        )
    })
}

/// Policy first, then the inputs, then a client that reports refusals at once.
async fn gate(
    state: &AppState,
    ctx: &str,
    name: &str,
    kind: ActionKind,
    confirm: &ConfirmGiven,
) -> Result<kube::Client, Response> {
    let policy = resolve(ctx, state.config().clusters.get(ctx));
    check(&policy, kind, name, confirm).map_err(IntoResponse::into_response)?;
    valid_subdomain("Node", name)?;
    if !state.kube.contexts().iter().any(|c| c == ctx) {
        return Err(bad_request(format!("Unknown context: {ctx}")).into_response());
    }
    state
        .kube
        .client_once(ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))
}

#[derive(Deserialize)]
pub struct Target {
    ctx: String,
    name: String,
    #[serde(default)]
    confirm: ConfirmGiven,
}

// ---- cordon ------------------------------------------------------------------------------------

async fn set_cordon(client: kube::Client, name: &str, on: bool) -> kube::Result<Node> {
    Api::<Node>::all(client)
        .patch(
            name,
            &by_kommand(),
            &Patch::Merge(json!({"spec": {"unschedulable": on.then_some(true)}})),
        )
        .await
}

async fn switch(state: AppState, t: Target, on: bool) -> Result<Json<Value>, Response> {
    let client = gate(&state, &t.ctx, &t.name, ActionKind::Write, &t.confirm).await?;
    timed(set_cordon(client, &t.name, on))
        .await?
        .map_err(|e| node_failure(e, "change", &t.name))?;
    let what = if on {
        "closed to new pods"
    } else {
        "reopened to new pods"
    };
    Ok(Json(json!({
        "message": format!("Node {} {what} on {}", t.name, t.ctx)
    })))
}

pub async fn cordon(
    State(state): State<AppState>,
    Json(t): Json<Target>,
) -> Result<Json<Value>, Response> {
    switch(state, t, true).await
}

/// Refused while a drain of that node runs: its pods would come back to it.
pub async fn uncordon(
    State(state): State<AppState>,
    Json(t): Json<Target>,
) -> Result<Json<Value>, Response> {
    let client = gate(&state, &t.ctx, &t.name, ActionKind::Write, &t.confirm).await?;
    let node = timed(Api::<Node>::all(client).get(&t.name))
        .await?
        .map_err(|e| node_failure(e, "read", &t.name))?;
    if running(&uid_of(&node)).is_some() {
        return Err(plain(
            StatusCode::CONFLICT,
            &format!("{} is being drained: stop that first", t.name),
            "",
        ));
    }
    switch(state, t, false).await
}

// ---- taints ------------------------------------------------------------------------------------

/// kubectl's syntax: `key=value:Effect` or `key:Effect` adds, a trailing `-` removes
/// (`key-` whatever the effect).
#[derive(Debug, Clone, PartialEq)]
pub enum TaintChange {
    Add(Taint),
    Remove { key: String, effect: Option<String> },
}

const EFFECTS: [&str; 3] = ["NoSchedule", "PreferNoSchedule", "NoExecute"];

pub fn parse_taint(s: &str) -> Result<TaintChange, String> {
    let bad =
        || format!("Invalid taint: {s:?} (key=value:NoSchedule to add, key:NoSchedule- to remove)");
    let (body, remove) = match s.trim().strip_suffix('-') {
        Some(b) => (b, true),
        None => (s.trim(), false),
    };
    let (kv, effect) = match body.rsplit_once(':') {
        Some((kv, e)) if EFFECTS.contains(&e) => (kv, Some(e.to_string())),
        None if remove => (body, None),
        _ => return Err(bad()),
    };
    let (key, value) = match kv.split_once('=') {
        Some((k, v)) => (k, Some(v.to_string()).filter(|v| !v.is_empty())),
        None => (kv, None),
    };
    let clean = |t: &str| {
        t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    };
    if key.is_empty() || !clean(key) || !value.as_deref().is_none_or(clean) {
        return Err(bad());
    }
    let key = key.to_string();
    Ok(match (remove, effect) {
        (true, effect) => TaintChange::Remove { key, effect },
        (false, Some(effect)) => TaintChange::Add(Taint {
            key,
            value,
            effect,
            time_added: None,
        }),
        (false, None) => return Err(bad()),
    })
}

/// The node's taints after the change; `None` when there is nothing to remove.
pub fn changed(mut taints: Vec<Taint>, change: &TaintChange) -> Option<Vec<Taint>> {
    let before = taints.len();
    match change {
        TaintChange::Add(t) => {
            taints.retain(|x| !(x.key == t.key && x.effect == t.effect));
            taints.push(t.clone());
        }
        TaintChange::Remove { key, effect } => {
            taints.retain(|x| x.key != *key || effect.as_ref().is_some_and(|e| *e != x.effect));
            if taints.len() == before {
                return None;
            }
        }
    }
    Some(taints)
}

pub fn taint_text(t: &Taint) -> String {
    let value = t.value.as_deref().filter(|v| !v.is_empty());
    match value {
        Some(v) => format!("{}={v}:{}", t.key, t.effect),
        None => format!("{}:{}", t.key, t.effect),
    }
}

#[derive(Deserialize)]
pub struct NodeQuery {
    ctx: String,
    name: String,
    /// Drain plan: only the pods with these labels.
    #[serde(default)]
    selector: String,
}

pub async fn taints(
    State(state): State<AppState>,
    Query(q): Query<NodeQuery>,
) -> Result<Json<Value>, Response> {
    let none = ConfirmGiven::default();
    let client = gate(&state, &q.ctx, &q.name, ActionKind::Read, &none).await?;
    let node = timed(Api::<Node>::all(client).get(&q.name))
        .await?
        .map_err(|e| node_failure(e, "read", &q.name))?;
    let taints = node.spec.and_then(|s| s.taints).unwrap_or_default();
    Ok(Json(
        json!({"taints": taints.iter().map(taint_text).collect::<Vec<_>>()}),
    ))
}

#[derive(Deserialize)]
pub struct TaintBody {
    #[serde(flatten)]
    t: Target,
    taint: String,
}

pub async fn taint(
    State(state): State<AppState>,
    Json(b): Json<TaintBody>,
) -> Result<Json<Value>, Response> {
    let t = b.t;
    let change = parse_taint(&b.taint).map_err(|m| bad_request(m).into_response())?;
    let client = gate(&state, &t.ctx, &t.name, ActionKind::Write, &t.confirm).await?;
    // it throws out at once the pods that don't tolerate it: a drain without its plan nor budgets
    if matches!(&change, TaintChange::Add(t) if t.effect == "NoExecute") {
        return Err(bad_request(
            "NoExecute would drive the pods out at once, with no plan and no PodDisruptionBudget: drain the node instead (ctrl-o). Removing a NoExecute taint is still possible.".into(),
        )
        .into_response());
    }
    let api = Api::<Node>::all(client);
    let mut attempt = 0;
    loop {
        attempt += 1;
        let node = timed(api.get(&t.name))
            .await?
            .map_err(|e| node_failure(e, "read", &t.name))?;
        let now = node.spec.and_then(|s| s.taints).unwrap_or_default();
        let Some(after) = changed(now, &change) else {
            return Err(not_found(format!(
                "{} does not have this taint: {}",
                t.name,
                b.taint.trim()
            )));
        };
        // the list is replaced whole: only over the version just read
        let patch = json!({
            "metadata": {"resourceVersion": node.metadata.resource_version},
            "spec": {"taints": after},
        });
        match timed(api.patch(&t.name, &by_kommand(), &Patch::Merge(&patch))).await? {
            Ok(_) => break,
            Err(kube::Error::Api(st)) if st.code == 409 && attempt < 5 => continue,
            Err(e) => return Err(node_failure(e, "change", &t.name)),
        }
    }
    let done = match &change {
        TaintChange::Add(x) => format!("Taint {} added to", taint_text(x)),
        TaintChange::Remove { .. } => {
            format!(
                "Taint {} removed from",
                b.taint.trim().trim_end_matches('-')
            )
        }
    };
    Ok(Json(
        json!({"message": format!("{done} {} on {}", t.name, t.ctx)}),
    ))
}

// ---- drain: what it will do --------------------------------------------------------------------

/// A pod the drain asks to leave.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Leaving {
    pub ns: String,
    pub name: String,
    pub uid: String,
    /// `Kind/name` of what will recreate it.
    pub owner: Option<String>,
    /// Running with no controller: nothing brings it back.
    pub unmanaged: bool,
    /// Already ended: its eviction only removes it.
    pub finished: bool,
    /// Why it can't start again on another node.
    pub stuck: Option<String>,
    /// Whether it can could not be checked.
    pub unchecked: bool,
    /// Its emptyDir and ephemeral volumes, lost with it.
    pub empty_dirs: Vec<String>,
    /// The PodDisruptionBudget that covers it, in plain words.
    pub budget: Option<String>,
    /// That budget allows no eviction right now.
    pub blocked: bool,
}

impl Leaving {
    /// What its eviction costs. A drain is refused unless each of these was sent back.
    pub fn losses(&self) -> Vec<&'static str> {
        [
            (self.unmanaged, "unmanaged"),
            (self.stuck.is_some(), "stuck"),
            (self.unchecked, "unchecked"),
            (!self.empty_dirs.is_empty(), "local_data"),
        ]
        .into_iter()
        .filter_map(|(is, what)| is.then_some(what))
        .collect()
    }

    /// The same, in words.
    fn costs(&self) -> String {
        let l: Vec<String> = [
            (self.unmanaged).then(|| "no controller, nothing will create it again".into()),
            (self.stuck.as_ref()).map(|w| format!("won't restart elsewhere, {w}")),
            (self.unchecked).then(|| "restart elsewhere not checked".into()),
            (!self.empty_dirs.is_empty()).then(|| "local data lost".into()),
        ]
        .into_iter()
        .flatten()
        .collect();
        l.join("; ")
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Staying {
    pub ns: String,
    pub name: String,
    pub why: &'static str,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Plan {
    pub leaving: Vec<Leaving>,
    pub staying: Vec<Staying>,
}

pub(crate) fn budget_of(pod: &Pod, budgets: &[PodDisruptionBudget]) -> (Option<String>, bool) {
    let none = Default::default();
    let labels = pod.metadata.labels.as_ref().unwrap_or(&none);
    let mine: Vec<&PodDisruptionBudget> = budgets
        .iter()
        .filter(|b| b.metadata.namespace == pod.metadata.namespace)
        .filter(|b| {
            let sel = b.spec.as_ref().and_then(|s| s.selector.clone());
            sel.and_then(|s| Selector::try_from(s).ok())
                .is_some_and(|s| s.matches(labels))
        })
        .collect();
    let name = |b: &PodDisruptionBudget| b.metadata.name.clone().unwrap_or_default();
    match mine[..] {
        [] => (None, false),
        [b] => {
            let n = b
                .status
                .as_ref()
                .and_then(|s| s.disruptions_allowed)
                .unwrap_or(0);
            let text = match n {
                0 => format!("{}: no pod can leave for now", name(b)),
                1 => format!("{}: one pod at a time", name(b)),
                n => format!("{}: {n} pods at a time", name(b)),
            };
            (Some(text), n < 1)
        }
        // the Eviction API refuses these outright
        _ => {
            let all: Vec<String> = mine.iter().map(|b| name(b)).collect();
            let text = format!("{}: several budgets, Kubernetes refuses", all.join(", "));
            (Some(text), true)
        }
    }
}

/// kubectl drain's own sorting of a node's pods.
pub fn sort_pods(pods: &[Pod], budgets: &[PodDisruptionBudget]) -> Plan {
    let mut plan = Plan::default();
    for p in pods {
        let m = &p.metadata;
        let ns = m.namespace.clone().unwrap_or_default();
        let name = m.name.clone().unwrap_or_default();
        let owner = m
            .owner_references
            .iter()
            .flatten()
            .find(|o| o.controller == Some(true));
        let why = if m
            .annotations
            .as_ref()
            .is_some_and(|a| a.contains_key("kubernetes.io/config.mirror"))
        {
            Some("static pod of the node")
        } else if owner.is_some_and(|o| o.kind == "DaemonSet") {
            Some("DaemonSet: it would come back at once")
        } else {
            None
        };
        if let Some(why) = why {
            plan.staying.push(Staying { ns, name, why });
            continue;
        }
        let phase = p.status.as_ref().and_then(|s| s.phase.as_deref());
        let finished = matches!(phase, Some("Succeeded" | "Failed"));
        // the API evicts these whatever the budget says
        let free = finished || phase == Some("Pending") || m.deletion_timestamp.is_some();
        let (budget, blocked) = if free {
            (None, false)
        } else {
            budget_of(p, budgets)
        };
        let volumes = p.spec.iter().flat_map(|s| s.volumes.iter().flatten());
        plan.leaving.push(Leaving {
            ns,
            name,
            uid: m.uid.clone().unwrap_or_default(),
            owner: owner.map(|o| format!("{}/{}", o.kind, o.name)),
            unmanaged: owner.is_none() && !finished,
            finished,
            stuck: None,
            unchecked: false,
            empty_dirs: volumes
                .filter(|v| (v.empty_dir.is_some() || v.ephemeral.is_some()) && !finished)
                .map(|v| v.name.clone())
                .collect(),
            budget,
            blocked,
        });
    }
    plan.leaving
        .sort_by(|a, b| (&a.ns, &a.name).cmp(&(&b.ns, &b.name)));
    plan.staying
        .sort_by(|a, b| (&a.ns, &a.name).cmp(&(&b.ns, &b.name)));
    plan
}

async fn pods_on(client: &kube::Client, node: &str, selector: &str) -> kube::Result<Vec<Pod>> {
    let lp = ListParams::default()
        .fields(&format!("spec.nodeName={node}"))
        .labels(selector);
    Ok(Api::<Pod>::all(client.clone()).list(&lp).await?.items)
}

/// The plan with what it was made from.
struct Look {
    node: Node,
    plan: Plan,
    room: Room,
    /// Why the budgets could not be read.
    budgets_unknown: Option<String>,
    /// What the placement checks lacked.
    unread: Vec<&'static str>,
}

async fn look(client: &kube::Client, name: &str, selector: &str) -> Result<Look, Response> {
    let lp = ListParams::default();
    let (budgets, claims, volumes) = (
        Api::<PodDisruptionBudget>::all(client.clone()),
        Api::<PersistentVolumeClaim>::all(client.clone()),
        Api::<PersistentVolume>::all(client.clone()),
    );
    let (nodes, everywhere) = (
        Api::<Node>::all(client.clone()),
        Api::<Pod>::all(client.clone()),
    );
    let (node, here, budgets, claims, volumes, all_nodes, all_pods) = timed(async {
        Ok(futures::join!(
            nodes.get(name),
            pods_on(client, name, selector),
            budgets.list(&lp),
            claims.list(&lp),
            volumes.list(&lp),
            nodes.list(&lp),
            everywhere.list(&lp),
        ))
    })
    .await?
    .expect("the results are inside");
    let node = node.map_err(|e| node_failure(e, "read", name))?;
    let here = here.map_err(|e| api_failure(e, "list", &info("Pod", "pods", false), ""))?;
    let (budgets, budgets_unknown) = match budgets {
        Ok(l) => (l.items, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    let around = Around {
        nodes: all_nodes.ok().map(|l| l.items),
        volumes: claims
            .ok()
            .zip(volumes.ok())
            .map(|(c, v)| (c.items, v.items)),
        pods: all_pods.ok().map(|l| l.items),
    };
    let place = Placement::new(&around, name);
    let mut plan = sort_pods(&here, &budgets);
    let by_uid: HashMap<&str, &Pod> = (here.iter())
        .filter_map(|p| Some((p.metadata.uid.as_deref()?, p)))
        .collect();
    let (mut again, mut moving) = (Vec::new(), Vec::new());
    for l in &mut plan.leaving {
        // finished, or already lost for good
        let (Some(pod), true) = (by_uid.get(l.uid.as_str()), l.owner.is_some()) else {
            continue;
        };
        let phase = pod.status.as_ref().and_then(|s| s.phase.as_deref());
        if matches!(phase, Some("Succeeded" | "Failed")) {
            continue;
        }
        again.push(*pod);
        match place.again(pod) {
            Again::No(why) => {
                l.stuck = Some(why);
                continue;
            }
            Again::Yes => {}
            Again::Unknown => l.unchecked = true,
        }
        moving.push(*pod);
    }
    Ok(Look {
        room: place.room(&again, &moving),
        unread: place.unread(),
        node,
        plan,
        budgets_unknown,
    })
}

/// What a drain would do, before it is confirmed. A read.
pub async fn plan(
    State(state): State<AppState>,
    Query(q): Query<NodeQuery>,
) -> Result<Json<Value>, Response> {
    let none = ConfirmGiven::default();
    let client = gate(&state, &q.ctx, &q.name, ActionKind::Read, &none).await?;
    let l = look(&client, &q.name, &q.selector).await?;
    let leaving: Vec<Value> = (l.plan.leaving.iter())
        .map(|p| {
            let mut v = json!(p);
            v["losses"] = json!(p.losses());
            v
        })
        .collect();
    Ok(Json(json!({
        "leaving": leaving,
        "staying": l.plan.staying,
        "room": l.room,
        "unread": l.unread,
        "budgets_unknown": l.budgets_unknown,
        "running": running(&uid_of(&l.node)),
        "cordoned": l.node.spec.and_then(|s| s.unschedulable).unwrap_or(false),
    })))
}

// ---- drain: doing it ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Waiting,
    /// Refused for now, asked again.
    Blocked,
    /// Accepted: the pod is stopping.
    Stopping,
    Gone,
    /// Left on the node.
    Kept,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Progress {
    pub ns: String,
    pub name: String,
    #[serde(skip)]
    uid: String,
    pub step: Step,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DrainState {
    Running,
    Done,
    /// Over, with pods left on the node.
    Incomplete,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct Drain {
    pub id: u64,
    pub ctx: String,
    pub node: String,
    /// The node itself: two contexts can name one cluster.
    #[serde(skip)]
    node_uid: String,
    pub started: i64,
    pub state: DrainState,
    pub message: Option<String>,
    pub pods: Vec<Progress>,
    #[serde(skip)]
    stop: Arc<AtomicBool>,
}

// One list per daemon. Not in `AppState`: only this module reads it.
static DRAINS: LazyLock<Mutex<Vec<Drain>>> = LazyLock::new(Mutex::default);

fn uid_of(node: &Node) -> String {
    node.metadata.uid.clone().unwrap_or_default()
}

fn running(node_uid: &str) -> Option<u64> {
    let l = DRAINS.lock().unwrap();
    l.iter()
        .find(|d| d.node_uid == node_uid && d.state == DrainState::Running)
        .map(|d| d.id)
}

fn update(id: u64, f: impl FnOnce(&mut Drain)) {
    if let Some(d) = DRAINS.lock().unwrap().iter_mut().find(|d| d.id == id) {
        f(d);
    }
}

#[derive(Deserialize)]
pub struct DrainBody {
    #[serde(flatten)]
    t: Target,
    /// Only the pods with these labels.
    #[serde(default)]
    selector: String,
    /// The plan accepted: the uid of each pod to evict, with its `losses` in that plan.
    #[serde(default)]
    accept: HashMap<String, HashSet<String>>,
    /// Seconds each pod gets to stop; its own time when not said.
    #[serde(default)]
    grace: Option<u32>,
    /// Minutes before it gives up: an hour when not said.
    #[serde(default)]
    timeout: Option<u32>,
}

/// What the plan now has that was not accepted, in words: another pod, another loss.
/// A pod that left since is fine.
pub fn unaccepted(plan: &Plan, accept: &HashMap<String, HashSet<String>>) -> Vec<String> {
    (plan.leaving.iter())
        .filter_map(|p| {
            let name = full(&p.ns, &p.name);
            let costs = p.costs();
            match accept.get(&p.uid) {
                Some(seen) if p.losses().iter().all(|l| seen.contains(*l)) => None,
                None if costs.is_empty() => Some(format!("{name} (to evict)")),
                _ => Some(format!("{name} ({costs})")),
            }
        })
        .collect()
}

fn full(ns: &str, name: &str) -> String {
    format!("{ns}/{name}")
}

/// Starts a drain and answers its id at once; `/v1/nodes/activity` follows it.
pub async fn drain(
    State(state): State<AppState>,
    Json(b): Json<DrainBody>,
) -> Result<Json<Value>, Response> {
    let t = b.t;
    let client = gate(&state, &t.ctx, &t.name, ActionKind::Danger, &t.confirm).await?;
    let seen = look(&client, &t.name, &b.selector).await?;
    if b.timeout.is_some_and(|m| !(1..=1440).contains(&m)) || b.grace.is_some_and(|g| g > 86_400) {
        return Err(bad_request(
            "Time to give up: 1 to 1440 minutes; time to stop: 0 to 86400 seconds".into(),
        )
        .into_response());
    }
    let new = unaccepted(&seen.plan, &b.accept);
    if !new.is_empty() {
        const SAID: usize = 5;
        let more = match new.len().saturating_sub(SAID) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        let said = new[..new.len().min(SAID)].join(", ");
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "plan_changed",
                "message": format!("Nothing was evicted. Not in the accepted plan: {said}{more}."),
                "pods": new,
            })),
        )
            .into_response());
    }
    let node_uid = uid_of(&seen.node);
    let (id, stop) = {
        let mut l = DRAINS.lock().unwrap();
        if let Some(d) = l
            .iter()
            .find(|d| d.node_uid == node_uid && d.state == DrainState::Running)
        {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({"message": format!("{} is already being drained (context {})", t.name, d.ctx), "id": d.id})),
            )
                .into_response());
        }
        // a new drain replaces the node's finished one
        l.retain(|d| d.node_uid != node_uid);
        while l.len() >= KEPT {
            let Some(i) = l.iter().position(|d| d.state != DrainState::Running) else {
                break;
            };
            l.remove(i);
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        l.push(Drain {
            id,
            ctx: t.ctx.clone(),
            node: t.name.clone(),
            node_uid,
            started: now_s(),
            state: DrainState::Running,
            message: None,
            pods: Vec::new(),
            stop: stop.clone(),
        });
        (id, stop)
    };
    tracing::info!(ctx = t.ctx, node = t.name, id, "drain started");
    let node = t.name.clone();
    let patience = b
        .timeout
        .map_or(GIVE_UP, |m| Duration::from_secs(60 * u64::from(m)));
    let how = (b.grace, patience);
    tokio::spawn(async move {
        let (state, message) = run(&client, id, &node, &b.selector, &b.accept, how, &stop).await;
        tracing::info!(id, ?state, "drain over");
        update(id, |d| {
            d.state = state;
            d.message = Some(message);
        });
    });
    Ok(Json(json!({"id": id})))
}

/// A 429 is a budget's refusal, or the API server asking to slow down.
pub(crate) fn by_budget(st: &kube::core::Status) -> bool {
    let mut causes = st.details.iter().flat_map(|d| d.causes.iter());
    causes.any(|c| c.reason == "DisruptionBudget")
}

/// Why an eviction was refused, in plain words.
pub fn refusal(st: &kube::core::Status) -> String {
    static BUDGET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"disruption budget (\S+) needs (\d+) healthy pods and has (\d+) currently")
            .unwrap()
    });
    let causes = st.details.iter().flat_map(|d| d.causes.iter());
    for text in causes
        .map(|c| c.message.as_str())
        .chain([st.message.as_str()])
    {
        if let Some(c) = BUDGET.captures(text) {
            return format!(
                "the PodDisruptionBudget {} forbids it: {} healthy pods are needed, there are {}",
                &c[1], &c[2], &c[3]
            );
        }
    }
    match st.code {
        429 if by_budget(st) => format!("a PodDisruptionBudget forbids it ({})", st.message),
        429 => "the API server is overloaded: trying again".into(),
        403 => "access denied: you can't evict this pod".into(),
        _ => st.message.clone(),
    }
}

async fn evict(client: &kube::Client, p: &Progress, grace: Option<u32>) -> (Step, Option<String>) {
    let ep = EvictParams {
        // this very pod: one recreated under the same name is not ours to evict
        delete_options: Some(DeleteParams {
            grace_period_seconds: grace,
            preconditions: Some(Preconditions {
                uid: Some(p.uid.clone()),
                resource_version: None,
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let api = Api::<Pod>::namespaced(client.clone(), &p.ns);
    match tokio::time::timeout(API_TIMEOUT, api.evict(&p.name, &ep)).await {
        Ok(Ok(_)) => (Step::Stopping, None),
        Ok(Err(kube::Error::Api(st))) => match st.code {
            404 => (Step::Gone, None),
            403 => (Step::Kept, Some(refusal(&st))),
            429 if !by_budget(&st) => (Step::Waiting, Some(refusal(&st))),
            _ => (Step::Blocked, Some(refusal(&st))),
        },
        Ok(Err(e)) => (Step::Blocked, Some(e.to_string())),
        Err(_) => (
            Step::Blocked,
            Some("the cluster did not answer in time".into()),
        ),
    }
}

/// A pod that was not in the plan accepted is left where it is.
fn progress(p: Leaving, known: bool) -> Progress {
    Progress {
        step: if known { Step::Waiting } else { Step::Kept },
        note: (!known).then(|| "arrived in the meantime, not in the plan: left in place".into()),
        ns: p.ns,
        name: p.name,
        uid: p.uid,
    }
}

async fn run(
    client: &kube::Client,
    id: u64,
    node: &str,
    selector: &str,
    accepted: &HashMap<String, HashSet<String>>,
    (grace, patience): (Option<u32>, Duration),
    stop: &AtomicBool,
) -> (DrainState, String) {
    let give_up = Instant::now() + patience;
    let closed = "the node stays closed to new pods";
    let failed = |what: &str, e: String| (DrainState::Failed, format!("{what}: {e}"));
    match tokio::time::timeout(API_TIMEOUT, set_cordon(client.clone(), node, true)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return failed("Closing the node was refused, nothing moved", e.to_string()),
        Err(_) => {
            return failed(
                "Closing the node got no answer",
                "timed out after 15 s; no pod evicted, but the node may be closed".into(),
            )
        }
    }
    let unread = "Pods unreadable, none evicted, but the node stays closed (o reopens it)";
    // listed again now that no new pod can come
    let first = tokio::time::timeout(API_TIMEOUT, pods_on(client, node, selector)).await;
    let mut pods: Vec<Progress> = match first {
        Ok(Ok(l)) => sort_pods(&l, &[]).leaving,
        Ok(Err(e)) => return failed(unread, e.to_string()),
        Err(_) => return failed(unread, "timed out after 15 s".into()),
    }
    .into_iter()
    .map(|p| {
        let known = accepted.contains_key(&p.uid);
        progress(p, known)
    })
    .collect();
    // whether `pods` is what the node holds: "empty" is only said of a node just listed
    let mut listed = true;
    let mut asked: HashMap<String, Instant> = HashMap::new();
    let count = |pods: &[Progress], s: Step| pods.iter().filter(|p| p.step == s).count();
    loop {
        update(id, |d| d.pods = pods.clone());
        let left = pods.len() - count(&pods, Step::Gone);
        if listed && count(&pods, Step::Kept) == left {
            return if left == 0 {
                (DrainState::Done, format!("{node} is empty: {closed}"))
            } else {
                (
                    DrainState::Incomplete,
                    format!("{left} pod(s) left in place: {closed}"),
                )
            };
        }
        if Instant::now() >= give_up {
            return (
                DrainState::Incomplete,
                format!(
                    "Gave up after {} min, {left} pod(s) still there: {closed}",
                    patience.as_secs() / 60
                ),
            );
        }
        for p in &mut pods {
            if stop.load(Ordering::Relaxed) {
                return (
                    DrainState::Stopped,
                    format!("Stopped, {left} pod(s) still there: {closed}"),
                );
            }
            let due = asked.get(&p.uid).is_none_or(|t| t.elapsed() >= RETRY);
            if matches!(p.step, Step::Waiting | Step::Blocked) && due {
                (p.step, p.note) = evict(client, p, grace).await;
                asked.insert(p.uid.clone(), Instant::now());
                update(id, |d| {
                    if let Some(x) = d.pods.iter_mut().find(|x| x.uid == p.uid) {
                        *x = p.clone();
                    }
                });
            }
        }
        tokio::time::sleep(STEP).await;
        let there = tokio::time::timeout(API_TIMEOUT, pods_on(client, node, selector)).await;
        listed = matches!(there, Ok(Ok(_)));
        match there {
            Ok(Ok(l)) => {
                let uids: HashSet<&str> =
                    l.iter().filter_map(|p| p.metadata.uid.as_deref()).collect();
                for p in &mut pods {
                    if !uids.contains(p.uid.as_str()) {
                        (p.step, p.note) = (Step::Gone, None);
                    }
                }
                let new = (sort_pods(&l, &[]).leaving.into_iter())
                    .filter(|n| !pods.iter().any(|p| p.uid == n.uid));
                pods.extend(new.map(|p| progress(p, false)).collect::<Vec<_>>());
                update(id, |d| d.message = None);
            }
            _ => update(id, |d| {
                d.message = Some("The cluster is not answering: trying again…".into())
            }),
        }
    }
}

#[derive(Deserialize)]
pub struct StopQuery {
    #[serde(default)]
    ctx: String,
}

/// Stops asking (pods already stopping go on), or forgets a finished drain.
pub async fn stop(
    Path(id): Path<u64>,
    Query(q): Query<StopQuery>,
) -> Result<Json<Value>, Response> {
    let mut l = DRAINS.lock().unwrap();
    let Some(i) = l.iter().position(|d| d.id == id && d.ctx == q.ctx) else {
        return Err(not_found("Drain not found".into()));
    };
    if l[i].state == DrainState::Running {
        l[i].stop.store(true, Ordering::Relaxed);
        return Ok(Json(json!({"message": "Stop requested"})));
    }
    l.remove(i);
    Ok(Json(json!({"message": "Removed"})))
}

#[derive(Deserialize)]
pub struct ActivityQuery {
    ctx: String,
}

/// The context's drains, and the node debug pods still there (from the open triage
/// session: no call to the cluster).
pub async fn activity(
    State(state): State<AppState>,
    Query(q): Query<ActivityQuery>,
) -> Json<Value> {
    let drains: Vec<Drain> = DRAINS
        .lock()
        .unwrap()
        .iter()
        .filter(|d| d.ctx == q.ctx)
        .cloned()
        .collect();
    let left = state.triage.peek(&q.ctx).map(|s| s.inner.debug_pods());
    let debug_pods: Vec<Value> = left
        .into_iter()
        .flatten()
        .map(
            |(ns, name, node, phase)| json!({"ns": ns, "name": name, "node": node, "phase": phase}),
        )
        .collect();
    Json(json!({"drains": drains, "debug_pods": debug_pods}))
}

// ---- debug shells ------------------------------------------------------------------------------

pub const DEBUG_IMAGE: &str = "busybox:1.36";

#[derive(Deserialize)]
pub struct DebugBody {
    #[serde(flatten)]
    t: Target,
    /// "node" or "pod".
    kind: String,
    /// The pod's namespace; for a node, where its debug pod goes.
    ns: String,
    #[serde(default)]
    image: String,
    /// The pod's container whose processes to see; default: its main one.
    #[serde(default)]
    container: String,
}

/// An image reference: never a flag, no space nor shell character.
pub fn valid_image(s: &str) -> bool {
    static IMAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,254}$").unwrap());
    IMAGE.is_match(s)
}

/// $1 context, $2 namespace, $3 pod, $4 image, $5 container looked into, $6 the
/// debug container's name, $7 what it has more, as JSON (empty: nothing). Everything variable comes as an argument, never in the
/// script. A container added to a pod can't be removed, and its shell would outlive
/// the terminal: it writes its pid, to be killed when the terminal ends, and has
/// 4 hours at most should that fail (Mac asleep, network). Kubernetes makes `$$` of
/// `$$$$` in a container's command. When kubectl fails the
/// terminal waits, or its reason would close with it.
const POD_SCRIPT: &str = r#"
k() { kubectl --context "$ctx" -n "$ns" "$@"; }
ctx=$1 ns=$2 pod=$3 image=$4 target=$5 name=$6 more=$7 file=
[ -n "$more" ] && file=$(mktemp) && printf '%s' "$more" >"$file"
bye() {
  trap '' HUP TERM INT
  trap - EXIT
  [ -n "$file" ] && rm -f "$file"
  k exec "$pod" -c "$name" --request-timeout=10s -- sh -c 'kill -9 "$(cat /tmp/kommand-debug)"' >/dev/null 2>&1
  exit
}
trap bye EXIT
trap 'exit 129' HUP
trap 'exit 143' TERM
k debug -it "$pod" --image="$image" --target="$target" --container="$name" --profile=general ${file:+--custom="$file"} -- sh -c 'echo $$$$ >/tmp/kommand-debug; (sleep 14400; kill -9 $$$$) </dev/null >/dev/null 2>&1 & exec sh' ||
  { printf '\n[failed · Enter to close]\n'; read _; }
"#;

/// $1 context, $2 namespace, $3 node, $4 image, $5 the pod (`node_pod`). `kubectl debug` leaves its
/// pod behind and gives it no limit: this one is made first, entered, then deleted however the terminal ends.
/// Should that fail too (Mac asleep, network), it stops by itself after 4 hours and
/// Kommand shows it under the nodes.
const NODE_SCRIPT: &str = r#"
k() { kubectl --context "$ctx" -n "$ns" "$@"; }
ctx=$1 ns=$2 node=$3 image=$4 spec=$5 pod=
bye() {
  trap '' HUP TERM INT
  trap - EXIT
  [ -n "$pod" ] || exit
  k delete pod "$pod" --wait=false --grace-period=1 --request-timeout=10s >/dev/null 2>&1 || {
    printf '\n[the pod %s/%s was left behind: delete it in Resources · Enter to close]\n' "$ns" "$pod"
    read _
  }
  exit
}
fail() { printf '\n%s\n[failed · Enter to close]\n' "$1"; read _; exit 1; }
trap bye EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
printf 'Opening a shell on the node %s…\n' "$node"
out=$(trap '' HUP INT TERM; printf '%s' "$spec" | k create -o name -f - 2>&1)
made=$?
pod=$(printf '%s\n' "$out" | grep -o 'node-debugger-[a-z0-9.-]*[a-z0-9]' | head -n 1)
[ "$made" = 0 ] && [ -n "$pod" ] || { pod=; fail "$out"; }
k wait --for=condition=Ready "pod/$pod" --timeout=90s >/dev/null || fail "The debug pod $ns/$pod does not start (image $image?)."
k exec -it "$pod" -- sh -c 'if chroot /host sh -c true 2>/dev/null; then exec chroot /host sh -c "command -v bash >/dev/null && exec bash || exec sh"; fi; echo "Node disk: /host"; exec sh'
"#;

/// The pod that opens a node: its processes, network and disk, as `kubectl debug --profile=sysadmin` has them, with
/// the limits and the pull secrets the user set.
pub fn node_pod(node: &str, image: &str, d: &DebugSettings) -> Value {
    let short: String = node.chars().take(40).collect();
    let mut limits = serde_json::Map::new();
    for (k, v) in [("cpu", &d.cpu), ("memory", &d.memory)] {
        limits.extend(v.as_ref().map(|v| (k.to_string(), json!(v))));
    }
    json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"generateName": format!("node-debugger-{}-", short.trim_end_matches(['-', '.'])), "labels": {"app.kubernetes.io/managed-by": "kommand"}},
        "spec": {
            "nodeName": node, "hostPID": true, "hostNetwork": true, "hostIPC": true, "restartPolicy": "Never",
            "tolerations": [{"operator": "Exists"}],
            "imagePullSecrets": d.pull_secrets.iter().map(|n| json!({"name": n})).collect::<Vec<_>>(),
            "containers": [{
                "name": "debugger", "image": image, "command": ["sleep", "14400"], "stdin": true, "tty": true,
                "securityContext": {"privileged": true}, "resources": {"limits": limits},
                "volumeMounts": [{"name": "host-root", "mountPath": "/host"}],
            }],
            "volumes": [{"name": "host-root", "hostPath": {"path": "/"}}],
        },
    })
}

/// The volumes `container` sees, for the debug container to see them at the same place; a part of a volume
/// (subPath) can't be given to one.
pub fn same_volumes(pod: &Pod, container: &str) -> Option<Value> {
    let all = &pod.spec.as_ref()?.containers;
    let mounts = all
        .iter()
        .find(|c| c.name == container)?
        .volume_mounts
        .as_ref()?;
    let whole = mounts
        .iter()
        .filter(|m| m.sub_path.is_none() && m.sub_path_expr.is_none());
    let l: Vec<_> = whole.collect();
    (!l.is_empty()).then(|| json!({ "volumeMounts": l }))
}

pub fn node_argv(ctx: &str, ns: &str, node: &str, image: &str, pod: &str) -> Vec<String> {
    ["sh", "-c", NODE_SCRIPT, "sh", ctx, ns, node, image, pod]
        .map(String::from)
        .into()
}

pub fn pod_argv(
    ctx: &str,
    ns: &str,
    pod: &str,
    image: &str,
    container: &str,
    name: &str,
    more: &str,
) -> Vec<String> {
    #[rustfmt::skip]
    let argv = ["sh", "-c", POD_SCRIPT, "sh", ctx, ns, pod, image, container, name, more];
    argv.map(String::from).into()
}

/// The command for a debug shell, run by a terminal of the app.
pub async fn debug(
    State(state): State<AppState>,
    Json(b): Json<DebugBody>,
) -> Result<Json<Value>, Response> {
    let t = b.t;
    let client = gate(&state, &t.ctx, &t.name, ActionKind::Terminal, &t.confirm).await?;
    valid_label("Namespace", &b.ns)?;
    let image = match b.image.trim() {
        "" => DEBUG_IMAGE,
        i if valid_image(i) => i,
        i => return Err(bad_request(format!("Invalid image: {i:?}")).into_response()),
    };
    let config = state.config();
    if b.kind == "node" {
        return Ok(Json(json!({
            "argv": node_argv(&t.ctx, &b.ns, &t.name, image, &node_pod(&t.name, image, &config.debug).to_string()),
            "title": format!("Node · {} · {}", t.name, t.ctx),
        })));
    }
    if b.kind != "pod" {
        return Err(bad_request(format!("Can't debug on {:?}", b.kind)).into_response());
    }
    let mut more = String::new();
    let container = if b.container.is_empty() || config.debug.volumes {
        let pod = timed(Api::<Pod>::namespaced(client, &b.ns).get(&t.name))
            .await?
            .map_err(|e| match e {
                kube::Error::Api(st) if st.code == 404 => {
                    not_found(format!("Not found: Pod {}/{}", b.ns, t.name))
                }
                e => api_failure(e, "read", &info("Pod", "pods", true), &b.ns),
            })?;
        let chosen = Some(b.container).filter(|c| !c.is_empty());
        let chosen = chosen
            .or_else(|| main_container(&pod))
            .ok_or_else(|| bad_request("Pod without a container".into()).into_response())?;
        if config.debug.volumes {
            more = same_volumes(&pod, &chosen).map_or(String::new(), |v| v.to_string());
        }
        chosen
    } else {
        b.container
    };
    valid_label("Container", &container)?;
    let since = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    let name = format!("kommand-{:x}", since.as_millis());
    Ok(Json(json!({
        "argv": pod_argv(&t.ctx, &b.ns, &t.name, image, &container, &name, &more),
        "title": format!("Debug · {}/{} · {}", b.ns, t.name, t.ctx),
    })))
}

/// kubectl's choice: the annotated default container, else the first.
pub(crate) fn main_container(p: &Pod) -> Option<String> {
    let marked = p
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get("kubectl.kubernetes.io/default-container"));
    marked
        .cloned()
        .or_else(|| Some(p.spec.as_ref()?.containers.first()?.name.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taint(s: &str) -> Taint {
        match parse_taint(s).unwrap() {
            TaintChange::Add(t) => t,
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn taints_in_kubectl_syntax() {
        assert_eq!(
            taint_text(&taint("gpu=yes:NoSchedule")),
            "gpu=yes:NoSchedule"
        );
        assert_eq!(
            taint_text(&taint(" a.io/x:PreferNoSchedule ")),
            "a.io/x:PreferNoSchedule"
        );
        for bad in [
            "",
            "-",
            "gpu",
            "gpu=yes",
            ":NoSchedule",
            "gpu:Nope",
            "a b:NoSchedule",
            "=v:NoSchedule",
            "gpu:Nope-",
        ] {
            assert!(parse_taint(bad).is_err(), "{bad:?}");
        }
        let now = vec![
            taint("gpu=yes:NoSchedule"),
            taint("gpu:PreferNoSchedule"),
            taint("b:NoSchedule"),
        ];
        let after = |s: &str| {
            changed(now.clone(), &parse_taint(s).unwrap())
                .map(|l| l.iter().map(taint_text).collect::<Vec<_>>())
        };
        assert_eq!(
            after("gpu=no:NoSchedule").unwrap(),
            ["gpu:PreferNoSchedule", "b:NoSchedule", "gpu=no:NoSchedule"]
        );
        assert_eq!(
            after("gpu:NoSchedule-").unwrap(),
            ["gpu:PreferNoSchedule", "b:NoSchedule"]
        );
        assert_eq!(after("gpu-").unwrap(), ["b:NoSchedule"]);
        assert_eq!(after("c-"), None);
        assert_eq!(after("b:NoExecute-"), None);
    }

    fn pod(name: &str, extra: Value) -> Pod {
        let mut v = json!({"metadata": {"name": name, "namespace": "shop", "uid": name, "labels": {"app": "web"}},
            "spec": {"containers": [{"name": "c"}]}, "status": {"phase": "Running"}});
        for (k, x) in extra.as_object().unwrap() {
            v[k].as_object_mut()
                .unwrap()
                .extend(x.as_object().unwrap().clone());
        }
        serde_json::from_value(v).unwrap()
    }
    fn owned(kind: &str) -> Value {
        json!({"ownerReferences": [{"apiVersion": "apps/v1", "kind": kind, "name": "o", "uid": "u", "controller": true}]})
    }
    fn budget(name: &str, allowed: i32) -> PodDisruptionBudget {
        serde_json::from_value(json!({"metadata": {"name": name, "namespace": "shop"},
            "spec": {"selector": {"matchExpressions": [{"key": "app", "operator": "In", "values": ["web"]}]}},
            "status": {"disruptionsAllowed": allowed, "currentHealthy": 1, "desiredHealthy": 1, "expectedPods": 1}}))
        .unwrap()
    }

    #[test]
    fn the_plan_says_who_leaves_what_is_lost_and_who_stays() {
        let pods = [
            pod(
                "managed",
                json!({"metadata": owned("ReplicaSet"), "spec": {"volumes": [{"name": "tmp", "emptyDir": {}}, {"name": "c", "configMap": {"name": "x"}}]}}),
            ),
            pod("alone", json!({})),
            pod(
                "finished",
                json!({"status": {"phase": "Succeeded"}, "spec": {"volumes": [{"name": "tmp", "emptyDir": {}}]}}),
            ),
            pod("ds", json!({"metadata": owned("DaemonSet")})),
            pod(
                "static",
                json!({"metadata": {"annotations": {"kubernetes.io/config.mirror": "x"}}}),
            ),
        ];
        let p = sort_pods(&pods, &[budget("web", 0)]);
        let by = |n: &str| p.leaving.iter().find(|l| l.name == n).unwrap();
        assert_eq!(p.leaving.len(), 3);
        assert_eq!(by("managed").empty_dirs, ["tmp"]);
        assert_eq!(by("managed").owner.as_deref(), Some("ReplicaSet/o"));
        assert!(!by("managed").unmanaged && by("managed").blocked);
        assert!(by("alone").unmanaged);
        let done = by("finished");
        assert!(
            done.finished && !done.unmanaged && !done.blocked && done.empty_dirs.is_empty(),
            "nothing left to lose"
        );
        assert_eq!(
            p.staying
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["ds", "static"]
        );
    }

    #[test]
    fn budgets_in_plain_words() {
        let one = |b: &[PodDisruptionBudget]| {
            let p = sort_pods(&[pod("a", json!({"metadata": owned("ReplicaSet")}))], b);
            (p.leaving[0].budget.clone(), p.leaving[0].blocked)
        };
        assert_eq!(one(&[]), (None, false));
        assert_eq!(
            one(&[budget("b", 1)]),
            (Some("b: one pod at a time".into()), false)
        );
        assert!(
            one(&[budget("b", 1), budget("c", 1)]).1,
            "two budgets: always refused"
        );
        let mut other = budget("b", 0);
        other.metadata.namespace = Some("blog".into());
        assert_eq!(one(&[other]), (None, false));
        let st: kube::core::Status = serde_json::from_value(json!({"status": "Failure", "code": 429, "reason": "TooManyRequests",
            "message": "Cannot evict pod as it would violate the pod's disruption budget.",
            "details": {"causes": [{"reason": "DisruptionBudget", "message": "The disruption budget web needs 2 healthy pods and has 2 currently"}]}})).unwrap();
        assert_eq!(
            refusal(&st),
            "the PodDisruptionBudget web forbids it: 2 healthy pods are needed, there are 2"
        );
    }

    #[test]
    fn a_429_without_a_budget_is_the_api_server_slowing_down() {
        let st: kube::core::Status = serde_json::from_value(
            json!({"status": "Failure", "code": 429, "reason": "TooManyRequests", "message": "too many requests"}),
        )
        .unwrap();
        assert!(!by_budget(&st));
        assert!(refusal(&st).contains("overloaded"), "{}", refusal(&st));
    }

    #[test]
    fn a_drain_needs_every_pod_and_every_loss_of_its_plan() {
        let pods = [
            pod(
                "web",
                json!({"metadata": owned("ReplicaSet"), "spec": {"volumes": [{"name": "tmp", "emptyDir": {}}]}}),
            ),
            pod("db", json!({"metadata": owned("StatefulSet")})),
            pod("plain", json!({"metadata": owned("ReplicaSet")})),
        ];
        let mut plan = sort_pods(&pods, &[]);
        plan.leaving
            .iter_mut()
            .find(|p| p.name == "db")
            .unwrap()
            .stuck = Some("volume d unreachable from the other open nodes".into());
        let accept = |l: &[(&str, &[&str])]| -> Vec<String> {
            let m = l
                .iter()
                .map(|(u, s)| (u.to_string(), s.iter().map(|x| x.to_string()).collect()))
                .collect();
            unaccepted(&plan, &m)
        };
        let all: [(&str, &[&str]); 4] = [
            ("web", &["local_data"]),
            ("db", &["stuck"]),
            ("plain", &[]),
            ("left-since", &["unmanaged"]),
        ];
        assert_eq!(accept(&all), Vec::<String>::new());
        assert_eq!(
            accept(&[]),
            [
                "shop/db (won't restart elsewhere, volume d unreachable from the other open nodes)",
                "shop/plain (to evict)",
                "shop/web (local data lost)"
            ]
        );
        assert_eq!(
            accept(&[("web", &[]), ("db", &["stuck"]), ("plain", &[])]).len(),
            1,
            "a new loss"
        );
    }

    #[test]
    fn debug_commands_pass_every_name_as_an_argument() {
        for ok in ["busybox:1.36", "ghcr.io/a/b@sha256:0a", "localhost:5000/x"] {
            assert!(valid_image(ok), "{ok}");
        }
        for bad in ["", "-x", "a b", "a;b", "$(x)", "a'b"] {
            assert!(!valid_image(bad), "{bad}");
        }
        let odd = "ctx; rm -rf $HOME";
        let n = node_argv(odd, "default", "n1", "busybox", "{}");
        assert_eq!(&n[3..], ["sh", odd, "default", "n1", "busybox", "{}"]);
        assert!(!n[2].contains(odd));
        let p = pod_argv(odd, "shop", "web-1", "busybox", "app", "kommand-1", "");
        assert_eq!(
            &p[3..],
            [
                "sh",
                odd,
                "shop",
                "web-1",
                "busybox",
                "app",
                "kommand-1",
                ""
            ]
        );
        assert!(!p[2].contains(odd));
    }

    #[test]
    fn a_debug_pod_has_the_limits_the_secrets_and_the_volumes_asked_for() {
        let d = DebugSettings {
            memory: Some("64Mi".into()),
            pull_secrets: vec!["reg".into()],
            ..Default::default()
        };
        let p = node_pod("n1.lan", "busybox", &d);
        assert_eq!(
            p["spec"]["containers"][0]["resources"],
            json!({"limits": {"memory": "64Mi"}})
        );
        assert_eq!(p["spec"]["imagePullSecrets"], json!([{"name": "reg"}]));
        assert_eq!(p["metadata"]["generateName"], "node-debugger-n1.lan-");
        let pod: Pod = serde_json::from_value(json!({"spec": {"containers": [{"name": "app", "volumeMounts": [
            {"name": "data", "mountPath": "/data"}, {"name": "conf", "mountPath": "/c", "subPath": "x"}]}]}})).unwrap();
        assert_eq!(
            same_volumes(&pod, "app").unwrap()["volumeMounts"][0]["mountPath"],
            "/data"
        );
        assert_eq!(
            same_volumes(&pod, "app").unwrap()["volumeMounts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(same_volumes(&pod, "other").is_none());
    }
}
