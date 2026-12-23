//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! A Secret read masked, revealed, then edited without its values ever being sent, in
//! namespace `kommand-it-secrets`, deleted after. Never point this at production.

mod local;

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use k8s_openapi::api::core::v1::{Namespace, Secret};
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, PostParams};
use serde_json::{json, Value};
use tower::ServiceExt;

const NS: &str = "kommand-it-secrets";

#[tokio::test]
#[ignore]
async fn a_secret_is_masked_revealed_on_demand_and_edited_by_its_marks() {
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
    let api: Api<Secret> = Api::namespaced(client, NS);
    let _ = api.delete("db", &DeleteParams::default()).await;
    let copy = r#"{"data":{"url":"czNjcmV0LXVybA=="}}"#;
    let s = json!({"metadata": {"name": "db", "annotations": {
            "kubectl.kubernetes.io/last-applied-configuration": copy,
            "kapp.k14s.io/original": copy,
            "mine/dsn": "pg://s3cret-url"}},
         "stringData": {"url": "s3cret-url", "user": "bob"}});
    api.create(&PostParams::default(), &serde_json::from_value(s).unwrap())
        .await
        .unwrap();

    let token = token::load_or_create(&MemStore::default()).unwrap();
    let bearer = format!("Bearer {}", token.as_str());
    let app = router(AppState {
        token,
        config: kommandd::config::Live::new(config::parse("").unwrap()),
        kube,
        tables: Arc::default(),
        triage: Arc::default(),
        forwards: Arc::default(),
    });
    let send = |req: axum::http::request::Builder, body: String| {
        let req = req
            .header("authorization", &bearer)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let app = app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let st = res.status();
            let b = res.into_body().collect().await.unwrap().to_bytes();
            (st, String::from_utf8(b.to_vec()).unwrap())
        }
    };
    let uri = format!("/v1/object?ctx={ctx}&res=v1/secrets&ns={NS}&name=db");
    let clear = ["s3cret-url", "czNjcmV0LXVybA==", "alice", "YWxpY2U="];
    let clean = |t: &str| assert!(!clear.iter().any(|c| t.contains(c)), "{t}");

    let (_, masked) = send(Request::get(&uri), String::new()).await;
    assert!(masked.contains("url"));
    clean(&masked);
    let describe = uri.replace("/object", "/describe");
    let (st, text) = send(Request::get(describe), String::new()).await;
    assert!(st == StatusCode::OK && text.contains("Opaque"), "{text}");
    clean(&text);
    let (_, shown) = send(Request::get(format!("{uri}&reveal=true")), String::new()).await;
    assert!(shown.contains("s3cret-url"));

    let base = serde_json::from_str::<Value>(&masked).unwrap()["yaml"]
        .as_str()
        .unwrap()
        .to_string();
    let yaml = format!("{base}stringData:\n  user: alice\n");
    let body = |yaml: &str, dry: bool| {
        json!({"ctx": ctx, "res": "v1/secrets", "ns": NS, "name": "db", "yaml": yaml, "base": base,
            "dry_run": dry, "confirm": {"confirmed": true}})
        .to_string()
    };
    let apply = |b: String| send(Request::post("/v1/actions/apply"), b);
    let (st, diff) = apply(body(&yaml, true)).await;
    assert_eq!(st, StatusCode::OK, "{diff}");
    assert!(diff.contains("user") && diff.contains("\"changed\":true"));
    clean(&diff);
    // clear text over a mark under data would be stored as garbage
    let bad: Vec<&str> = base
        .lines()
        .map(|l| {
            if l.starts_with("  user:") {
                "  user: password"
            } else {
                l
            }
        })
        .collect();
    let (st, out) = apply(body(&bad.join("\n"), true)).await;
    assert!(
        st == StatusCode::BAD_REQUEST && out.contains("stringData"),
        "{out}"
    );
    let (st, out) = apply(body(&yaml, false)).await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let live = api.get("db").await.unwrap().data.unwrap();
    assert_eq!(live["url"].0, b"s3cret-url", "untouched value kept");
    assert_eq!(live["user"].0, b"alice");
    let kept = api.get("db").await.unwrap().metadata.annotations.unwrap();
    assert_eq!(kept["mine/dsn"], "pg://s3cret-url", "annotations kept too");
    // the same edit again: someone (us) changed it since
    let (st, out) = apply(body(&yaml, false)).await;
    assert_eq!(st, StatusCode::CONFLICT);
    clean(&out);
    let _ = nss.delete(NS, &DeleteParams::default()).await;
}
