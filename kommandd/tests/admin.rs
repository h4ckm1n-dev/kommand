//! The actions of ⌘K's command language, against a scripted Kubernetes server: what is written, to which exact
//! object, and above all what is refused with nothing written.

use std::collections::HashMap;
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

#[derive(Clone, Default)]
struct Fake {
    /// GET answers, by path. A list is an array.
    objects: Arc<Mutex<HashMap<String, Value>>>,
    /// (method, path, body)
    writes: Arc<Mutex<Vec<(String, String, Value)>>>,
    /// What every write answers instead of a success: (status, its Status object).
    refuses: Arc<Mutex<Option<(u16, Value)>>>,
}

fn status(code: u16, message: &str) -> Value {
    json!({"kind": "Status", "apiVersion": "v1", "status": "Failure", "code": code, "reason": "X", "message": message})
}

async fn cluster(State(f): State<Fake>, method: Method, uri: Uri, body: String) -> Response {
    let path = uri.path().to_string();
    if method != Method::GET {
        let b: Value = serde_json::from_str(&body).unwrap_or_default();
        f.writes
            .lock()
            .unwrap()
            .push((method.to_string(), path, b.clone()));
        if let Some((code, st)) = f.refuses.lock().unwrap().clone() {
            return (StatusCode::from_u16(code).unwrap(), Json(st)).into_response();
        }
        let ok = json!({"kind": "Status", "apiVersion": "v1", "status": "Success"});
        return Json(if method == Method::DELETE { ok } else { b }).into_response();
    }
    let r = |name: &str, kind: &str, ns: bool| json!({"name": name, "singularName": "", "namespaced": ns, "kind": kind, "verbs": ["get", "list", "watch"]});
    let list = |gv: &str, l: Vec<Value>| json!({"kind": "APIResourceList", "apiVersion": "v1", "groupVersion": gv, "resources": l});
    let group = |g: &str, v: &str| {
        let gv = json!({"groupVersion": format!("{g}/{v}"), "version": v});
        json!({"name": g, "versions": [gv], "preferredVersion": gv})
    };
    let v = match path.as_str() {
        "/api" => {
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []})
        }
        "/apis" => {
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [group("apps", "v1"), group("batch", "v1"), group("networking.k8s.io", "v1")]})
        }
        "/api/v1" => list(
            "v1",
            vec![
                r("pods", "Pod", true),
                r("secrets", "Secret", true),
                r("configmaps", "ConfigMap", true),
                r("persistentvolumeclaims", "PersistentVolumeClaim", true),
                r("services", "Service", true),
                r("nodes", "Node", false),
                r("namespaces", "Namespace", false),
            ],
        ),
        "/apis/apps/v1" => list(
            "apps/v1",
            vec![
                r("deployments", "Deployment", true),
                r("replicasets", "ReplicaSet", true),
            ],
        ),
        "/apis/batch/v1" => list(
            "batch/v1",
            vec![r("cronjobs", "CronJob", true), r("jobs", "Job", true)],
        ),
        "/apis/networking.k8s.io/v1" => list(
            "networking.k8s.io/v1",
            vec![r("ingresses", "Ingress", true)],
        ),
        p => match f.objects.lock().unwrap().get(p) {
            Some(Value::Array(l)) => {
                json!({"kind": "List", "apiVersion": "v1", "metadata": {}, "items": l})
            }
            Some(o) => o.clone(),
            None => return (StatusCode::NOT_FOUND, Json(status(404, p))).into_response(),
        },
    };
    Json(v).into_response()
}

struct App {
    router: axum::Router,
    token: String,
    fake: Fake,
}

