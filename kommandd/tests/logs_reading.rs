//! When a container's past lines are said to be all read, against a fake API server: "0 erreur" depends on it.

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use futures::StreamExt;
use http_body_util::BodyExt;
use k8s_openapi::jiff::{SignedDuration, Timestamp};
use kommandd::{
    config,
    kube::Kube,
    logs::{self, Logs},
    server::AppState,
    token::{self, MemStore},
};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc,
    },
    time::Duration,
};
use tower::ServiceExt;

#[derive(Clone)]
struct Fake {
    mode: &'static str,
    versions: Arc<AtomicUsize>,
    logs: Arc<AtomicUsize>,
}
type Q = Query<std::collections::HashMap<String, String>>;
fn pod() -> Value {
    json!({"apiVersion":"v1","kind":"Pod","metadata":{"name":"p","namespace":"n","uid":"u","resourceVersion":"1","creationTimestamp":"2026-12-22T00:00:00Z"},
      "spec":{"containers":[{"name":"c","image":"i"}]},
      "status":{"phase":"Running","containerStatuses":[{"name":"c","image":"i","imageID":"","ready":true,"restartCount":0,"state":{"running":{"startedAt":"2026-12-22T00:00:00Z"}}}]}})
}
async fn version(State(f): State<Fake>) -> Response {
    // the first probe is refused by what stands in front of the server, then all is well
    if f.versions.fetch_add(1, SeqCst) == 0 && f.mode == "cut" {
        return (StatusCode::BAD_GATEWAY, "down").into_response();
    }
    Json(json!({"major":"1","minor":"31","gitVersion":"v1.31.0","gitCommit":"","gitTreeState":"","buildDate":"","goVersion":"","compiler":"","platform":""})).into_response()
}
async fn pods(Query(q): Q) -> Response {
    if q.contains_key("watch") {
        return Body::from_stream(futures::stream::pending::<Result<Vec<u8>, Infallible>>())
            .into_response();
    }
    Json(json!({"apiVersion":"v1","kind":"PodList","metadata":{"resourceVersion":"1"},"items":[pod()]})).into_response()
}
async fn one(Path(_): Path<String>) -> Json<Value> {
    Json(pod())
}
fn at(back: i64, t: &str) -> Vec<u8> {
    format!(
        "{} {t}\n",
        Timestamp::now() - SignedDuration::from_millis(back)
    )
    .into_bytes()
}
async fn log(State(f): State<Fake>) -> Response {
    let n = f.logs.fetch_add(1, SeqCst);
    let body = match f.mode {
        "behind" => futures::stream::unfold(0, |i| async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Some((Ok::<_, Infallible>(at(1000, &format!("INFO {i}"))), i + 1))
        })
        .boxed(),
        "slow" => futures::stream::once(async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Ok(at(60_000, "ERROR past"))
        })
        .chain(futures::stream::pending())
        .boxed(),
        _ => {
            if n > 0 {
                tokio::time::sleep(Duration::from_secs(8)).await;
            }
            futures::stream::once(async move {
                Ok(if n == 0 {
                    at(30_000, "INFO first")
                } else {
                    at(5_000, "ERROR said during the cut")
                })
            })
            .chain(futures::stream::pending())
            .boxed()
        }
    };
    Body::from_stream(body).into_response()
}
/// [seconds, sure, lines]: `sure`, nothing says that lines may be missing.
async fn run(mode: &'static str, secs: f32) -> Vec<(f32, bool, Vec<String>)> {
    let f = Fake {
        mode,
        versions: Arc::default(),
        logs: Arc::default(),
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let r = Router::new()
        .route("/version", get(version))
        .route("/api/v1/namespaces/n/pods", get(pods))
        .route("/api/v1/namespaces/n/pods/{p}", get(one))
        .route("/api/v1/namespaces/n/pods/{p}/log", get(log))
        .with_state(f);
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    let kube = Kube::from_kubeconfig_yaml(&format!("apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: \"http://{addr}\"}}\ncontexts:\n- name: fake\n  context: {{cluster: c, user: u}}\nusers:\n- name: u\n  user: {{token: t}}\n")).unwrap();
    let state = AppState {
        token: token::load_or_create(&MemStore::default()).unwrap(),
        config: kommandd::config::Live::new(config::parse("").unwrap()),
        kube: Arc::new(kube),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    let app = logs::routes(Arc::new(Logs::new(Duration::from_secs(120)))).with_state(state);
    let send = |req: Request<Body>| {
        let app = app.clone();
        async move {
            let b = app
                .oneshot(req)
                .await
                .unwrap()
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes();
            serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null)
        }
    };
    let v = send(
        Request::post("/v1/logs")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"ctx":"fake","res":"v1/pods","ns":"n","name":"p"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    let id = v["id"].as_str().expect("open").to_string();
    let t0 = std::time::Instant::now();
    let mut seen = Vec::new();
    while t0.elapsed().as_secs_f32() < secs {
        let v = send(
            Request::get(format!("/v1/logs/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let texts = v["lines"].as_array().into_iter().flatten();
        let texts = texts
            .map(|l| l[5].as_str().unwrap_or("").to_string())
            .collect();
        let told =
            v["loading"] == true || v["sources"][0]["reading"] == true || !v["offline"].is_null();
        seen.push((
            t0.elapsed().as_secs_f32(),
            !told && v["sources"][0]["status"] == "open",
            texts,
        ));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    seen
}

fn never_sure_before(error: &str, seen: &[(f32, bool, Vec<String>)]) {
    let at = seen.iter().position(|s| s.2.iter().any(|l| l == error));
    let at = at.unwrap_or_else(|| panic!("{error}: never read"));
    let from = seen[..at].iter().rposition(|s| !s.1).map_or(0, |i| i + 1);
    assert_eq!(
        from,
        at,
        "said to be all read from {:?} s, {error} came at {} s",
        seen.get(from).map(|s| s.0),
        seen[at].0
    );
    assert!(seen.last().unwrap().1, "in the end, all is read");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_whose_clock_is_late_is_not_read_for_ever() {
    let seen = run("behind", 4.0).await;
    assert!(seen.last().unwrap().1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_line_that_takes_its_time_is_waited_for() {
    never_sure_before("ERROR past", &run("slow", 4.0).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_cut_what_was_said_meanwhile_is_still_to_read() {
    never_sure_before("ERROR said during the cut", &run("cut", 40.0).await);
}
