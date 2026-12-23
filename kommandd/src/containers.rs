//! The containers of a pod, one by one: state, restarts, image, ports, CPU and memory.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use axum::{
    extract::{Query, State},
    response::Response,
    Json,
};
use k8s_openapi::api::core::v1::Pod;
use kube::api::Api;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    admin::{client, failed, timed},
    metrics::quantity,
    nodes::info,
    objects::valid_input,
    server::{known_ctx, AppState},
    triage::rules::str_at,
};

fn list<'a>(v: &'a Value, at: &str) -> impl Iterator<Item = &'a Value> {
    v.pointer(at)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// What a container does now, in kubectl's words, and how that is: "ok", "warn", "bad", or "" (over, as it should be).
fn state_of(s: &Value, init: bool) -> (String, &'static str) {
    if let Some(w) = str_at(s, "/state/waiting/reason") {
        let starting = matches!(w, "ContainerCreating" | "PodInitializing");
        return (w.into(), if starting { "warn" } else { "bad" });
    }
    if let Some(t) = s.pointer("/state/terminated") {
        let code = t["exitCode"].as_i64().unwrap_or(0);
        let why = t["reason"].as_str().unwrap_or("Terminated");
        return (
            format!("{why} (code {code})"),
            if code == 0 { "" } else { "bad" },
        );
    }
    if s.pointer("/state/running").is_none() {
        return ("Not started".into(), "warn");
    }
    match s["ready"] == true || init {
        true => ("Running".into(), "ok"),
        false => ("Running, not ready".into(), "warn"),
    }
}

/// `usage`: the pod's PodMetrics, when metrics-server gives them.
pub fn containers_of(pod: &Value, usage: Option<&Value>) -> Vec<Value> {
    let status = |c: &Value| {
        [
            "containerStatuses",
            "initContainerStatuses",
            "ephemeralContainerStatuses",
        ]
        .iter()
        .find_map(|k| list(pod, &format!("/status/{k}")).find(|s| s["name"] == c["name"]))
        .cloned()
        .unwrap_or_default()
    };
    let amount = |c: &Value, res: &str| {
        let q = |v: Option<&Value>| v.and_then(Value::as_str).and_then(quantity);
        let now = usage.and_then(|u| list(u, "/containers").find(|x| x["name"] == c["name"]));
        json!({
            "now": q(now.and_then(|n| n["usage"].get(res))),
            "request": q(c.pointer(&format!("/resources/requests/{res}"))),
            "limit": q(c.pointer(&format!("/resources/limits/{res}"))),
        })
    };
    let one = |c: &Value, init: bool, kind: &str| {
        let s = status(c);
        let (state, tone) = state_of(&s, init);
        let last = s
            .pointer("/lastState/terminated")
            .map(|t| json!({"reason": t["reason"], "code": t["exitCode"], "at": t["finishedAt"]}));
        json!({
            "name": c["name"], "kind": kind, "state": state, "tone": tone,
            "running": s.pointer("/state/running").is_some(),
            "message": str_at(&s, "/state/waiting/message").or(str_at(&s, "/state/terminated/message")),
            "restarts": s["restartCount"].as_i64().unwrap_or(0), "last": last,
            "image": c["image"],
            "ports": list(c, "/ports").map(|p| json!({"port": p["containerPort"], "name": p["name"], "protocol": p["protocol"]})).collect::<Vec<_>>(),
            "cpu": amount(c, "cpu"), "mem": amount(c, "memory"),
            "stdin": c["stdin"] == true,
        })
    };
    let inits = list(pod, "/spec/initContainers").map(|c| match c["restartPolicy"] == "Always" {
        true => one(c, false, "sidecar"),
        false => one(c, true, "init"),
    });
    let apps = list(pod, "/spec/containers").map(|c| one(c, false, ""));
    let debug = list(pod, "/spec/ephemeralContainers").map(|c| one(c, true, "debug"));
    apps.chain(inits).chain(debug).collect()
}

#[derive(Deserialize)]
pub struct PodQuery {
    ctx: String,
    ns: String,
    name: String,
}

pub async fn containers(
    State(state): State<AppState>,
    Query(q): Query<PodQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    valid_input(&q.ns, &q.name)?;
    let client = client(&state, &q.ctx).await?;
    let api = Api::<Pod>::namespaced(client.clone(), &q.ns);
    let url = format!(
        "/apis/metrics.k8s.io/v1beta1/namespaces/{}/pods/{}",
        q.ns, q.name
    );
    let measure = http::Request::get(url)
        .body(Vec::new())
        .map(|r| client.request::<Value>(r));
    let measure = async {
        // no metrics-server, a pod too young: the rest is worth showing without
        tokio::time::timeout(std::time::Duration::from_secs(3), measure.ok()?)
            .await
            .ok()?
            .ok()
    };
    let (pod, usage) = futures::join!(timed(api.get(&q.name)), measure);
    let pod = pod?.map_err(|e| failed(e, "read", &info("Pod", "pods", true), &q.ns, &q.name))?;
    let pod = serde_json::to_value(pod).unwrap_or_default();
    Ok(Json(json!({
        "uid": pod["metadata"]["uid"], "phase": pod["status"]["phase"],
        "containers": containers_of(&pod, usage.as_ref()),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_container_says_its_state_and_its_share() {
        let pod = json!({
            "spec": {
                "initContainers": [{"name": "wait", "image": "b"}, {"name": "mesh", "image": "m", "restartPolicy": "Always"}],
                "containers": [{"name": "app", "image": "a:1", "ports": [{"containerPort": 80, "name": "web"}],
                    "resources": {"requests": {"cpu": "100m"}, "limits": {"memory": "1Gi"}}}, {"name": "new"}]},
            "status": {
                "initContainerStatuses": [{"name": "wait", "state": {"terminated": {"exitCode": 0, "reason": "Completed"}}},
                    {"name": "mesh", "ready": true, "state": {"running": {}}}],
                "containerStatuses": [{"name": "app", "restartCount": 3, "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                    "lastState": {"terminated": {"reason": "Error", "exitCode": 1}}}]}});
        let usage =
            json!({"containers": [{"name": "app", "usage": {"cpu": "50m", "memory": "512Mi"}}]});
        let l = containers_of(&pod, Some(&usage));
        let say = |i: usize| {
            (
                l[i]["name"].as_str().unwrap(),
                l[i]["kind"].as_str().unwrap(),
                l[i]["state"].as_str().unwrap(),
                l[i]["tone"].as_str().unwrap(),
            )
        };
        assert_eq!(say(0), ("app", "", "CrashLoopBackOff", "bad"));
        assert_eq!(say(1), ("new", "", "Not started", "warn"));
        assert_eq!(say(2), ("wait", "init", "Completed (code 0)", ""));
        assert_eq!(say(3), ("mesh", "sidecar", "Running", "ok"));
        assert_eq!(
            (&l[0]["restarts"], &l[0]["last"]["code"]),
            (&json!(3), &json!(1))
        );
        assert_eq!(
            l[0]["cpu"],
            json!({"now": 0.05, "request": 0.1, "limit": null})
        );
        assert_eq!(l[0]["mem"]["limit"], json!(1073741824.0));
    }
}
