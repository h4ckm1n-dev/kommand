//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! Works in namespace `kommand-it` and removes what it creates. Never point
//! this at production.

mod local;

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use k8s_openapi::api::core::v1::{ConfigMap, Namespace, ServiceAccount};
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, ObjectMeta, Patch, PatchParams, PostParams};
use serde_json::{json, Value};
use tower::ServiceExt;

const NS: &str = "kommand-it";

fn ctx() -> String {
    local::context()
}

struct App {
    router: axum::Router,
    token: String,
}

/// `settings` is the TOML body of `[clusters."<ctx>"]` (empty for defaults).
fn app(settings: &str) -> App {
    app_kube(settings, Kube::from_kubeconfig().unwrap())
}

fn app_kube(settings: &str, kube: Kube) -> App {
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let toml = format!("[clusters.\"{}\"]\n{settings}\n", ctx());
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config::parse(&toml).unwrap()),
        kube: Arc::new(kube),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    App {
        router: router(state),
        token: t,
    }
}

impl App {
    async fn send(&self, req: axum::http::request::Builder, body: Body) -> (StatusCode, Value) {
        let req = req
            .header("authorization", format!("Bearer {}", self.token))
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.send(Request::get(uri), Body::empty()).await
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.send(Request::post(uri), Body::from(body.to_string()))
            .await
    }
}

