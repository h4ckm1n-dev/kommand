//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! Scale, restart, rollout history/undo, edit (dry-run diff then replace) and a
//! port-forward, on a Deployment in namespace `kommand-it-ops`, deleted after.
//! Never point this at production.

mod local;

use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use k8s_openapi::api::{apps::v1::Deployment, core::v1::Namespace};
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use serde_json::{json, Value};
use tower::ServiceExt;

const NS: &str = "kommand-it-ops";

fn ctx() -> String {
    local::context()
}

struct App {
    router: axum::Router,
    token: String,
}

fn app(settings: &str) -> App {
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let toml = format!("[clusters.\"{}\"]\n{settings}\n", ctx());
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config::parse(&toml).unwrap()),
        kube: Arc::new(Kube::from_kubeconfig().unwrap()),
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

fn target(extra: Value) -> Value {
    let mut t = json!({"ctx": ctx(), "res": "apps/v1/deployments", "ns": NS, "name": "web",
        "confirm": {"confirmed": true}});
    t.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    t
}

#[tokio::test]
#[ignore]
async fn scale_restart_edit_undo_and_forward() {
    let client = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    let nss: Api<Namespace> = Api::all(client.clone());
    let _ = nss
        .create(
            &PostParams::default(),
            &serde_json::from_value(json!({"metadata": {"name": NS}})).unwrap(),
        )
        .await;
    let deps: Api<Deployment> = Api::namespaced(client.clone(), NS);
    let d: Deployment = serde_json::from_value(json!({
        "metadata": {"name": "web"},
        "spec": {"replicas": 1, "selector": {"matchLabels": {"app": "web"}},
          "template": {"metadata": {"labels": {"app": "web"}}, "spec": {"containers": [{
            "name": "web", "image": "busybox:1.36",
            "command": ["sh", "-c", "mkdir -p /w && echo kommand-ok > /w/index.html && exec httpd -f -p 8080 -h /w"],
            "ports": [{"containerPort": 8080}]}]}}}
    }))
    .unwrap();
    let _ = deps.delete("web", &DeleteParams::default()).await;
    deps.create(&PostParams::default(), &d).await.unwrap();

    let a = app("");
    // read-only refuses before touching the cluster
    let (st, _) = app("mode = \"read-only\"")
        .post("/v1/actions/scale", target(json!({"replicas": 2})))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // a pod can't be scaled
    let (st, body) = a
        .post(
            "/v1/actions/scale",
            target(json!({"res": "v1/pods", "replicas": 2})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");

    let (st, body) = a
        .post("/v1/actions/scale", target(json!({"replicas": 2})))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(deps.get("web").await.unwrap().spec.replicas, Some(2));

    let (st, body) = a.post("/v1/actions/restart", target(json!({}))).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let ann = deps
        .get("web")
        .await
        .unwrap()
        .spec
        .template
        .metadata
        .unwrap()
        .annotations
        .unwrap();
    assert!(ann.contains_key("kubectl.kubernetes.io/restartedAt"));

    // edit: dry-run diff, nothing changes; then the replace
    let (_, obj) = a
        .get(&format!(
            "/v1/object?ctx={}&res=apps/v1/deployments&ns={NS}&name=web",
            ctx()
        ))
        .await;
    let base = obj["yaml"].as_str().unwrap().to_string();
    let yaml = base.replace("replicas: 2", "replicas: 3");
    let (st, body) = a
        .post(
            "/v1/actions/apply",
            target(json!({"yaml": yaml, "base": base, "dry_run": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let diff = body["diff"].as_str().unwrap();
    assert!(diff.contains("-  replicas: 2\n+  replicas: 3"), "{diff}");
    assert_eq!(
        deps.get("web").await.unwrap().spec.replicas,
        Some(2),
        "dry run"
    );
    let (st, body) = a
        .post(
            "/v1/actions/apply",
            target(json!({"yaml": yaml, "base": base})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(deps.get("web").await.unwrap().spec.replicas, Some(3));
    // the same edit again: the live spec moved on from its base (2 → 3): 409, not an overwrite
    let (st, body) = a
        .post(
            "/v1/actions/apply",
            target(json!({"yaml": yaml, "base": base})),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");

    let (st, body) = a
        .get(&format!(
            "/v1/rollout?ctx={}&res=apps/v1/deployments&ns={NS}&name=web",
            ctx()
        ))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(
        body["text"].as_str().unwrap().contains("REVISION"),
        "{body}"
    );
    // several at once: one recreated since it was marked is refused, the one marked is changed
    let uid = deps.get("web").await.unwrap().metadata.uid.unwrap();
    for (uid, failed) in [("another", 1), (uid.as_str(), 0)] {
        let items = json!([{"ns": NS, "name": "web", "uid": uid}]);
        let many = target(json!({"action": "scale", "replicas": 1, "items": items}));
        let (st, body) = a.post("/v1/actions/many", many).await;
        assert_eq!(
            (st, &body["failed"]),
            (StatusCode::OK, &json!(failed)),
            "{body}"
        );
        let replicas = deps.get("web").await.unwrap().spec.replicas;
        assert_eq!(replicas, Some(if failed == 1 { 3 } else { 1 }), "{body}");
    }

    // YAML: an object goes where it says, whatever the namespace shown; one that says nothing goes there
    let cm = |meta: &str| format!("apiVersion: v1\nkind: ConfigMap\nmetadata: {{{meta}}}\n---\n");
    let yaml = cm(&format!("name: said, namespace: {NS}"))
        + &cm("name: unsaid, labels: {kommand-it: ops}");
    let files = |more: Value| {
        let mut b =
            json!({"ctx": ctx(), "ns": "default", "yaml": yaml, "confirm": {"confirmed": true}});
        b.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        b
    };
    let (st, plan) = a.post("/v1/files", files(json!({"dry_run": true}))).await;
    assert_eq!(
        (st, &plan["warning"]),
        (StatusCode::OK, &Value::Null),
        "{plan}"
    );
    let digest = &plan["digest"];
    let (st, body) = a.post("/v1/files", files(json!({"digest": digest}))).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let maps =
        |ns: &str| Api::<k8s_openapi::api::core::v1::ConfigMap>::namespaced(client.clone(), ns);
    assert!(maps(NS).get_opt("said").await.unwrap().is_some());
    assert!(maps("default").get_opt("unsaid").await.unwrap().is_some());
    let gone = files(json!({"digest": digest, "delete": true}));
    let (st, body) = a.post("/v1/files", gone).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(maps("default").get_opt("unsaid").await.unwrap().is_none());

    let (st, body) = a.post("/v1/actions/undo", target(json!({}))).await;
    assert_eq!(st, StatusCode::OK, "{body}");

    // a forward to a running pod: its first declared port, a free local port
    let pods: Api<k8s_openapi::api::core::v1::Pod> = Api::namespaced(client.clone(), NS);
    let mut pod = None;
    for _ in 0..60 {
        pod = pods
            .list(&ListParams::default().labels("app=web"))
            .await
            .unwrap()
            .items
            .into_iter()
            .find(|p| {
                p.metadata.deletion_timestamp.is_none()
                    && p.status.as_ref().and_then(|s| s.phase.as_deref()) == Some("Running")
            });
        if pod.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let pod = pod.expect("a running pod").metadata.name.unwrap();
    let (st, f) = a
        .post(
            "/v1/forwards",
            json!({"ctx": ctx(), "ns": NS, "kind": "pod", "name": pod}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{f}");
    assert_eq!(f["remote"], 8080);
    let local = f["local"].as_u64().unwrap();
    let got = tokio::process::Command::new("curl")
        .args([
            "-s",
            "--max-time",
            "5",
            &format!("http://127.0.0.1:{local}/"),
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&got.stdout).trim(), "kommand-ok");
    let (_, list) = a.get("/v1/forwards").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (st, _) = a
        .send(
            Request::delete(format!("/v1/forwards/{}", f["id"])),
            Body::empty(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = a.get("/v1/forwards").await;
    assert_eq!(list.as_array().unwrap().len(), 0);

    let _ = nss.delete(NS, &DeleteParams::default()).await;
}
