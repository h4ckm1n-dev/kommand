//! What a plugin reads: its sources, as rows.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::{http::StatusCode, response::Response};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, ListParams, LogParams};
use kube::core::DynamicObject;
use serde_json::{json, Value};

use super::{either, kind, Plugin, Source, Test};
use crate::custom::{pick, steps, Step};
use crate::discovery::ResourceInfo;
use crate::objects::{list_kept, API_TIMEOUT};
use crate::server::{failure, AppState};

/// Lines read of each pod's log, since when, and how long it may take: Falco writes 2.5 KB per event.
const LOG_LINES: i64 = 1000;
const LOG_TIMEOUT: Duration = Duration::from_secs(45);
const LOG_SINCE_S: i64 = 86_400;
const LOG_PODS: u32 = 50;
const LOG_BYTES: i64 = 4 << 20;
/// Objects asked for at once: a report can weigh 200 KB.
const PAGE: u32 = 100;

pub(super) fn down(e: anyhow::Error) -> Response {
    failure(StatusCode::BAD_GATEWAY, &e)
}

/// A row: an object, or an element of one of its lists with the object behind it.
#[derive(Debug, Clone)]
pub struct Row {
    pub at: Value,
    pub parent: Option<Arc<Value>>,
    /// The kind's id for the UI.
    pub res: Option<Arc<str>>,
}

impl Row {
    pub fn object(&self) -> &Value {
        self.parent.as_deref().unwrap_or(&self.at)
    }

    /// The values at `path`; `^.` starts from the object an element is in.
    pub fn get(&self, path: &str) -> Vec<&Value> {
        let one = |path: &str| {
            let (from, path) = match path.strip_prefix('^') {
                Some(p) => (self.object(), p),
                None => (&self.at, path),
            };
            // valid since the file was read
            let mut l = pick(from, &steps(path).unwrap_or_default());
            l.retain(|v| !nothing(v));
            l
        };
        either(path)
            .map(one)
            .find(|l| !l.is_empty())
            .unwrap_or_default()
    }

    pub fn text(&self, path: &str) -> String {
        let mut l: Vec<String> = Vec::new();
        for s in self.get(path).into_iter().map(say) {
            if !l.contains(&s) {
                l.push(s);
            }
        }
        l.join(", ")
    }

    pub fn number(&self, path: &str) -> f64 {
        self.get(path).into_iter().filter_map(Value::as_f64).sum()
    }

    pub fn passes(&self, t: &Test) -> bool {
        self.passes_one(t) && t.and.as_ref().is_none_or(|t| self.passes(t))
    }

    fn passes_one(&self, t: &Test) -> bool {
        match t.there {
            Some(want) => self.get(&t.path).is_empty() != want,
            None if !t.not.is_empty() => !self
                .get(&t.path)
                .into_iter()
                .any(|v| t.not.contains(&say(v))),
            None => self
                .get(&t.path)
                .into_iter()
                .any(|v| t.is.contains(&say(v))),
        }
    }
}

/// Empty, or switched off: `automated: {enabled: false}` is the same as no `automated`.
fn nothing(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(l) => l.is_empty(),
        Value::Object(o) => o.get("enabled") == Some(&Value::Bool(false)),
        _ => false,
    }
}

