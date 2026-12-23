//! Port-forwards kept by kommandd (spec §10): they outlive the pane that asked
//! for them, not kommandd. Each is a `kubectl port-forward` bound to
//! 127.0.0.1 unless another address is asked, under the `Terminal` policy (refused on read-only clusters).
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::net::IpAddr;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::{
    objects::{api_failure, api_for, not_found, plain, valid_label, valid_name, API_TIMEOUT},
    policy::{check, resolve, ActionKind, ConfirmGiven},
    server::{bad_request, failure, find_resource, AppState},
};

/// How long kubectl gets to say "Forwarding from".
pub const START_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize)]
pub struct ForwardInfo {
    pub id: u64,
    pub ctx: String,
    pub ns: String,
    /// "pod" or "service".
    pub kind: String,
    pub name: String,
    pub local: u16,
    pub remote: u16,
    /// Where it listens: this Mac only, unless asked otherwise.
    pub address: String,
    /// Set once kubectl has stopped, in plain words; the entry stays until removed.
    pub stopped: Option<String>,
}

struct Forward {
    info: ForwardInfo,
    child: Option<Child>,
}

#[derive(Default)]
pub struct Forwards {
    list: Arc<Mutex<Vec<Forward>>>,
    next: Mutex<u64>,
}

impl Forwards {
    pub fn list(&self) -> Vec<ForwardInfo> {
        let mut l = self.list.lock().unwrap();
        for f in l.iter_mut() {
            if f.info.stopped.is_none() {
                if let Some(Ok(Some(st))) = f.child.as_mut().map(|c| c.try_wait()) {
                    f.info.stopped = Some(format!("stopped (kubectl exited: {st})"));
                    f.child = None;
                }
            }
        }
        l.iter().map(|f| f.info.clone()).collect()
    }

    /// Stops (kills kubectl) and forgets it.
    pub fn remove(&self, id: u64) -> bool {
        let mut l = self.list.lock().unwrap();
        let Some(i) = l.iter().position(|f| f.info.id == id) else {
            return false;
        };
        let mut f = l.remove(i);
        if let Some(c) = f.child.as_mut() {
            let _ = c.start_kill();
        }
        true
    }

    fn add(&self, mut info: ForwardInfo, child: Child) -> ForwardInfo {
        let mut n = self.next.lock().unwrap();
        *n += 1;
        info.id = *n;
        self.list.lock().unwrap().push(Forward {
            info: info.clone(),
            child: Some(child),
        });
        info
    }
}

#[derive(Deserialize)]
pub struct ForwardBody {
    ctx: String,
    ns: String,
    /// "pod" or "service".
    kind: String,
    name: String,
    /// Default: the first port the pod's containers or the service declare.
    remote: Option<u16>,
    /// Default: a free port.
    local: Option<u16>,
    /// Default: 127.0.0.1. "0.0.0.0" opens it to the network.
    address: Option<IpAddr>,
    #[serde(default)]
    confirm: ConfirmGiven,
}

/// The ports its owner chose, (local, remote): k9s' annotation, `container::9000:8080` or `container::8080`.
pub fn preset(obj: &Value) -> Option<(Option<u16>, u16)> {
    let at = [
        "/metadata/annotations",
        "/spec/template/metadata/annotations",
    ];
    let keys = ["k9scli.io/auto-port-forwards", "k9scli.io/port-forwards"];
    let said = at.iter().filter_map(|a| obj.pointer(a));
    let first = said
        .flat_map(|a| keys.iter().filter_map(|k| a[*k].as_str()))
        .next()?;
    let ports = first.split(',').next()?.trim();
    let ports = ports.rsplit_once("::").map_or(ports, |p| p.1);
    match ports.split_once(':') {
        Some((l, r)) => Some((l.parse().ok(), r.parse().ok()?)),
        None => Some((None, ports.parse().ok()?)),
    }
}

