//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test --test it_history -- --ignored`.
//! Records a Deployment, a ConfigMap and a Secret of namespace `kommand-it-history` (deleted after),
//! goes back to before a change through the ordinary apply path, stops and finds what changed
//! meanwhile. The history file is in a temporary folder. Never point this at production.

mod local;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use k8s_openapi::api::core::v1::Namespace;
use kommandd::{
    config,
    history::History,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
    triage::Triage,
};
use kube::api::{Api, DeleteParams, DynamicObject, Patch, PatchParams, PostParams};
use kube::discovery::ApiResource;
use serde_json::{json, Value};
use tower::ServiceExt;

const NS: &str = "kommand-it-history";
const CLEAR: &str = "kommand-it-hunter2";

fn ctx() -> String {
    local::context()
}

struct App {
    router: axum::Router,
    token: String,
    history: Arc<History>,
}

fn app(dir: &std::path::Path, settings: &str) -> App {
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let config = config::parse(&format!("[clusters.\"{}\"]\n{settings}\n", ctx())).unwrap();
    let history = History::open(dir, b"it-key", config.history.clone()).unwrap();
    history.start();
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config),
        kube: Arc::new(Kube::from_kubeconfig().unwrap()),
        tables: Arc::default(),
        triage: Arc::new(Triage::recorded(Ok(history.clone()))),
        forwards: Arc::default(),
    };
    App {
        router: router(state),
        token: t,
        history,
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
    async fn get(&self, path: &str, q: &str) -> (StatusCode, Value) {
        self.send(
            Request::get(format!("{path}?ctx={}&{q}", ctx())),
            Body::empty(),
        )
        .await
    }
    async fn apply(&self, extra: Value) -> (StatusCode, Value) {
        let mut b = json!({"ctx": ctx(), "res": "apps/v1/deployments", "ns": NS, "name": "web", "confirm": {"confirmed": true}});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.send(
            Request::post("/v1/actions/apply"),
            Body::from(b.to_string()),
        )
        .await
    }
    /// The history of our namespace once `ok` holds.
    async fn until(&self, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..80 {
            last = self.get("/v1/history", &format!("ns={NS}&hours=1")).await.1;
            if ok(&last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let entries = last["entries"].as_array().into_iter().flatten();
        let said: Vec<_> = entries
            .map(|e| {
                format!(
                    "{} {} {} {} {}",
                    e["at"], e["after"], e["kind"], e["name"], e["summary"]
                )
            })
            .collect();
        panic!("{what}: {said:#?} {} {}", last["ranges"], last["notes"]);
    }
}

fn find<'a>(h: &'a Value, kind: &str, name: &str, says: &str) -> Option<&'a Value> {
    h["entries"].as_array()?.iter().find(|e| {
        e["kind"] == kind
            && e["name"] == name
            && e["summary"].as_str().is_some_and(|s| s.contains(says))
    })
}