pub fn say(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// The parts of `v` these paths read, and its identity: a report can weigh 200 KB for four figures.
pub fn keep(v: &Value, paths: &[Vec<Step>]) -> Value {
    let mut out = json!({"apiVersion": v["apiVersion"], "kind": v["kind"]});
    for k in [
        "name",
        "namespace",
        "uid",
        "creationTimestamp",
        "ownerReferences",
    ] {
        if let Some(x) = v["metadata"].get(k) {
            out["metadata"][k] = x.clone();
        }
    }
    for path in paths {
        // down to the first list: from there on, whole
        let keys: Vec<&String> = path
            .iter()
            .map_while(|s| match s {
                Step::Key(k) => Some(k),
                _ => None,
            })
            .collect();
        let mut from = Some(v);
        for k in &keys {
            from = from.and_then(|f| f.get(*k));
        }
        let Some(found) = from else { continue };
        let mut to = &mut out;
        for k in &keys {
            if !to.is_object() {
                *to = json!({});
            }
            to = &mut to[k.as_str()];
        }
        *to = found.clone();
    }
    out
}

/// Every path a source's rows are read by, outside the detail of one.
fn paths(p: &Plugin, source: &str, s: &Source) -> Vec<Vec<Step>> {
    let mut l: Vec<&str> = Vec::new();
    for c in p.cards.iter().filter(|c| c.from == source) {
        l.extend(c.by.as_deref());
        l.extend(c.fresh.as_deref());
        l.extend(c.parts.iter().filter_map(|x| x.sum.as_deref()));
        l.extend(
            c.parts
                .iter()
                .filter_map(|x| x.when.as_ref())
                .flat_map(Test::paths),
        );
    }
    for t in p.tables.iter().filter(|t| t.from == source) {
        l.extend(t.group.as_deref());
        l.extend(t.only.iter().flat_map(Test::paths));
        l.extend(t.columns.iter().map(|c| c.path.as_str()));
        if t.group.is_some() {
            // a group's detail is made of its rows, which are not read again
            l.extend(
                t.sections
                    .iter()
                    .flat_map(|s| &s.columns)
                    .map(|c| c.path.as_str()),
            );
            l.extend(
                t.sections
                    .iter()
                    .filter_map(|s| s.only.as_ref())
                    .flat_map(Test::paths),
            );
            let objects = t.sections.iter().filter_map(|s| s.object.as_ref());
            l.extend(
                objects
                    .flat_map(|o| [&o.kind, &o.group, &o.namespace, &o.name])
                    .map(String::as_str),
            );
        }
    }
    let of_object = l
        .iter()
        .flat_map(|x| either(x))
        .filter_map(|x| match &s.each {
            Some(_) => x.strip_prefix('^'),
            None => Some(x),
        });
    of_object
        .chain(s.each.as_deref())
        .filter_map(steps)
        .collect()
}

pub(super) async fn pods(
    state: &AppState,
    ctx: &str,
    ns: &str,
    selector: &str,
    limit: u32,
) -> anyhow::Result<Vec<Pod>> {
    let client = state.kube.client(ctx).await?;
    let api: Api<Pod> = if ns.is_empty() {
        Api::all(client)
    } else {
        Api::namespaced(client, ns)
    };
    let lp = ListParams::default().labels(selector).limit(limit);
    Ok(tokio::time::timeout(API_TIMEOUT, api.list(&lp))
        .await??
        .items)
}

/// Whether there is an object of this kind.
pub(super) async fn any(state: &AppState, ctx: &str, res: &ResourceInfo) -> bool {
    let Ok(client) = state.kube.client(ctx).await else {
        return false;
    };
    let api: Api<DynamicObject> = Api::all_with(client, &res.api_resource());
    let one = ListParams::default().limit(1);
    let l = tokio::time::timeout(API_TIMEOUT, api.list_metadata(&one)).await;
    matches!(l, Ok(Ok(l)) if !l.items.is_empty())
}

/// A log line as an object: JSON as it is, else Falco's own text ("10:00:00.1: Warning Shell (user=…)").
fn line(text: &str, pod: &Pod) -> Option<Value> {
    let mut v = match serde_json::from_str::<Value>(text) {
        Ok(v) if v.is_object() => v,
        _ => {
            let (time, rest) = text.split_once(": ")?;
            let (priority, output) = rest.split_once(' ')?;
            const PRIORITIES: [&str; 8] = [
                "Emergency",
                "Alert",
                "Critical",
                "Error",
                "Warning",
                "Notice",
                "Informational",
                "Debug",
            ];
            if !PRIORITIES.contains(&priority) {
                return None;
            }
            let rule = output.split([':', '(']).next().unwrap_or(output).trim();
            json!({"time": time, "priority": priority, "rule": rule, "output": output})
        }
    };
    v["pod"] = json!({"name": pod.metadata.name, "namespace": pod.metadata.namespace,
        "node": pod.spec.as_ref().and_then(|s| s.node_name.as_ref())});
    Some(v)
}

/// The rows of `p`'s sources, by name; what could not be read, in plain words; and the workloads that run,
/// when the plugin needs them.
pub(super) async fn sources(
    state: &AppState,
    ctx: &str,
    ns: &str,
    p: &Plugin,
) -> Result<(BTreeMap<String, Vec<Row>>, Vec<String>, Option<Running>), Response> {
    let kinds = state.kube.resources(ctx, false).await.map_err(down)?;
    let silent = state.kube.silent(ctx);
    let client = state.kube.client(ctx).await.map_err(down)?;
    let (mut out, mut notes) = (BTreeMap::new(), Vec::new());
    let needed = p.sources.values().any(|s| s.running) || p.cards.iter().any(|c| c.covers);
    let run = if needed {
        running(client.clone(), ns).await
    } else {
        None
    };
    for (name, s) in &p.sources {
        let mut rows = Vec::new();
        if let Some(sel) = &s.logs {
            let l = pods(state, ctx, "", sel, LOG_PODS).await.map_err(down)?;
            if l.len() == LOG_PODS as usize {
                notes.push(format!(
                    "Only the logs of the first {LOG_PODS} pods are read."
                ));
            }
            let read = |pod: Pod| {
                let api: Api<Pod> = Api::namespaced(
                    client.clone(),
                    pod.metadata.namespace.as_deref().unwrap_or(""),
                );
                let lp = LogParams {
                    container: s.container.clone(),
                    since_seconds: Some(LOG_SINCE_S),
                    tail_lines: Some(LOG_LINES),
                    limit_bytes: Some(LOG_BYTES),
                    ..Default::default()
                };
                async move {
                    let name = pod.metadata.name.clone().unwrap_or_default();
                    let r = tokio::time::timeout(LOG_TIMEOUT, api.logs(&name, &lp)).await;
                    (
                        pod,
                        r.map_err(anyhow::Error::from)
                            .and_then(|r| r.map_err(Into::into)),
                    )
                }
            };
            let all: Vec<_> = l.into_iter().map(read).collect();
            for (pod, r) in futures::future::join_all(all).await {
                let name = pod.metadata.name.as_deref().unwrap_or("?");
                match r {
                    Ok(text) => {
                        if text.len() >= LOG_BYTES as usize {
                            notes.push(format!(
                                "{name}: its log is too large, the latest events are missing here."
                            ));
                        } else if text.lines().count() >= LOG_LINES as usize {
                            notes.push(format!("{name}: only its last {LOG_LINES} events are read, which is less than a day."));
                        }
                        rows.extend(text.lines().filter_map(|x| line(x, &pod)).map(|at| Row {
                            at,
                            parent: None,
                            res: None,
                        }));
                    }
                    Err(e) => {
                        tracing::debug!(pod = name, error = %e, "plugin: log not read");
                        notes.push(format!(
                            "The log of {name} could not be read: its events are missing here."
                        ));
                    }
                }
            }
        }
        let wanted = paths(p, name, s);
        for k in &s.kinds {
            let Some(res) = kind(&kinds, k) else {
                let group = super::group_of(k);
                if silent.iter().any(|g| g == group) {
                    notes.push(format!("{group} did not answer: this page is incomplete."));
                }
                continue;
            };
            // what is left is still true: the page shows it, and says what is missing
            // in a namespace too, what is for the whole cluster counts: it applies there
            let at = if res.namespaced { ns } else { "" };
            let ar = res.api_resource();
            let l = list_kept(client.clone(), &ar, at, false, PAGE, |o| keep(&o, &wanted));
            let l = l.await;
            let l = match l {
                Ok(l) => l,
                Err(r) => {
                    let refused = r.status() == StatusCode::FORBIDDEN;
                    notes.push(format!(
                        "{} could not be read{}: this page is incomplete.",
                        res.kind,
                        if refused { ", access denied" } else { "" }
                    ));
                    continue;
                }
            };
            let id: Arc<str> = res.id.as_str().into();
            rows.extend(l.into_iter().map(|mut at| {
                // a list's items don't say what they are
                at["kind"] = json!(res.kind);
                Row {
                    at,
                    parent: None,
                    res: Some(id.clone()),
                }
            }));
        }
        if s.running {
            match &run {
                Some(run) => rows.retain(|r| run.still_there(r.object())),
                None => notes.push(
                    "The pods could not be read: reports of old versions may be counted.".into(),
                ),
            }
        }
        if let Some(each) = &s.each {
            rows = rows.into_iter().flat_map(|r| elements(r, each)).collect();
        }
        out.insert(name.clone(), rows);
    }
    notes.dedup();
    Ok((out, notes, run))
}

pub fn elements(r: Row, each: &str) -> Vec<Row> {
    let items: Vec<Value> = r.get(each).into_iter().cloned().collect();
    let parent = Arc::new(r.at);
    let row = |at| Row {
        at,
        parent: Some(parent.clone()),
        res: r.res.clone(),
    };
    items.into_iter().map(row).collect()
}

/// (kind, namespace, name) of what controls the pods there are, and whether one of them is running.
pub(super) struct Running(BTreeMap<(String, String, String), bool>);

impl Running {
    pub fn new(pods: &[Pod]) -> Running {
        let mut l = BTreeMap::new();
        for p in pods {
            let ns = p.metadata.namespace.clone().unwrap_or_default();
            let live = p.status.as_ref().and_then(|s| s.phase.as_deref()) == Some("Running");
            for o in p
                .metadata
                .owner_references
                .iter()
                .flatten()
                .filter(|o| o.controller == Some(true))
            {
                *l.entry((o.kind.clone(), ns.clone(), o.name.clone()))
                    .or_default() |= live;
            }
        }
        Running(l)
    }

    fn owners(o: &Value) -> impl Iterator<Item = (String, String, String)> + '_ {
        let ns = say(&o["metadata"]["namespace"]);
        let l = o["metadata"]["ownerReferences"]
            .as_array()
            .into_iter()
            .flatten();
        l.map(move |r| (say(&r["kind"]), ns.clone(), say(&r["name"])))
    }

    /// False for what belongs to an old revision or a finished Job.
    pub fn still_there(&self, o: &Value) -> bool {
        Self::owners(o)
            .all(|k| !matches!(k.0.as_str(), "ReplicaSet" | "Job") || self.0.contains_key(&k))
    }

    /// [workloads one of these objects is about, all of them], Jobs aside: they come and go.
    pub fn covered<'a>(&self, objects: impl Iterator<Item = &'a Value>) -> [usize; 2] {
        let all: HashSet<_> = self
            .0
            .iter()
            .filter(|(k, live)| **live && k.0 != "Job")
            .map(|(k, _)| k.clone())
            .collect();
        let known: HashSet<_> = objects
            .flat_map(Self::owners)
            .filter(|k| all.contains(k))
            .collect();
        [known.len(), all.len()]
    }
}

