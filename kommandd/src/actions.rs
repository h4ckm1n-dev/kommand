//! Actions under server-side policy: delete and terminal commands. Policy is
//! checked before any cluster call.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use kube::api::{DeleteParams, DynamicObject, Preconditions};
use serde::Deserialize;
use serde_json::json;

use crate::editor::own_exe;
use crate::{
    objects::{
        api_failure, api_for, label, not_found, valid_input, valid_label, valid_subdomain,
        valid_target, API_TIMEOUT,
    },
    policy::{check, resolve, ActionKind, ConfirmGiven},
    server::{bad_request, failure, find_resource, AppState},
};

#[derive(Deserialize)]
pub struct DeleteBody {
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
    /// This very object: one made since under the same name stays.
    #[serde(default)]
    uid: Option<String>,
    /// What happens to what it made: "background" (deleted after it, the default), "foreground" (before it), "orphan" (kept).
    #[serde(default)]
    propagation: Option<String>,
    /// Without the time to stop that a pod is given.
    #[serde(default)]
    force: bool,
    #[serde(default)]
    confirm: ConfirmGiven,
}

pub async fn delete(
    State(state): State<AppState>,
    Json(b): Json<DeleteBody>,
) -> Result<Json<serde_json::Value>, Response> {
    let policy = resolve(&b.ctx, state.config().clusters.get(&b.ctx));
    check(&policy, ActionKind::Danger, &b.name, &b.confirm).map_err(IntoResponse::into_response)?;

    valid_input(&b.ns, &b.name)?;
    let res = find_resource(&state, &b.ctx, &b.res).await?;
    valid_target(&res, &b.ns, &b.name)?;
    let client = state
        .kube
        .client(&b.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let api = api_for(client, &res, &b.ns)?;
    let what = label(&res, &b.ns, &b.name);
    let mut how = match b.propagation.as_deref() {
        None | Some("background") => DeleteParams::background(),
        Some("foreground") => DeleteParams::foreground(),
        Some("orphan") => DeleteParams::orphan(),
        Some(p) => return Err(bad_request(format!("Unknown propagation: {p}")).into_response()),
    };
    how.grace_period_seconds = b.force.then_some(0);
    how.preconditions = b.uid.clone().map(|uid| Preconditions {
        uid: Some(uid),
        resource_version: None,
    });
    let result = tokio::time::timeout(API_TIMEOUT, api.delete(&b.name, &how))
        .await
        .map_err(|_| {
            failure(
                StatusCode::GATEWAY_TIMEOUT,
                &anyhow::anyhow!("timed out after 15 s"),
            )
        })?;
    match result {
        Ok(r) => Ok(Json(
            json!({"message": deleted_message(r.left().as_ref(), &what, &b.ctx)}),
        )),
        Err(kube::Error::Api(st)) if st.code == 404 => {
            Err(not_found(format!("Already deleted: {what}")))
        }
        Err(e) => Err(api_failure(e, "delete", &res, &b.ns)),
    }
}

/// What a delete answers. The server returns the object (`Some`) while it is
/// still there: a graceful pod deletion in progress, or finalizers holding it;
/// only the latter is named. A status (`None`) means it is gone already.
pub fn deleted_message(obj: Option<&DynamicObject>, what: &str, ctx: &str) -> String {
    match obj {
        Some(o)
            if o.metadata
                .finalizers
                .as_ref()
                .is_some_and(|f| !f.is_empty()) =>
        {
            format!("Deletion started (waiting for finalizers): {what} on {ctx}")
        }
        Some(_) => format!("Deletion started: {what} on {ctx}"),
        None => format!("Deleted: {what} on {ctx}"),
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum TerminalKind {
    Logs,
    /// Every pod of a workload (`res` + `name`), all containers, prefixed.
    #[serde(rename = "workload-logs")]
    WorkloadLogs,
}

#[derive(Deserialize)]
pub struct TerminalBody {
    ctx: String,
    ns: String,
    #[serde(default)]
    pod: String,
    /// The previous (crashed) container's logs, not the running one's.
    #[serde(default)]
    previous: bool,
    /// For `workload-logs`: the workload.
    #[serde(default)]
    res: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    container: Option<String>,
    /// Logs: the last lines in the editor, instead of following them.
    #[serde(default)]
    page: bool,
    kind: TerminalKind,
}

pub async fn terminal(
    State(state): State<AppState>,
    Json(b): Json<TerminalBody>,
) -> Result<Json<serde_json::Value>, Response> {
    valid_label("Namespace", &b.ns)?;
    if let Some(c) = b.container.as_deref().filter(|c| !c.is_empty()) {
        valid_label("Container", c)?;
    }
    let mut argv: Vec<String> = ["kubectl", "--context", &b.ctx, "-n", &b.ns]
        .map(String::from)
        .into();
    let title = match b.kind {
        TerminalKind::WorkloadLogs => {
            valid_input(&b.ns, &b.name)?;
            let res = find_resource(&state, &b.ctx, &b.res).await?;
            let client = state
                .kube
                .client(&b.ctx)
                .await
                .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
            let api = api_for(client, &res, &b.ns)?;
            let obj = tokio::time::timeout(API_TIMEOUT, api.get(&b.name))
                .await
                .map_err(|_| {
                    failure(
                        StatusCode::GATEWAY_TIMEOUT,
                        &anyhow::anyhow!("timed out after 15 s"),
                    )
                })?
                .map_err(|e| api_failure(e, "read", &res, &b.ns))?;
            let Some(sel) = selector_of(&obj.data) else {
                return Err(bad_request(format!(
                    "{}: no simple pod selector (matchLabels)",
                    label(&res, &b.ns, &b.name)
                ))
                .into_response());
            };
            argv.extend(
                [
                    "logs",
                    "-f",
                    "--tail=100",
                    "--all-containers",
                    "--prefix",
                    "--max-log-requests=20",
                    "-l",
                    &sel,
                ]
                .map(String::from),
            );
            format!("Logs · {} {}/{} · {}", res.kind, b.ns, b.name, b.ctx)
        }
        TerminalKind::Logs => {
            valid_subdomain("Pod", &b.pod)?;
            if !state.kube.contexts().contains(&b.ctx) {
                return Err(bad_request(format!("Unknown context: {}", b.ctx)).into_response());
            }
            let container = b.container.as_deref().filter(|c| !c.is_empty());
            let (verb, title): (Vec<&str>, &str) = match b.previous {
                true => (
                    vec!["logs", "--previous", "--tail=500", &b.pod],
                    "Logs before restart",
                ),
                false => (vec!["logs", "-f", "--tail=500", &b.pod], "Logs"),
            };
            argv.extend(verb.iter().map(|s| s.to_string()));
            match container {
                Some(c) => argv.extend(["-c".into(), c.into()]),
                None => argv.push("--all-containers".into()),
            }
            format!("{title} · {}/{} · {}", b.ns, b.pod, b.ctx)
        }
    };
    if b.page {
        argv.retain(|a| a != "-f");
        for a in argv.iter_mut().filter(|a| a.starts_with("--tail=")) {
            *a = "--tail=5000".into();
        }
        argv.push("--ignore-errors".into()); // a container that can't be read doesn't hide the next
        let page = [own_exe(), "page".into(), title.clone(), "--".into()];
        argv = page.into_iter().chain(argv).collect();
    } else if b.previous && matches!(b.kind, TerminalKind::Logs) {
        argv = keep_open(argv);
    }
    Ok(Json(json!({"argv": argv, "title": title})))
}

/// Logs that end (`--previous`) would close their terminal at once: run them
/// under `sh`, arguments passed as `"$@"` (never pasted into the script), then wait.
pub fn keep_open(argv: Vec<String>) -> Vec<String> {
    hold(argv, "end of the logs before the restart")
}

/// `keep_open` with another last line (`end`: ours, never the cluster's text).
pub(crate) fn hold(argv: Vec<String>, end: &str) -> Vec<String> {
    let script = format!("\"$@\"; printf '\\n[{end} · Enter to close]\\n'; read _");
    let mut out: Vec<String> = ["sh", "-c", &script, "sh"].map(String::from).into();
    out.extend(argv);
    out
}

/// `k=v,…` from a workload's `spec.selector.matchLabels` or a Service's
/// `spec.selector`; `None` when there is no plain label selector.
pub fn selector_of(data: &serde_json::Value) -> Option<String> {
    let sel = data.pointer("/spec/selector")?;
    let map = sel.get("matchLabels").unwrap_or(sel).as_object()?;
    let mut pairs: Vec<String> = map
        .iter()
        .filter_map(|(k, v)| Some(format!("{k}={}", v.as_str()?)))
        .collect();
    pairs.sort();
    (!pairs.is_empty()).then(|| pairs.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(finalizers: Option<Vec<&str>>) -> DynamicObject {
        let mut o: DynamicObject = serde_json::from_value(
            json!({"apiVersion": "v1", "kind": "Pod", "metadata": {"name": "web-1"}}),
        )
        .unwrap();
        o.metadata.finalizers = finalizers.map(|f| f.into_iter().map(String::from).collect());
        o
    }

    #[test]
    fn selector_from_match_labels_or_a_service_and_none_for_expressions() {
        let v = |j| serde_json::from_value::<serde_json::Value>(j).unwrap();
        assert_eq!(
            selector_of(&v(
                json!({"spec": {"selector": {"matchLabels": {"tier": "web", "app": "shop"}}}})
            ))
            .as_deref(),
            Some("app=shop,tier=web")
        );
        assert_eq!(
            selector_of(&v(json!({"spec": {"selector": {"app": "shop"}}}))).as_deref(),
            Some("app=shop")
        );
        assert_eq!(
            selector_of(&v(json!({"spec": {"selector": {"matchExpressions": []}}}))),
            None
        );
        assert_eq!(selector_of(&v(json!({"spec": {}}))), None);
    }

    #[test]
    fn previous_logs_stay_open_without_quoting_the_arguments_into_the_script() {
        let a = keep_open(vec!["kubectl".into(), "--context".into(), "a b;rm".into()]);
        assert_eq!(&a[..2], ["sh", "-c"]);
        assert!(a[2].starts_with("\"$@\";"));
        assert_eq!(&a[3..], ["sh", "kubectl", "--context", "a b;rm"]);
    }

    #[test]
    fn delete_message_names_finalizers_only_when_there_are_some() {
        let what = "Pod default/web-1";
        // graceful pod deletion: the object comes back with no finalizers
        assert_eq!(
            deleted_message(Some(&obj(None)), what, "orbstack"),
            "Deletion started: Pod default/web-1 on orbstack"
        );
        assert_eq!(
            deleted_message(Some(&obj(Some(vec![]))), what, "orbstack"),
            "Deletion started: Pod default/web-1 on orbstack"
        );
        assert_eq!(
            deleted_message(
                Some(&obj(Some(vec!["kommand.test/hold"]))),
                what,
                "orbstack"
            ),
            "Deletion started (waiting for finalizers): Pod default/web-1 on orbstack"
        );
        assert_eq!(
            deleted_message(None, what, "orbstack"),
            "Deleted: Pod default/web-1 on orbstack"
        );
    }
}