fn api(client: &kube::Client, group: &str, kind: &str, plural: &str) -> Api<DynamicObject> {
    let api_version = if group.is_empty() {
        "v1".into()
    } else {
        format!("{group}/v1")
    };
    let ar = ApiResource {
        group: group.into(),
        version: "v1".into(),
        api_version,
        kind: kind.into(),
        plural: plural.into(),
    };
    Api::namespaced_with(client.clone(), NS, &ar)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn record_go_back_and_find_what_was_missed() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("kommand-it-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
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
    let deps = api(&client, "apps", "Deployment", "deployments");
    let cms = api(&client, "", "ConfigMap", "configmaps");
    let secrets = api(&client, "", "Secret", "secrets");
    let person = PatchParams {
        field_manager: Some("kubectl-edit".into()),
        ..Default::default()
    };
    let make = |v: Value| serde_json::from_value::<DynamicObject>(v).unwrap();
    for (a, o) in [
        (
            &deps,
            json!({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": "web"}, "spec": {"replicas": 1,
            "selector": {"matchLabels": {"app": "web"}}, "template": {"metadata": {"labels": {"app": "web"}},
            "spec": {"terminationGracePeriodSeconds": 0, "containers": [{"name": "web", "image": "busybox:1.36", "command": ["sleep", "3600"],
                "env": [{"name": "DB_PASSWORD", "value": CLEAR}, {"name": "MODE", "value": "slow"}]}]}}}}),
        ),
        (
            &cms,
            json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "conf"}, "data": {"mode": "a"}}),
        ),
        (
            &secrets,
            json!({"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "db"}, "stringData": {"url": CLEAR}}),
        ),
    ] {
        a.create(&PostParams::default(), &make(o)).await.unwrap();
    }

    let a = app(&dir, "");
    let h = a
        .until("recording", |h| {
            h["recording"] == true
                && h["ranges"][0][0].is_i64()
                && find(h, "Secret", "db", "Created").is_some()
        })
        .await;
    assert!(find(&h, "Deployment", "web", "Created").is_some(), "{h:#}");

    // the history counts in seconds
    let t0 = h["to"].as_i64().unwrap();
    assert!(h["ranges"][0][0].as_i64().unwrap() <= t0);
    tokio::time::sleep(Duration::from_millis(1100)).await;

    // changes, by hand
    let patch = |v: Value| Patch::Merge(v);
    deps.patch("web", &person, &patch(json!({"spec": {"replicas": 2}})))
        .await
        .unwrap();
    secrets
        .patch(
            "db",
            &person,
            &patch(json!({"stringData": {"url": format!("{CLEAR}-2")}})),
        )
        .await
        .unwrap();
    let h = a
        .until("the changes", |h| {
            find(h, "Deployment", "web", "replicas 1 → 2").is_some()
                && find(h, "Secret", "db", "key changed: url").is_some()
        })
        .await;
    let e = find(&h, "Deployment", "web", "replicas 1 → 2").unwrap();
    assert_eq!(
        (&e["actor"], &e["by"], &e["tone"]),
        (&json!("kubectl-edit"), &json!("person"), &json!("person"))
    );
    assert!(
        h["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["id"] == e["app"]),
        "{h:#}"
    );
    let id = e["id"].as_str().unwrap();
    let (_, c) = a.get("/v1/history/change", &format!("id={id}")).await;
    assert!(
        c["diff"]
            .as_str()
            .unwrap()
            .contains("-  replicas: 1\n+  replicas: 2"),
        "{c}"
    );
    assert_eq!(c["restorable"], true);

    // a Secret does not go back, and says why
    let s = find(&h, "Secret", "db", "key changed").unwrap()["id"]
        .as_str()
        .unwrap();
    let (st, r) = a.get("/v1/history/restore", &format!("id={s}")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(
        r["message"]
            .as_str()
            .unwrap()
            .contains("never records its values"),
        "{r}"
    );

    // the Deployment does, by the apply path: its diff, then its policy, then the change
    let (st, r) = a.get("/v1/history/restore", &format!("id={id}")).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, d) = a
        .apply(json!({"yaml": r["yaml"], "base": r["base"], "dry_run": true}))
        .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let diff = d["diff"].as_str().unwrap();
    assert!(diff.contains("-  replicas: 2\n+  replicas: 1"), "{diff}");
    assert_eq!(
        diff.lines().filter(|l| l.starts_with(['+', '-'])).count(),
        4,
        "only the replicas: {diff}"
    );
    assert_eq!(
        deps.get("web").await.unwrap().data["spec"]["replicas"],
        2,
        "nothing changed yet"
    );
    let ro_dir = dir.join("ro");
    let (st, _) = app(&ro_dir, "mode = \"read-only\"")
        .apply(json!({"yaml": r["yaml"], "base": r["base"]}))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, d) = a.apply(json!({"yaml": r["yaml"], "base": r["base"]})).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let live = deps.get("web").await.unwrap();
    assert_eq!(live.data["spec"]["replicas"], 1);
    assert_eq!(
        live.data["spec"]["template"]["spec"]["containers"][0]["env"][0]["value"], CLEAR,
        "the masked value stayed"
    );
    let h = a
        .until("our own change", |h| {
            find(h, "Deployment", "web", "replicas 2 → 1").is_some()
        })
        .await;
    let ours = find(&h, "Deployment", "web", "replicas 2 → 1").unwrap();
    assert_eq!(
        (&ours["actor"], &ours["by"]),
        (&json!("kommandd"), &json!("person"))
    );
    let t1 = h["to"].as_i64().unwrap();
    let (_, cmp) = a
        .get("/v1/history/compare", &format!("ns={NS}&from={t0}&to={t1}"))
        .await;
    let names: Vec<_> = cmp["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["Secret"],
        "the Deployment is back where it was: {cmp:#}"
    );

    // a removal, live: nobody's entry tells who, and nobody is named
    let label = |v: Value| Patch::Merge(json!({"metadata": {"labels": {"x": v}}}));
    cms.patch("conf", &person, &label(json!("1")))
        .await
        .unwrap();
    let h = a
        .until("the label", |h| {
            find(h, "ConfigMap", "conf", "/x").is_some()
        })
        .await;
    let e = find(&h, "ConfigMap", "conf", "/x").unwrap();
    assert_eq!(e["actor"], "kubectl-edit");
    let id_added = e["id"].clone();
    let other = PatchParams {
        field_manager: Some("kubectl-label".into()),
        ..Default::default()
    };
    cms.patch("conf", &other, &label(Value::Null))
        .await
        .unwrap();
    let removed = |h: &Value| {
        find(h, "ConfigMap", "conf", "/x")
            .filter(|e| e["id"] != id_added)
            .cloned()
    };
    let h = a.until("the removal", |h| removed(h).is_some()).await;
    let e = removed(&h).unwrap();
    assert_eq!(
        (&e["actor"], &e["after"]),
        (&Value::Null, &Value::Null),
        "{e}"
    );
    assert!(e["at"].as_i64().unwrap() >= h["to"].as_i64().unwrap() - 45);

    // recreated under the same name: not the object that changed
    let cm = |v: &str| {
        make(
            json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "again"}, "data": {"mode": v}}),
        )
    };
    cms.create(&PostParams::default(), &cm("a")).await.unwrap();
    a.until("the new one", |h| {
        find(h, "ConfigMap", "again", "Created").is_some()
    })
    .await;
    cms.patch("again", &person, &patch(json!({"data": {"mode": "b"}})))
        .await
        .unwrap();
    let h = a
        .until("its change", |h| {
            find(h, "ConfigMap", "again", "key changed").is_some()
        })
        .await;
    let id = find(&h, "ConfigMap", "again", "key changed").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    cms.delete("again", &DeleteParams::default()).await.unwrap();
    cms.create(&PostParams::default(), &cm("c")).await.unwrap();
    let (st, r) = a.get("/v1/history/restore", &format!("id={id}")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{r}");
    assert!(
        r["message"].as_str().unwrap().contains("created again"),
        "{r}"
    );

    // an autoscaler decides of the replicas: going back leaves them; its own changes are recorded
    let hpas = api(
        &client,
        "autoscaling",
        "HorizontalPodAutoscaler",
        "horizontalpodautoscalers",
    );
    let hpa = json!({"apiVersion": "autoscaling/v1", "kind": "HorizontalPodAutoscaler", "metadata": {"name": "web-hpa"},
        "spec": {"minReplicas": 1, "maxReplicas": 3, "targetCPUUtilizationPercentage": 80,
        "scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "web"}}});
    hpas.create(&PostParams::default(), &make(hpa))
        .await
        .unwrap();
    let nets = api(
        &client,
        "networking.k8s.io",
        "NetworkPolicy",
        "networkpolicies",
    );
    let net = json!({"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": "all"}, "spec": {"podSelector": {}, "policyTypes": ["Ingress"], "ingress": [{}]}});
    nets.create(&PostParams::default(), &make(net))
        .await
        .unwrap();
    let h = a
        .until("autoscaler and policy", |h| {
            find(h, "HorizontalPodAutoscaler", "web-hpa", "Created").is_some()
                && find(h, "NetworkPolicy", "all", "Created").is_some()
        })
        .await;
    let first = find(&h, "Deployment", "web", "replicas 2 → 1").unwrap()["id"]
        .as_str()
        .unwrap();
    let (st, r) = a.get("/v1/history/restore", &format!("id={first}")).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert!(r["warning"].as_str().unwrap().contains("web-hpa"), "{r}");
    assert!(r["yaml"].as_str().unwrap().contains("replicas: 1"), "{r}");
    hpas.delete("web-hpa", &DeleteParams::default())
        .await
        .unwrap();

    // kommandd off: a change, a deletion, a rollout; found at the next start
    drop(a);
    tokio::time::sleep(Duration::from_secs(3)).await;
    deps.patch(
        "web",
        &person,
        &patch(json!({"spec": {"template": {"metadata": {"annotations": {"v": "2"}}}}})),
    )
    .await
    .unwrap();
    cms.delete("conf", &DeleteParams::default()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(62)).await;
    let a = app(&dir, "");
    let h = a
        .until("the gap", |h| {
            h["rebuilding"] == false
                && h["recording"] == true
                && find(h, "ConfigMap", "conf", "Deleted").is_some()
                && find(h, "Deployment", "web", "annotations v").is_some()
        })
        .await;
    let gone = find(&h, "ConfigMap", "conf", "Deleted").unwrap();
    assert!(
        gone["after"].as_i64().unwrap() < gone["at"].as_i64().unwrap() - 50,
        "between two times: {gone}"
    );
    let roll = find(&h, "Deployment", "web", "annotations v").unwrap();
    assert_eq!(roll["after"], Value::Null, "the cluster dates it");
    assert!(roll["at"].as_i64().unwrap() < gone["at"].as_i64().unwrap() - 50);
    assert_eq!(h["ranges"].as_array().unwrap().len(), 2, "{h:#}");
    let twice = h["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["what"] == "rollout")
        .count();
    assert_eq!(twice, 0, "the revisions were recorded: said once");
    // with no recording at all, the revisions tell the rollouts
    let b = app(&dir.join("new"), "");
    let h2 = b
        .until("rebuilt", |h| {
            h["rebuilding"] == false
                && h["entries"]
                    .as_array()
                    .is_some_and(|e| e.iter().any(|e| e["what"] == "rollout"))
        })
        .await;
    assert!(
        find(&h2, "Deployment", "web", "Revision 2: annotations v").is_some(),
        "{h2:#}"
    );

    // no value in any file, however it was written
    a.history.flush();
    b.history.flush();
    let mut files = vec![dir.clone()];
    let mut read = 0;
    while let Some(p) = files.pop() {
        if p.is_dir() {
            files.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
        } else {
            let bytes = std::fs::read(&p).unwrap();
            read += bytes.len();
            for v in [CLEAR, "a29tbWFuZC1pdC1odW50ZXIy"] {
                assert!(
                    !bytes.windows(v.len()).any(|w| w == v.as_bytes()),
                    "{v} in {}",
                    p.display()
                );
            }
        }
    }
    assert!(read > 10_000);
    let _ = nss.delete(NS, &DeleteParams::default()).await;
    let _ = std::fs::remove_dir_all(&dir);
}