async fn cms() -> Api<ConfigMap> {
    let client = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    let nss: Api<Namespace> = Api::all(client.clone());
    if nss.get_opt(NS).await.unwrap().is_none() {
        let ns = Namespace {
            metadata: ObjectMeta {
                name: Some(NS.into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = nss.create(&PostParams::default(), &ns).await;
    }
    Api::namespaced(client, NS)
}

async fn make_cm(api: &Api<ConfigMap>, name: &str) {
    let _ = api.delete(name, &DeleteParams::default()).await;
    let cm = ConfigMap {
        metadata: ObjectMeta {
            name: Some(name.into()),
            ..Default::default()
        },
        data: Some([("k".to_string(), "v".to_string())].into()),
        ..Default::default()
    };
    api.create(&PostParams::default(), &cm).await.unwrap();
}

fn del(name: &str, confirm: Value) -> Value {
    json!({"ctx": ctx(), "res": "v1/configmaps", "ns": NS, "name": name, "confirm": confirm})
}

#[tokio::test]
#[ignore]
async fn delete_needs_confirmation_then_removes() {
    let api = cms().await;
    make_cm(&api, "act-del").await;
    let a = app("");
    let (st, body) = a
        .post(
            "/v1/actions/delete",
            del("act-del", json!({"confirmed": false})),
        )
        .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED, "{body}");
    assert!(api.get_opt("act-del").await.unwrap().is_some());

    let (st, body) = a
        .post(
            "/v1/actions/delete",
            del("act-del", json!({"confirmed": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        body["message"],
        format!("Deleted: ConfigMap {NS}/act-del on {}", ctx())
    );
    // Deletion of a ConfigMap is immediate (no finalizers).
    assert!(api.get_opt("act-del").await.unwrap().is_none());
}

#[tokio::test]
#[ignore]
async fn delete_refused_when_read_only() {
    let api = cms().await;
    make_cm(&api, "act-ro").await;
    let a = app("mode = \"read-only\"");
    let (st, body) = a
        .post(
            "/v1/actions/delete",
            del("act-ro", json!({"confirmed": true})),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{body}");
    assert!(body["message"].as_str().unwrap().starts_with("Read-only"));
    assert!(api.get_opt("act-ro").await.unwrap().is_some());
    api.delete("act-ro", &DeleteParams::default())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore]
async fn delete_on_prod_requires_typed_name() {
    let api = cms().await;
    make_cm(&api, "act-prod").await;
    let a = app("prod = true");
    let (st, body) = a
        .post(
            "/v1/actions/delete",
            del("act-prod", json!({"confirmed": true, "typed": "wrong"})),
        )
        .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED, "{body}");
    assert_eq!(body["expect"], "act-prod");
    assert!(api.get_opt("act-prod").await.unwrap().is_some());

    let (st, body) = a
        .post(
            "/v1/actions/delete",
            del("act-prod", json!({"typed": "act-prod"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(api.get_opt("act-prod").await.unwrap().is_none());
}

#[tokio::test]
#[ignore]
async fn delete_missing_is_404_already_deleted() {
    cms().await;
    let a = app("");
    let (st, body) = a
        .post(
            "/v1/actions/delete",
            del("act-nope", json!({"confirmed": true})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body["message"],
        format!("Already deleted: ConfigMap {NS}/act-nope")
    );
}

#[tokio::test]
#[ignore]
async fn terminal_policy_and_argv() {
    let term =
        |kind: &str| json!({"ctx": ctx(), "ns": NS, "pod": "p", "container": "c", "kind": kind});
    let shell = json!({"ctx": ctx(), "ns": NS, "name": "p"});
    // Read-only: shell refused, logs allowed.
    let ro = app("mode = \"read-only\"");
    let (st, body) = ro.post("/v1/shell/pod", shell.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{body}");
    let (st, body) = ro.post("/v1/actions/terminal", term("logs")).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let argv: Vec<&str> = body["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        argv,
        [
            "kubectl",
            "--context",
            &ctx(),
            "-n",
            NS,
            "logs",
            "-f",
            "--tail=500",
            "p",
            "-c",
            "c"
        ]
    );

    // Prod: shell needs the typed pod name.
    let p = app("prod = true");
    let (st, body) = p.post("/v1/shell/pod", shell.clone()).await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED, "{body}");
    assert_eq!(body["expect"], "p");
}

#[tokio::test]
#[ignore]
async fn yaml_strips_managed_fields_and_describe_works() {
    let api = cms().await;
    make_cm(&api, "act-yaml").await;
    let a = app("");
    let uri = format!(
        "/v1/object?ctx={}&res=v1/configmaps&ns={NS}&name=act-yaml",
        ctx()
    );
    let (st, body) = a.get(&uri).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let yaml = body["yaml"].as_str().unwrap();
    assert!(yaml.contains("kind: ConfigMap"), "{yaml}");
    assert!(yaml.contains("act-yaml"));
    assert!(!yaml.contains("managedFields"), "{yaml}");

    let uri = uri.replace("/v1/object", "/v1/describe");
    let (st, body) = a.get(&uri).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body["text"].as_str().unwrap().contains("act-yaml"));

    // Unknown object: 404 with a plain message.
    let (st, body) = a.get(&uri.replace("act-yaml", "act-nope")).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{body}");
    api.delete("act-yaml", &DeleteParams::default())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore]
async fn describe_does_not_prefix_match() {
    let api = cms().await;
    make_cm(&api, "act-pref-exists").await;
    let a = app("");
    let uri = format!(
        "/v1/describe?ctx={}&res=v1/configmaps&ns={NS}&name=act-pref",
        ctx()
    );
    let (st, body) = a.get(&uri).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{body}");
    assert!(body["message"].as_str().unwrap().starts_with("Not found"));
    api.delete("act-pref-exists", &DeleteParams::default())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore]
async fn delete_without_rbac_is_403_acces_refuse() {
    let api = cms().await;
    make_cm(&api, "act-rbac").await;
    let sas: Api<ServiceAccount> = Api::namespaced(api.clone().into_client(), NS);
    if sas.get_opt("nodel").await.unwrap().is_none() {
        let sa = ServiceAccount {
            metadata: ObjectMeta {
                name: Some("nodel".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        sas.create(&PostParams::default(), &sa).await.unwrap();
    }
    // Same cluster, same credentials, but impersonating a SA with no rights.
    let mut kc = kube::config::Kubeconfig::read().unwrap();
    let c = kc
        .contexts
        .iter()
        .find(|c| c.name == ctx())
        .unwrap()
        .clone();
    let user = c.context.as_ref().unwrap().user.clone().unwrap();
    let mut au = kc
        .auth_infos
        .iter()
        .find(|a| a.name == user)
        .unwrap()
        .clone();
    au.name = "kit-nodel".into();
    au.auth_info.as_mut().unwrap().impersonate = Some(format!("system:serviceaccount:{NS}:nodel"));
    let mut nc = c.clone();
    nc.name = "kit-nodel".into();
    nc.context.as_mut().unwrap().user = Some("kit-nodel".into());
    kc.auth_infos.push(au);
    kc.contexts.push(nc);

    let a = app_kube("", Kube::new(kc));
    let body = json!({"ctx": "kit-nodel", "res": "v1/configmaps", "ns": NS,
        "name": "act-rbac", "confirm": {"confirmed": true}});
    let (st, body) = a.post("/v1/actions/delete", body).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("Access denied: delete ConfigMap in kommand-it"),
        "{body}"
    );
    assert!(body["raw"].is_string());
    api.delete("act-rbac", &DeleteParams::default())
        .await
        .unwrap();
    sas.delete("nodel", &DeleteParams::default()).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn delete_with_finalizer_is_started_not_done() {
    let api = cms().await;
    make_cm(&api, "act-fin").await;
    let patch = json!({"metadata": {"finalizers": ["kommand.test/hold"]}});
    api.patch("act-fin", &PatchParams::default(), &Patch::Merge(&patch))
        .await
        .unwrap();
    let a = app("");
    let (st, body) = a
        .post(
            "/v1/actions/delete",
            del("act-fin", json!({"confirmed": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        body["message"],
        format!(
            "Deletion started (waiting for finalizers): ConfigMap {NS}/act-fin on {}",
            ctx()
        )
    );
    // Cleanup: drop the finalizer so the object can go.
    let patch = json!({"metadata": {"finalizers": null}});
    api.patch("act-fin", &PatchParams::default(), &Patch::Merge(&patch))
        .await
        .unwrap();
    assert!(api.get_opt("act-fin").await.unwrap().is_none());
}
