//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! Restart and logs of a whole application, in namespace `kommand-it-apps`, deleted after.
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
use kube::api::{Api, DeleteParams, PostParams};
use serde_json::{json, Value};
use tower::ServiceExt;

const NS: &str = "kommand-it-apps";

#[tokio::test]
#[ignore]
async fn a_whole_app_restarts_and_shows_its_logs() {
    let ctx = local::context();
    let kube = Arc::new(Kube::from_kubeconfig().unwrap());
    let client = kube.client(&ctx).await.unwrap();
    let nss: Api<Namespace> = Api::all(client.clone());
    let _ = nss
        .create(
            &PostParams::default(),
            &serde_json::from_value(json!({"metadata": {"name": NS}})).unwrap(),
        )
        .await;
    let deps: Api<Deployment> = Api::namespaced(client, NS);
    for (name, replicas) in [("web", 1), ("api", 1), ("off", 0)] {
        let _ = deps.delete(name, &DeleteParams::default()).await;
        let d = json!({
            "metadata": {"name": name, "labels": {"app.kubernetes.io/part-of": "shop"}},
            "spec": {"replicas": replicas, "selector": {"matchLabels": {"app": name}},
              "template": {"metadata": {"labels": {"app": name}}, "spec": {"terminationGracePeriodSeconds": 0,
                "containers": [{"name": "c", "image": "busybox:1.36",
                  "command": ["sh", "-c", format!("while :; do echo hello-{name}; sleep 1; done")]}]}}}});
        deps.create(&PostParams::default(), &serde_json::from_value(d).unwrap())
            .await
            .unwrap();
    }
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let bearer = format!("Bearer {}", token.as_str());
    let toml = format!("[clusters.\"{ctx}\"]\nconfirm = \"strict\"\n");
    let app = router(AppState {
        token,
        config: kommandd::config::Live::new(config::parse(&toml).unwrap()),
        kube,
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    });
    let send = |req: axum::http::request::Builder, body: Value| {
        let req = req
            .header("authorization", &bearer)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let st = res.status();
            let b = res.into_body().collect().await.unwrap().to_bytes();
            (st, serde_json::from_slice::<Value>(&b).unwrap_or_default())
        }
    };
    let id = format!("label:{NS}/shop");
    let list = format!("/v1/apps?ctx={ctx}&ns={NS}&app={id}");
    for _ in 0..60 {
        let (_, r) = send(Request::get(&list), json!({})).await;
        if r["apps"][0]["ready"] == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let post = |path: &str, body: Value| send(Request::post(format!("/v1/actions/{path}")), body);
    let all = json!([
        format!("Deployment/{NS}/web"),
        format!("Deployment/{NS}/api")
    ]);
    let typed = json!({"confirmed": true, "typed": "shop"});
    let restart = |workloads: &Value, confirm: Value| {
        post(
            "app-restart",
            json!({"ctx": ctx, "app": id, "workloads": workloads, "confirm": confirm}),
        )
    };
    let (st, _) = restart(&all, json!({"confirmed": true})).await;
    assert_eq!(
        st,
        StatusCode::PRECONDITION_FAILED,
        "strict: the name is typed"
    );
    let (st, _) = restart(&json!([format!("Deployment/{NS}/web")]), typed.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT, "not what was shown");
    let restarted = |d: Deployment| {
        let a = d.spec.template.metadata.unwrap_or_default().annotations;
        a.is_some_and(|a| a.contains_key("kubectl.kubernetes.io/restartedAt"))
    };
    assert!(
        !restarted(deps.get("web").await.unwrap()),
        "nothing changed so far"
    );
    let (st, r) = restart(&all, typed.clone()).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    for (name, want) in [("web", true), ("api", true), ("off", false)] {
        assert_eq!(restarted(deps.get(name).await.unwrap()), want, "{name}");
    }
    let (st, r) = post("app-sync", json!({"ctx": ctx, "app": id, "confirm": typed})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "not an Argo CD app: {r}");

    // the Logs view's session: every workload of the app together, the stopped one included
    let open = json!({"ctx": ctx, "app": id, "since": "15m"});
    let (st, r) = send(Request::post("/v1/logs"), open).await;
    assert_eq!((st, &r["title"]), (StatusCode::OK, &json!("shop")), "{r}");
    let read = format!("/v1/logs/{}?wait=5", r["id"].as_str().unwrap());
    let mut seen = String::new();
    for _ in 0..20 {
        seen = send(Request::get(&read), json!({})).await.1["lines"].to_string();
        if seen.contains("hello-web") && seen.contains("hello-api") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(
        seen.contains("hello-web") && seen.contains("hello-api"),
        "{seen}"
    );

    let (st, r) = post("app-logs", json!({"ctx": ctx, "app": id})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let argv: Vec<&str> = r["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    tokio::time::sleep(Duration::from_secs(4)).await;
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new(argv[0])
        .args(&argv[1..])
        .process_group(0)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    // Ctrl-C in the terminal: SIGINT to the group. The output only ends once every kubectl is gone.
    let group = format!("-{}", child.id());
    std::process::Command::new("kill")
        .args(["-INT", "--", &group])
        .status()
        .unwrap();
    let out = tokio::task::spawn_blocking(move || child.wait_with_output());
    let out = tokio::time::timeout(Duration::from_secs(10), out)
        .await
        .expect("Ctrl-C stops every kubectl")
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("hello-web") && text.contains("hello-api"),
        "{text}"
    );
    let _ = nss.delete(NS, &DeleteParams::default()).await;
}
