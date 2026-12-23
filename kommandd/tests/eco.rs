//! Argo CD, cert-manager and sealed-secrets, through the API against a scripted Kubernetes server:
//! these operators are on no test cluster.

use std::sync::{Arc, Mutex};

use axum::{
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json,
};
use http_body_util::BodyExt;
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use serde_json::{json, Value};
use tower::ServiceExt;

type Writes = Arc<Mutex<Vec<(String, String, Value)>>>;

#[derive(Clone, Default)]
struct Fake {
    writes: Writes,
    /// Services labelled as the sealed-secrets controller, and the certificate they all give.
    services: Arc<Mutex<Vec<(&'static str, &'static str)>>>,
    pem: Arc<Mutex<String>>,
}

fn resource(name: &str, kind: &str) -> Value {
    json!({"name": name, "singularName": "", "namespaced": true, "kind": kind, "verbs": ["get", "list", "watch"]})
}

async fn cluster(State(fake): State<Fake>, method: Method, uri: Uri, body: String) -> Response {
    let group = |g: &str, v: &str| {
        let gv = json!({"groupVersion": format!("{g}/{v}"), "version": v});
        json!({"name": g, "versions": [gv], "preferredVersion": gv})
    };
    let list =
        |gv: &str, r: Value| json!({"kind": "APIResourceList", "groupVersion": gv, "resources": r});
    if method != Method::GET {
        let b = serde_json::from_str(&body).unwrap();
        fake.writes
            .lock()
            .unwrap()
            .push((method.to_string(), uri.path().into(), b));
        return Json(json!({"apiVersion": "x/v1", "kind": "X", "metadata": {"name": "x"}}))
            .into_response();
    }
    let applied = json!({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": "web"}, "spec": {"replicas": 1}});
    if uri.path().ends_with("/proxy/v1/cert.pem") {
        return fake.pem.lock().unwrap().clone().into_response();
    }
    let service = |(ns, name): &(&str, &str)| json!({"apiVersion": "v1", "kind": "Service", "metadata": {"namespace": ns, "name": name}, "spec": {"ports": [{"name": "http", "port": 8080}]}});
    let v = match uri.path() {
        "/api/v1/services" => json!({"apiVersion": "v1", "kind": "ServiceList", "metadata": {}, "items": fake.services.lock().unwrap().iter().map(service).collect::<Vec<_>>()}),
        "/api" => json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        "/api/v1" => list("v1", json!([resource("secrets", "Secret")])),
        "/apis" => json!({"kind": "APIGroupList", "groups": [group("apps", "v1"), group("cert-manager.io", "v1"), group("argoproj.io", "v1alpha1")]}),
        "/apis/apps/v1" => list("apps/v1", json!([resource("deployments", "Deployment")])),
        "/apis/cert-manager.io/v1" => list("cert-manager.io/v1", json!([resource("certificates", "Certificate")])),
        "/apis/argoproj.io/v1alpha1" => list("argoproj.io/v1alpha1", json!([resource("applications", "Application")])),
        "/apis/cert-manager.io/v1/namespaces/shop/certificates/tls" => json!({
            "apiVersion": "cert-manager.io/v1", "kind": "Certificate",
            "metadata": {"name": "tls", "namespace": "shop", "resourceVersion": "7", "generation": 2},
            "spec": {"secretName": "tls"}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}}),
        "/apis/argoproj.io/v1alpha1/namespaces/argocd/applications/shop" => json!({
            "apiVersion": "argoproj.io/v1alpha1", "kind": "Application", "metadata": {"name": "shop", "namespace": "argocd"},
            "spec": {"destination": {"server": "https://kubernetes.default.svc"}},
            "status": {"sync": {"status": "OutOfSync", "revision": "abc"}, "resources": [
                {"group": "apps", "kind": "Deployment", "namespace": "shop", "name": "web", "status": "OutOfSync"},
                {"kind": "Secret", "namespace": "shop", "name": "db", "status": "OutOfSync"}]}}),
        "/apis/apps/v1/namespaces/shop/deployments/web" => json!({
            "apiVersion": "apps/v1", "kind": "Deployment", "spec": {"replicas": 4},
            "metadata": {"name": "web", "annotations": {"kubectl.kubernetes.io/last-applied-configuration": applied.to_string()}}}),
        // a Secret must not even be read for a diff
        p => return (StatusCode::NOT_FOUND, Json(json!({"kind": "Status", "code": 404, "message": p, "reason": "NotFound", "status": "Failure"}))).into_response(),
    };
    Json(v).into_response()
}

struct App {
    router: axum::Router,
    token: String,
    writes: Writes,
    fake: Fake,
}

async fn app(toml: &str) -> App {
    let state = Fake::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let fake = axum::Router::new()
        .fallback(cluster)
        .with_state(state.clone());
    tokio::spawn(async move { axum::serve(l, fake).await });
    let kc = format!("apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: \"{url}\"}}\ncontexts:\n- name: fake\n  context: {{cluster: c, user: u}}\nusers:\n- name: u\n  user: {{token: t}}\n");
    let fake_state = state;
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config::parse(toml).unwrap()),
        kube: Arc::new(Kube::from_kubeconfig_yaml(&kc).unwrap()),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    App {
        router: router(state),
        token: t,
        writes: fake_state.writes.clone(),
        fake: fake_state,
    }
}

