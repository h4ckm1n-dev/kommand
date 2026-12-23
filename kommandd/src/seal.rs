//! Sealing a Secret for sealed-secrets, with `kubeseal`. Whoever holds the private key reads the
//! values, and any namespace can hold a Service that looks like the controller. So: one candidate or none,
//! its certificate fetched once and shown, sealed with that very certificate, and accepted by the user the
//! first time and whenever it changes. `sealed_secrets` in kommandd.toml names the controller instead.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::{api::core::v1::Service, ByteString};
use kube::api::{Api, ListParams};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    objects::{not_found, plain, tool, valid_label, valid_subdomain, API_TIMEOUT},
    ops::timeout_failure,
    secrets,
    server::{bad_request, failure, known_ctx, AppState},
};

const SEAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Where kubeseal itself looks when told nothing.
const DEFAULT: (&str, &str) = ("kube-system", "sealed-secrets-controller");

fn down(e: anyhow::Error) -> Response {
    failure(StatusCode::BAD_GATEWAY, &e)
}

/// `namespace/service`
pub fn split(s: &str) -> Option<(&str, &str)> {
    let (ns, name) = s.split_once('/')?;
    (valid_label("", ns).is_ok() && valid_label("", name).is_ok()).then_some((ns, name))
}

// ---- the certificate ---------------------------------------------------------------------------

