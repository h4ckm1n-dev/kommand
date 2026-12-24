//! Read-only object views: YAML and `kubectl describe`.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use kube::api::{Api, DynamicObject};
use serde::Deserialize;
use serde_json::json;
use tokio::process::Command;

use crate::secrets;
use crate::{
    discovery::ResourceInfo,
    server::{bad_request, failure, find_resource, AppState},
};

pub const API_TIMEOUT: Duration = Duration::from_secs(15);
const DESCRIBE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
pub struct ObjectQuery {
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
    /// A Secret's values, masked otherwise.
    #[serde(default)]
    reveal: bool,
    /// With managedFields: who last wrote each field.
    #[serde(default)]
    pub managed: bool,
}

fn invalid(message: String) -> Response {
    bad_request(message).into_response()
}

/// Namespace, pod, container: DNS-1123 label (lowercase alphanumerics and
/// `-`, alphanumeric at both ends, at most 63 characters).
pub fn valid_label(what: &str, v: &str) -> Result<(), Response> {
    let b = v.as_bytes();
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let ok = !b.is_empty()
        && b.len() <= 63
        && alnum(b[0])
        && alnum(b[b.len() - 1])
        && b.iter().all(|&c| alnum(c) || c == b'-');
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("Invalid {what}: {v:?}")))
    }
}

/// Pod: DNS-1123 subdomain, as Kubernetes checks pod names (at most 253
/// characters, dot-separated labels of lowercase alphanumerics and `-`, each
/// alphanumeric at both ends). Static pods are named after their node, which
/// may be a FQDN (`kube-apiserver-node1.example.com`).
pub fn valid_subdomain(what: &str, v: &str) -> Result<(), Response> {
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let ok = !v.is_empty()
        && v.len() <= 253
        && v.split('.').all(|part| {
            let b = part.as_bytes();
            !b.is_empty()
                && alnum(b[0])
                && alnum(b[b.len() - 1])
                && b.iter().all(|&c| alnum(c) || c == b'-')
        });
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("Invalid {what}: {v:?}")))
    }
}

/// Object name: `[A-Za-z0-9._:-]`, never a flag, safe as one URL path segment
/// and as a kubectl argument. Looser than DNS-1123 because some kinds use `:`
/// (`system:controller:foo`).
pub fn valid_name(v: &str) -> Result<(), Response> {
    let ok = !v.is_empty()
        && v.len() <= 253
        && v != "."
        && v != ".."
        && !v.starts_with('-')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'));
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("Invalid name: {v:?}")))
    }
}

/// Before any cluster call: the name, and the namespace when one is given.
pub(crate) fn valid_input(ns: &str, name: &str) -> Result<(), Response> {
    valid_name(name)?;
    if !ns.is_empty() {
        valid_label("Namespace", ns)?;
    }
    Ok(())
}

/// Once the kind is known: namespaced kinds need a valid namespace.
pub(crate) fn valid_target(res: &ResourceInfo, ns: &str, name: &str) -> Result<(), Response> {
    valid_name(name)?;
    if res.namespaced {
        valid_label("Namespace", ns)?;
    }
    Ok(())
}

/// Map a failed cluster call to a plain response; 403 and 409/422
/// keep their status instead of looking like a dead cluster.
pub(crate) fn api_failure(e: kube::Error, verb: &str, res: &ResourceInfo, ns: &str) -> Response {
    if let kube::Error::Api(st) = &e {
        let raw = format!("{e:#}");
        let (code, message) = match st.code {
            403 => (
                StatusCode::FORBIDDEN,
                if res.namespaced {
                    format!("Access denied: {verb} {} in {ns}", res.kind)
                } else {
                    format!("Access denied: {verb} {}", res.kind)
                },
            ),
            400 | 409 | 422 => (
                StatusCode::from_u16(st.code).unwrap_or(StatusCode::CONFLICT),
                format!("Refused by the cluster: {}", st.message),
            ),
            _ => return failure(StatusCode::BAD_GATEWAY, &e.into()),
        };
        return (code, Json(json!({"message": message, "raw": raw}))).into_response();
    }
    failure(StatusCode::BAD_GATEWAY, &e.into())
}