async fn app(toml: &str, objects: Vec<(&str, Value)>) -> App {
    let fake = Fake::default();
    fake.objects
        .lock()
        .unwrap()
        .extend(objects.into_iter().map(|(k, v)| (k.to_string(), v)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let server = axum::Router::new()
        .fallback(cluster)
        .with_state(fake.clone());
    tokio::spawn(async move { axum::serve(l, server).await });
    let kc = format!("apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: \"{url}\"}}\ncontexts:\n- name: fake\n  context: {{cluster: c, user: u}}\nusers:\n- name: u\n  user: {{token: t}}\n");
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
        fake,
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
    async fn post(&self, uri: &str, mut body: Value) -> (StatusCode, Value) {
        body["ctx"] = "fake".into();
        self.send("POST", uri, body).await
    }
    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.send("GET", uri, Value::Null).await
    }
    fn writes(&self) -> Vec<(String, String, Value)> {
        self.fake.writes.lock().unwrap().clone()
    }
}

const READ_ONLY: &str = "[clusters.fake]\nmode = \"read-only\"\n";
const PROD: &str = "[clusters.fake]\nprod = true\n";
const YES: &str = r#"{"confirmed": true}"#;
fn yes() -> Value {
    serde_json::from_str(YES).unwrap()
}
fn said(v: &Value) -> &str {
    v["message"].as_str().unwrap_or("")
}

const WEB: &str = "/apis/apps/v1/namespaces/shop/deployments/web";
fn web() -> Value {
    json!({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": "web", "namespace": "shop", "uid": "u1", "resourceVersion": "7"},
        "spec": {"replicas": 2, "template": {"spec": {
            "initContainers": [{"name": "init", "image": "busybox:1"}],
            "containers": [{"name": "api", "image": "api:1", "env": [
                {"name": "LOG", "value": "info"},
                {"name": "DB", "valueFrom": {"secretKeyRef": {"name": "db", "key": "p"}}}]},
                {"name": "side", "image": "side:1"}]}}}})
}
fn change(c: Value) -> Value {
    json!({"res": "apps/v1/deployments", "ns": "shop", "name": "web", "uid": "u1", "change": c})
}

#[tokio::test]
async fn a_change_is_only_proposed_and_touches_one_field() {
    let a = app("", vec![(WEB, web())]).await;
    let of = |c: Value| a.post("/v1/propose", change(c));
    let (st, d) = of(json!({"do": "image", "container": "api", "image": "api:2"})).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let (base, edit) = (d["base"].as_str().unwrap(), d["yaml"].as_str().unwrap());
    let changed: Vec<_> = base
        .lines()
        .zip(edit.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].1.contains("image: api:2"), "{changed:?}");

    for (c, why) in [
        (json!({"do": "image", "image": "api:2"}), "api, side"),
        (
            json!({"do": "image", "container": "x", "image": "api:2"}),
            "api, side, init",
        ),
        (
            json!({"do": "image", "container": "api", "image": "api:1"}),
            "already so",
        ),
        (
            json!({"do": "image", "container": "api", "image": "a b"}),
            "Invalid image",
        ),
        (
            json!({"do": "env", "container": "api", "set": {"DB_PASSWORD": "hunter2"}}),
            "looks like a secret",
        ),
        (
            json!({"do": "env", "container": "api", "set": {"DB": "x"}}),
            "comes from another object",
        ),
        (
            json!({"do": "env", "container": "api", "unset": ["NOPE"]}),
            "No variable NOPE",
        ),
        (
            json!({"do": "resources", "which": "limits", "container": "api", "set": {"memory": "128m"}}),
            "thousandths",
        ),
        (
            json!({"do": "resources", "which": "limits", "container": "api", "set": {"gpu": "1"}}),
            "Only cpu and memory",
        ),
        (json!({"do": "pause", "on": false}), "already so"),
        (
            json!({"do": "suspend", "on": true}),
            "Not possible on a Deployment",
        ),
        (
            json!({"do": "meta", "what": "labels", "unset": ["x"]}),
            "No x",
        ),
    ] {
        let (st, d) = of(c.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{c} {d}");
        assert!(said(&d).contains(why), "{c} {d}");
        assert!(!d.to_string().contains("hunter2"), "{d}");
    }
    for (c, has) in [
        (json!({"do": "pause", "on": true}), "paused: true"),
        (
            json!({"do": "env", "container": "api", "set": {"MODE": "a b"}, "unset": ["LOG"]}),
            "name: MODE",
        ),
        (
            json!({"do": "resources", "which": "requests", "container": "init", "set": {"cpu": "100m", "memory": "64Mi"}}),
            "memory: 64Mi",
        ),
        (
            json!({"do": "meta", "what": "annotations", "set": {"team": "core"}}),
            "team: core",
        ),
    ] {
        let (st, d) = of(c.clone()).await;
        assert_eq!(st, StatusCode::OK, "{c} {d}");
        assert!(d["yaml"].as_str().unwrap().contains(has), "{c} {d}");
    }
    let mut other = change(json!({"do": "pause", "on": true}));
    other["uid"] = "u0".into();
    assert_eq!(a.post("/v1/propose", other).await.0, StatusCode::CONFLICT);
    assert_eq!(a.writes(), [], "nothing is written before the diff");

    let a = app(READ_ONLY, vec![(WEB, web())]).await;
    let (st, _) = a
        .post("/v1/propose", change(json!({"do": "pause", "on": true})))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_volume_only_grows_and_only_if_its_class_lets_it() {
    let claim = |class: &str| {
        json!({"apiVersion": "v1", "kind": "PersistentVolumeClaim", "metadata": {"name": "data", "namespace": "shop", "uid": "u1"},
        "spec": {"storageClassName": class, "resources": {"requests": {"storage": "10Gi"}}}, "status": {"phase": "Bound"}})
    };
    let class = |yes: bool| json!({"apiVersion": "storage.k8s.io/v1", "kind": "StorageClass", "metadata": {"name": "x"}, "provisioner": "p", "allowVolumeExpansion": yes});
    let at = "/api/v1/namespaces/shop/persistentvolumeclaims/data";
    let ask = |size: &str| json!({"res": "v1/persistentvolumeclaims", "ns": "shop", "name": "data", "change": {"do": "storage", "size": size}});
    let a = app(
        "",
        vec![
            (at, claim("yes")),
            ("/apis/storage.k8s.io/v1/storageclasses/yes", class(true)),
            ("/apis/storage.k8s.io/v1/storageclasses/no", class(false)),
        ],
    )
    .await;
    let (st, d) = a.post("/v1/propose", ask("20Gi")).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert!(d["yaml"].as_str().unwrap().contains("storage: 20Gi"));
    for small in ["10Gi", "9Gi", "10000Mi", "x"] {
        assert_eq!(
            a.post("/v1/propose", ask(small)).await.0,
            StatusCode::BAD_REQUEST,
            "{small}"
        );
    }
    a.fake
        .objects
        .lock()
        .unwrap()
        .insert(at.into(), claim("no"));
    let (st, d) = a.post("/v1/propose", ask("20Gi")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(said(&d).contains("allowVolumeExpansion"), "{d}");
    a.fake
        .objects
        .lock()
        .unwrap()
        .insert(at.into(), claim("hidden"));
    let (_, d) = a.post("/v1/propose", ask("20Gi")).await;
    assert!(
        d["note"].as_str().unwrap().contains("could not be read"),
        "{d}"
    );
}

const POD: &str = "/api/v1/namespaces/shop/pods/web-1";
fn pod(extra: Value) -> Value {
    let mut p = json!({"apiVersion": "v1", "kind": "Pod", "metadata": {"name": "web-1", "namespace": "shop", "uid": "p1", "labels": {"app": "web"}},
        "spec": {"containers": [{"name": "app", "image": "a"}, {"name": "side", "image": "b"}]}, "status": {"phase": "Running"}});
    for (k, v) in extra.as_object().unwrap() {
        p["metadata"][k] = v.clone();
    }
    p
}
fn owned(kind: &str, name: &str) -> Value {
    json!({"ownerReferences": [{"apiVersion": if kind == "Job" { "batch/v1" } else { "apps/v1" }, "kind": kind, "name": name, "uid": "o1", "controller": true}]})
}
fn on_pod(uid: &str) -> Value {
    json!({"ns": "shop", "name": "web-1", "uid": uid, "confirm": yes()})
}

#[tokio::test]
async fn a_pod_is_restarted_only_when_something_makes_it_again() {
    let set = |replicas: i64, uid: &str| {
        json!({"apiVersion": "apps/v1", "kind": "ReplicaSet", "metadata": {"name": "web-a", "namespace": "shop", "uid": uid},
        "spec": {"replicas": replicas}, "status": {"replicas": 1}})
    };
    let at = "/apis/apps/v1/namespaces/shop/replicasets/web-a";
    let a = app(
        "",
        vec![(POD, pod(owned("ReplicaSet", "web-a"))), (at, set(1, "o1"))],
    )
    .await;
    let (st, d) = a.get("/v1/acts/restart?ctx=fake&ns=shop&name=web-1").await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(d["uid"], "p1");
    assert!(d["lines"].to_string().contains("the only one"), "{d}");
    assert_eq!(
        a.post("/v1/acts/restart", on_pod("p0")).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(a.writes(), []);
    let (st, d) = a.post("/v1/acts/restart", on_pod("p1")).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let w = a.writes();
    assert_eq!(
        (w.len(), w[0].0.as_str(), w[0].1.as_str()),
        (1, "DELETE", POD)
    );
    assert_eq!(w[0].2["preconditions"]["uid"], "p1");
    assert!(w[0].2["gracePeriodSeconds"].is_null());

    let put = |k: &str, v: Value| a.fake.objects.lock().unwrap().insert(k.into(), v);
    for (p, rs, why) in [
        (pod(json!({})), set(1, "o1"), "no controller"),
        (pod(owned("Job", "j")), set(1, "o1"), "failure"),
        (pod(owned("Node", "n")), set(1, "o1"), "static pod"),
        (pod(owned("Cluster", "pg")), set(1, "o1"), "can't tell"),
        (
            pod(owned("ReplicaSet", "web-a")),
            set(0, "o1"),
            "going down to 0",
        ),
        (pod(owned("ReplicaSet", "web-a")), set(1, "o2"), "is gone"),
    ] {
        put(POD, p);
        put(at, rs);
        let (st, d) = a.post("/v1/acts/restart", on_pod("p1")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{why} {d}");
        assert!(said(&d).contains(why), "{why} {d}");
    }
    assert_eq!(a.writes().len(), 1, "no refusal wrote anything");
}

#[tokio::test]
async fn kill_is_for_a_pod_already_stopping_and_says_the_risk() {
    let a = app("", vec![(POD, pod(owned("StatefulSet", "db")))]).await;
    let (st, d) = a.post("/v1/acts/kill", on_pod("p1")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(said(&d).contains("not stopping"), "{d}");
    let mut stuck = owned("StatefulSet", "db");
    stuck["deletionTimestamp"] = "2026-01-01T00:00:00Z".into();
    a.fake
        .objects
        .lock()
        .unwrap()
        .insert(POD.into(), pod(stuck));
    let (_, d) = a.get("/v1/acts/kill?ctx=fake&ns=shop&name=web-1").await;
    assert!(d["lines"].to_string().contains("corrupted"), "{d}");
    assert_eq!(
        a.post("/v1/acts/kill", on_pod("p1")).await.0,
        StatusCode::OK
    );
    let w = a.writes();
    assert_eq!((w.len(), w[0].0.as_str()), (1, "DELETE"));
    assert_eq!(w[0].2["gracePeriodSeconds"], 0);
    assert_eq!(w[0].2["preconditions"]["uid"], "p1");
}

#[tokio::test]
async fn an_eviction_refused_by_a_budget_says_which() {
    let budget = json!({"apiVersion": "policy/v1", "kind": "PodDisruptionBudget", "metadata": {"name": "web", "namespace": "shop"},
        "spec": {"selector": {"matchLabels": {"app": "web"}}}, "status": {"disruptionsAllowed": 0, "currentHealthy": 1, "desiredHealthy": 1, "expectedPods": 1}});
    let a = app(
        "",
        vec![
            (POD, pod(json!({}))),
            (
                "/apis/policy/v1/namespaces/shop/poddisruptionbudgets",
                json!([budget]),
            ),
        ],
    )
    .await;
    let (_, d) = a.get("/v1/acts/evict?ctx=fake&ns=shop&name=web-1").await;
    assert!(d["lines"].to_string().contains("no pod can leave"), "{d}");
    let mut no = status(
        429,
        "Cannot evict pod as it would violate the pod's disruption budget.",
    );
    no["details"] = json!({"causes": [{"reason": "DisruptionBudget", "field": "", "message": "The disruption budget web needs 1 healthy pods and has 1 currently"}]});
    *a.fake.refuses.lock().unwrap() = Some((429, no));
    let (st, d) = a.post("/v1/acts/evict", on_pod("p1")).await;
    assert_eq!(st, StatusCode::CONFLICT, "{d}");
    assert!(
        said(&d).contains("PodDisruptionBudget web forbids it"),
        "{d}"
    );
    assert_eq!(a.writes().len(), 1, "asked once, never forced");
    *a.fake.refuses.lock().unwrap() = None;
    assert_eq!(
        a.post("/v1/acts/evict", on_pod("p1")).await.0,
        StatusCode::OK
    );
    let w = a.writes().pop().unwrap();
    assert_eq!((w.0.as_str(), w.1), ("POST", format!("{POD}/eviction")));
    assert_eq!(w.2["deleteOptions"]["preconditions"]["uid"], "p1");
}

#[tokio::test]
async fn a_cronjob_runs_now_from_its_own_template() {
    let name = "a".repeat(52);
    let at = format!("/apis/batch/v1/namespaces/shop/cronjobs/{name}");
    let cron = json!({"apiVersion": "batch/v1", "kind": "CronJob", "metadata": {"name": name, "namespace": "shop", "uid": "c1"},
        "spec": {"schedule": "0 0 * * *", "suspend": true, "concurrencyPolicy": "Forbid", "jobTemplate": {"metadata": {"labels": {"app": "backup"}},
            "spec": {"backoffLimit": 2, "template": {"spec": {"restartPolicy": "Never", "containers": [{"name": "b", "image": "b:1"}]}}}}},
        "status": {"active": [{"name": "x"}]}});
    let a = app("", vec![(&at, cron)]).await;
    let (_, d) = a
        .get(&format!("/v1/acts/run?ctx=fake&ns=shop&name={name}"))
        .await;
    assert!(
        d["lines"].to_string().contains("forbids two at once"),
        "{d}"
    );
    let b = json!({"ns": "shop", "name": name, "uid": "c1", "confirm": yes()});
    let (st, d) = a.post("/v1/acts/run", b).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let w = a.writes().pop().unwrap();
    assert_eq!(
        (w.0.as_str(), w.1.as_str()),
        ("POST", "/apis/batch/v1/namespaces/shop/jobs")
    );
    let job = w.2;
    assert!(job["metadata"]["name"].as_str().unwrap().len() <= 63);
    assert_eq!(job["metadata"]["labels"]["app"], "backup");
    assert_eq!(job["metadata"]["ownerReferences"][0]["uid"], "c1");
    assert_eq!(job["spec"]["backoffLimit"], 2);
}

#[tokio::test]
async fn a_certificate_request_is_decided_once() {
    let at = "/apis/certificates.k8s.io/v1/certificatesigningrequests/bob";
    let csr = |conditions: Value| {
        json!({"apiVersion": "certificates.k8s.io/v1", "kind": "CertificateSigningRequest", "metadata": {"name": "bob", "uid": "r1", "resourceVersion": "9"},
        "spec": {"request": "bm90IGEgcmVxdWVzdA==", "signerName": "kubernetes.io/kube-apiserver-client", "username": "bob", "usages": ["client auth"]}, "status": {"conditions": conditions}})
    };
    let a = app("", vec![(at, csr(json!([])))]).await;
    let (_, d) = a.get("/v1/acts/approve?ctx=fake&name=bob").await;
    let lines = d["lines"].to_string();
    assert!(
        lines.contains("Asked by bob") && lines.contains("could not be read"),
        "{d}"
    );
    let b = json!({"name": "bob", "uid": "r1", "confirm": yes()});
    assert_eq!(a.post("/v1/acts/deny", b.clone()).await.0, StatusCode::OK);
    let w = a.writes().pop().unwrap();
    assert_eq!(w.1, format!("{at}/approval"));
    assert_eq!(w.2["status"]["conditions"][0]["type"], "Denied");
    assert_eq!(w.2["metadata"]["resourceVersion"], "9");
    let done = json!([{"type": "Approved", "status": "True"}]);
    a.fake.objects.lock().unwrap().insert(at.into(), csr(done));
    assert_eq!(a.post("/v1/acts/approve", b).await.0, StatusCode::CONFLICT);
    assert_eq!(a.writes().len(), 1);
}

#[tokio::test]
async fn cleaning_deletes_the_list_shown_or_nothing() {
    let p = |name: &str, phase: &str, owner: Option<(&str, &str)>| {
        let mut o = json!({"apiVersion": "v1", "kind": "Pod", "metadata": {"name": name, "namespace": "shop", "uid": format!("u-{name}")}, "status": {"phase": phase}});
        if let Some((kind, uid)) = owner {
            o["metadata"]["ownerReferences"] = json!([{"kind": kind, "name": "o", "uid": uid, "controller": true, "apiVersion": "v1"}]);
        }
        o
    };
    let j = |name: &str, done: bool| {
        json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": name, "namespace": "shop", "uid": format!("u-{name}")},
        "status": {"conditions": if done { json!([{"type": "Complete", "status": "True"}]) } else { json!([]) }}})
    };
    let pods = "/api/v1/namespaces/shop/pods";
    let first = vec![
        p("run", "Running", None),
        p("evicted", "Failed", Some(("ReplicaSet", "r"))),
        p("of-job", "Succeeded", Some(("Job", "u-done"))),
        p("of-live", "Succeeded", Some(("Job", "u-live"))),
        p("step", "Succeeded", Some(("Workflow", "w"))),
    ];
    let a = app(
        "",
        vec![
            (pods, json!(first)),
            (
                "/apis/batch/v1/namespaces/shop/jobs",
                json!([j("done", true), j("live", false)]),
            ),
        ],
    )
    .await;
    let (st, d) = a.get("/v1/cleanup?ctx=fake&name=shop").await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let ids: Vec<Value> = d["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].clone())
        .collect();
    assert_eq!(
        json!(ids),
        json!(["Job/done/u-done", "Pod/evicted/u-evicted"])
    );
    assert_eq!(d["left"], 1, "a workflow keeps count of its own");
    assert!(d["items"][0]["text"]
        .as_str()
        .unwrap()
        .contains("with its pod"));

    let body = json!({"name": "shop", "items": ids, "confirm": yes()});
    let mut more = first.clone();
    more.push(p("late", "Failed", None));
    a.fake
        .objects
        .lock()
        .unwrap()
        .insert(pods.into(), json!(more));
    let (st, d) = a.post("/v1/cleanup", body.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{d}");
    assert_eq!(a.writes(), [], "a list that moved deletes nothing");

    a.fake
        .objects
        .lock()
        .unwrap()
        .insert(pods.into(), json!(first));
    let (st, d) = a.post("/v1/cleanup", body).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let mut w = a.writes();
    w.sort_by(|a, b| a.1.cmp(&b.1));
    let got: Vec<_> = w
        .iter()
        .map(|w| (w.1.as_str(), w.2["preconditions"]["uid"].as_str().unwrap()))
        .collect();
    assert_eq!(
        got,
        [
            ("/api/v1/namespaces/shop/pods/evicted", "u-evicted"),
            ("/apis/batch/v1/namespaces/shop/jobs/done", "u-done")
        ]
    );
}

#[tokio::test]
async fn policy_comes_before_the_cluster_everywhere() {
    let bodies = [
        ("/v1/acts/run", "web-1", json!({"ns": "shop", "uid": "p1"})),
        (
            "/v1/acts/evict",
            "web-1",
            json!({"ns": "shop", "uid": "p1"}),
        ),
        (
            "/v1/acts/restart",
            "web-1",
            json!({"ns": "shop", "uid": "p1"}),
        ),
        ("/v1/acts/kill", "web-1", json!({"ns": "shop", "uid": "p1"})),
        ("/v1/acts/approve", "bob", json!({"uid": "r1"})),
        ("/v1/acts/deny", "bob", json!({"uid": "r1"})),
        ("/v1/cleanup", "shop", json!({"items": ["Pod/a/b"]})),
        ("/v1/namespaces", "new", json!({})),
        (
            "/v1/actions/exec",
            "web-1",
            json!({"ns": "shop", "command": ["ls"]}),
        ),
        (
            "/v1/actions/copy",
            "web-1",
            json!({"ns": "shop", "way": "download", "remote": "/etc/hosts"}),
        ),
    ];
    for (toml, want) in [
        (READ_ONLY, StatusCode::FORBIDDEN),
        (PROD, StatusCode::PRECONDITION_FAILED),
    ] {
        let a = app(toml, vec![(POD, pod(json!({})))]).await;
        for (path, name, b) in &bodies {
            let mut b = b.clone();
            b["name"] = (*name).into();
            b["confirm"] = json!({"confirmed": true, "typed": "something else"});
            let (st, d) = a.post(path, b).await;
            assert_eq!(st, want, "{path} {d}");
        }
        assert_eq!(a.writes(), []);
    }
}

#[tokio::test]
async fn a_namespace_is_created_once_the_name_is_typed_on_prod() {
    let a = app(PROD, vec![]).await;
    let b = json!({"name": "new", "confirm": {"typed": "new"}});
    assert_eq!(a.post("/v1/namespaces", b.clone()).await.0, StatusCode::OK);
    let w = a.writes().pop().unwrap();
    assert_eq!(
        (w.1.as_str(), &w.2["metadata"]["name"]),
        ("/api/v1/namespaces", &json!("new"))
    );
    *a.fake.refuses.lock().unwrap() = Some((409, status(409, "exists")));
    let (st, d) = a.post("/v1/namespaces", b).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(said(&d).contains("already exists"), "{d}");
    let bad = json!({"name": "No_Way", "confirm": {"typed": "No_Way"}});
    assert_eq!(
        a.post("/v1/namespaces", bad).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn a_command_reaches_the_pod_as_arguments() {
    let a = app("", vec![(POD, pod(json!({})))]).await;
    let ask = |extra: Value| {
        let mut b = json!({"ns": "shop", "name": "web-1", "uid": "p1", "command": ["sh", "-c", "echo $HOME; ls \"a b\""]});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        a.post("/v1/actions/exec", b)
    };
    let (st, d) = ask(json!({})).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let argv = d["argv"].as_array().unwrap();
    assert_eq!(argv[4], d["key"]);
    let end = json!([
        "kubectl",
        "--context",
        "fake",
        "-n",
        "shop",
        "exec",
        "-it",
        "web-1",
        "-c",
        "app",
        "--",
        "sh",
        "-c",
        "echo $HOME; ls \"a b\""
    ]);
    assert_eq!(json!(argv[5..]), end);
    assert!(
        !argv[2].as_str().unwrap().contains("HOME"),
        "never in the script"
    );
    assert_eq!(
        ask(json!({"container": "side"})).await.1["container"],
        "side"
    );
    for (extra, want) in [
        (json!({"container": "nope"}), StatusCode::BAD_REQUEST),
        (json!({"command": []}), StatusCode::BAD_REQUEST),
        (json!({"uid": "p0"}), StatusCode::CONFLICT),
    ] {
        assert_eq!(ask(extra.clone()).await.0, want, "{extra}");
    }
    let mut over = pod(json!({}));
    over["status"]["phase"] = "Succeeded".into();
    a.fake.objects.lock().unwrap().insert(POD.into(), over);
    assert!(said(&ask(json!({})).await.1).contains("not running"));
}

#[tokio::test]
async fn who_uses_a_secret_what_made_a_pod_and_where_an_ingress_answers() {
    let mut p = pod(owned("ReplicaSet", "web-a"));
    p["spec"]["volumes"] = json!([{"name": "v", "secret": {"secretName": "db"}}]);
    let set = json!({"apiVersion": "apps/v1", "kind": "ReplicaSet", "metadata": {"name": "web-a", "namespace": "shop", "uid": "o1",
        "ownerReferences": [{"apiVersion": "apps/v1", "kind": "Deployment", "name": "web", "uid": "u1", "controller": true}]}});
    let ing = json!({"apiVersion": "networking.k8s.io/v1", "kind": "Ingress", "metadata": {"name": "web", "namespace": "shop"},
        "spec": {"tls": [{"hosts": ["*.example.com"], "secretName": "db"}], "rules": [
            {"host": "shop.example.com", "http": {"paths": [{"path": "/app"}]}}, {"host": "*.example.com"}, {"host": "-x y"}, {"host": "plain.test"}]}});
    let ns = |g: &str, k: &str| format!("/{g}/namespaces/shop/{k}");
    let a = app(
        "",
        vec![
            (POD, p.clone()),
            (WEB, web()),
            ("/apis/apps/v1/namespaces/shop/replicasets/web-a", set),
            (
                "/apis/networking.k8s.io/v1/namespaces/shop/ingresses/web",
                ing.clone(),
            ),
            (&ns("api/v1", "pods"), json!([p])),
            (&ns("apis/apps/v1", "deployments"), json!([web()])),
            (&ns("apis/networking.k8s.io/v1", "ingresses"), json!([ing])),
        ],
    )
    .await;
    let (st, d) = a
        .get("/v1/relations?ask=uses&ctx=fake&res=v1/secrets&ns=shop&name=db")
        .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(
        d["text"],
        "Deployment web: variable DB\nPod web-1: volume v\nIngress web: its certificate\n"
    );
    assert!(
        d["warnings"]
            .to_string()
            .contains("The jobs could not be read"),
        "{d}"
    );
    let (_, d) = a
        .get("/v1/relations?ask=owner&ctx=fake&res=v1/pods&ns=shop&name=web-1")
        .await;
    assert_eq!(
        d["text"],
        "Pod shop/web-1\nmade by ReplicaSet shop/web-a\nmade by Deployment shop/web\n"
    );
    let (_, d) = a
        .get("/v1/relations?ask=urls&ctx=fake&res=networking.k8s.io/v1/ingresses&ns=shop&name=web")
        .await;
    assert_eq!(
        d["urls"],
        json!(["https://shop.example.com/app", "http://plain.test/"])
    );
    assert_eq!(a.writes(), []);
}

#[tokio::test]
async fn an_object_leads_to_the_table_of_what_it_holds_and_back() {
    let at = |kind: &str, name: &str, spec: Value| json!({"apiVersion": "v1", "kind": kind, "metadata": {"name": name, "namespace": "shop"}, "spec": spec});
    let mut pod = at("Pod", "web-1", json!({"nodeName": "node-1"}));
    pod["metadata"]["ownerReferences"] = json!([{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-a", "uid": "s", "controller": true}]);
    let selector = json!({"selector": {"matchLabels": {"app": "web"}, "matchExpressions": [
        {"key": "tier", "operator": "In", "values": ["a", "b"]}, {"key": "canary", "operator": "DoesNotExist"}]}});
    let a = app(
        "",
        vec![
            (WEB, at("Deployment", "web", selector)),
            ("/api/v1/namespaces/shop/pods/web-1", pod),
            (
                "/api/v1/namespaces/shop/pods/new",
                at("Pod", "new", json!({})),
            ),
            (
                "/api/v1/namespaces/shop/services/web",
                at("Service", "web", json!({"selector": {"app": "web"}})),
            ),
            (
                "/api/v1/namespaces/shop/services/out",
                at("Service", "out", json!({})),
            ),
            (
                "/api/v1/nodes/node-1",
                json!({"kind": "Node", "metadata": {"name": "node-1"}}),
            ),
            (
                "/api/v1/namespaces/shop",
                json!({"kind": "Namespace", "metadata": {"name": "shop"}}),
            ),
            (
                "/apis/batch/v1/namespaces/shop/cronjobs/nightly",
                at("CronJob", "nightly", json!({})),
            ),
        ],
    )
    .await;
    let ask = |ask: &'static str, res: &'static str, ns: &'static str, name: &'static str| {
        let uri = format!("/v1/relations?ask={ask}&ctx=fake&res={res}&ns={ns}&name={name}");
        let a = &a;
        async move {
            let (st, d) = a.get(&uri).await;
            match st {
                StatusCode::OK => {
                    format!("{} {} {}", d["res"].as_str().unwrap(), d["ns"], d["only"])
                }
                _ => said(&d).to_string(),
            }
        }
    };
    #[rustfmt::skip]
    let all = [
        ("down", "apps/v1/deployments", "shop", "web", r#"v1/pods "shop" {"labels":"app=web,tier in (a,b),!canary"}"#),
        ("down", "v1/services", "shop", "web", r#"v1/pods "shop" {"labels":"app=web"}"#),
        ("down", "v1/services", "shop", "out", "This Service chooses no pod by labels"),
        ("down", "v1/nodes", "", "node-1", r#"v1/pods "" {"name":"node-1"}"#),
        ("down", "v1/namespaces", "", "shop", r#"v1/pods "shop" "all""#),
        ("down", "batch/v1/cronjobs", "shop", "nightly", r#"batch/v1/jobs "shop" {"cron":"nightly"}"#),
        ("down", "v1/pods", "shop", "web-1", "A Pod leads to no table"),
        ("up", "v1/pods", "shop", "web-1", r#"apps/v1/replicasets "shop" {"name":"web-a"}"#),
        ("up", "v1/services", "shop", "web", "Made by no other object"),
        ("node", "v1/pods", "shop", "web-1", r#"v1/nodes "" {"name":"node-1"}"#),
        ("node", "v1/pods", "shop", "new", "This pod is on no node yet"),
    ];
    for (what, res, ns, name, want) in all {
        assert_eq!(ask(what, res, ns, name).await, want, "{what} {res} {name}");
    }
}

#[test]
fn a_selector_not_understood_is_never_widened() {
    use kommandd::admin::selector_text;
    let odd = json!({"matchLabels": {"app": "web"}, "matchExpressions": [{"key": "a", "operator": "Gt", "values": ["1"]}]});
    assert_eq!(selector_text(&odd), None);
    assert_eq!(selector_text(&json!({"matchLabels": {}})), None);
    assert_eq!(selector_text(&Value::Null), None);
}

// ---- shells ------------------------------------------------------------------------------------

fn web_pod(name: &str, uid: &str, ready: bool, made: &str) -> Value {
    let state = |up: bool| {
        if up {
            json!({"running": {}})
        } else {
            json!({"waiting": {"reason": "CrashLoopBackOff"}})
        }
    };
    json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "namespace": "shop", "uid": uid, "creationTimestamp": made,
            "ownerReferences": [{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-7d", "uid": "r", "controller": true}]},
        "spec": {"containers": [{"name": "api", "image": "a"}, {"name": "side", "image": "s"}]},
        "status": {"phase": "Running", "conditions": [{"type": "Ready", "status": if ready { "True" } else { "False" }}],
            "containerStatuses": [
                {"name": "api", "ready": ready, "restartCount": 0, "image": "a", "imageID": "", "state": state(ready)},
                {"name": "side", "ready": true, "restartCount": 0, "image": "s", "imageID": "", "state": state(true)}]}})
}
const PODS: &str = "/api/v1/namespaces/shop/pods";

#[tokio::test]
async fn a_shell_goes_to_a_ready_pod_and_knows_what_would_replace_it() {
    let mut deploy = web();
    deploy["spec"]["selector"] = json!({"matchLabels": {"app": "web"}});
    let rs = json!({"apiVersion": "apps/v1", "kind": "ReplicaSet", "metadata": {"name": "web-7d", "namespace": "shop",
        "ownerReferences": [{"apiVersion": "apps/v1", "kind": "Deployment", "name": "web", "uid": "u1", "controller": true}]}});
    let ill = web_pod("web-2", "p2", false, "2026-01-02T00:00:00Z");
    let list = json!([ill, web_pod("web-1", "p1", true, "2026-01-01T00:00:00Z")]);
    let one = format!("{PODS}/web-2");
    let a = app(
        PROD,
        vec![
            (WEB, deploy),
            ("/apis/apps/v1/namespaces/shop/replicasets/web-7d", rs),
            (PODS, list),
            (&one, ill),
        ],
    )
    .await;
    let of =
        |res: &str, name: &str| format!("/v1/shell/target?ctx=fake&ns=shop&res={res}&name={name}");
    let (st, d) = a.get(&of("apps/v1/deployments", "web")).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(
        (&d["pod"], &d["uid"], &d["container"]),
        (&json!("web-1"), &json!("p1"), &json!("api")),
        "ready before newer"
    );
    assert_eq!(
        d["owner"],
        json!({"res": "apps/v1/deployments", "kind": "Deployment", "name": "web"})
    );
    assert_eq!(
        (&d["containers"], &d["prod"]),
        (&json!(["api", "side"]), &json!(true))
    );
    let (_, d) = a.get(&of("v1/pods", "web-2")).await;
    assert_eq!(
        (&d["container"], &d["containers"]),
        (&json!("side"), &json!(["side"])),
        "the main one is not running"
    );
    assert_eq!(a.get(&of("v1/pods", "nope")).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_shell_in_a_pod_follows_the_policy_and_carries_its_prompt() {
    let one = format!("{PODS}/web-1");
    let pod = || {
        vec![(
            one.as_str(),
            web_pod("web-1", "p1", true, "2026-01-01T00:00:00Z"),
        )]
    };
    let ask =
        json!({"ns": "shop", "name": "web-1", "uid": "p1", "container": "api", "ink": "#fab387"});
    let (st, _) = app(READ_ONLY, pod())
        .await
        .post("/v1/shell/pod", ask.clone())
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let prod = app(PROD, pod()).await;
    let (st, d) = prod.post("/v1/shell/pod", ask.clone()).await;
    assert_eq!(
        (st, &d["expect"]),
        (StatusCode::PRECONDITION_FAILED, &json!("web-1"))
    );
    let mut typed = ask.clone();
    typed["confirm"] = json!({"confirmed": true, "typed": "web-1"});
    let (st, d) = prod.post("/v1/shell/pod", typed).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let argv: Vec<&str> = d["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(argv[4], d["key"]);
    assert_eq!(
        argv[5..16],
        [
            "kubectl",
            "--context",
            "fake",
            "-n",
            "shop",
            "exec",
            "-it",
            "web-1",
            "-c",
            "api",
            "--"
        ]
    );
    assert!(argv.iter().any(|a| a.contains("38;2;250;179;135m")
        && a.contains("fake · prod")
        && a.contains("web-1/api")));
    let mut other = ask;
    other["uid"] = "p0".into();
    let (st, _) = app("", pod()).await.post("/v1/shell/pod", other).await;
    assert_eq!(st, StatusCode::CONFLICT, "another pod took the name");
}

#[tokio::test]
async fn a_local_shell_has_its_own_kubeconfig_with_names_only() {
    let home = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("shell-home");
    let a = app(&format!("home = {home:?}\n{READ_ONLY}"), vec![]).await;
    let (st, d) = a.post("/v1/shell/local", json!({"ns": "shop"})).await;
    assert_eq!(
        st,
        StatusCode::OK,
        "never refused: it is the user's own shell: {d}"
    );
    let file = d["kubeconfig"].as_str().unwrap();
    let text = std::fs::read_to_string(file).unwrap();
    let y: Value = serde_yaml::from_str(&text).unwrap();
    assert_eq!(y["current-context"], "fake");
    assert_eq!(
        y["contexts"],
        json!([{"name": "fake", "context": {"cluster": "c", "user": "u", "namespace": "shop"}}])
    );
    assert!(
        !text.contains("token") && !text.contains("server"),
        "{text}"
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let env = d["argv"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|a| a.as_str()?.strip_prefix("KUBECONFIG="));
    assert!(
        env.unwrap().starts_with(&format!("{file}:")),
        "before the user's own"
    );
}
