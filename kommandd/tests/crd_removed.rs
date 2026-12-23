//! A CRD removed, or served in another version, while its objects are followed: the history goes on.
//! Against a fake API server.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use kommandd::{
    config::HistorySettings,
    history::History,
    kube::Kube,
    triage::{Session, SourceState, Triage},
};
use serde_json::json;
use tokio::sync::watch;

/// The version of Argo CD's API that is served, if any; a change ends every watch.
type Argo = watch::Receiver<Option<&'static str>>;

async fn answer(uri: Uri, mut argo: Argo) -> Response {
    let (path, now) = (uri.path(), *argo.borrow_and_update());
    if path == "/version" {
        return Json(
            json!({"major": "1", "minor": "37", "gitVersion": "v1.37.0", "gitCommit": "",
            "gitTreeState": "", "buildDate": "", "goVersion": "", "compiler": "", "platform": ""}),
        )
        .into_response();
    }
    if path == "/apis" {
        let v = now.map(|v| json!({"groupVersion": format!("argoproj.io/{v}"), "version": v}));
        let groups: Vec<_> = v
            .map(|v| json!({"name": "argoproj.io", "versions": [v], "preferredVersion": v}))
            .into_iter()
            .collect();
        return Json(json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": groups}))
            .into_response();
    }
    if path.ends_with("/namespaces/kube-system") {
        return Json(
            json!({"kind": "PartialObjectMetadata", "apiVersion": "meta.k8s.io/v1",
            "metadata": {"name": "kube-system", "uid": "u1"}}),
        )
        .into_response();
    }
    if let Some(rest) = path.strip_prefix("/apis/argoproj.io/") {
        let (version, kind) = rest.split_once('/').unwrap_or((rest, ""));
        if now != Some(version) {
            let no = json!({"kind": "Status", "apiVersion": "v1", "status": "Failure",
                "code": 404, "reason": "NotFound", "message": "not found"});
            return (StatusCode::NOT_FOUND, Json(no)).into_response();
        }
        if kind.is_empty() {
            return Json(json!({"kind": "APIResourceList", "apiVersion": "v1",
                "groupVersion": format!("argoproj.io/{version}"),
                "resources": [{"name": "applications", "singularName": "", "namespaced": true,
                    "kind": "Application", "verbs": ["list", "watch", "get"]}]}))
            .into_response();
        }
    }
    if uri.query().is_some_and(|q| q.contains("watch=")) {
        let end = futures::stream::once(async move {
            let _ = argo.changed().await;
            Ok::<_, std::convert::Infallible>(Vec::new())
        });
        return Body::from_stream(end).into_response();
    }
    Json(json!({"kind": "List", "apiVersion": "v1", "metadata": {"resourceVersion": "5"}, "items": []}))
        .into_response()
}

async fn until(what: &str, ok: impl Fn() -> bool) {
    for _ in 0..300 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("{what}: not in 1 min");
}

fn argo_is(s: &Session, state: SourceState) -> bool {
    let all = s.inner.source_statuses();
    all.iter()
        .any(|s| s.kind == "Application" && s.state == state)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_history_goes_on_without_argo_cd_and_with_its_next_version() {
    let (serve, argo) = watch::channel(Some("v1alpha1"));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(argo));
    let app = Router::new().fallback(move |uri: Uri| {
        let argo = seen.lock().unwrap().clone();
        answer(uri, argo)
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let kube = Kube::from_kubeconfig_yaml(&format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {{server: \"http://{addr}\"}}\n\
         contexts:\n- name: x\n  context: {{cluster: c, user: u}}\nusers:\n- name: u\n  user: {{token: t}}\n"
    ));
    let dir = std::env::temp_dir().join(format!("kommand-crd-{}", std::process::id()));
    let h = History::open(&dir, b"key", HistorySettings::default()).unwrap();
    h.start();
    let triage = Triage::recorded(Ok(h));
    let s = triage.open(&Arc::new(kube.unwrap()), "x").await.unwrap();
    until("recording", || {
        s.inner.recording() && argo_is(&s, SourceState::Ok)
    })
    .await;

    serve.send_replace(Some("v1beta1"));
    until("the version left", || !argo_is(&s, SourceState::Ok)).await;
    until("the next version", || argo_is(&s, SourceState::Ok)).await;
    until("recording with it", || s.inner.recording()).await;

    serve.send_replace(None);
    until("absent", || argo_is(&s, SourceState::Absent)).await;
    until("recording without", || s.inner.recording()).await;
    let _ = std::fs::remove_dir_all(&dir);
}
