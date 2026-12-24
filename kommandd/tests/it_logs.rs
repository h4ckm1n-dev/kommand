//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test --test it_logs -- --ignored`.
//! Log sessions on pods made for it in namespaces `kommand-it-logs*`, deleted after.
//! Never point this at production.

mod local;

use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use k8s_openapi::api::{
    apps::v1::Deployment,
    core::v1::{Namespace, Pod},
};
use kommandd::{
    config,
    kube::Kube,
    logs::{self, Logs, MAX_LINES, MAX_STREAMS},
    server::AppState,
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, PostParams};
use serde_json::{json, Value};
use tower::ServiceExt;

fn ctx() -> String {
    local::context()
}

/// The log routes alone, with their registry in hand.
struct App {
    router: axum::Router,
    logs: Arc<Logs>,
}

fn app(idle: Duration) -> App {
    app_on(Kube::from_kubeconfig().unwrap(), idle)
}

fn app_on(kube: Kube, idle: Duration) -> App {
    let logs = Arc::new(Logs::new(idle));
    // reading logs is a read: a read-only cluster allows it
    let toml = format!("[clusters.\"{}\"]\nmode = \"read-only\"\n", ctx());
    let state = AppState {
        token: token::load_or_create(&MemStore::default()).unwrap(),
        config: kommandd::config::Live::new(config::parse(&toml).unwrap()),
        kube: Arc::new(kube),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    App {
        router: logs::routes(logs.clone()).with_state(state),
        logs,
    }
}

impl App {
    async fn send(&self, req: Request<Body>) -> (StatusCode, Value, usize) {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&b).unwrap_or(Value::Null);
        (status, v, b.len())
    }

    async fn open(&self, extra: Value) -> String {
        let mut b = json!({"ctx": ctx(), "since": "1h"});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let req = Request::post("/v1/logs")
            .header("content-type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap();
        let (st, v, _) = self.send(req).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v["id"].as_str().unwrap().into()
    }

    async fn read(&self, id: &str, query: &str) -> Value {
        let uri = format!("/v1/logs/{id}?{query}");
        let req = Request::get(uri).body(Body::empty()).unwrap();
        let (st, v, _) = self.send(req).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v
    }

    async fn keep(&self, id: &str) -> StatusCode {
        let req = Request::post(format!("/v1/logs/{id}/keep"));
        self.send(req.body(Body::empty()).unwrap()).await.0
    }

    async fn close(&self, id: &str) {
        let req = Request::delete(format!("/v1/logs/{id}"));
        self.send(req.body(Body::empty()).unwrap()).await;
    }

    /// Asks until an answer says `done`.
    async fn state(&self, id: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(90);
        loop {
            let v = self.read(id, "").await;
            if done(&v) {
                return v;
            }
            assert!(Instant::now() < end, "{what}: {v:#}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Reads on from the start until `done` says so of all the lines so far.
    async fn until(&self, id: &str, what: &str, done: impl Fn(&[String]) -> bool) -> Vec<String> {
        let (mut lines, mut from) = (Vec::new(), String::new());
        let end = Instant::now() + Duration::from_secs(60);
        while !done(&lines) {
            assert!(Instant::now() < end, "{what}: {lines:#?}");
            let v = self.read(id, &format!("wait=5{from}")).await;
            lines.extend(texts(&v));
            if !v["cursor"].is_null() {
                from = format!("&cursor={}&rev={}", v["cursor"], v["rev"]);
            }
        }
        lines
    }
}

fn texts(v: &Value) -> Vec<String> {
    let l = v["lines"].as_array().unwrap();
    l.iter().map(|l| l[5].as_str().unwrap().into()).collect()
}

/// The source of `pod`, the last one if several had the name.
fn source<'a>(v: &'a Value, pod: &str) -> &'a Value {
    let all = v["sources"].as_array().unwrap();
    all.iter()
        .rfind(|s| s["pod"] == pod)
        .unwrap_or(&Value::Null)
}

/// A client whose connections can all be cut off without being closed: each change of the number kills
/// those opened before, and while it is odd the network is down.
async fn wire() -> (Kube, Arc<AtomicU64>) {
    let mut kc = kube::config::Kubeconfig::read().unwrap();
    let name = ctx();
    let context = kc.contexts.iter().find(|c| c.name == name).unwrap();
    let cluster = context.context.as_ref().unwrap().cluster.clone();
    let entry = kc.clusters.iter_mut().find(|c| c.name == cluster).unwrap();
    let server = &mut entry.cluster.as_mut().unwrap().server;
    let url: axum::http::Uri = server.as_ref().unwrap().parse().unwrap();
    let to = format!("{}:{}", url.host().unwrap(), url.port_u16().unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *server = Some(format!("https://{}", listener.local_addr().unwrap()));
    let era = Arc::new(AtomicU64::new(0));
    let now = era.clone();
    tokio::spawn(async move {
        loop {
            let (near, _) = listener.accept().await.unwrap();
            let (now, born, to) = (now.clone(), now.load(SeqCst), to.clone());
            tokio::spawn(async move {
                let far = tokio::net::TcpStream::connect(to).await.unwrap();
                let (nr, nw) = near.into_split();
                let (fr, fw) = far.into_split();
                tokio::join!(pump(nr, fw, &now, born), pump(fr, nw, &now, born));
            });
        }
    });
    (Kube::new(kc), era)
}

async fn pump(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    era: &AtomicU64,
    born: u64,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0; 16 << 10];
    loop {
        let n = from.read(&mut buf).await.unwrap_or(0);
        if born % 2 == 1 || era.load(SeqCst) != born {
            std::future::pending::<()>().await;
        }
        if n == 0 || to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

fn count(lines: &[String], what: &str) -> usize {
    lines.iter().filter(|l| l.contains(what)).count()
}

async fn namespace(client: &kube::Client, ns: &str) {
    let nss: Api<Namespace> = Api::all(client.clone());
    let n = serde_json::from_value(json!({"metadata": {"name": ns}})).unwrap();
    // left by a run that failed: gone first
    let _ = nss.delete(ns, &DeleteParams::default()).await;
    for _ in 0..120 {
        if nss.create(&PostParams::default(), &n).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("namespace {ns}");
}

fn deployment(name: &str, script: &str) -> Deployment {
    serde_json::from_value(json!({
        "metadata": {"name": name},
        "spec": {"replicas": 1, "selector": {"matchLabels": {"app": "shop"}, },
          "template": {"metadata": {"labels": {"app": "shop"}}, "spec": {
            "terminationGracePeriodSeconds": 1,
            "initContainers": [{"name": "setup", "image": "busybox:1.36", "command": ["echo", "init-line"]}],
            "containers": [{"name": "app", "image": "busybox:1.36", "command": ["sh", "-c", script]}]}}}
    }))
    .unwrap()
}

/// Runs `first`, stops, then runs `second`.
fn twice(name: &str, first: &str, second: &str) -> Pod {
    let script = format!("if [ -f /d/x ]; then {second}; fi; touch /d/x; {first}; exit 1");
    let mut p = pod(name, &script);
    let s = p.spec.as_mut().unwrap();
    s.volumes = serde_json::from_value(json!([{"name": "d", "emptyDir": {}}])).unwrap();
    s.containers[0].volume_mounts =
        serde_json::from_value(json!([{"name": "d", "mountPath": "/d"}])).unwrap();
    p
}

fn pod(name: &str, script: &str) -> Pod {
    serde_json::from_value(json!({
        "metadata": {"name": name, "labels": {"app": "shop"}},
        "spec": {"terminationGracePeriodSeconds": 1, "restartPolicy": "Always",
          "containers": [{"name": "app", "image": "busybox:1.36", "command": ["sh", "-c", script]}]}
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn follows_two_formats_and_a_pod_that_appears_then_closes_its_streams() {
    const NS: &str = "kommand-it-logs";
    let kube = Kube::from_kubeconfig().unwrap();
    let client = kube.client(&ctx()).await.unwrap();
    namespace(&client, NS).await;
    let deps: Api<Deployment> = Api::namespaced(client.clone(), NS);
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
    let pp = PostParams::default();
    let json_app = r#"echo '{"level":"error","msg":"json-boom"}'; echo '{"level":"info","msg":"json-ok"}'; while true; do echo '{"level":"debug","msg":"tick"}'; sleep 1; done"#;
    deps.create(&pp, &deployment("web", json_app))
        .await
        .unwrap();
    let text_app = r#"printf '2026-12-22 10:00:00 WARN \033[31mtext-slow\033[0m\n\tat trace.line\n'; sleep 3600"#;
    pods.create(&pp, &pod("text", text_app)).await.unwrap();
    // stops once, then stays: what it said before is only in its previous log
    let mut p = twice("crash", "echo first-run", "echo second-run; sleep 3600");
    p.metadata.labels = None;
    pods.create(&pp, &p).await.unwrap();

    let a = app(Duration::from_secs(20));
    let workload = json!({"res": "apps/v1/deployments", "ns": NS, "name": "web"});
    let id = a.open(workload.clone()).await;
    let lines = a
        .until(&id, "both pods", |l| {
            count(l, "json-ok") == 1 && count(l, "trace.line") == 1
        })
        .await;
    assert_eq!(count(&lines, "init-line"), 0);
    let slow = lines.iter().find(|l| l.contains("text-slow")).unwrap();
    assert_eq!(slow, "2026-12-22 10:00:00 WARN text-slow", "no escape left");

    // a pod added while the session runs
    pods.create(&pp, &pod("late", "echo late-line; sleep 3600"))
        .await
        .unwrap();
    let lines = a
        .until(&id, "late pod", |l| count(l, "late-line") > 0)
        .await;
    assert_eq!(count(&lines, "json-boom"), 1, "nothing twice");
    assert_eq!(count(&lines, "late-line"), 1);

    // filters, each with what it hides, and the loose search
    let json_error = "%5B%7B%22on%22:%22field%22,%22k%22:%22level%22,%22v%22:%22error%22%7D%5D"; // level = error
    let v = a.read(&id, &format!("filters={json_error}")).await;
    assert_eq!(texts(&v), [r#"{"level":"error","msg":"json-boom"}"#]);
    assert_eq!(
        v["left_out"]["filters"][0].as_u64(),
        Some(v["held"].as_u64().unwrap() - 1)
    );
    let v = a.read(&id, "q=json-ok&only=true&around=1").await;
    assert_eq!(texts(&v).len(), 3, "one line around: {v}");
    let v = a.read(&format!("{id}/find"), "q=jsnboom").await;
    assert_eq!(
        (&v["total"], &v["items"][0][3]),
        (&json!(1), &json!("e")),
        "{v}"
    );

    // search and level, by kommandd
    let v = a.read(&id, "q=JSON-B.*m&re=true&only=true").await;
    assert_eq!(texts(&v), [r#"{"level":"error","msg":"json-boom"}"#]);
    let v = a.read(&id, "q=json-b.*m&only=true").await;
    assert!(texts(&v).is_empty(), "plain text, not a regex");
    let v = a.read(&id, "levels=warn").await;
    assert_eq!(count(&texts(&v), "trace.line"), 1, "with its stack trace");
    assert_eq!(texts(&v).len(), 2, "{v}");
    let by_level = |i: usize| -> u64 {
        let m = v["steps"].as_array().unwrap();
        m.iter().map(|m| m[1][i].as_u64().unwrap()).sum()
    };
    assert_eq!((by_level(0), by_level(1), by_level(2)), (1, 1, 1));
    assert_eq!(v["containers"], json!(["app"]));
    assert_eq!(v["pods"], 3);

    // init containers, only on request
    let mut with = workload.clone();
    with["init"] = json!(true);
    let id2 = a.open(with).await;
    a.until(&id2, "init", |l| count(l, "init-line") == 1).await;
    let req = Request::delete(format!("/v1/logs/{id2}")); // four sessions at most
    a.send(req.body(Body::empty()).unwrap()).await;

    // the crashed run's lines, only on request
    let crash = json!({"res": "v1/pods", "ns": NS, "name": "crash"});
    let id3 = a.open(crash.clone()).await;
    a.until(&id3, "second run", |l| count(l, "second-run") == 1)
        .await;
    let mut with = crash;
    with["previous"] = json!(true);
    let id4 = a.open(with).await;
    let l = a
        .until(&id4, "previous", |l| {
            count(l, "first-run") > 0 && count(l, "second-run") > 0
        })
        .await;
    assert_eq!((count(&l, "first-run"), count(&l, "second-run")), (1, 1));

    // a pod that doesn't exist yet, then stops and starts again: each run once
    let id5 = a
        .open(json!({"res": "v1/pods", "ns": NS, "name": "again"}))
        .await;
    let mut p = pod("again", "echo one-run; sleep 3; exit 1");
    p.metadata.labels = None;
    pods.create(&pp, &p).await.unwrap();
    a.until(&id5, "its restart", |l| count(l, "one-run") == 2)
        .await;
    let _ = pods.delete("again", &DeleteParams::default()).await;

    // kubectl's own version of the same lines
    let req = Request::post(format!("/v1/logs/{id}/terminal"));
    let (_, v, _) = a.send(req.body(Body::empty()).unwrap()).await;
    let argv: Vec<&str> = v["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    let mut child = tokio::process::Command::new(argv[0])
        .args(&argv[1..])
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    child.start_kill().unwrap();
    let out = child.wait_with_output().await.unwrap();
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.contains("json-boom") && out.contains("late-line"),
        "{out}"
    );

    // the period: a minute later, the first lines are out of it
    let first = Instant::now();
    assert!(a.logs.streams() > 0);

    // closed by the view: at once
    let open = a.logs.sessions();
    let req = Request::delete(format!("/v1/logs/{id5}"));
    a.send(req.body(Body::empty()).unwrap()).await;
    assert_eq!(a.logs.sessions(), open - 1);
    // forgotten: nobody asks any more
    while a.logs.sessions() > 0 || a.logs.streams() > 0 {
        assert!(
            first.elapsed() < Duration::from_secs(45),
            "streams left open"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let req = Request::get(format!("/v1/logs/{id}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(a.send(req).await.0, StatusCode::NOT_FOUND);

    tokio::time::sleep(Duration::from_secs(62).saturating_sub(first.elapsed())).await;
    let mut recent = workload;
    recent["since"] = json!("1m");
    let id = a.open(recent).await;
    let l = a.until(&id, "since", |l| count(l, "tick") > 5).await;
    assert_eq!(count(&l, "json-boom") + count(&l, "text-slow"), 0, "{l:#?}");

    let nss: Api<Namespace> = Api::all(client);
    nss.delete(NS, &DeleteParams::default()).await.unwrap();
}

/// A pod is replaced under the same name while the network is down, as a StatefulSet does.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_dead_connection_is_said_and_a_pod_replaced_meanwhile_is_read_once() {
    const NS: &str = "kommand-it-logs-cut";
    let client = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    namespace(&client, NS).await;
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
    let pp = PostParams::default();
    let web = deployment("web", "echo web-start; sleep 3600");
    let deps: Api<Deployment> = Api::namespaced(client.clone(), NS);
    deps.create(&pp, &web).await.unwrap();
    pods.create(&pp, &pod("db-0", "echo old-run; sleep 3600"))
        .await
        .unwrap();
    let dies = twice(
        "dies",
        "echo first-run; sleep 45; echo last-words",
        "echo second-run; sleep 3600",
    );
    pods.create(&pp, &dies).await.unwrap();
    let (kube, era) = wire().await;
    let a = app_on(kube, Duration::from_secs(120));
    let id = a
        .open(json!({"res": "apps/v1/deployments", "ns": NS, "name": "web"}))
        .await;
    a.until(&id, "both", |l| {
        ["old-run", "web-start", "first-run"]
            .iter()
            .all(|x| count(l, x) == 1)
    })
    .await;
    assert!(a.read(&id, "").await["offline"].is_null());

    era.fetch_add(1, SeqCst);
    let cut = Instant::now();
    pods.delete("db-0", &DeleteParams::default()).await.unwrap();
    while pods.get_opt("db-0").await.unwrap().is_some() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    pods.create(
        &pp,
        &pod(
            "db-0",
            "for i in 1 2 3; do echo new-run-$i; done; sleep 3600",
        ),
    )
    .await
    .unwrap();
    let v = a.state(&id, "offline", |v| !v["offline"].is_null()).await;
    println!("cut said after {:.0} s", cut.elapsed().as_secs_f64());
    assert!(cut.elapsed() < Duration::from_secs(45));
    assert!(v["offline"]["since"].as_i64().unwrap() > 0);
    // another container stops, and starts again, before the network is back
    let runs = |p: Pod| p.status.unwrap().container_statuses.unwrap()[0].restart_count;
    while runs(pods.get("dies").await.unwrap()) == 0 {
        assert!(cut.elapsed() < Duration::from_secs(120));
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(count(&texts(&a.read(&id, "").await), "last-words"), 0);

    era.fetch_add(1, SeqCst);
    let back = Instant::now();
    let v = a
        .state(&id, "the new pod's lines", |v| {
            let l = texts(v);
            v["offline"].is_null() && count(&l, "new-run-3") > 0 && count(&l, "second-run") > 0
        })
        .await;
    println!("back after {:.0} s", back.elapsed().as_secs_f64());
    assert!(back.elapsed() < Duration::from_secs(45));
    // long enough for the old pod's follower to try again
    tokio::time::sleep(Duration::from_secs(8)).await;
    let l = texts(&a.read(&id, "").await);
    for x in [
        "old-run",
        "web-start",
        "first-run",
        "last-words",
        "second-run",
        "new-run-1",
        "new-run-2",
        "new-run-3",
    ] {
        assert_eq!(count(&l, x), 1, "{x}: {l:#?}");
    }
    let of_db = v["sources"].as_array().unwrap().iter();
    let of_db: Vec<_> = of_db.filter(|s| s["pod"] == "db-0").collect();
    assert_eq!(of_db.len(), 2);
    assert_eq!(
        a.state(&id, "one ended", |v| source(v, "db-0")["status"] == "open")
            .await["pods"],
        3
    );
    assert!(
        source(&v, "dies")["restarted"].is_null(),
        "nothing of it is missing"
    );
    let v = a.read(&id, "").await;
    let first = v["sources"].as_array().unwrap().iter();
    let first = first.clone().find(|s| s["pod"] == "db-0").unwrap();
    assert_eq!(
        (&first["status"], &first["note"]),
        (
            &json!("ended"),
            &json!("pod deleted during an interruption, its last lines are missing")
        )
    );
    assert_eq!(a.logs.streams(), 3, "the old pod holds no connection");
    let nss: Api<Namespace> = Api::all(client);
    nss.delete(NS, &DeleteParams::default()).await.unwrap();
}

/// What is not read, what didn't start and what has ended are said.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn what_is_missing_is_said_and_a_view_out_of_sight_keeps_its_session() {
    const NS: &str = "kommand-it-logs-said";
    let client = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    namespace(&client, NS).await;
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
    let pp = PostParams::default();
    let chatty = "echo ERROR early; seq 1 30000; while true; do echo tick; sleep 0.01; done";
    pods.create(&pp, &pod("chatty", chatty)).await.unwrap();
    let mut no_image = pod("no-image", "true");
    no_image.spec.as_mut().unwrap().containers[0].image = Some("localhost:1/none:1".into());
    pods.create(&pp, &no_image).await.unwrap();
    let mut done = pod("done", "echo done-line");
    done.spec.as_mut().unwrap().restart_policy = Some("Never".into());
    pods.create(&pp, &done).await.unwrap();
    let again = twice("again", "echo ERROR first-run", "echo fine; sleep 3600");
    pods.create(&pp, &again).await.unwrap();
    tokio::time::sleep(Duration::from_secs(15)).await;

    let a = app(Duration::from_secs(4));
    let one = |name: &str| json!({"res": "v1/pods", "ns": NS, "name": name});
    let loaded = |v: &Value| v["loading"] == false && v["held"].as_u64() > Some(1000);
    // the last line read is of now, and still the period's beginning is missing
    let id = a.open(one("chatty")).await;
    let v = a.state(&id, "lines", loaded).await;
    let from = v["from"].as_i64().expect("says since when");
    assert_eq!(
        (
            v["held_from"].as_i64(),
            source(&v, "chatty")["cut"].as_i64()
        ),
        (Some(from), Some(from))
    );
    let v = a.read(&id, "levels=error").await;
    assert!(texts(&v).is_empty());
    let unsaid = &v["left_out"]["no_level"];
    assert!(unsaid.as_u64().unwrap() >= 10_000, "{unsaid}");
    // out of sight: kept while asked to, past the idle time
    for _ in 0..7 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(a.keep(&id).await, StatusCode::NO_CONTENT);
    }
    a.close(&id).await;
    assert_eq!(a.keep(&id).await, StatusCode::NOT_FOUND);
    // further back
    let mut deep = one("chatty");
    deep["deep"] = json!(true);
    let id = a.open(deep).await;
    let v = a.state(&id, "all lines", loaded).await;
    assert!(
        v["from"].is_null() && v["held"].as_u64() > Some(30_000),
        "{}",
        v["held"]
    );
    assert_eq!(texts(&a.read(&id, "levels=error").await), ["ERROR early"]);
    a.close(&id).await;

    // it said an error, stopped and started again: that is told, and asked for, read
    let mut q = one("again");
    let id = a.open(q.clone()).await;
    let v = a
        .state(&id, "fine", |v| count(&texts(v), "fine") == 1)
        .await;
    let s = source(&v, "again");
    assert_eq!((texts(&v).len(), &s["lost"]), (1, &json!(false)));
    assert!(
        s["restarted"].as_i64().is_some() && v["from"] == s["restarted"],
        "{s}"
    );
    a.close(&id).await;
    q["previous"] = json!(true);
    let id = a.open(q).await;
    let v = a.state(&id, "both runs", |v| texts(v).len() == 2).await;
    assert_eq!(texts(&v), ["ERROR first-run", "fine"]);
    assert!(v["from"].is_null(), "{}", v["from"]);
    a.close(&id).await;

    let id = a.open(one("no-image")).await;
    let v = a
        .state(&id, "its reason", |v| {
            source(v, "no-image")["status"] == "stuck"
        })
        .await;
    let note = source(&v, "no-image")["note"].as_str().unwrap();
    assert!(note.starts_with("can't pull the image: "), "{note}");
    a.close(&id).await;
    let id = a.open(one("done")).await;
    let v = a
        .state(&id, "its end", |v| source(v, "done")["status"] == "ended")
        .await;
    assert_eq!(source(&v, "done")["note"], "finished");
    a.close(&id).await;

    // the whole period to nvim's input (a stand-in that prints it)
    let id = a.open(one("chatty")).await;
    let req = Request::post(format!("/v1/logs/{id}/terminal?page=true"));
    let (_, v, _) = a.send(req.body(Body::empty()).unwrap()).await;
    let argv: Vec<&str> = v["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    let dir = std::env::temp_dir().join(format!("kommand-it-logs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("nvim"), "#!/bin/sh\nexec cat\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.join("nvim"), PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let out = tokio::process::Command::new(argv[0])
        .args(&argv[1..])
        .env("PATH", path)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(30), out)
        .await
        .expect("it ends")
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(out.contains("ERROR early") && out.lines().count() > 30_000);
    let nss: Api<Namespace> = Api::all(client);
    nss.delete(NS, &DeleteParams::default()).await.unwrap();
}

/// About 5,000 lines a second for 20 s, read as the view reads. Prints what it measured.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_flood_stays_bounded_and_close_to_live() {
    const NS: &str = "kommand-it-logs-flood";
    let kube = Kube::from_kubeconfig().unwrap();
    let client = kube.client(&ctx()).await.unwrap();
    namespace(&client, NS).await;
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
    // 100,000 lines of 160 bytes, 1,000 every 200 ms, starting once the session is open
    let script = r#"sleep 5; pad=$(printf 'x%.0s' $(seq 1 110)); i=0; while [ $i -lt 100 ]; do
        seq $((i*1000)) $((i*1000+999)) | awk -v p=$pad '{print "level=info n=" $1 " msg=" p}'; i=$((i+1)); sleep 0.14; done; sleep 3600"#;
    pods.create(&PostParams::default(), &pod("flood", script))
        .await
        .unwrap();
    let a = app(Duration::from_secs(60));
    let before = rss();
    let id = a
        .open(json!({"res": "v1/pods", "ns": NS, "name": "flood"}))
        .await;
    let (mut from, mut seen, mut missed) = (String::new(), 0u64, 0u64);
    let (mut late, mut answer, mut biggest, mut peak) = (Vec::new(), Vec::new(), 0, before);
    let (mut start, mut last) = (None, Value::Null);
    let deadline = Instant::now() + Duration::from_secs(120);
    while seen + missed < 100_000 {
        assert!(
            Instant::now() < deadline,
            "{seen} lines seen, {missed} missed"
        );
        let t = Instant::now();
        let req = Request::get(format!("/v1/logs/{id}?wait=5{from}"));
        let (_, v, size) = a.send(req.body(Body::empty()).unwrap()).await;
        let now = k8s_openapi::jiff::Timestamp::now().as_millisecond();
        if let Some(l) = v["lines"].as_array().unwrap().last() {
            start.get_or_insert(t);
            late.push(now - l[1].as_i64().unwrap());
            if seen > 0 {
                answer.push(t.elapsed().as_millis() as i64);
            }
        }
        seen += v["lines"].as_array().unwrap().len() as u64;
        missed += v["missed"].as_u64().unwrap();
        biggest = biggest.max(size);
        peak = peak.max(rss());
        if !v["cursor"].is_null() {
            from = format!("&cursor={}&rev={}", v["cursor"], v["rev"]);
        }
        last = v;
        tokio::time::sleep(Duration::from_millis(200)).await; // the view's own pace
    }
    let took = start.unwrap().elapsed().as_secs_f64();
    let pct = |v: &mut Vec<i64>, p: usize| {
        v.sort();
        v[(v.len() - 1) * p / 100]
    };
    // a search over the full ring
    let t = Instant::now();
    a.read(&id, "q=n=9.*9%20&re=true&only=true").await;
    println!(
        "{seen} lines in {took:.1} s ({:.0}/s), missed {missed}; newest line's age p50 {} ms, p95 {} ms, max {} ms; \
         answer p95 {} ms, biggest {} KiB; held {}, dropped {}; memory {} → {} MiB; search of the ring {} ms",
        seen as f64 / took,
        pct(&mut late, 50), pct(&mut late, 95), pct(&mut late, 100),
        pct(&mut answer, 95), biggest / 1024,
        last["held"], last["dropped"], before / 1024, peak / 1024,
        t.elapsed().as_millis(),
    );
    assert_eq!(missed, 0, "the view keeps up");
    assert!(last["held"].as_u64().unwrap() <= MAX_LINES as u64);
    assert!(last["dropped"].as_u64().unwrap() >= 50_000);
    assert!(biggest < 8 << 20);
    assert!(peak - before < 100 * 1024, "{} KiB", peak - before);
    let nss: Api<Namespace> = Api::all(client);
    nss.delete(NS, &DeleteParams::default()).await.unwrap();
}

/// More pods than connections: the cap holds, and the answer says so.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn many_pods_share_a_bounded_number_of_streams() {
    const NS: &str = "kommand-it-logs-many";
    let kube = Kube::from_kubeconfig().unwrap();
    let client = kube.client(&ctx()).await.unwrap();
    namespace(&client, NS).await;
    let deps: Api<Deployment> = Api::namespaced(client.clone(), NS);
    let n = MAX_STREAMS + 5;
    let mut d = deployment("many", "echo hello-many; sleep 3600");
    let s = &mut d.spec;
    s.replicas = Some(n as i32);
    s.template.spec.as_mut().unwrap().init_containers = None;
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
    let pp = PostParams::default();
    deps.create(&pp, &d).await.unwrap();
    // the oldest, and in trouble: before all the others
    pods.create(&pp, &pod("crash", "echo crash-line; exit 1"))
        .await
        .unwrap();
    let ready = Instant::now();
    while deps
        .get("many")
        .await
        .unwrap()
        .status
        .and_then(|s| s.ready_replicas)
        != Some(n as i32)
    {
        assert!(ready.elapsed() < Duration::from_secs(180), "pods not ready");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let a = app(Duration::from_secs(60));
    let id = a
        .open(json!({"res": "apps/v1/deployments", "ns": NS, "name": "many"}))
        .await;
    a.state(&id, "every stream", |v| {
        v["streams"]["queued"].as_u64() > Some(0)
                && count(&texts(v), "hello-many") >= MAX_STREAMS - 1
                // read before the others: the last in line would never get a place. Its status proves
                // nothing: it leaves its place between two tries, and may be queued again by now
                && count(&texts(v), "crash-line") > 0
    })
    .await;
    assert!(a.logs.streams() <= MAX_STREAMS);
    let with = |v: &Value, status: &str| -> Vec<String> {
        let all = v["sources"].as_array().unwrap().iter();
        all.filter(|s| s["status"] == status && s["pod"] != "crash")
            .map(|s| s["pod"].as_str().unwrap().to_string())
            .collect()
    };
    pods.delete("crash", &DeleteParams::default())
        .await
        .unwrap();
    let v = a
        .state(&id, "30 open, 5 queued", |v| {
            // the deleted pod may still be queued for a moment
            with(v, "open").len() == MAX_STREAMS
                && with(v, "queued").len() == 5
                && v["streams"]["queued"] == 5
        })
        .await;
    assert_eq!(
        v["streams"],
        json!({"open": MAX_STREAMS, "queued": 5, "max": MAX_STREAMS})
    );
    let (open, queued) = (with(&v, "open"), with(&v, "queued"));
    let lines_of = |v: &Value, pod: &str| {
        let of = |l: &&Value| v["sources"][l[2].as_u64().unwrap() as usize]["pod"] == pod;
        v["lines"].as_array().unwrap().iter().filter(of).count()
    };
    assert!(queued.iter().all(|p| lines_of(&v, p) == 0));
    // five pods that are followed go, and only them: their places go to the five that wait
    for p in &open[..5] {
        let cost = json!({"metadata": {"annotations": {"controller.kubernetes.io/pod-deletion-cost": "-100"}}});
        let patch = kube::api::Patch::Merge(cost);
        pods.patch(p, &kube::api::PatchParams::default(), &patch)
            .await
            .unwrap();
    }
    scale(&deps, MAX_STREAMS as i32).await;
    let v = a
        .state(&id, "the queued ones", |v| {
            queued.iter().all(|p| lines_of(v, p) == 1) && with(v, "ended").len() == 5
        })
        .await;
    assert!(queued.iter().all(|p| source(&v, p)["status"] == "open"));
    assert!(open[..5].iter().all(|p| source(&v, p)["status"] == "ended"));
    assert_eq!(v["streams"]["queued"], 0);
    assert_eq!(a.logs.streams(), MAX_STREAMS);
    let nss: Api<Namespace> = Api::all(client);
    nss.delete(NS, &DeleteParams::default()).await.unwrap();
}

async fn scale(deps: &Api<Deployment>, n: i32) {
    let p = kube::api::Patch::Merge(json!({"spec": {"replicas": n}}));
    deps.patch("many", &kube::api::PatchParams::default(), &p)
        .await
        .unwrap();
}

/// This process's resident memory, KiB.
fn rss() -> i64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}