/// The first certificate of a PEM file, alone (the one kubeseal uses), and its SHA-256 fingerprint.
pub fn certificate(pem: &str) -> Option<(String, String)> {
    const END: &str = "-----END CERTIFICATE-----";
    let from = pem.find("-----BEGIN CERTIFICATE-----")?;
    let to = from + pem[from..].find(END)? + END.len();
    let pem = &pem[from..to];
    let b64: String = pem.lines().filter(|l| !l.starts_with("---")).collect();
    let der: ByteString = serde_json::from_value(b64.trim().into()).ok()?;
    let sum = ring::digest::digest(&ring::digest::SHA256, &der.0);
    let hex: Vec<String> = sum.as_ref().iter().map(|b| format!("{b:02X}")).collect();
    (!der.0.is_empty()).then(|| (format!("{pem}\n"), hex.join(":")))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trust {
    /// `namespace/service`
    controller: String,
    fingerprint: String,
}

/// Which controller, of the Services that look like one. Several: no way to tell the real one.
pub fn choose(mut found: Vec<(String, String)>) -> Result<Option<(String, String)>, String> {
    found.retain(|(_, n)| !n.ends_with("-metrics"));
    found.sort();
    found.dedup();
    if found.len() > 1 {
        let l: Vec<String> = found.iter().map(|(ns, n)| format!("{ns}/{n}")).collect();
        return Err(format!(
            "Several services look like the sealed-secrets controller: {}. Only one is right: name it in kommandd.toml (sealed_secrets = \"namespace/service\")",
            l.join(", ")
        ));
    }
    Ok(found.pop())
}

async fn in_time<T>(
    f: impl std::future::Future<Output = Result<T, kube::Error>>,
) -> Result<Result<T, kube::Error>, Response> {
    tokio::time::timeout(API_TIMEOUT, f)
        .await
        .map_err(|_| timeout_failure())
}

/// The controller's certificate as it is now, and who that is.
async fn fetch(state: &AppState, ctx: &str) -> Result<(String, Trust), Response> {
    let client = state.kube.client(ctx).await.map_err(down)?;
    let config = state.config();
    let settings = config.clusters.get(ctx);
    let (ns, name) = match settings.and_then(|c| split(c.sealed_secrets.as_deref()?)) {
        Some((ns, name)) => (ns.to_string(), name.to_string()),
        None => {
            // its name depends on how it was installed
            let lp = ListParams::default().labels("app.kubernetes.io/name=sealed-secrets");
            let all: Api<Service> = Api::all(client.clone());
            let usual: Api<Service> = Api::namespaced(client.clone(), DEFAULT.0);
            let (all, usual) =
                tokio::try_join!(in_time(all.list(&lp)), in_time(usual.get_opt(DEFAULT.1)))?;
            // not all of them seen: another candidate could hide there
            let (all, usual) = match (all, usual) {
                (Ok(a), Ok(u)) => (a, u),
                (Err(e), _) | (_, Err(e)) => {
                    let m = "Can't look for the sealed-secrets controller: name it in kommandd.toml (sealed_secrets = \"namespace/service\")";
                    return Err(plain(StatusCode::BAD_GATEWAY, m, &e.to_string()));
                }
            };
            let found = all.items.into_iter().chain(usual);
            let found = found.filter_map(|s| Some((s.metadata.namespace?, s.metadata.name?)));
            choose(found.collect())
                .map_err(|m| plain(StatusCode::CONFLICT, &m, ""))?
                .ok_or_else(|| {
                    not_found("No sealed-secrets controller found on this cluster".into())
                })?
        }
    };
    let services: Api<Service> = Api::namespaced(client.clone(), &ns);
    let port = in_time(services.get(&name)).await?.ok();
    let port = port
        .and_then(|s| s.spec?.ports?.into_iter().next()?.name)
        .unwrap_or_default();
    let path = format!("/api/v1/namespaces/{ns}/services/http:{name}:{port}/proxy/v1/cert.pem");
    let req = http::Request::get(path)
        .body(Vec::new())
        .map_err(|e| down(e.into()))?;
    let controller = format!("{ns}/{name}");
    let pem = in_time(client.request_text(req)).await?.map_err(|e| {
        let m = format!("{controller} does not give its certificate");
        plain(StatusCode::BAD_GATEWAY, &m, &e.to_string())
    })?;
    let (pem, fingerprint) = certificate(&pem).ok_or_else(|| {
        let m = format!("{controller} did not answer with a certificate");
        plain(StatusCode::BAD_GATEWAY, &m, "")
    })?;
    let t = Trust {
        controller,
        fingerprint,
    };
    Ok((pem, t))
}

// ---- what the user accepted --------------------------------------------------------------------

type Accepted = BTreeMap<String, Trust>;
static FILE: Mutex<()> = Mutex::new(());

fn file(state: &AppState) -> PathBuf {
    let home = state.config().home.join("kommandd");
    home.join("sealed-secrets.json")
}

/// An unreadable file means nothing was accepted: the question is asked again.
fn accepted(path: &Path) -> Accepted {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn accept(path: &Path, ctx: &str, t: &Trust) -> std::io::Result<()> {
    let _one = FILE.lock().unwrap();
    let mut all = accepted(path);
    all.insert(ctx.into(), t.clone());
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let new = path.with_extension("new");
    std::fs::write(&new, serde_json::to_string_pretty(&all)?)?;
    std::fs::rename(new, path)
}

/// `trusted`: named by the configuration, or accepted before with this very certificate.
fn view(state: &AppState, ctx: &str, t: &Trust) -> (bool, Value) {
    let config = state.config();
    let named = config.clusters.get(ctx);
    let named = named.is_some_and(|c| c.sealed_secrets.is_some());
    let before = accepted(&file(state)).remove(ctx);
    let trusted = named || before.as_ref() == Some(t);
    let v = json!({
        "controller": t.controller, "fingerprint": t.fingerprint, "trusted": trusted,
        "previous": before.filter(|b| b != t),
    });
    (trusted, v)
}

#[derive(Deserialize)]
pub struct ControllerQuery {
    ctx: String,
}

/// Who would be able to read what is sealed.
pub async fn controller(
    State(state): State<AppState>,
    Query(q): Query<ControllerQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    let (_, t) = fetch(&state, &q.ctx).await?;
    Ok(Json(view(&state, &q.ctx, &t).1))
}

// ---- sealing -----------------------------------------------------------------------------------

/// No `Debug`: it holds clear values.
#[derive(Deserialize)]
pub struct SealBody {
    ctx: String,
    ns: String,
    name: String,
    values: BTreeMap<String, String>,
    #[serde(default)]
    scope: Scope,
    /// A certificate file of the user's, instead of the controller's.
    #[serde(default)]
    cert: String,
    /// The controller and certificate the user was shown and accepts.
    accept: Option<Trust>,
}

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    /// Only under this name, in this namespace.
    #[default]
    Strict,
    NamespaceWide,
    ClusterWide,
}

/// kubeseal gets the certificate shown, never a cluster to ask again.
pub fn seal_args(scope: Scope, cert: &str) -> Vec<String> {
    let scope = match scope {
        Scope::Strict => "strict",
        Scope::NamespaceWide => "namespace-wide",
        Scope::ClusterWide => "cluster-wide",
    };
    ["--format", "yaml", "--scope", scope, "--cert", cert]
        .map(String::from)
        .into()
}

/// A file for kubeseal, gone with it. A certificate is public.
struct CertFile(PathBuf);
impl CertFile {
    fn new(pem: &str) -> std::io::Result<Self> {
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(|e| std::io::Error::other(e.to_string()))?;
        let name = format!("kommand-{:016x}.pem", u64::from_ne_bytes(id));
        let f = CertFile(std::env::temp_dir().join(name));
        std::fs::File::create_new(&f.0)?.write_all(pem.as_bytes())?;
        Ok(f)
    }
}
impl Drop for CertFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The SealedSecret to commit, and for whom it is. A read: only the controller's public key is asked to
/// the cluster. The clear values go to kubeseal's stdin, and nowhere else.
pub async fn seal(
    State(state): State<AppState>,
    Json(b): Json<SealBody>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &b.ctx)?;
    valid_label("Namespace", &b.ns)?;
    valid_subdomain("Secret", &b.name)?;
    let refuse = |m: String| bad_request(m).into_response();
    if b.values.is_empty() {
        return Err(refuse("No value to seal".into()));
    }
    let good = |k: &String| {
        !k.is_empty()
            && k.len() <= 253
            && k.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
    };
    if let Some(k) = b.values.keys().find(|k| !good(k)) {
        return Err(refuse(format!(
            "Invalid key: {k:?} (letters, digits, - _ .)"
        )));
    }
    let (pem, by) = if b.cert.is_empty() {
        let (pem, t) = fetch(&state, &b.ctx).await?;
        let (trusted, mut v) = view(&state, &b.ctx, &t);
        if !trusted {
            if b.accept.as_ref() != Some(&t) {
                v["message"] = "Check the controller and the fingerprint of its certificate, then accept them: it alone will be able to read these values".into();
                return Err((StatusCode::CONFLICT, Json(v)).into_response());
            }
            accept(&file(&state), &b.ctx, &t).map_err(|e| down(e.into()))?;
        }
        (pem, json!(t))
    } else {
        if !b.cert.starts_with('/') {
            return Err(refuse("Certificate: an absolute path".into()));
        }
        let text = std::fs::read_to_string(&b.cert)
            .map_err(|e| refuse(format!("Unreadable certificate: {e}")))?;
        let (pem, fingerprint) = certificate(&text)
            .ok_or_else(|| refuse("This file is not a PEM certificate".into()))?;
        (
            pem,
            json!({"controller": b.cert, "fingerprint": fingerprint}),
        )
    };
    let secret = json!({
        "apiVersion": "v1", "kind": "Secret", "type": "Opaque",
        "metadata": {"name": b.name, "namespace": b.ns}, "stringData": b.values,
    });
    let cert = CertFile::new(&pem).map_err(|e| down(e.into()))?;
    let args = seal_args(b.scope, &cert.0.to_string_lossy());
    let stdin = secret.to_string();
    let out = tool("kubeseal", &args, Some(&stdin), SEAL_TIMEOUT, "kubeseal").await?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() || !text.contains("kind: SealedSecret") {
        let raw = String::from_utf8_lossy(&out.stderr);
        let raw = secrets::hide(raw.trim(), b.values.values().map(String::as_str));
        return Err(plain(StatusCode::BAD_GATEWAY, "kubeseal refused", &raw));
    }
    Ok(Json(json!({ "yaml": text, "by": by })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_services_that_look_like_the_controller_are_one_too_many() {
        let f = |l: &[(&str, &str)]| {
            choose(
                l.iter()
                    .map(|(a, b)| (a.to_string(), b.to_string()))
                    .collect(),
            )
        };
        assert_eq!(f(&[]).unwrap(), None);
        let one = Some(("sealed".to_string(), "ctl".to_string()));
        assert_eq!(
            f(&[
                ("sealed", "ctl"),
                ("sealed", "ctl-metrics"),
                ("sealed", "ctl")
            ])
            .unwrap(),
            one
        );
        let e = f(&[("sealed", "ctl"), ("tenant", "ctl")]).unwrap_err();
        assert!(e.contains("sealed/ctl, tenant/ctl"), "{e}");
    }

    #[test]
    fn a_fingerprint_is_the_certificate_s_not_the_file_s() {
        // sha256("abc"), a known sum
        let pem = "text\n-----BEGIN CERTIFICATE-----\nYWJj\n-----END CERTIFICATE-----\n";
        let (one, f) = certificate(&format!(
            "{pem}-----BEGIN CERTIFICATE-----\nYQ==\n-----END CERTIFICATE-----\n"
        ))
        .unwrap();
        assert!(
            f.starts_with("BA:78:16:BF") && f.ends_with("15:AD") && f.len() == 95,
            "{f}"
        );
        assert_eq!(one.matches("BEGIN").count(), 1);
        for bad in [
            "",
            "<html>",
            "-----BEGIN CERTIFICATE-----\n!\n-----END CERTIFICATE-----",
        ] {
            assert_eq!(certificate(bad), None);
        }
    }

    #[test]
    fn seal_arguments_never_hold_a_value() {
        assert_eq!(
            seal_args(Scope::ClusterWide, "/pub.pem"),
            [
                "--format",
                "yaml",
                "--scope",
                "cluster-wide",
                "--cert",
                "/pub.pem"
            ]
        );
    }

    #[test]
    fn the_controller_s_name_in_the_configuration_is_checked() {
        let c =
            |v: &str| crate::config::parse(&format!("[clusters.a]\nsealed_secrets = \"{v}\"\n"));
        assert!(c("sealed/ctl").is_ok());
        assert!(c("ctl").is_err() && c("a/b/c").is_err() && c("a/../x").is_err());
    }
}
