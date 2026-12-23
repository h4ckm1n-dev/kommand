use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use tower::ServiceExt;

fn app() -> (axum::Router, String) {
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config::parse("").unwrap()),
        kube: Arc::new(Kube::empty()),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    (router(state), t)
}

async fn body_json(res: axum::response::Response) -> serde_json::Value {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn health_requires_token() {
    let (app, _) = app();
    for auth in [None, Some("Bearer nope"), Some("Basic xyz")] {
        let mut req = Request::get("/v1/health");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            body_json(res).await,
            serde_json::json!({"error": "missing or invalid token"})
        );
    }
}

#[tokio::test]
async fn health_ok_with_token() {
    let (app, t) = app();
    let req = Request::get("/v1/health")
        .header("authorization", format!("Bearer {t}"))
        .body(Body::empty())
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        body_json(res).await,
        serde_json::json!({"ok": true, "version": env!("CARGO_PKG_VERSION")})
    );
}

#[tokio::test]
async fn clusters_lists_contexts_with_policy_and_status() {
    let yaml = "apiVersion: v1\nkind: Config\ncurrent-context: prod-dead\nclusters:\n- name: c\n  cluster: {server: \"https://127.0.0.1:1\"}\ncontexts:\n- name: prod-dead\n  context: {cluster: c, user: u}\nusers:\n- name: u\n  user: {token: abc}\n";
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config::parse("").unwrap()),
        kube: Arc::new(Kube::from_kubeconfig_yaml(yaml).unwrap()),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    let res = router(state)
        .oneshot(
            Request::get("/v1/clusters")
                .header("authorization", format!("Bearer {t}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let v = body_json(res).await;
    assert_eq!(v[0]["context"], "prod-dead");
    assert_eq!(v[0]["current"], true);
    assert_eq!(
        v[0]["policy"],
        serde_json::json!({"mode": "normal", "confirm": "strict", "prod": true})
    );
    assert_eq!(v[0]["status"]["reachable"], false);
    assert!(v[0]["status"]["message"]
        .as_str()
        .unwrap()
        .starts_with("Cluster unreachable"));
}

#[tokio::test]
async fn resources_unknown_context_is_plain_error() {
    let (app, t) = app();
    let req = Request::get("/v1/resources?ctx=nope")
        .header("authorization", format!("Bearer {t}"))
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    let v = body_json(res).await;
    assert_eq!(v["message"], "Cluster unreachable");
    assert!(v["raw"].as_str().unwrap().contains("nope"));
    let res = app
        .oneshot(
            Request::get("/v1/resources?ctx=x")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn delete_is_refused_by_policy_before_any_cluster_call() {
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let state = AppState {
        token,
        config: kommandd::config::Live::new(
            config::parse("[clusters.x]\nmode = \"read-only\"\n").unwrap(),
        ),
        kube: Arc::new(Kube::empty()),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    let req = Request::post("/v1/actions/delete")
        .header("authorization", format!("Bearer {t}"))
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"ctx":"x","res":"v1/configmaps","ns":"a","name":"b","confirm":{"confirmed":true}}"#,
        ))
        .unwrap();
    let res = router(state).oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(body_json(res).await["message"]
        .as_str()
        .unwrap()
        .starts_with("Read-only"));
}

#[tokio::test]
async fn app_wide_changes_are_refused_on_a_read_only_cluster_before_any_cluster_call() {
    // Kube is empty: going further would say "Contexte inconnu"
    for path in ["app-restart", "app-sync", "editor"] {
        let token = token::load_or_create(&MemStore::default()).unwrap();
        let bearer = format!("Bearer {}", token.as_str());
        let state = AppState {
            token,
            config: kommandd::config::Live::new(
                config::parse("[clusters.x]\nmode = \"read-only\"\n").unwrap(),
            ),
            kube: Arc::new(Kube::empty()),
            tables: Arc::default(),
            triage: Arc::default(),
            forwards: Arc::default(),
        };
        let req = Request::post(format!("/v1/actions/{path}"))
            .header("authorization", bearer)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"ctx":"x","app":"a","res":"v1/pods","name":"a","what":"edit","confirm":{"confirmed":true,"typed":"a"}}"#,
            ))
            .unwrap();
        let res = router(state).oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{path}");
    }
}

