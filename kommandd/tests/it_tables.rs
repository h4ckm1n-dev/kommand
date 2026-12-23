//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! Works in namespace `kommand-it` and removes what it creates. Never point
//! this at production.

mod local;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use futures::FutureExt;
use http_body_util::BodyExt;
use k8s_openapi::api::core::v1::{ConfigMap, Namespace, ServiceAccount};
use k8s_openapi::api::rbac::v1::{Role, RoleBinding};
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    tables::Tables,
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, ListParams, ObjectMeta, Patch, PatchParams, PostParams};
use serde_json::Value;
use tower::ServiceExt;

const NS: &str = "kommand-it";

fn ctx() -> String {
    local::context()
}

struct App {
    router: axum::Router,
    token: String,
    tables: Arc<Tables>,
}

fn app_with(kube: Kube, tables: Tables) -> App {
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let tables = Arc::new(tables);
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config::parse("").unwrap()),
        kube: Arc::new(kube),
        tables: tables.clone(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    App {
        router: router(state),
        token: t,
        tables,
    }
}

fn app() -> App {
    app_with(Kube::from_kubeconfig().unwrap(), Tables::default())
}

impl App {
    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let req = Request::get(uri)
            .header("authorization", format!("Bearer {}", self.token))
            .body(Body::empty())
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// First request, then poll until the initial list is complete.
    async fn loaded(&self, uri: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let (st, v) = self.get(uri).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            if v["complete"] == true || Instant::now() > deadline {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn client() -> kube::Client {
    Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap()
}

async fn ensure_ns(c: &kube::Client) {
    let ns = Namespace {
        metadata: ObjectMeta {
            name: Some(NS.into()),
            ..Default::default()
        },
        ..Default::default()
    };
    match Api::<Namespace>::all(c.clone())
        .create(&PostParams::default(), &ns)
        .await
    {
        Ok(_) => {}
        Err(kube::Error::Api(s)) if s.code == 409 => {}
        Err(e) => panic!("namespace {NS}: {e}"),
    }
}

/// The time alone isn't enough: a Mac's clock counts microseconds, and two tests can start in the same one.
fn unique(prefix: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let i = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{prefix}-{n}-{i}")
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn lists_kube_system_pods_with_server_columns() {
    let app = app();
    let v = app
        .loaded(&format!(
            "/v1/table?ctx={}&res=v1/pods&ns=kube-system",
            ctx()
        ))
        .await;
    assert!(v["error"].is_null(), "{v}");
    assert_eq!(v["complete"], true);
    let cols: Vec<&str> = v["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(cols[0], "Name");
    assert!(
        cols.contains(&"Status") && cols.contains(&"Age"),
        "{cols:?}"
    );
    assert!(v["columns"][0]["type"].is_string());
    assert!(v["columns"][0]["priority"].is_number());
    let rows = v["rows"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert_eq!(v["total"].as_u64().unwrap() as usize, rows.len());
    for r in rows {
        assert_eq!(r["namespace"], "kube-system");
        assert!(!r["uid"].as_str().unwrap().is_empty());
        assert_eq!(r["cells"].as_array().unwrap().len(), cols.len());
        assert_eq!(r["cells"][0], r["name"]);
    }
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn created_configmap_wakes_a_waiting_request() {
    let c = client().await;
    ensure_ns(&c).await;
    let app = Arc::new(app());
    let run = unique("run");
    let base = format!(
        "/v1/table?ctx={}&res=v1/configmaps&ns={NS}&labels=kommand-it/run%3D{run}",
        ctx()
    );
    let v = app.loaded(&base).await;
    assert!(v["error"].is_null(), "{v}");
    assert_eq!(v["total"], 0);
    let rev = v["rev"].as_u64().unwrap();

    // Nothing changes: the request waits `wait` and returns the same rev.
    let t = Instant::now();
    let (_, same) = app.get(&format!("{base}&since={rev}&wait=1")).await;
    assert!(
        t.elapsed() >= Duration::from_millis(900),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(same["rev"].as_u64(), Some(rev));

    let waiting = {
        let app = app.clone();
        let uri = format!("{base}&since={rev}&wait=10");
        tokio::spawn(async move {
            let v = app.get(&uri).await;
            (v, Instant::now())
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let cms = Api::<ConfigMap>::namespaced(c.clone(), NS);
    let name = unique("cm");
    let cm = ConfigMap {
        metadata: ObjectMeta {
            name: Some(name.clone()),
            labels: Some([("kommand-it/run".to_string(), run.clone())].into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let created = Instant::now();
    cms.create(&PostParams::default(), &cm).await.unwrap();
    let ((st, v), done) = waiting.await.unwrap();
    let latency = done.saturating_duration_since(created);

    let _ = cms.delete(&name, &DeleteParams::default()).await;
    assert_eq!(st, StatusCode::OK);
    assert!(latency < Duration::from_secs(2), "{latency:?}");
    assert_eq!(v["rev"].as_u64(), Some(rev + 1), "{v}");
    assert_eq!(v["total"], 1);
    assert_eq!(v["rows"][0]["name"], name.as_str());
    assert_eq!(v["rows"][0]["namespace"], NS);

    // The deletion removes the row.
    let (_, v) = app.get(&format!("{base}&since={}&wait=10", rev + 1)).await;
    assert_eq!(v["rev"].as_u64(), Some(rev + 2), "{v}");
    assert_eq!(v["total"], 0);
}

async fn ensure_sa(c: &kube::Client, name: &str) -> Api<ServiceAccount> {
    let sa = ServiceAccount {
        metadata: ObjectMeta {
            name: Some(name.into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let sas = Api::<ServiceAccount>::namespaced(c.clone(), NS);
    match sas.create(&PostParams::default(), &sa).await {
        Ok(_) => {}
        Err(kube::Error::Api(s)) if s.code == 409 => {}
        Err(e) => panic!("serviceaccount: {e}"),
    }
    sas
}

/// Same kubeconfig, but every request impersonates ServiceAccount `sa` in `NS`.
fn impersonating(sa: &str) -> Kube {
    let ctx = ctx();
    let mut kc = kube::config::Kubeconfig::read().unwrap();
    let user = kc
        .contexts
        .iter()
        .find(|c| c.name == ctx)
        .and_then(|c| c.context.as_ref()?.user.clone())
        .expect("context user");
    let auth = kc
        .auth_infos
        .iter_mut()
        .find(|a| a.name == user)
        .and_then(|a| a.auth_info.as_mut())
        .expect("auth info");
    auth.impersonate = Some(format!("system:serviceaccount:{NS}:{sa}"));
    Kube::new(kc)
}

/// Role on configmaps in `NS` with exactly `verbs`, bound to `sa` (server-side apply).
async fn grant_configmaps(c: &kube::Client, sa: &str, verbs: &[&str]) {
    let pp = PatchParams::apply("kommand-it").force();
    let role = serde_json::json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "Role",
        "metadata": {"name": sa, "namespace": NS},
        "rules": [{"apiGroups": [""], "resources": ["configmaps"], "verbs": verbs}],
    });
    Api::<Role>::namespaced(c.clone(), NS)
        .patch(sa, &pp, &Patch::Apply(role))
        .await
        .unwrap();
    let binding = serde_json::json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "RoleBinding",
        "metadata": {"name": sa, "namespace": NS},
        "roleRef": {"apiGroup": "rbac.authorization.k8s.io", "kind": "Role", "name": sa},
        "subjects": [{"kind": "ServiceAccount", "name": sa, "namespace": NS}],
    });
    Api::<RoleBinding>::namespaced(c.clone(), NS)
        .patch(sa, &pp, &Patch::Apply(binding))
        .await
        .unwrap();
}

fn labelled_cm(name: &str, run: &str) -> ConfigMap {
    ConfigMap {
        metadata: ObjectMeta {
            name: Some(name.into()),
            labels: Some([("kommand-it/run".to_string(), run.to_string())].into()),
            ..Default::default()
        },
        ..Default::default()
    }
}

impl App {
    /// Long-poll until `pred` holds; returns the matching body and every
    /// body seen on the way.
    async fn until(
        &self,
        base: &str,
        secs: u64,
        pred: impl Fn(&Value) -> bool,
    ) -> (Value, Vec<Value>) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        let (_, mut v) = self.get(base).await;
        let mut seen = vec![v.clone()];
        while !pred(&v) {
            assert!(Instant::now() < deadline, "timed out; last: {v}");
            let rev = v["rev"].as_u64().unwrap();
            v = self.get(&format!("{base}&since={rev}&wait=5")).await.1;
            seen.push(v.clone());
        }
        (v, seen)
    }
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn watch_failure_is_shown_then_clears_on_recovery() {
    let c = client().await;
    ensure_ns(&c).await;
    let sa_name = "kommand-it-nowatch";
    let sas = ensure_sa(&c, sa_name).await;
    grant_configmaps(&c, sa_name, &["get", "list"]).await;
    let cms = Api::<ConfigMap>::namespaced(c.clone(), NS);
    let run = unique("run");
    let selector = format!("kommand-it/run={run}");
    cms.create(&PostParams::default(), &labelled_cm("cm-old", &run))
        .await
        .unwrap();

    let app = app_with(impersonating(sa_name), Tables::default());
    let base = format!(
        "/v1/table?ctx={}&res=v1/configmaps&ns={NS}&labels=kommand-it/run%3D{run}&limit=500",
        ctx()
    );
    // Assertions run inside catch_unwind so the cleanup below always runs.
    let result = std::panic::AssertUnwindSafe(async {
        // list works, watch is refused: the table says so instead of freezing.
        let (v, _) = app.until(&base, 15, |v| !v["error"].is_null()).await;
        assert_eq!(v["error"]["kind"], "forbidden", "{v}");
        assert_eq!(
            v["error"]["message"],
            format!("Access denied: watch configmaps in {NS}")
        );
        assert!(v["error"]["raw"].as_str().unwrap().contains("watch"));
        assert_eq!(v["total"], 1);

        // While the watch keeps failing, its re-lists still reconcile rows:
        // 101 new objects (> 100: paged re-list) and one deleted.
        for i in 0..101 {
            cms.create(
                &PostParams::default(),
                &labelled_cm(&format!("cm-{i:03}"), &run),
            )
            .await
            .unwrap();
        }
        cms.delete("cm-old", &DeleteParams::default())
            .await
            .unwrap();
        let (v, seen) = app
            .until(&base, 45, |v| {
                v["total"] == 101 && v["rows"][0]["name"] == "cm-000"
            })
            .await;
        assert!(
            seen.iter().all(|s| s["error"]["kind"] == "forbidden"),
            "error must not flap while the watch still fails: {seen:?}"
        );
        assert_eq!(v["error"]["kind"], "forbidden");

        // Recovery: grant watch; the error clears and live updates resume.
        grant_configmaps(&c, sa_name, &["get", "list", "watch"]).await;
        let (v, _) = app.until(&base, 45, |v| v["error"].is_null()).await;
        assert_eq!(v["total"], 101);
        let rev = v["rev"].as_u64().unwrap();
        let created = Instant::now();
        cms.create(&PostParams::default(), &labelled_cm("cm-live", &run))
            .await
            .unwrap();
        let (_, v) = app.get(&format!("{base}&since={rev}&wait=10")).await;
        assert!(
            created.elapsed() < Duration::from_secs(2),
            "{:?}",
            created.elapsed()
        );
        assert_eq!(v["total"], 102, "{v}");
        assert!(v["error"].is_null());
    })
    .catch_unwind()
    .await;

    let _ = cms
        .delete_collection(
            &DeleteParams::default(),
            &ListParams::default().labels(&selector),
        )
        .await;
    let _ = Api::<RoleBinding>::namespaced(c.clone(), NS)
        .delete(sa_name, &DeleteParams::default())
        .await;
    let _ = Api::<Role>::namespaced(c.clone(), NS)
        .delete(sa_name, &DeleteParams::default())
        .await;
    let _ = sas.delete(sa_name, &DeleteParams::default()).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn forbidden_list_says_so_in_plain_words() {
    let c = client().await;
    ensure_ns(&c).await;
    let sa_name = "kommand-it-noaccess";
    let sas = ensure_sa(&c, sa_name).await;
    let ctx = ctx();
    let app = app_with(impersonating(sa_name), Tables::default());

    let (st, v) = app
        .get(&format!("/v1/table?ctx={ctx}&res=v1/secrets&ns={NS}"))
        .await;
    let _ = sas.delete(sa_name, &DeleteParams::default()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["error"]["kind"], "forbidden", "{v}");
    assert_eq!(
        v["error"]["message"],
        format!("Access denied: list secrets in {NS}")
    );
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("Access denied: list secrets"));
    assert!(v["error"]["raw"].as_str().unwrap().contains("forbidden"));
    assert_eq!(v["rows"], serde_json::json!([]));
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn caller_mistakes_and_bad_filter() {
    let app = app();
    let ctx = ctx();
    let (st, v) = app.get(&format!("/v1/table?ctx={ctx}&res=v1/nope")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["message"], "Unknown resource: v1/nope");
    let (st, v) = app.get("/v1/table?ctx=nope-ctx&res=v1/pods").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["message"], "Unknown context: nope-ctx");

    // A bad regex does not wait and still serves the unfiltered rows.
    let t = Instant::now();
    let (st, v) = app
        .get(&format!(
            "/v1/table?ctx={ctx}&res=v1/namespaces&filter=%5B&since=1&wait=10"
        ))
        .await;
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["error"]["kind"], "bad_filter");
    assert_eq!(v["error"]["message"], "Invalid filter: unclosed bracket");
    assert!(v["total"].as_u64().unwrap() >= 1);

    // Filter, sort and paging go through the endpoint.
    let (_, v) = app
        .get(&format!(
            "/v1/table?ctx={ctx}&res=v1/namespaces&filter=KUBE-&sort=Name&desc=1&limit=1"
        ))
        .await;
    assert!(v["error"].is_null(), "{v}");
    assert!(v["total"].as_u64().unwrap() >= 2);
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
    assert_eq!(v["rows"][0]["name"], "kube-system");
    assert!(v["rows"][0]["namespace"].is_null());
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn idle_session_is_dropped() {
    let app = app_with(
        Kube::from_kubeconfig().unwrap(),
        Tables::new(Duration::from_secs(1)),
    );
    let (st, _) = app
        .get(&format!("/v1/table?ctx={}&res=v1/namespaces", ctx()))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(app.tables.len(), 1);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert_eq!(app.tables.len(), 0);
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn bad_label_selector_is_a_bad_request() {
    let app = app();
    let (st, v) = app
        .get(&format!(
            "/v1/table?ctx={}&res=v1/configmaps&ns={NS}&labels=a%3D%3D%3Db",
            ctx()
        ))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["error"]["kind"], "bad_request", "{v}");
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.starts_with("Request refused by the cluster: "), "{msg}");
    assert!(!v["error"]["raw"].as_str().unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs KOMMAND_IT_CONTEXT"]
async fn refused_fetch_is_shown_then_repaired() {
    let c = client().await;
    ensure_ns(&c).await;
    let sa_name = "kommand-it-noget";
    let sas = ensure_sa(&c, sa_name).await;
    grant_configmaps(&c, sa_name, &["list", "watch"]).await;
    let cms = Api::<ConfigMap>::namespaced(c.clone(), NS);
    let run = unique("run");
    let selector = format!("kommand-it/run={run}");
    let app = app_with(impersonating(sa_name), Tables::default());
    let base = format!(
        "/v1/table?ctx={}&res=v1/configmaps&ns={NS}&labels=kommand-it/run%3D{run}",
        ctx()
    );
    // Assertions run inside catch_unwind so the cleanup below always runs.
    let result = std::panic::AssertUnwindSafe(async {
        let v = app.loaded(&base).await;
        assert!(v["error"].is_null(), "{v}");
        tokio::time::sleep(Duration::from_millis(500)).await; // watch up

        // The watch sees the new object, but fetching its row is refused.
        cms.create(&PostParams::default(), &labelled_cm("cm-a", &run))
            .await
            .unwrap();
        let (v, _) = app.until(&base, 15, |v| !v["error"].is_null()).await;
        assert_eq!(v["error"]["kind"], "forbidden", "{v}");
        assert_eq!(
            v["error"]["message"],
            format!("Access denied: get configmaps in {NS}")
        );
        assert_eq!(v["total"], 0);

        // Once `get` is allowed, the restarted run repairs the row and clears the error.
        grant_configmaps(&c, sa_name, &["get", "list", "watch"]).await;
        let (v, _) = app
            .until(&base, 45, |v| v["error"].is_null() && v["total"] == 1)
            .await;
        assert_eq!(v["rows"][0]["name"], "cm-a");
    })
    .catch_unwind()
    .await;

    let _ = cms
        .delete_collection(
            &DeleteParams::default(),
            &ListParams::default().labels(&selector),
        )
        .await;
    let _ = Api::<RoleBinding>::namespaced(c.clone(), NS)
        .delete(sa_name, &DeleteParams::default())
        .await;
    let _ = Api::<Role>::namespaced(c.clone(), NS)
        .delete(sa_name, &DeleteParams::default())
        .await;
    let _ = sas.delete(sa_name, &DeleteParams::default()).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