/// The first declared port: the first container port of a pod, or of those a workload makes, a service's first port.
pub fn first_port(kind: &str, obj: &Value) -> Option<u16> {
    let spec = if kind == "pod" {
        "/spec/containers"
    } else {
        "/spec/template/spec/containers"
    };
    let n = match kind {
        "pod" | "deployment" | "statefulset" | "daemonset" => obj
            .pointer(spec)?
            .as_array()?
            .iter()
            .flat_map(|c| {
                c.get("ports")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            })
            .find_map(|p| p.get("containerPort")?.as_u64())?,
        _ => obj.pointer("/spec/ports/0/port")?.as_u64()?,
    };
    u16::try_from(n).ok()
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

pub async fn create(
    State(state): State<AppState>,
    Json(b): Json<ForwardBody>,
) -> Result<Json<ForwardInfo>, Response> {
    let policy = resolve(&b.ctx, state.config().clusters.get(&b.ctx));
    check(&policy, ActionKind::Terminal, &b.name, &b.confirm)
        .map_err(IntoResponse::into_response)?;
    // on this Mac a forward opens freely; to the network it is a change
    if b.address.is_some_and(|a| !a.is_loopback()) {
        check(&policy, ActionKind::Write, &b.name, &b.confirm)
            .map_err(IntoResponse::into_response)?;
    }
    valid_label("Namespace", &b.ns)?;
    valid_name(&b.name)?;
    let res_id = match b.kind.as_str() {
        "pod" => "v1/pods",
        "service" => "v1/services",
        "deployment" => "apps/v1/deployments",
        "statefulset" => "apps/v1/statefulsets",
        "daemonset" => "apps/v1/daemonsets",
        k => {
            return Err(bad_request(format!(
                "Can't forward to a {k} (pod, service or workload only)"
            ))
            .into_response())
        }
    };
    let mut wished = b.local;
    let remote = match b.remote {
        Some(p) => p,
        None => {
            let res = find_resource(&state, &b.ctx, res_id).await?;
            let client = state
                .kube
                .client(&b.ctx)
                .await
                .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
            let api = api_for(client, &res, &b.ns)?;
            let obj = tokio::time::timeout(API_TIMEOUT, api.get_opt(&b.name))
                .await
                .map_err(|_| {
                    failure(
                        StatusCode::GATEWAY_TIMEOUT,
                        &anyhow::anyhow!("timed out after 15 s"),
                    )
                })?
                .map_err(|e| api_failure(e, "read", &res, &b.ns))?
                .ok_or_else(|| not_found(format!("Not found: {} {}/{}", res.kind, b.ns, b.name)))?;
            let mut whole = obj.data.clone();
            whole["metadata"] = json!({"annotations": obj.metadata.annotations});
            let chosen = preset(&whole);
            wished = wished.or(chosen.and_then(|c| c.0));
            chosen
                .map(|c| c.1)
                .or(first_port(&b.kind, &obj.data))
                .ok_or_else(|| {
                    bad_request(format!(
                        "{} {} declares no port: enter one",
                        res.kind, b.name
                    ))
                    .into_response()
                })?
        }
    };
    let local = match wished {
        Some(p) => p,
        None => free_port().map_err(|e| failure(StatusCode::INTERNAL_SERVER_ERROR, &e.into()))?,
    };
    if !state.kube.contexts().contains(&b.ctx) {
        return Err(bad_request(format!("Unknown context: {}", b.ctx)).into_response());
    }

    let address = b
        .address
        .unwrap_or(IpAddr::from([127, 0, 0, 1]))
        .to_string();
    let mut child = Command::new("kubectl")
        .args([
            "--context",
            &b.ctx,
            "-n",
            &b.ns,
            "port-forward",
            "--address",
            &address,
        ])
        .arg(format!("{}/{}", b.kind, b.name))
        .arg(format!("{local}:{remote}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            plain(
                StatusCode::BAD_GATEWAY,
                "Could not start kubectl port-forward",
                &e.to_string(),
            )
        })?;
    let mut out = BufReader::new(child.stdout.take().expect("piped")).lines();
    let started = tokio::time::timeout(START_TIMEOUT, async {
        while let Ok(Some(line)) = out.next_line().await {
            if line.starts_with("Forwarding from") {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    if !started {
        let _ = child.start_kill();
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), e.read_to_string(&mut err)).await;
        }
        return Err(plain(
            StatusCode::BAD_GATEWAY,
            &format!("Could not forward to {}/{}", b.kind, b.name),
            err.trim(),
        ));
    }
    // keep reading stdout so kubectl never blocks on a full pipe
    tokio::spawn(async move { while let Ok(Some(_)) = out.next_line().await {} });
    let info = ForwardInfo {
        id: 0,
        ctx: b.ctx,
        ns: b.ns,
        kind: b.kind,
        name: b.name,
        local,
        remote,
        address,
        stopped: None,
    };
    Ok(Json(state.forwards.add(info, child)))
}

pub async fn list(State(state): State<AppState>) -> Json<Vec<ForwardInfo>> {
    Json(state.forwards.list())
}

pub async fn remove(State(state): State<AppState>, Path(id): Path<u64>) -> Response {
    if state.forwards.remove(id) {
        Json(json!({"message": "Port forward stopped"})).into_response()
    } else {
        not_found(format!("Port forward {id} not found"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_s_own_ports_come_first() {
        let of =
            |v: &str| preset(&json!({"metadata": {"annotations": {"k9scli.io/port-forwards": v}}}));
        assert_eq!(of("web::9000:8080"), Some((Some(9000), 8080)));
        assert_eq!(of("web::8080,admin::9"), Some((None, 8080)));
        assert_eq!(of("web::http"), None); // a name: the first declared port, then
        let made = json!({"spec": {"template": {"spec": {"containers": [{"ports": [{"containerPort": 81}]}]}}}});
        assert_eq!(first_port("deployment", &made), Some(81));
    }

    #[test]
    fn first_declared_port_of_a_pod_or_a_service() {
        let pod = json!({"spec": {"containers": [{"name": "a"}, {"name": "b", "ports": [{"containerPort": 8080}, {"containerPort": 9090}]}]}});
        assert_eq!(first_port("pod", &pod), Some(8080));
        assert_eq!(
            first_port("pod", &json!({"spec": {"containers": [{"name": "a"}]}})),
            None
        );
        assert_eq!(
            first_port(
                "service",
                &json!({"spec": {"ports": [{"port": 443, "targetPort": 8443}]}})
            ),
            Some(443)
        );
        assert_eq!(
            first_port("service", &json!({"spec": {"ports": [{"port": 70000}]}})),
            None
        );
    }
}
