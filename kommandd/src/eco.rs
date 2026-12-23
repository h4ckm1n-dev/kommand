//! The operators a cluster may have: Argo CD (refresh, what is out of sync and why), cert-manager
//! (renew), Kyverno (policy reports); sealed-secrets is in `seal.rs`. One that is not installed is a normal
//! answer, never a failure.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use kube::api::{Api, DynamicObject, PostParams};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    discovery::{find_kind, ResourceInfo},
    helm::hunks,
    objects::{
        api_failure, api_for, list_all, not_found, plain, valid_label, valid_subdomain, API_TIMEOUT,
    },
    ops::{patch, prepare, timeout_failure, Target},
    policy::ActionKind,
    server::{bad_request, failure, known_ctx, AppState},
    triage::rules::{builtin_res, r, str_at, Ref},
};

fn down(e: anyhow::Error) -> Response {
    failure(StatusCode::BAD_GATEWAY, &e)
}

/// The object must be of this operator's kind: these actions mean nothing on another.
fn only(res: &ResourceInfo, group: &str, kind: &str) -> Result<(), Response> {
    if res.group == group && res.kind == kind {
        return Ok(());
    }
    Err(bad_request(format!("Only on a {kind} object ({group})")).into_response())
}

async fn get(
    api: &Api<DynamicObject>,
    res: &ResourceInfo,
    ns: &str,
    name: &str,
) -> Result<DynamicObject, Response> {
    tokio::time::timeout(API_TIMEOUT, api.get(name))
        .await
        .map_err(|_| timeout_failure())?
        .map_err(|e| match e {
            kube::Error::Api(st) if st.code == 404 => {
                not_found(format!("Not found: {} {ns}/{name}", res.kind))
            }
            e => api_failure(e, "read", res, ns),
        })
}

// ---- Argo CD -----------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct RefreshBody {
    #[serde(flatten)]
    t: Target,
    /// Also forget the manifests Argo CD keeps in cache.
    #[serde(default)]
    hard: bool,
}

/// Asks Argo CD to compare again with git now. It changes nothing by itself, but an app that syncs
/// by itself may then deploy.
pub async fn argo_refresh(
    State(state): State<AppState>,
    Json(b): Json<RefreshBody>,
) -> Result<Json<Value>, Response> {
    let (res, api) = prepare(&state, &b.t, ActionKind::Write, &[], "Refresh").await?;
    only(&res, "argoproj.io", "Application")?;
    let how = if b.hard { "hard" } else { "normal" };
    let body = json!({"metadata": {"annotations": {"argocd.argoproj.io/refresh": how}}});
    patch(&api, &res, &b.t, body, "change").await?;
    Ok(Json(json!({
        "message": format!("Argo CD is reading the repository again for {} on {}", b.t.name, b.t.ctx)
    })))
}

