//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! Cordon, taints, a drain limited to this test's own pods (label selector), debug
//! shells, and metrics without metrics-server plus a fake Prometheus behind the
//! service proxy. The node is reopened and the taint removed whatever happens.
//! Never point this at production.

mod local;

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use futures::FutureExt;
use http_body_util::BodyExt;
use k8s_openapi::api::{
    apps::v1::Deployment,
    core::v1::{Namespace, Node, Pod, Service},
    policy::v1::PodDisruptionBudget,
};
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;

const NS: &str = "kommand-it-nodes";
const MINE: &str = "kommand-it=nodes";
const TAINT: &str = "kommand-it=x:PreferNoSchedule";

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
    /// A confirmed action on a node or a pod.
    async fn act(&self, action: &str, name: &str, extra: Value) -> (StatusCode, Value) {
        let mut b = json!({"ctx": ctx(), "name": name, "confirm": {"confirmed": true}});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.send(
            Request::post(format!("/v1/actions/{action}")),
            Body::from(b.to_string()),
        )
        .await
    }
    async fn drain_of(&self, node: &str) -> Value {
        let (_, a) = self.get(&format!("/v1/nodes/activity?ctx={}", ctx())).await;
        let l = a["drains"].as_array().unwrap();
        l.iter().find(|d| d["node"] == node).cloned().unwrap()
    }
}