impl App {
    async fn send(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {}", self.token))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

fn cert(confirmed: bool) -> Value {
    json!({"ctx": "fake", "res": "cert-manager.io/v1/certificates", "ns": "shop", "name": "tls", "confirm": {"confirmed": confirmed}})
}

#[tokio::test]
async fn a_renewal_writes_the_status_and_only_once_confirmed() {
    let a = app("").await;
    assert_eq!(
        a.send("POST", "/v1/certs/renew", cert(false)).await.0,
        StatusCode::PRECONDITION_FAILED
    );
    let ro = app("[clusters.fake]\nmode = \"read-only\"\n").await;
    assert_eq!(
        ro.send("POST", "/v1/certs/renew", cert(true)).await.0,
        StatusCode::FORBIDDEN
    );
    assert!(a.writes.lock().unwrap().is_empty() && ro.writes.lock().unwrap().is_empty());

    let (st, r) = a.send("POST", "/v1/certs/renew", cert(true)).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let w = a.writes.lock().unwrap();
    let (method, path, body) = &w[0];
    assert_eq!(
        (method.as_str(), path.as_str()),
        (
            "PUT",
            "/apis/cert-manager.io/v1/namespaces/shop/certificates/tls/status"
        )
    );
    assert_eq!(
        body["metadata"]["resourceVersion"], "7",
        "a change meanwhile is a conflict"
    );
    let c = &body["status"]["conditions"][1];
    assert_eq!(
        (&c["type"], &c["status"], &c["observedGeneration"]),
        (&json!("Issuing"), &json!("True"), &json!(2))
    );
}

#[tokio::test]
async fn argo_refresh_annotates_the_app_and_nothing_else() {
    let a = app("").await;
    let mut b = json!({"ctx": "fake", "res": "argoproj.io/v1alpha1/applications", "ns": "argocd", "name": "shop", "confirm": {"confirmed": true}});
    let (st, r) = a.send("POST", "/v1/argo/refresh", b.clone()).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(
        a.writes.lock().unwrap()[0].2,
        json!({"metadata": {"annotations": {"argocd.argoproj.io/refresh": "normal"}}})
    );
    b["res"] = "apps/v1/deployments".into();
    assert_eq!(
        a.send("POST", "/v1/argo/refresh", b).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(a.writes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn argo_diff_says_what_is_not_as_applied_and_leaves_secrets_alone() {
    let a = app("").await;
    let (st, r) = a
        .send(
            "GET",
            "/v1/argo/diff?ctx=fake&ns=argocd&name=shop",
            Value::Null,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let t = r["text"].as_str().unwrap();
    assert!(
        t.contains("=== Deployment shop/web differs from the repository\nLast applied (-)"),
        "{t}"
    );
    assert!(t.contains("-  replicas: 1\n+  replicas: 4"), "{t}");
    assert!(
        t.contains("=== Secret shop/db differs from the repository\nNot compared: it is a Secret"),
        "{t}"
    );
}

/// With a throwaway key pair; skipped where kubeseal is not installed (CI).
#[tokio::test]
async fn sealing_answers_a_sealed_secret_without_the_clear_value() {
    let has = |b: &str| std::process::Command::new(b).arg("--help").output().is_ok();
    if !has("kubeseal") || !has("openssl") {
        eprintln!("kubeseal or openssl missing: test skipped");
        return;
    }
    let home = home("one");
    let pem = home.join("c.pem");
    std::fs::write(&pem, key_pair()).unwrap();
    let a = app(&format!("home = {home:?}\n")).await;
    let b = |cert: &str| json!({"ctx": "fake", "ns": "shop", "name": "db", "cert": cert, "values": {"url": "pg://hunter22"}});
    let (st, r) = a.send("POST", "/v1/seal", b(pem.to_str().unwrap())).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let y = r["yaml"].as_str().unwrap();
    assert!(
        y.contains("kind: SealedSecret") && y.contains("url: ") && y.contains("namespace: shop"),
        "{y}"
    );
    assert!(!r.to_string().contains("hunter22"), "{r}");
    let (st, r) = a.send("POST", "/v1/seal", b("/nonexistent.pem")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(!r.to_string().contains("hunter22"), "{r}");
    assert_eq!(
        a.send("POST", "/v1/seal", b("--recovery-unseal")).await.0,
        StatusCode::BAD_REQUEST
    );
    // no certificate given, and no sealed-secrets on this cluster
    assert_eq!(
        a.send("POST", "/v1/seal", b("")).await.0,
        StatusCode::NOT_FOUND
    );
    let _ = std::fs::remove_dir_all(&home);
}

/// Every test has its own home: the default one is the user's.
fn home(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("kommand-seal-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A new self-signed certificate; its key is lost.
fn key_pair() -> String {
    let out = std::process::Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=test",
            "-days",
            "2",
            "-keyout",
            "/dev/null",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[tokio::test]
async fn a_controller_is_accepted_by_name_and_certificate_before_it_gets_a_secret() {
    let has = |b: &str| std::process::Command::new(b).arg("--help").output().is_ok();
    if !has("kubeseal") || !has("openssl") {
        eprintln!("kubeseal or openssl missing: test skipped");
        return;
    }
    let home = home("two");
    let toml = format!("home = {home:?}\n");
    let a = app(&toml).await;
    let seal = |accept: Value| json!({"ctx": "fake", "ns": "shop", "name": "db", "values": {"url": "pg://hunter22"}, "accept": accept});
    let whose = "/v1/seal/controller?ctx=fake";
    *a.fake.pem.lock().unwrap() = key_pair();
    // only a tenant's service answers the search: nothing is sealed for it unseen
    *a.fake.services.lock().unwrap() = vec![("tenant", "sealed-secrets")];
    let (st, seen) = a.send("GET", whose, Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{seen}");
    assert_eq!(
        (&seen["controller"], &seen["trusted"]),
        (&json!("tenant/sealed-secrets"), &json!(false))
    );
    let (st, r) = a.send("POST", "/v1/seal", seal(Value::Null)).await;
    assert_eq!((st, r.get("yaml")), (StatusCode::CONFLICT, None));
    assert!(!r.to_string().contains("hunter22"));
    // both: no way to tell, even once one was accepted
    a.fake
        .services
        .lock()
        .unwrap()
        .push(("sealed", "sealed-secrets"));
    let yes = json!({"controller": seen["controller"], "fingerprint": seen["fingerprint"]});
    let (st, r) = a.send("POST", "/v1/seal", seal(yes)).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(
        r["message"]
            .as_str()
            .unwrap()
            .contains("sealed/sealed-secrets, tenant/sealed-secrets"),
        "{r}"
    );

    *a.fake.services.lock().unwrap() = vec![("sealed", "sealed-secrets")];
    let (_, seen) = a.send("GET", whose, Value::Null).await;
    let yes = json!({"controller": seen["controller"], "fingerprint": seen["fingerprint"]});
    let (st, r) = a.send("POST", "/v1/seal", seal(yes.clone())).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["by"], yes, "the answer says for whom it is");
    assert_eq!(
        a.send("POST", "/v1/seal", seal(Value::Null)).await.0,
        StatusCode::OK,
        "accepted once"
    );
    // another certificate: asked again, and an old acceptance is not enough
    *a.fake.pem.lock().unwrap() = key_pair();
    let (st, r) = a.send("POST", "/v1/seal", seal(yes.clone())).await;
    assert_eq!((st, &r["previous"]), (StatusCode::CONFLICT, &yes));

    // named in the configuration: the others don't count, nothing to accept
    let named = app(&format!(
        "home = {:?}\n[clusters.fake]\nsealed_secrets = \"sealed/ctl\"\n",
        home.join("x")
    ))
    .await;
    *named.fake.pem.lock().unwrap() = key_pair();
    *named.fake.services.lock().unwrap() = vec![("tenant", "a"), ("sealed", "b")];
    let (st, r) = named.send("POST", "/v1/seal", seal(Value::Null)).await;
    assert_eq!(
        (st, &r["by"]["controller"]),
        (StatusCode::OK, &json!("sealed/ctl")),
        "{r}"
    );
    let _ = std::fs::remove_dir_all(&home);
}