#[derive(Deserialize)]
pub struct AppQuery {
    pub(crate) ctx: String,
    pub(crate) ns: String,
    pub(crate) name: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct OutOfSync {
    #[serde(flatten)]
    obj: Ref,
    #[serde(skip)]
    group: String,
    /// What is different, in plain words.
    why: String,
}

/// Objects that differ from git, as Argo CD says.
pub fn out_of_sync(app: &Value) -> Vec<OutOfSync> {
    let list = app.pointer("/status/resources").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter(|o| o["status"] == "OutOfSync")
        .map(|o| {
            let kind = str_at(o, "/kind").unwrap_or("?");
            let why = if o["requiresPruning"] == true {
                "is no longer in the repository: a sync with prune will delete it"
            } else if str_at(o, "/health/status") == Some("Missing") {
                "is in the repository, but not in the cluster"
            } else {
                "differs from the repository"
            };
            OutOfSync {
                obj: r(
                    kind,
                    builtin_res(kind),
                    str_at(o, "/namespace"),
                    str_at(o, "/name").unwrap_or("?"),
                ),
                group: str_at(o, "/group").unwrap_or("").into(),
                why: why.into(),
            }
        })
        .collect()
}

/// `1000m` and `1`, `1024Mi` and `1Gi`: the API server rewrites quantities.
fn quantity(v: &Value) -> Option<f64> {
    let s = match v {
        Value::Number(n) => return n.as_f64(),
        Value::String(s) => s,
        _ => return None,
    };
    let at = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let unit = match &s[at..] {
        "" => 1.0,
        "m" => 1e-3,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "Ki" => 1024f64,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        _ => return None,
    };
    Some(s[..at].parse::<f64>().ok()? * unit)
}

/// The fields that hold quantities. Anywhere else "1.10" and "1.1" are two texts.
fn holds_quantities(key: &str, v: &Value) -> bool {
    key == "sizeLimit" || (v.is_object() && ["resources", "capacity", "hard"].contains(&key))
}

/// The part of `live` that `wanted` speaks about: what the server and controllers add is no drift.
/// `amounts`: under a field that holds quantities.
fn project(wanted: &Value, live: &Value, amounts: bool) -> Value {
    match (wanted, live) {
        (Value::Object(w), Value::Object(l)) => w
            .iter()
            .filter_map(|(k, w)| {
                let amounts = amounts || holds_quantities(k, w);
                Some((k.clone(), project(w, l.get(k)?, amounts)))
            })
            .collect::<serde_json::Map<_, _>>()
            .into(),
        (Value::Array(w), Value::Array(l)) => {
            let named = !w.is_empty() && w.iter().chain(l).all(|x| x["name"].is_string());
            if named {
                // the wanted ones in their order, then those added by hand
                let known = w.iter().filter_map(|w| {
                    Some(project(
                        w,
                        l.iter().find(|l| l["name"] == w["name"])?,
                        amounts,
                    ))
                });
                let added = l
                    .iter()
                    .filter(|l| !w.iter().any(|w| w["name"] == l["name"]));
                known.chain(added.cloned()).collect()
            } else if w.len() == l.len() {
                w.iter()
                    .zip(l)
                    .map(|(w, l)| project(w, l, amounts))
                    .collect()
            } else {
                live.clone()
            }
        }
        _ if amounts && quantity(wanted).is_some() && quantity(wanted) == quantity(live) => {
            wanted.clone()
        }
        _ => live.clone(),
    }
}

const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";

/// Where the live object is not what was last applied, on the fields that were. Who changed it, and
/// what git asks now, it doesn't tell. `None` without a copy of what was applied (server-side apply).
pub fn drift(live: &Value) -> Option<String> {
    let copy = live
        .pointer("/metadata/annotations")?
        .get(LAST_APPLIED)?
        .as_str()?;
    let mut wanted: Value = serde_json::from_str(copy).ok()?;
    fn no_nulls(v: &mut Value) {
        if let Value::Object(m) = v {
            m.retain(|_, v| !v.is_null());
            m.values_mut().for_each(no_nulls);
        } else if let Value::Array(a) = v {
            a.iter_mut().for_each(no_nulls);
        }
    }
    no_nulls(&mut wanted);
    wanted.as_object_mut()?.remove("status");
    let now = project(&wanted, live, false);
    let yaml = |v: &Value| serde_yaml::to_string(v).unwrap_or_default();
    Some(hunks(&yaml(&wanted), &yaml(&now)))
}

/// Objects compared line by line, at most.
const MAX_COMPARED: usize = 20;

/// Why the last-applied copy says nothing about an object.
type NotCompared = &'static str;

/// What Argo CD says of the app, then of each object that differs. Empty only for an app it compared and
/// found in sync, with nothing to report.
pub fn argo_text(app: &Value, list: &[(OutOfSync, Result<String, NotCompared>)]) -> String {
    let sync = str_at(app, "/status/sync/status");
    let mut text = String::new();
    let conditions = app.pointer("/status/conditions").and_then(Value::as_array);
    let conditions: Vec<String> = conditions
        .into_iter()
        .flatten()
        .map(|c| {
            let at = |p| str_at(c, p).unwrap_or("?");
            format!("{}: {}\n", at("/type"), at("/message"))
        })
        .collect();
    if sync != Some("Synced") || !conditions.is_empty() {
        text.push_str(match sync {
            Some("Synced") => "=== In sync, but Argo CD reports:\n",
            Some("OutOfSync") => "=== Not in sync with the repository\n",
            _ => "=== State unknown: Argo CD could not compare with the repository\n",
        });
        text.push_str(&conditions.concat());
    }
    for (o, d) in list {
        let ns = o.obj.namespace.as_deref().map(|n| format!("{n}/"));
        let ns = ns.unwrap_or_default();
        text.push_str(&format!(
            "=== {} {ns}{} {}\n",
            o.obj.kind, o.obj.name, o.why
        ));
        text.push_str(&match d {
            Ok(d) if d.is_empty() => {
                "Identical to what was last applied, on the applied fields.\n".into()
            }
            Ok(d) => format!("Last applied (-), live in the cluster (+):\n{d}"),
            Err(why) => format!("Not compared: {why}.\n"),
        });
    }
    text
}

/// What Argo CD finds different and why, as far as the cluster knows. The lines git would bring are
/// Argo CD's to compute: its API is not asked.
pub async fn argo_diff(
    State(state): State<AppState>,
    Query(q): Query<AppQuery>,
) -> Result<Json<Value>, Response> {
    differences(&state, &q, |_, o| drift(o), |s| s.into()).await
}

/// `drift` compares an object of this kind, `said` gives Argo CD's own messages: a text that leaves the
/// app masks in both, before the comparison, as a diff parts a value from its name.
pub(crate) async fn differences(
    state: &AppState,
    q: &AppQuery,
    drift: impl Fn(&str, &Value) -> Option<String>,
    said: impl Fn(&str) -> String,
) -> Result<Json<Value>, Response> {
    let drift = &drift;
    known_ctx(state, &q.ctx)?;
    valid_label("Namespace", &q.ns)?;
    valid_subdomain("Application", &q.name)?;
    let client = state.kube.client(&q.ctx).await.map_err(down)?;
    let Some(res) = find_kind(&client, "argoproj.io", "Application")
        .await
        .map_err(down)?
    else {
        return Err(not_found("Argo CD is not installed on this cluster".into()));
    };
    let api = api_for(client.clone(), &res, &q.ns)?;
    let app = get(&api, &res, &q.ns, &q.name).await?;
    let mut app = serde_json::to_value(app).unwrap_or_default();
    let conditions = app.pointer_mut("/status/conditions");
    for c in conditions
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(m) = c["message"].as_str().map(&said) {
            c["message"] = m.into();
        }
    }
    let list = out_of_sync(&app);
    let dest = app
        .pointer("/spec/destination")
        .cloned()
        .unwrap_or_default();
    let here = dest["server"] == "https://kubernetes.default.svc" || dest["name"] == "in-cluster";
    let known = state.kube.resources(&q.ctx, false).await.map_err(down)?;
    let compared = futures::future::join_all(list.iter().enumerate().map(|(i, o)| {
        let kind = known
            .iter()
            .find(|k| k.group == o.group && k.kind == o.obj.kind);
        let client = client.clone();
        async move {
            let ns = o.obj.namespace.as_deref().unwrap_or("");
            if o.obj.kind == "Secret" {
                return Err("it is a Secret");
            }
            if !here {
                return Err("it is on another cluster");
            }
            if i >= MAX_COMPARED {
                return Err("too many objects, only the first 20 are compared");
            }
            let kind = kind.ok_or("this cluster does not know this kind")?;
            let api = api_for(client, kind, ns).map_err(|_| "missing namespace")?;
            let live = get(&api, kind, ns, &o.obj.name).await;
            let live = live.map_err(|_| "object missing or unreadable")?;
            let live = serde_json::to_value(live).map_err(|_| "unreadable object")?;
            drift(&o.obj.kind, &live).ok_or("the cluster has no copy of what was applied")
        }
    }))
    .await;
    let objects = json!(list);
    let list: Vec<_> = list.into_iter().zip(compared).collect();
    let text = argo_text(&app, &list);
    Ok(Json(json!({
        "text": text,
        "objects": objects,
        "sync": str_at(&app, "/status/sync/status"),
        "revision": str_at(&app, "/status/sync/revision"),
        "compared_at": str_at(&app, "/status/reconciledAt"),
    })))
}

