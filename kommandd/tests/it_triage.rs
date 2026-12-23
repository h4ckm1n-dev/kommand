//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test -- --ignored`.
//! Makes two broken pods in namespace `kommand-it-triage` (an image tag that
//! doesn't exist, a secret key that doesn't exist), checks Triage names both,
//! then deletes the namespace. Never point this at production.

mod local;

use std::sync::Arc;
use std::time::Duration;

use k8s_openapi::api::core::v1::{Namespace, Pod, Secret};
use kommandd::{kube::Kube, triage::Triage};
use kube::api::{Api, DeleteParams, PostParams};

const NS: &str = "kommand-it-triage";

fn ctx() -> String {
    local::context()
}

fn json<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
    serde_json::from_value(v).unwrap()
}

#[tokio::test]
#[ignore]
async fn triage_names_a_bad_image_and_a_missing_secret_key() {
    let kube = Arc::new(Kube::from_kubeconfig().unwrap());
    let client = kube.client(&ctx()).await.unwrap();
    let nss: Api<Namespace> = Api::all(client.clone());
    let _ = nss
        .create(
            &PostParams::default(),
            &json(serde_json::json!({"metadata": {"name": NS}})),
        )
        .await;
    let secrets: Api<Secret> = Api::namespaced(client.clone(), NS);
    let _ = secrets
        .create(
            &PostParams::default(),
            &json(serde_json::json!({"metadata": {"name": "db"}, "stringData": {"user": "u"}})),
        )
        .await;
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
    for p in [
        serde_json::json!({"metadata": {"name": "badimage"},
            "spec": {"containers": [{"name": "app", "image": "busybox:does-not-exist-kommand"}]}}),
        serde_json::json!({"metadata": {"name": "nokey"},
            "spec": {"containers": [{"name": "app", "image": "busybox:1.36", "command": ["sleep", "3600"],
              "env": [{"name": "URL", "valueFrom": {"secretKeyRef": {"name": "db", "key": "url"}}}]}]}}),
    ] {
        let _ = pods.create(&PostParams::default(), &json(p)).await;
    }

    let triage = Triage::default();
    let mut found = (None, None);
    for _ in 0..60 {
        let s = triage.open(&kube, &ctx()).await.unwrap();
        let r = s.inner.respond(NS, None, Duration::ZERO).await;
        let by = |rule: &str| r.incidents.iter().find(|i| i.rule == rule).cloned();
        found = (by("image_pull"), by("config"));
        if found.0.is_some() && found.1.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let _ = nss.delete(NS, &DeleteParams::default()).await;

    let (img, cfg) = found;
    let img = img.expect("image_pull incident");
    assert_eq!(img.subject.name, "badimage");
    assert!(
        img.cause.contains("busybox:does-not-exist-kommand"),
        "{}",
        img.cause
    );
    let cfg = cfg.expect("config incident");
    assert_eq!(cfg.cause, "The Secret \"db\" has no key \"url\".");
    assert!(cfg
        .chain
        .iter()
        .any(|l| l.obj.kind == "Secret" && l.obj.name == "db"));
}