/// `Api` for one object of a discovered resource; namespaced kinds need `ns`.
pub(crate) fn api_for(
    client: kube::Client,
    res: &ResourceInfo,
    ns: &str,
) -> Result<Api<DynamicObject>, Response> {
    let ar = res.api_resource();
    if !res.namespaced {
        return Ok(Api::all_with(client, &ar));
    }
    if ns.is_empty() {
        return Err(bad_request(format!("{} needs a namespace", res.kind)).into_response());
    }
    Ok(Api::namespaced_with(client, ns, &ar))
}

/// Every object of a kind, in `ns` or everywhere (""), by pages, without managedFields unless
/// `managed`.
pub(crate) async fn list_all(
    client: kube::Client,
    ar: &kube::discovery::ApiResource,
    ns: &str,
    managed: bool,
) -> Result<Vec<serde_json::Value>, Response> {
    list_kept(client, ar, ns, managed, 500, |v| v).await
}

/// The same, `limit` at a time, keeping of each object only what `keep` makes of it: some are 200 KB.
pub(crate) async fn list_kept(
    client: kube::Client,
    ar: &kube::discovery::ApiResource,
    ns: &str,
    managed: bool,
    limit: u32,
    keep: impl Fn(serde_json::Value) -> serde_json::Value,
) -> Result<Vec<serde_json::Value>, Response> {
    let api: Api<DynamicObject> = if ns.is_empty() {
        Api::all_with(client, ar)
    } else {
        Api::namespaced_with(client, ns, ar)
    };
    let mut lp = kube::api::ListParams::default().limit(limit);
    let mut out = Vec::new();
    loop {
        let page = tokio::time::timeout(API_TIMEOUT, api.list(&lp))
            .await
            .map_err(|_| {
                failure(
                    StatusCode::GATEWAY_TIMEOUT,
                    &anyhow::anyhow!("timed out after 15 s"),
                )
            })?
            .map_err(|e| match &e {
                kube::Error::Api(st) if st.code == 403 => plain(
                    StatusCode::FORBIDDEN,
                    &format!("Access denied: list {}", ar.kind),
                    &e.to_string(),
                ),
                _ => failure(StatusCode::BAD_GATEWAY, &e.into()),
            })?;
        for mut o in page.items {
            if !managed {
                o.metadata.managed_fields = None;
            }
            out.push(keep(serde_json::to_value(o).unwrap_or_default()));
        }
        match page.metadata.continue_.filter(|c| !c.is_empty()) {
            Some(c) => lp = lp.continue_token(&c),
            None => return Ok(out),
        }
    }
}

pub(crate) fn not_found(message: String) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"message": message, "raw": message})),
    )
        .into_response()
}

/// `<ns>/<name>`, or just `<name>` for cluster-scoped kinds.
pub(crate) fn label(res: &ResourceInfo, ns: &str, name: &str) -> String {
    if res.namespaced {
        format!("{} {ns}/{name}", res.kind)
    } else {
        format!("{} {name}", res.kind)
    }
}

