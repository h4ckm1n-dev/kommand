//! Actions on a whole application of the model (`crate::apps`): logs of all its pods, restart of
//! all its workloads, Argo CD sync. The caller names the application by its id; what it is made
//! of is always this side's current model.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::BTreeSet;
use std::time::Duration;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use kube::api::{DynamicObject, Patch};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    apps::{App, WorkloadOut},
    objects::{api_failure, api_for, plain, valid_input, API_TIMEOUT},
    ops::{by_kommand, restart_patch, ROLLABLE},
    policy::{check, resolve, ActionKind, ConfirmGiven, Mode, Refusal},
    server::{bad_request, failure, find_resource, AppState},
};

/// One `kubectl logs` each: more would open too many connections and be unreadable.
const MAX_LOGS: usize = 20;
const TAIL: &str = "--tail=20 --all-containers";

#[derive(Deserialize)]
pub struct AppTarget {
    ctx: String,
    /// Its id in `/v1/apps`.
    app: String,
    /// Restart: `Kind/namespace/name` of what the admin was shown and confirmed.
    #[serde(default)]
    workloads: BTreeSet<String>,
    #[serde(default)]
    confirm: ConfirmGiven,
}

/// The application in the current model, once the policy lets `kind` touch it.
async fn find(state: &AppState, t: &AppTarget, kind: ActionKind) -> Result<App, Response> {
    let policy = resolve(&t.ctx, state.config().clusters.get(&t.ctx));
    if kind != ActionKind::Read && policy.mode == Mode::ReadOnly {
        return Err(Refusal::ReadOnly.into_response()); // before any cluster call
    }
    if !state.kube.contexts().contains(&t.ctx) {
        return Err(bad_request(format!("Unknown context: {}", t.ctx)).into_response());
    }
    let session = state
        .triage
        .open(&state.kube, &t.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let r = session
        .inner
        .respond_apps("", "", None, Duration::ZERO)
        .await;
    if !r.complete {
        let m = "Still reading the cluster: try again in a few seconds.";
        return Err(plain(StatusCode::SERVICE_UNAVAILABLE, m, m));
    }
    let Some(app) = r.apps.into_iter().find(|a| a.id == t.app) else {
        let m = format!("Application not found: {}", t.app);
        return Err(plain(StatusCode::NOT_FOUND, &m, &m));
    };
    check(&policy, kind, &app.name, &t.confirm).map_err(IntoResponse::into_response)?;
    Ok(app)
}

/// The application's name, its workloads' pods (namespace, selector) with the running ones first,
/// and the workloads that can't be followed (kind, name): CronJobs, which select no pod themselves, and
/// those that select by expressions only.
pub(crate) async fn pods_of(
    state: &AppState,
    ctx: &str,
    app: &str,
) -> Result<(String, Vec<(String, String)>, Vec<(String, String)>), Response> {
    let t = AppTarget {
        ctx: ctx.into(),
        app: app.into(),
        workloads: BTreeSet::new(),
        confirm: ConfirmGiven::default(),
    };
    let app = find(state, &t, ActionKind::Read).await?;
    let mut w: Vec<&WorkloadOut> = app.detail.workloads.iter().collect();
    w.sort_by_key(|w| stopped(w));
    let (mut of, mut left) = (Vec::new(), Vec::new());
    for w in w {
        match (&w.obj.namespace, &w.selector) {
            (Some(ns), Some(s)) => of.push((ns.clone(), s.clone())),
            _ => left.push((w.obj.kind.clone(), w.obj.name.clone())),
        }
    }
    Ok((app.name.clone(), of, left))
}

/// Asked to run no pod: nothing to restart or to read.
fn stopped(w: &WorkloadOut) -> bool {
    w.desired == Some(0)
}

fn id(w: &WorkloadOut) -> String {
    let ns = w.obj.namespace.as_deref().unwrap_or("");
    format!("{}/{ns}/{}", w.obj.kind, w.obj.name)
}

fn restartable(app: &App) -> Vec<&WorkloadOut> {
    let kind = |w: &&WorkloadOut| ROLLABLE.contains(&w.obj.kind.as_str());
    // OnDelete: its pods only change once deleted by hand
    let restarts = |w: &&WorkloadOut| !stopped(w) && w.strategy.as_deref() != Some("OnDelete");
    app.detail
        .workloads
        .iter()
        .filter(kind)
        .filter(restarts)
        .collect()
}

/// `'…'` for sh.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Every workload's logs at once in one terminal; Ctrl-C (which sh hides from background
/// commands) or closing it stops them all. Without `follow`, one after the other, to the end.
/// `lines` says which: plain flags, never client text.
pub(crate) fn logs_script(ctx: &str, of: &[(&str, &str)], lines: &str, follow: bool) -> String {
    let (how, end) = if follow {
        ("-f", " &")
    } else {
        ("--timestamps", "")
    };
    let mut s = String::from("trap 'trap - TERM; kill 0' INT TERM HUP\n");
    for (ns, selector) in of {
        s.push_str(&format!(
            "kubectl --context {} -n {} logs {how} {lines} --prefix --max-log-requests=50 -l {}{end}\n",
            quote(ctx),
            quote(ns),
            quote(selector)
        ));
    }
    s + "wait"
}

pub async fn logs(
    State(state): State<AppState>,
    Json(t): Json<AppTarget>,
) -> Result<Json<Value>, Response> {
    let app = find(&state, &t, ActionKind::Read).await?;
    let of: Vec<(&str, &str)> = app
        .detail
        .workloads
        .iter()
        .filter(|w| !stopped(w))
        .filter_map(|w| Some((w.obj.namespace.as_deref()?, w.selector.as_deref()?)))
        .collect();
    if of.is_empty() || of.len() > MAX_LOGS {
        let why = if of.is_empty() {
            "no workload is running".to_string()
        } else {
            format!(
                "{} workloads, {MAX_LOGS} at most: open the logs of one of them",
                of.len()
            )
        };
        return Err(bad_request(format!("Logs of {}: {why}", app.name)).into_response());
    }
    Ok(Json(json!({
        "argv": ["sh", "-c", logs_script(&t.ctx, &of, TAIL, true)],
        "title": format!("Logs · {} · {}", app.name, t.ctx),
    })))
}

pub async fn restart(
    State(state): State<AppState>,
    Json(t): Json<AppTarget>,
) -> Result<Json<Value>, Response> {
    let app = find(&state, &t, ActionKind::Danger).await?;
    let todo = restartable(&app);
    if todo.is_empty() {
        let m = format!("{}: nothing to restart", app.name);
        return Err(bad_request(m).into_response());
    }
    if todo.iter().map(|w| id(w)).collect::<BTreeSet<_>>() != t.workloads {
        let m = format!(
            "{} changed since the dialog was opened: close it and start again",
            app.name
        );
        return Err(plain(StatusCode::CONFLICT, &m, &m));
    }
    let client = state
        .kube
        .client(&t.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let body = restart_patch(&k8s_openapi::jiff::Timestamp::now().to_string());
    // all found before the first change: past it, only a patch can fail, and is reported
    let mut apis = Vec::new();
    for w in &todo {
        let res = find_resource(&state, &t.ctx, w.obj.res.as_deref().unwrap_or("")).await?;
        let ns = w.obj.namespace.as_deref().unwrap_or("");
        apis.push(api_for(client.clone(), &res, ns)?);
    }
    let mut failed = Vec::new();
    for (w, api) in todo.iter().zip(&apis) {
        let (pp, patch) = (by_kommand(), Patch::Merge(&body));
        // one that fails doesn't stop the others: the answer names it
        match tokio::time::timeout(API_TIMEOUT, api.patch(&w.obj.name, &pp, &patch)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => failed.push(format!("{}: {e}", id(w))),
            Err(_) => failed.push(format!("{}: timed out after 15 s", id(w))),
        }
    }
    let done = todo.len() - failed.len();
    if done == 0 {
        let m = format!("No restart of {} succeeded", app.name);
        return Err(plain(StatusCode::BAD_GATEWAY, &m, &failed.join("\n")));
    }
    Ok(Json(json!({
        "message": format!("Rolling restart of {} started: {done} of {} · {}", app.name, todo.len(), t.ctx),
        "warning": (!failed.is_empty()).then(|| format!("Not restarted: {}", failed.join("; "))),
    })))
}

/// What `argocd app sync` asks: the revision git has now, with the app's own options and
/// retries. Never prunes. Refused while an operation runs. Outside a sync window Argo CD
/// keeps it waiting, where the CLI refuses.
pub fn sync_patch(app: &DynamicObject) -> Result<Value, String> {
    let running = app
        .data
        .pointer("/status/operationState/phase")
        .and_then(Value::as_str);
    if app.data.get("operation").is_some_and(|o| !o.is_null()) || running == Some("Running") {
        return Err("An Argo CD operation is already running on this application".into());
    }
    let policy = |p: &str| app.data.pointer(&format!("/spec/syncPolicy/{p}")).cloned();
    let mut op =
        json!({"initiatedBy": {"username": "kommand"}, "sync": {"syncStrategy": {"hook": {}}}});
    if let Some(o) = policy("syncOptions") {
        op["sync"]["syncOptions"] = o;
    }
    if let Some(r) = policy("retry") {
        op["retry"] = r;
    }
    // the version read: an operation started since makes this a 409
    Ok(json!({"metadata": {"resourceVersion": app.metadata.resource_version}, "operation": op}))
}

pub async fn sync(
    State(state): State<AppState>,
    Json(t): Json<AppTarget>,
) -> Result<Json<Value>, Response> {
    let app = find(&state, &t, ActionKind::Write).await?;
    let Some(git) = &app.detail.git else {
        let m = format!("{} is not an Argo CD application", app.name);
        return Err(bad_request(m).into_response());
    };
    let ns = git.app.namespace.as_deref().unwrap_or("");
    valid_input(ns, &git.app.name)?;
    let res = find_resource(&state, &t.ctx, git.app.res.as_deref().unwrap_or("")).await?;
    let client = state
        .kube
        .client(&t.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let api = api_for(client, &res, ns)?;
    let late = |_| {
        failure(
            StatusCode::GATEWAY_TIMEOUT,
            &anyhow::anyhow!("timed out after 15 s"),
        )
    };
    let live = tokio::time::timeout(API_TIMEOUT, api.get(&git.app.name))
        .await
        .map_err(late)?
        .map_err(|e| api_failure(e, "read", &res, ns))?;
    let body = sync_patch(&live).map_err(|m| plain(StatusCode::CONFLICT, &m, &m))?;
    let (pp, patch) = (by_kommand(), Patch::Merge(&body));
    tokio::time::timeout(API_TIMEOUT, api.patch(&git.app.name, &pp, &patch))
        .await
        .map_err(late)?
        .map_err(|e| api_failure(e, "sync", &res, ns))?;
    Ok(Json(json!({
        "message": format!("Sync of {} requested from Argo CD · {}", app.name, t.ctx),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argo(extra: Value) -> DynamicObject {
        let mut o = json!({"apiVersion": "argoproj.io/v1alpha1", "kind": "Application",
            "metadata": {"name": "shop", "resourceVersion": "7"},
            "spec": {"syncPolicy": {"syncOptions": ["ServerSideApply=true"], "retry": {"limit": 3}, "automated": {"prune": true}}}});
        o.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(o).unwrap()
    }

    #[test]
    fn a_sync_takes_the_app_s_options_never_prunes_and_waits_its_turn() {
        let p = sync_patch(&argo(json!({}))).unwrap();
        assert_eq!(p["metadata"]["resourceVersion"], "7");
        assert_eq!(
            p["operation"]["sync"]["syncOptions"],
            json!(["ServerSideApply=true"])
        );
        assert_eq!(p["operation"]["retry"], json!({"limit": 3}));
        assert!(!p.to_string().contains("prune"));
        assert!(sync_patch(&argo(json!({"operation": {"sync": {}}}))).is_err());
        assert!(sync_patch(&argo(
            json!({"status": {"operationState": {"phase": "Running"}}})
        ))
        .is_err());
        assert!(sync_patch(&argo(
            json!({"status": {"operationState": {"phase": "Failed"}}})
        ))
        .is_ok());
    }

    #[test]
    fn logs_script_never_runs_what_a_name_says() {
        let s = logs_script("a'; touch /tmp/x; '", &[("shop", "app=web")], TAIL, true);
        assert!(
            s.contains(r"--context 'a'\''; touch /tmp/x; '\''' -n 'shop' logs"),
            "{s}"
        );
        assert!(s.contains("-l 'app=web' &\nwait"));
    }
}