// ---- cert-manager ------------------------------------------------------------------------------

/// The Certificate with the `Issuing` condition `cmctl renew` sets; `None` when it is being issued.
pub fn renewed(cert: &Value, now: &str) -> Option<Value> {
    let mut c = cert.clone();
    let generation = c.pointer("/metadata/generation").cloned();
    let status = c.as_object_mut()?.entry("status").or_insert(json!({}));
    let conditions = status
        .as_object_mut()?
        .entry("conditions")
        .or_insert(json!([]));
    let list = conditions.as_array_mut()?;
    if list
        .iter()
        .any(|c| c["type"] == "Issuing" && c["status"] == "True")
    {
        return None;
    }
    list.retain(|c| c["type"] != "Issuing");
    let mut issuing = json!({
        "type": "Issuing", "status": "True", "reason": "ManuallyTriggered",
        "message": "Certificate re-issuance manually triggered", "lastTransitionTime": now,
    });
    if let Some(g) = generation {
        issuing["observedGeneration"] = g;
    }
    list.push(issuing);
    Some(c)
}

pub async fn cert_renew(
    State(state): State<AppState>,
    Json(t): Json<Target>,
) -> Result<Json<Value>, Response> {
    let (res, api) = prepare(&state, &t, ActionKind::Write, &[], "Renewal").await?;
    only(&res, "cert-manager.io", "Certificate")?;
    let live = get(&api, &res, &t.ns, &t.name).await?;
    // to the second, as Kubernetes writes times
    let now = k8s_openapi::jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let live = serde_json::to_value(live).unwrap_or_default();
    let Some(next) = renewed(&live, &now) else {
        return Err(plain(
            StatusCode::CONFLICT,
            "This certificate is already being issued",
            "",
        ));
    };
    let next: DynamicObject = serde_json::from_value(next).map_err(|e| down(e.into()))?;
    let by = PostParams {
        field_manager: Some(crate::ops::MANAGER.into()),
        ..Default::default()
    };
    // with the resourceVersion read: a change by cert-manager meanwhile is a conflict, not lost
    tokio::time::timeout(API_TIMEOUT, api.replace_status(&t.name, &by, &next))
        .await
        .map_err(|_| timeout_failure())?
        .map_err(|e| api_failure(e, "renew", &res, &t.ns))?;
    Ok(Json(json!({
        "message": format!("Renewal requested from cert-manager: {}/{} on {}", t.ns, t.name, t.ctx)
    })))
}