pub async fn object(
    State(state): State<AppState>,
    Query(q): Query<ObjectQuery>,
) -> Result<Json<serde_json::Value>, Response> {
    valid_input(&q.ns, &q.name)?;
    let res = find_resource(&state, &q.ctx, &q.res).await?;
    valid_target(&res, &q.ns, &q.name)?;
    let client = state
        .kube
        .client(&q.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let api = api_for(client, &res, &q.ns)?;
    let got = tokio::time::timeout(API_TIMEOUT, api.get_opt(&q.name))
        .await
        .map_err(|_| {
            failure(
                StatusCode::GATEWAY_TIMEOUT,
                &anyhow::anyhow!("timed out after 15 s"),
            )
        })?
        .map_err(|e| api_failure(e, "read", &res, &q.ns))?;
    let Some(mut obj) = got else {
        return Err(not_found(format!(
            "Not found: {}",
            label(&res, &q.ns, &q.name)
        )));
    };
    if !q.managed {
        obj.metadata.managed_fields = None;
    }
    if secrets::is_secret(&res) {
        obj = if q.reveal {
            secrets::reveal(obj)
        } else {
            secrets::mask(obj, &[])
        };
    }
    let yaml = serde_yaml::to_string(&obj)
        .map_err(|e| failure(StatusCode::INTERNAL_SERVER_ERROR, &e.into()))?;
    Ok(Json(json!({ "yaml": yaml })))
}

pub(crate) fn plain(status: StatusCode, message: &str, raw: &str) -> Response {
    (status, Json(json!({"message": message, "raw": raw}))).into_response()
}

pub async fn describe(
    State(state): State<AppState>,
    Query(q): Query<ObjectQuery>,
) -> Result<Json<serde_json::Value>, Response> {
    valid_input(&q.ns, &q.name)?;
    let res = find_resource(&state, &q.ctx, &q.res).await?;
    valid_target(&res, &q.ns, &q.name)?;
    let kind = if res.group.is_empty() {
        res.plural.clone()
    } else {
        format!("{}.{}", res.plural, res.group)
    };
    let mut args: Vec<String> = [
        "--context",
        &q.ctx,
        "describe",
        // One `type/name` argument: `describe TYPE NAME` would prefix-match.
        &format!("{kind}/{}", q.name),
    ]
    .map(String::from)
    .into();
    if res.namespaced {
        args.extend(["-n".into(), q.ns.clone()]);
    }
    let out = kubectl(&args, None, DESCRIBE_TIMEOUT, "kubectl describe").await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if stderr.contains("NotFound") {
            return Err(not_found(format!(
                "Not found: {}",
                label(&res, &q.ns, &q.name)
            )));
        }
        return Err(plain(
            StatusCode::BAD_GATEWAY,
            "kubectl describe failed",
            &stderr,
        ));
    }
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    if secrets::is_secret(&res) {
        text = secrets::describe(&text);
    }
    Ok(Json(json!({ "text": text })))
}

pub(crate) async fn kubectl(
    args: &[String],
    stdin: Option<&str>,
    timeout: Duration,
    what: &str,
) -> Result<std::process::Output, Response> {
    tool("kubectl", args, stdin, timeout, what).await
}

/// Runs one of the user's tools (kubectl, helm…, from the PATH launchd got) with `stdin` piped
/// in; a missing tool, a failed spawn or the timeout come back in plain words.
pub(crate) async fn tool(
    bin: &str,
    args: &[String],
    stdin: Option<&str>,
    timeout: Duration,
    what: &str,
) -> Result<std::process::Output, Response> {
    tool_with(bin, args, stdin, timeout, what, None).await
}

/// `env`: a variable of its own.
pub(crate) async fn tool_with(
    bin: &str,
    args: &[String],
    stdin: Option<&str>,
    timeout: Duration,
    what: &str,
    env: Option<(&str, &str)>,
) -> Result<std::process::Output, Response> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .envs(env)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let run = async {
        let mut child = cmd.spawn()?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            // a tool that stops before reading it all says why on stderr
            match pipe.write_all(text.as_bytes()).await {
                Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => return Err(e),
                _ => {}
            }
        }
        child.wait_with_output().await
    };
    match tokio::time::timeout(timeout, run).await {
        Err(_) => Err(plain(
            StatusCode::GATEWAY_TIMEOUT,
            &format!("{what} timed out after {} s", timeout.as_secs()),
            &format!("timeout {} s", timeout.as_secs()),
        )),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Err(plain(
            StatusCode::BAD_GATEWAY,
            &format!("{bin} not found in the PATH"),
            &e.to_string(),
        )),
        Ok(Err(e)) => Err(plain(
            StatusCode::BAD_GATEWAY,
            &format!("Could not start {bin}"),
            &e.to_string(),
        )),
        Ok(Ok(o)) => Ok(o),
    }
}