async fn call(req: Request<Body>) -> (StatusCode, serde_json::Value) {
    let (app, t) = app();
    let (mut parts, body) = req.into_parts();
    parts
        .headers
        .insert("authorization", format!("Bearer {t}").parse().unwrap());
    let res = app.oneshot(Request::from_parts(parts, body)).await.unwrap();
    (res.status(), body_json(res).await)
}

fn enc(v: &str) -> String {
    serde_urlencoded::to_string([("v", v)]).unwrap()[2..].to_string()
}

#[tokio::test]
async fn bad_names_and_namespaces_are_rejected_before_any_cluster_call() {
    // Kube is empty: reaching the cluster would say "Contexte inconnu".
    let bad = [
        "-x", "a/b", "a#b", "a?b", "a;b", "a\nb", "..", "a b", "a%2Fb",
    ];
    for v in bad {
        for (field, prefix) in [("name", "Invalid name"), ("ns", "Invalid Namespace")] {
            let (name, ns) = if field == "name" {
                (v, "ok")
            } else {
                ("ok", v)
            };
            if field == "ns" && v == ".." {
                continue; // fine for names, covered as an invalid label below
            }
            let q = format!(
                "ctx=x&res=v1%2Fconfigmaps&ns={}&name={}",
                enc(ns),
                enc(name)
            );
            for route in ["/v1/object", "/v1/describe"] {
                let (st, body) = call(
                    Request::get(format!("{route}?{q}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
                assert_eq!(st, StatusCode::BAD_REQUEST, "{route} {field}={v:?} {body}");
                assert!(
                    body["message"].as_str().unwrap().starts_with(prefix),
                    "{body}"
                );
            }
            let del = serde_json::json!({"ctx":"x","res":"v1/configmaps","ns":ns,"name":name,
                "confirm":{"confirmed":true}});
            let (st, body) = call(
                Request::post("/v1/actions/delete")
                    .header("content-type", "application/json")
                    .body(Body::from(del.to_string()))
                    .unwrap(),
            )
            .await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "delete {field}={v:?} {body}");
            assert!(
                body["message"].as_str().unwrap().starts_with(prefix),
                "{body}"
            );
        }
        // Terminal: ns, pod, container.
        for (ns, pod, container, prefix) in [
            (v, "p", "c", "Invalid Namespace"),
            ("ok", v, "c", "Invalid Pod"),
            ("ok", "p", v, "Invalid Container"),
        ] {
            let t = serde_json::json!({"ctx":"x","ns":ns,"pod":pod,"container":container,"kind":"logs"});
            let (st, body) = call(
                Request::post("/v1/actions/terminal")
                    .header("content-type", "application/json")
                    .body(Body::from(t.to_string()))
                    .unwrap(),
            )
            .await;
            assert_eq!(
                st,
                StatusCode::BAD_REQUEST,
                "terminal {prefix} {v:?} {body}"
            );
            assert!(
                body["message"].as_str().unwrap().starts_with(prefix),
                "{body}"
            );
        }
    }
}

#[test]
fn colons_are_allowed_in_names_but_not_labels() {
    use kommandd::objects::{valid_label, valid_name};
    assert!(valid_name("system:controller:foo").is_ok());
    assert!(valid_label("Pod", "system:foo").is_err());
    assert!(valid_label("Pod", "web-1").is_ok());
    assert!(valid_label("Pod", &"a".repeat(64)).is_err());
    assert!(valid_name(&"a".repeat(254)).is_err());
}

#[test]
fn pod_names_follow_the_subdomain_rule() {
    use kommandd::objects::valid_subdomain;
    // static pods take their node's name, which may be a FQDN
    assert!(valid_subdomain("Pod", "kube-apiserver-node1.example.com").is_ok());
    assert!(valid_subdomain("Pod", "web-1").is_ok());
    assert!(valid_subdomain("Pod", &format!("{}.b", "a".repeat(251))).is_ok());
    for bad in [
        "", "-x", ".x", "x.", "a..b", "a.-b", "A.b", "a_b", "a:b", "a/b", "a b", "..",
    ] {
        assert!(valid_subdomain("Pod", bad).is_err(), "{bad:?}");
    }
    assert!(valid_subdomain("Pod", &"a".repeat(254)).is_err());
}

#[tokio::test]
async fn terminal_accepts_a_static_pod_named_after_a_fqdn_node() {
    // Kube is empty: passing validation shows as "Contexte inconnu", not "Pod invalide".
    let t = serde_json::json!({"ctx":"x","ns":"kube-system","pod":"kube-apiserver-node1.example.com","kind":"logs"});
    let (st, body) = call(
        Request::post("/v1/actions/terminal")
            .header("content-type", "application/json")
            .body(Body::from(t.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "Unknown context: x");
}

#[tokio::test]
async fn incidents_unknown_context_is_400() {
    let (app, t) = app();
    let res = app
        .oneshot(
            Request::get("/v1/incidents?ctx=nope")
                .header("authorization", format!("Bearer {t}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(res).await["message"], "Unknown context: nope");
}

/// The node and debug actions want the exact name on a strict cluster, before any call:
/// this one doesn't answer.
#[tokio::test]
async fn node_actions_want_the_name_typed_in_strict_mode() {
    let yaml = "apiVersion: v1\nkind: Config\ncurrent-context: s\nclusters:\n- name: c\n  cluster: {server: \"https://127.0.0.1:1\"}\ncontexts:\n- name: s\n  context: {cluster: c, user: u}\nusers:\n- name: u\n  user: {token: abc}\n";
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let state = AppState {
        token,
        config: kommandd::config::Live::new(
            config::parse("[clusters.s]\nconfirm = \"strict\"\n").unwrap(),
        ),
        kube: Arc::new(Kube::from_kubeconfig_yaml(yaml).unwrap()),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    };
    let app = router(state);
    for action in ["cordon", "uncordon", "taint", "drain", "debug"] {
        for typed in [None, Some("dc")] {
            let body = serde_json::json!({"ctx": "s", "name": "node-1", "taint": "a:NoSchedule", "kind": "node", "ns": "default",
                "confirm": {"confirmed": true, "typed": typed}});
            let res = app
                .clone()
                .oneshot(
                    Request::post(format!("/v1/actions/{action}"))
                        .header("authorization", format!("Bearer {t}"))
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED, "{action}");
            assert_eq!(body_json(res).await["expect"], "node-1", "{action}");
        }
    }
}

#[tokio::test]
async fn history_says_why_there_is_none_and_which_context_it_does_not_know() {
    let yaml = "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {server: \"https://127.0.0.1:1\"}\ncontexts:\n- name: here\n  context: {cluster: c, user: u}\nusers:\n- name: u\n  user: {token: abc}\n";
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let app = router(AppState {
        token,
        config: kommandd::config::Live::new(config::parse("").unwrap()),
        kube: Arc::new(Kube::from_kubeconfig_yaml(yaml).unwrap()),
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    });
    for (ctx, status) in [
        ("here", StatusCode::SERVICE_UNAVAILABLE),
        ("nope", StatusCode::BAD_REQUEST),
    ] {
        for path in [
            "?",
            "/change?id=1&",
            "/restore?id=1&",
            "/compare?from=1&to=2&",
            "/drift?",
        ] {
            let req = Request::get(format!("/v1/history{path}ctx={ctx}"))
                .header("authorization", format!("Bearer {t}"))
                .body(Body::empty())
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), status, "{path} {ctx}");
            assert!(body_json(res).await["message"].is_string());
        }
    }
}