/// `None`: the pods can't be read.
async fn running(client: kube::Client, ns: &str) -> Option<Running> {
    // ponytail: listed once per reading of the page; from the triage session's own pods if it weighs
    let ar = kube::discovery::ApiResource::erase::<Pod>(&());
    let small = |o: Value| {
        let m = &o["metadata"];
        json!({"metadata": {"namespace": m["namespace"], "ownerReferences": m["ownerReferences"]}, "status": {"phase": o["status"]["phase"]}})
    };
    let l = list_kept(client, &ar, ns, false, 500, small).await.ok()?;
    let pods: Vec<Pod> = l
        .into_iter()
        .filter_map(|p| serde_json::from_value(p).ok())
        .collect();
    Some(Running::new(&pods))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_takes_what_is_read_and_nothing_else() {
        let o = json!({"kind": "R", "apiVersion": "a/v1", "metadata": {"name": "n", "labels": {"a": "b", "c": "d"}, "annotations": {"big": "x"}},
            "report": {"summary": {"critical": 2}, "list": [{"id": 1}, {"id": 2}], "huge": [1, 2]}});
        let paths: Vec<_> = [
            ".report.summary.critical",
            ".report.list[*].id",
            ".metadata.labels['a']",
            ".gone.x",
        ]
        .iter()
        .filter_map(|p| steps(p))
        .collect();
        assert_eq!(
            keep(&o, &paths),
            json!({"kind": "R", "apiVersion": "a/v1", "metadata": {"name": "n", "labels": {"a": "b"}},
                "report": {"summary": {"critical": 2}, "list": [{"id": 1}, {"id": 2}]}})
        );
    }

    #[test]
    fn a_line_is_json_or_falco_s_text() {
        let pod = Pod::default();
        assert_eq!(
            line(r#"{"rule": "Shell", "priority": "Notice"}"#, &pod).unwrap()["rule"],
            "Shell"
        );
        let v = line(
            "10:00:00.123: Warning Sensitive file opened (user=root file=/etc/shadow)",
            &pod,
        )
        .unwrap();
        assert_eq!(
            (v["rule"].as_str(), v["priority"].as_str()),
            (Some("Sensitive file opened"), Some("Warning"))
        );
        assert!(line(
            "Falco initialized with configuration file: /etc/falco",
            &pod
        )
        .is_none());
    }

    #[test]
    fn only_what_runs_counts() {
        let pod = |kind: &str, name: &str, phase: &str| -> Pod {
            serde_json::from_value(json!({"metadata": {"namespace": "shop", "ownerReferences": [{"apiVersion": "a", "uid": "u", "kind": kind, "name": name, "controller": true}]}, "status": {"phase": phase}})).unwrap()
        };
        let run = Running::new(&[
            pod("ReplicaSet", "web-2", "Running"),
            pod("StatefulSet", "db", "Running"),
            pod("Job", "j", "Succeeded"),
        ]);
        let report = |kind: &str, name: &str| json!({"metadata": {"namespace": "shop", "ownerReferences": [{"kind": kind, "name": name}]}});
        let (new, old, job, role) = (
            report("ReplicaSet", "web-2"),
            report("ReplicaSet", "web-1"),
            report("Job", "j"),
            report("Role", "r"),
        );
        assert_eq!(
            [&new, &old, &job, &role].map(|o| run.still_there(o)),
            [true, false, true, true]
        );
        assert_eq!(run.covered([&new, &old, &job].into_iter()), [1, 2]);
    }
}