// ---- policy reports ----------------------------------------------------------------------------

/// Objects listed under one rule, at most.
const MAX_LISTED: usize = 100;

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct Broken {
    pub policy: String,
    pub rule: String,
    pub severity: String,
    /// Results that failed, warned or could not be computed.
    pub count: usize,
    pub message: String,
    pub objects: Vec<Ref>,
}

/// What policies refuse, one line per rule, the most serious then the most frequent first; and how
/// many results passed.
pub fn broken(reports: &[Value]) -> (Vec<Broken>, usize) {
    let mut by: BTreeMap<(String, String), Broken> = BTreeMap::new();
    let mut passed = 0;
    let reference = |o: &Value| {
        let kind = str_at(o, "/kind")?;
        Some(r(
            kind,
            builtin_res(kind),
            str_at(o, "/namespace"),
            str_at(o, "/name")?,
        ))
    };
    for rep in reports {
        // Kyverno writes one report per object, named in `scope`; others name it in each result
        let scope = rep.get("scope").and_then(reference);
        let results = rep.get("results").and_then(Value::as_array);
        for x in results.into_iter().flatten() {
            match x["result"].as_str() {
                Some("fail" | "warn" | "error") => {}
                Some("pass") => {
                    passed += 1;
                    continue;
                }
                _ => continue,
            }
            let at = |p: &str| str_at(x, p).unwrap_or("").to_string();
            let b = by
                .entry((at("/policy"), at("/rule")))
                .or_insert_with(|| Broken {
                    policy: at("/policy"),
                    rule: at("/rule"),
                    severity: at("/severity"),
                    message: at("/message"),
                    ..Default::default()
                });
            let mut objs: Vec<Ref> = ["resources", "subjects"]
                .iter()
                .filter_map(|k| x.get(k)?.as_array())
                .flatten()
                .filter_map(reference)
                .collect();
            if objs.is_empty() {
                objs.extend(scope.clone());
            }
            b.count += objs.len().max(1);
            let room = MAX_LISTED.saturating_sub(b.objects.len());
            b.objects.extend(objs.into_iter().take(room));
        }
    }
    let rank = |s: &str| {
        ["critical", "high", "medium", "low", "info"]
            .iter()
            .position(|x| *x == s)
            .unwrap_or(9)
    };
    let mut out: Vec<Broken> = by.into_values().collect();
    out.sort_by(|a, b| (rank(&a.severity), b.count).cmp(&(rank(&b.severity), a.count)));
    (out, passed)
}