async fn until<T, F: Future<Output = Option<T>>>(what: &str, mut f: impl FnMut() -> F) -> T {
    for _ in 0..180 {
        if let Some(v) = f().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("timed out: {what}");
}

fn obj<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

/// The plan sent back: every pod to evict, with its losses.
fn accept(plan: &Value) -> Value {
    let l = plan["leaving"].as_array().unwrap().iter();
    let m: serde_json::Map<String, Value> = l
        .map(|p| (p["uid"].as_str().unwrap().into(), p["losses"].clone()))
        .collect();
    json!({"selector": MINE, "accept": m})
}

/// Runs a terminal's argv in a real one (python's pty: `kubectl debug -it` wants a
/// TTY) with `input` typed in it.
async fn typed(argv: &Value, input: &str) -> String {
    let argv: Vec<String> = obj(argv.clone());
    let mut child = tokio::process::Command::new("python3")
        .args(["-c", "import pty, sys; pty.spawn(sys.argv[1:])"])
        .args(&argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).await.unwrap();
    let out = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output())
        .await
        .expect("the shell ends")
        .unwrap();
    drop(stdin);
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

fn budget() -> PodDisruptionBudget {
    obj(json!({"metadata": {"name": "web"},
        "spec": {"minAvailable": 2, "selector": {"matchLabels": {"app": "web"}}}}))
}

#[tokio::test]
#[ignore]
async fn cordon_taint_drain_debug_and_metrics() {
    let client = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    let nss: Api<Namespace> = Api::all(client.clone());
    let _ = nss
        .create(
            &PostParams::default(),
            &obj(json!({"metadata": {"name": NS}})),
        )
        .await;
    let nodes: Api<Node> = Api::all(client.clone());
    let node = nodes.list(&ListParams::default()).await.unwrap().items[0]
        .metadata
        .name
        .clone()
        .unwrap();

    let result = AssertUnwindSafe(scenario(client, &node))
        .catch_unwind()
        .await;

    // always: a shared cluster stays usable
    let undo = |args: Vec<String>| async move {
        tokio::process::Command::new("kubectl")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
    };
    let base = |rest: &[&str]| -> Vec<String> {
        let c = ctx();
        ["--context", &c]
            .iter()
            .chain(rest)
            .map(|s| s.to_string())
            .collect()
    };
    undo(base(&["uncordon", &node])).await.unwrap();
    undo(base(&["taint", "nodes", &node, "kommand-it-"]))
        .await
        .unwrap();
    let _ = nss.delete(NS, &DeleteParams::default()).await;
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

async fn scenario(client: kube::Client, node: &str) {
    let nodes: Api<Node> = Api::all(client.clone());
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
    let pp = PostParams::default();
    let labels = json!({"kommand-it": "nodes", "app": "web"});
    let pin = json!({"kubernetes.io/hostname": node});
    let sleep = json!([{"name": "app", "image": "busybox:1.36", "command": ["sleep", "3600"]}]);
    let web: Deployment = obj(json!({"metadata": {"name": "web"},
        "spec": {"replicas": 2, "selector": {"matchLabels": {"app": "web"}},
          "template": {"metadata": {"labels": labels}, "spec": {
            "nodeSelector": pin, "terminationGracePeriodSeconds": 0, "containers": sleep}}}}));
    let deps = Api::<Deployment>::namespaced(client.clone(), NS);
    deps.create(&pp, &web).await.unwrap();
    pods.create(
        &pp,
        &obj(
            json!({"metadata": {"name": "alone", "labels": {"kommand-it": "nodes"}},
          "spec": {"nodeSelector": pin, "terminationGracePeriodSeconds": 0, "containers": sleep,
            "volumes": [{"name": "scratch", "emptyDir": {}}]}}),
        ),
    )
    .await
    .unwrap();
    let answer = json!({"status": "success", "data": {"result": [{"values": [[1000, "0.5"], [1060, "0.25"]]}]}});
    let serve = format!("mkdir -p /w/api/v1 && echo '{answer}' > /w/api/v1/query_range && exec httpd -f -p 9090 -h /w");
    pods.create(
        &pp,
        &obj(json!({"metadata": {"name": "prom", "labels": {"app": "prom"}},
          "spec": {"terminationGracePeriodSeconds": 0, "containers": [{"name": "app", "image": "busybox:1.36", "command": ["sh", "-c", serve]}]}})),
    )
    .await
    .unwrap();
    Api::<Service>::namespaced(client.clone(), NS)
        .create(
            &pp,
            &obj(json!({"metadata": {"name": "prom"}, "spec": {"selector": {"app": "prom"}, "ports": [{"port": 9090}]}})),
        )
        .await
        .unwrap();
    let budgets = Api::<PodDisruptionBudget>::namespaced(client.clone(), NS);
    budgets.create(&pp, &budget()).await.unwrap();
    let web_up = || async {
        let d = deps.get("web").await.unwrap();
        let b = budgets.get("web").await.ok()?.status?;
        (d.status?.ready_replicas == Some(2) && b.current_healthy == Some(2)).then_some(())
    };
    until("web is up and its budget computed", web_up).await;
    for name in ["alone", "prom"] {
        until(name, || async {
            let phase = pods.get(name).await.unwrap().status?.phase?;
            (phase == "Running").then_some(())
        })
        .await;
    }

    let a = app(&format!("prometheus = \"{NS}/prom:9090\""));
    metrics(&a).await;
    debug_shells(&a, &pods, node).await;

    // read-only: refused, whatever is asked
    let ro = app("mode = \"read-only\"");
    for (action, extra) in [
        ("cordon", json!({})),
        ("uncordon", json!({})),
        ("taint", json!({"taint": TAINT})),
        ("drain", json!({"selector": MINE})),
        ("debug", json!({"kind": "node", "ns": NS})),
    ] {
        let (st, _) = ro.act(action, node, extra).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{action}");
    }

    // taints
    let (st, b) = a.act("taint", node, json!({"taint": TAINT})).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let uri = format!("/v1/nodes/taints?ctx={}&name={node}", ctx());
    let has = |v: &Value| v["taints"].as_array().unwrap().contains(&json!(TAINT));
    assert!(has(&a.get(&uri).await.1));
    let off = json!({"taint": "kommand-it:PreferNoSchedule-"});
    let (st, b) = a.act("taint", node, off.clone()).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert!(!has(&a.get(&uri).await.1));
    assert_eq!(a.act("taint", node, off).await.0, StatusCode::NOT_FOUND);

    let (st, b) = a
        .act("taint", node, json!({"taint": "kommand-it=x:NoExecute"}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");
    assert!(b["message"]
        .as_str()
        .unwrap()
        .contains("drain the node instead"));

    // the plan names what blocks, what is lost, and changes nothing
    let uri = format!(
        "/v1/nodes/drain-plan?ctx={}&name={node}&selector={MINE}",
        ctx()
    )
    .replace("kommand-it=", "kommand-it%3D");
    let (st, plan) = a.get(&uri).await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    let leaving = plan["leaving"].as_array().unwrap();
    assert_eq!(leaving.len(), 3, "{plan}");
    let alone = leaving.iter().find(|p| p["name"] == "alone").unwrap();
    assert_eq!(alone["unmanaged"], true);
    assert_eq!(alone["empty_dirs"], json!(["scratch"]));
    assert_eq!(
        leaving.iter().filter(|p| p["blocked"] == true).count(),
        2,
        "{plan}"
    );

    if nodes
        .list(&ListParams::default())
        .await
        .unwrap()
        .items
        .len()
        == 1
    {
        assert_eq!(plan["room"]["nodes"], 0, "{plan}");
        let web = leaving.iter().find(|p| p["name"] != "alone").unwrap();
        assert_eq!(web["stuck"], "no other open node");
        assert_eq!(
            (&plan["room"]["cut"], &plan["room"]["single"]),
            (&json!(1), &json!(0))
        );
    }
    assert_eq!(plan["unread"], json!([]));

    // refused until every pod and loss of the plan is sent back
    let (st, b) = a.act("drain", node, json!({"selector": MINE})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["error"], "plan_changed");
    assert_eq!(b["pods"].as_array().unwrap().len(), 3, "{b}");
    let mut partial = accept(&plan);
    partial["accept"][alone["uid"].as_str().unwrap()] = json!(["unmanaged"]);
    let (st, b) = a.act("drain", node, partial).await;
    assert_eq!(st, StatusCode::CONFLICT, "{b}");
    assert!(b["pods"][0].as_str().unwrap().contains("local data"));
    let closed = || async {
        let n = nodes.get(node).await.unwrap();
        n.spec.unwrap().unschedulable.unwrap_or(false)
    };
    assert!(!closed().await, "a refused drain doesn't close the node");

    // the drain: `alone` goes, the budget holds the two others until it is lifted
    let ok = accept(&plan);
    let (st, b) = a.act("drain", node, ok.clone()).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let step = |d: &Value, s: &str| {
        let l = d["pods"].as_array().unwrap();
        l.iter().filter(|p| p["step"] == s).count()
    };
    let d = until("blocked by the budget", || async {
        let d = a.drain_of(node).await;
        (step(&d, "gone") == 1 && step(&d, "blocked") == 2).then_some(d)
    })
    .await;
    assert_eq!(d["state"], "running");
    assert!(
        d["pods"].to_string().contains("2 healthy pods are needed"),
        "{d}"
    );
    assert!(closed().await);
    assert_eq!(
        a.act("uncordon", node, json!({})).await.0,
        StatusCode::CONFLICT,
        "not while it drains"
    );
    assert_eq!(
        a.act("drain", node, ok.clone()).await.0,
        StatusCode::CONFLICT,
        "one at a time"
    );
    budgets
        .delete("web", &DeleteParams::default())
        .await
        .unwrap();
    let d = until("drained", || async {
        let d = a.drain_of(node).await;
        (d["state"] != "running").then_some(d)
    })
    .await;
    assert_eq!((d["state"].as_str(), step(&d, "gone")), (Some("done"), 3));
    let (st, b) = a.act("uncordon", node, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert!(!closed().await);

    // stopped halfway: what the budget held is still there
    budgets.create(&pp, &budget()).await.unwrap();
    until("web is back", web_up).await;
    let (st, b) = a.act("drain", node, ok).await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "other pods than in the old plan: {b}"
    );
    let ok = accept(&a.get(&uri).await.1);
    let (_, b) = a.act("drain", node, ok).await;
    until("blocked again", || async {
        (step(&a.drain_of(node).await, "blocked") == 2).then_some(())
    })
    .await;
    let uri = format!("/v1/drains/{}?ctx={}", b["id"], ctx());
    let (st, _) = a.send(Request::delete(&uri), Body::empty()).await;
    assert_eq!(st, StatusCode::OK);
    until("stopped", || async {
        (a.drain_of(node).await["state"] == "stopped").then_some(())
    })
    .await;
    let (st, _) = a.act("uncordon", node, json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let mine = pods.list(&ListParams::default().labels("app=web")).await;
    assert_eq!(mine.unwrap().items.len(), 2);
}

async fn metrics(a: &App) {
    let base = format!(
        "/v1/metrics?ctx={}&res=apps%2Fv1%2Fdeployments&ns={NS}&name=web",
        ctx()
    );
    let m = until("metrics.k8s.io answered or is absent", || async {
        let (st, m) = a.get(&base).await;
        assert_eq!(st, StatusCode::OK, "{m}");
        (m["note"]["state"] != "loading").then_some(m)
    })
    .await;
    if m["note"]["state"] == "absent" {
        let said = m["note"]["message"].as_str().unwrap();
        assert!(said.starts_with("metrics-server is not installed"));
        assert_eq!(m["usage"], Value::Null);
        // the table is as before, with the reason beside it
        let (st, t) = a
            .get(&format!("/v1/table?ctx={}&res=v1/pods&ns={NS}", ctx()))
            .await;
        assert_eq!((st, &t["error"]), (StatusCode::OK, &Value::Null));
        assert_eq!(t["metrics"]["state"], "absent");
        assert!(!t["columns"].to_string().contains("\"CPU\""));
    }
    // Prometheus through the API server's service proxy
    let (st, m) = a.get(&format!("{base}&span=3600")).await;
    assert_eq!(st, StatusCode::OK, "{m}");
    assert_eq!(m["error"], Value::Null, "{m}");
    assert_eq!(m["points"][1], json!([1060, 0.25, 0.0]), "{m}");
}

async fn debug_shells(a: &App, pods: &Api<Pod>, node: &str) {
    let (st, b) = a
        .act("debug", "alone", json!({"kind": "pod", "ns": NS}))
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let out = typed(&b["argv"], "echo kommand-$((40+2)); ps\nexit\n").await;
    assert!(out.contains("kommand-42"), "{out}");
    assert!(
        out.contains("sleep 3600"),
        "sees the pod's processes: {out}"
    );

    // the terminal closed without leaving the shell: its container ends too
    let (_, b) = a
        .act("debug", "alone", json!({"kind": "pod", "ns": NS}))
        .await;
    let argv: Vec<String> = obj(b["argv"].clone());
    let name = argv[argv.len() - 2].clone(); // then what the container has more
    let mut term = tokio::process::Command::new("python3")
        .args(["-c", "import pty, sys; pty.spawn(sys.argv[1:])"])
        .args(&argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let state = |s: &'static str| {
        let name = name.clone();
        async move {
            let l = pods.get("alone").await.unwrap().status?;
            let l = l.ephemeral_container_statuses?;
            let v = json!(l.into_iter().find(|c| c.name == name)?.state?);
            v.get(s).map(|_| ())
        }
    };
    until("the shell runs", || state("running")).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    term.kill().await.unwrap();
    until("the shell ended with its terminal", || state("terminated")).await;

    let (st, b) = a
        .act("debug", node, json!({"kind": "node", "ns": NS}))
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let out = typed(&b["argv"], "echo kommand-$((40+2))\nexit\n").await;
    assert!(out.contains("kommand-42"), "{out}");
    until("the node's debug pod is cleaned up", || async {
        let l = pods.list(&ListParams::default()).await.unwrap().items;
        let left = l.iter().any(|p| {
            p.metadata
                .name
                .as_deref()
                .is_some_and(|n| n.starts_with("node-debugger-"))
        });
        (!left).then_some(())
    })
    .await;
}