#[derive(Deserialize)]
pub struct ReportsQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
}

pub async fn policy_reports(
    State(state): State<AppState>,
    Query(q): Query<ReportsQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    if !q.ns.is_empty() {
        valid_label("Namespace", &q.ns)?;
    }
    let client = state.kube.client(&q.ctx).await.map_err(down)?;
    const KINDS: [(&str, &str); 4] = [
        ("wgpolicyk8s.io", "PolicyReport"),
        ("wgpolicyk8s.io", "ClusterPolicyReport"),
        ("openreports.io", "Report"),
        ("openreports.io", "ClusterReport"),
    ];
    let (mut installed, mut reports) = (false, Vec::new());
    for (group, kind) in KINDS {
        let Some(res) = find_kind(&client, group, kind).await.map_err(down)? else {
            continue;
        };
        installed = true;
        if !res.namespaced && !q.ns.is_empty() {
            continue;
        }
        reports.extend(list_all(client.clone(), &res.api_resource(), &q.ns, false).await?);
    }
    let (rules, passed) = broken(&reports);
    Ok(Json(
        json!({"installed": installed, "rules": rules, "passed": passed}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_sync_objects_say_why() {
        let app = json!({"status": {"resources": [
            {"kind": "Service", "name": "ok", "namespace": "n", "status": "Synced"},
            {"group": "apps", "kind": "Deployment", "name": "web", "namespace": "n", "status": "OutOfSync"},
            {"kind": "ConfigMap", "name": "old", "namespace": "n", "status": "OutOfSync", "requiresPruning": true},
            {"kind": "ConfigMap", "name": "new", "namespace": "n", "status": "OutOfSync", "health": {"status": "Missing"}}]}});
        let l = out_of_sync(&app);
        assert_eq!(l.len(), 3);
        assert_eq!(
            (l[0].group.as_str(), l[0].why.as_str()),
            ("apps", "differs from the repository")
        );
        assert!(l[1].why.contains("prune") && l[2].why.contains("not in the cluster"));
    }

    #[test]
    fn drift_is_a_field_applied_then_changed_not_what_the_server_adds() {
        let wanted = json!({"spec": {"replicas": 2, "template": {"spec": {"containers": [
            {"name": "web", "image": "x:1", "resources": {"limits": {"cpu": "1000m", "memory": "1024Mi"}}}]}}}});
        let mut live = wanted.clone();
        live["metadata"] = json!({"annotations": {LAST_APPLIED: wanted.to_string()}, "uid": "u"});
        live["status"] = json!({"replicas": 2});
        let c = &mut live["spec"]["template"]["spec"]["containers"][0];
        c["resources"]["limits"] = json!({"cpu": "1", "memory": "1Gi"});
        c["terminationMessagePath"] = "/dev/termination-log".into();
        assert_eq!(drift(&live).unwrap(), "");
        live["spec"]["replicas"] = 5.into();
        let list = live["spec"]["template"]["spec"]["containers"]
            .as_array_mut()
            .unwrap();
        list.insert(0, json!({"name": "debug", "image": "sh"}));
        let d = drift(&live).unwrap();
        assert!(
            d.contains("-  replicas: 2\n+  replicas: 5") && d.contains("name: debug"),
            "{d}"
        );
        assert_eq!(drift(&json!({"metadata": {}})), None);
    }

    #[test]
    fn a_quantity_is_one_only_where_kubernetes_reads_one() {
        let d = |w: Value, l: Value| {
            let mut live = l;
            live["metadata"] = json!({"annotations": {LAST_APPLIED: w.to_string()}});
            drift(&live).unwrap()
        };
        let data = |v: &str| json!({"data": {"version": v, "resources": v}});
        assert!(
            d(data("1.10"), data("1.1")).contains("version: "),
            "two versions"
        );
        assert!(d(
            json!({"spec": {"cpu": "1000m"}}),
            json!({"spec": {"cpu": "1"}})
        )
        .contains("cpu"));
        let q = |cpu: &str, size: &str| {
            json!({"spec": {"hard": {"cpu": cpu}, "volumes": [{"name": "v", "emptyDir": {"sizeLimit": size}}],
            "containers": [{"name": "c", "resources": {"limits": {"cpu": cpu}}}], "capacity": {"storage": size}}})
        };
        assert_eq!(d(q("1000m", "1024Mi"), q("1", "1Gi")), "");
    }

    #[test]
    fn an_app_argo_could_not_compare_never_reads_as_in_sync() {
        let app = |sync: Value, conditions: Value| json!({"status": {"sync": {"status": sync}, "conditions": conditions}});
        assert_eq!(argo_text(&app("Synced".into(), json!(null)), &[]), "");
        let t = argo_text(
            &app(
                "Unknown".into(),
                json!([{"type": "ComparisonError", "message": "repo not found"}]),
            ),
            &[],
        );
        assert!(
            t.contains("State unknown") && t.contains("ComparisonError: repo not found"),
            "{t}"
        );
        assert!(argo_text(&json!({}), &[]).contains("State unknown"));
        assert!(argo_text(&app("OutOfSync".into(), json!([])), &[]).contains("Not in sync"));
        assert!(argo_text(
            &app(
                "Synced".into(),
                json!([{"type": "OrphanedResourceWarning", "message": "m"}])
            ),
            &[]
        )
        .contains("OrphanedResourceWarning: m"));
        let o = || OutOfSync {
            obj: r("ConfigMap", None, Some("n"), "a"),
            group: String::new(),
            why: "differs from the repository".into(),
        };
        let t = argo_text(
            &app("OutOfSync".into(), json!([])),
            &[
                (o(), Ok(String::new())),
                (o(), Err("x")),
                (o(), Ok("-a\n+b\n".into())),
            ],
        );
        assert!(
            !t.contains("main") && !t.contains("progressed"),
            "no culprit: {t}"
        );
        assert!(
            t.contains("Identical to what was last applied") && t.contains("Not compared: x."),
            "{t}"
        );
    }

    #[test]
    fn a_renewal_sets_the_condition_cmctl_sets_once() {
        let c = json!({"metadata": {"name": "c", "generation": 3}, "status": {"conditions": [
            {"type": "Ready", "status": "True"}, {"type": "Issuing", "status": "False"}]}});
        let r = renewed(&c, "T").unwrap();
        assert_eq!(
            r["status"]["conditions"],
            json!([{"type": "Ready", "status": "True"},
            {"type": "Issuing", "status": "True", "reason": "ManuallyTriggered", "observedGeneration": 3,
             "message": "Certificate re-issuance manually triggered", "lastTransitionTime": "T"}])
        );
        assert_eq!(renewed(&r, "T"), None);
        assert!(renewed(&json!({"metadata": {"name": "new"}}), "T").is_some());
    }

    #[test]
    fn reports_become_one_line_per_rule_the_most_serious_first() {
        let res = |rule: &str, result: &str, sev: &str| json!({"policy": "p", "rule": rule, "result": result, "severity": sev, "message": "m"});
        let kyverno = |name: &str, results: Vec<Value>| json!({"scope": {"kind": "Deployment", "namespace": "n", "name": name}, "results": results});
        let (b, passed) = broken(&[
            kyverno(
                "a",
                vec![
                    res("low", "fail", "low"),
                    res("ok", "pass", "high"),
                    res("skipped", "skip", "high"),
                ],
            ),
            kyverno(
                "b",
                vec![res("low", "fail", "low"), res("high", "warn", "high")],
            ),
            json!({"results": [{"policy": "q", "rule": "r", "result": "error", "resources": [{"kind": "Pod", "name": "x", "namespace": "n"}]}]}),
        ]);
        assert_eq!(passed, 1);
        assert_eq!(
            b.iter()
                .map(|b| (b.rule.as_str(), b.count))
                .collect::<Vec<_>>(),
            [("high", 1), ("low", 2), ("r", 1)]
        );
        assert_eq!(b[1].objects[1].name, "b");
        assert_eq!(b[2].objects[0].res.as_deref(), Some("v1/pods"));
    }
}
