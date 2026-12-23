//! The settings page's routes over a real file: what it writes, what holds at once, what it asks first.
use std::sync::Arc;

use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use kommandd::{
    config::{self, HistorySettings, Live, Record},
    history::History,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
    triage::Triage,
};
use serde_json::{json, Value};
use tower::ServiceExt;

const KUBE: &str = "apiVersion: v1\nkind: Config\ncurrent-context: dev\nclusters:\n- name: c\n  cluster: {server: \"https://127.0.0.1:1\"}\ncontexts:\n- name: dev\n  context: {cluster: c, user: u}\n- name: live\n  context: {cluster: c, user: u}\nusers:\n- name: u\n  user: {token: abc}\n";
const FILE: &str = "# mine\nlisten = \"127.0.0.1:47391\"\n[clusters.live]\nprod = true # paying\n";

#[tokio::test]
async fn settings_are_written_applied_and_asked_about() {
    let dir = std::env::temp_dir().join(format!("kommandd-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("kommandd.toml");
    std::fs::write(&path, FILE).unwrap();
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let bearer = format!("Bearer {}", token.as_str());
    let history = History::open(&dir.join("h"), b"k", HistorySettings::default()).unwrap();
    let state = AppState {
        token,
        config: Live::at(config::parse(FILE).unwrap(), Some(path.clone())),
        kube: Arc::new(Kube::from_kubeconfig_yaml(KUBE).unwrap()),
        tables: Arc::default(),
        triage: Arc::new(Triage::recorded(Ok(history.clone()))),
        forwards: Arc::default(),
    };
    let app = router(state.clone());
    let send = |method: &'static str, body: Value| {
        let (app, bearer) = (app.clone(), bearer.clone());
        async move {
            let r = Request::builder().method(method).uri("/v1/settings");
            let r = r
                .header("authorization", bearer)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let r = app.oneshot(r).await.unwrap();
            let code = r.status().as_u16();
            let b = r.into_body().collect().await.unwrap().to_bytes();
            (code, serde_json::from_slice::<Value>(&b).unwrap())
        }
    };
    let file = || std::fs::read_to_string(&path).unwrap();

    let (code, v) = send("GET", json!({})).await;
    assert_eq!((code, v["edited"].clone()), (200, json!(false)));
    assert_eq!(v["clusters"][1]["policy"]["prod"], true);

    // more protection: at once
    let ro = json!({"ctx": "dev", "key": "mode", "value": "read-only"});
    let (code, v) = send("POST", ro).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["clusters"][0]["policy"]["mode"], "read-only");
    assert!(state.config().clusters["dev"].mode.is_some());
    assert!(file().starts_with(FILE), "{}", file());

    // less: only with the name typed, and nothing is touched before
    let before = file();
    for typed in [json!(null), json!("dev")] {
        let b = json!({"ctx": "live", "key": "prod", "value": false, "typed": typed});
        let (code, v) = send("POST", b).await;
        assert_eq!((code, v["expect"].clone()), (409, json!("live")), "{v}");
    }
    assert_eq!(file(), before);
    // by the default too: "live" is prod only because the file says so
    let b = json!({"ctx": "live", "key": "prod", "value": null});
    assert_eq!(send("POST", b).await.0, 409);
    let b = json!({"ctx": "live", "key": "prod", "value": false, "typed": "live"});
    assert_eq!(send("POST", b).await.0, 200);
    assert!(file().contains("prod = false # paying"), "{}", file());

    // what deletes history wants a yes; then it holds without a restart
    let (code, v) = send("POST", json!({"key": "days", "value": 3})).await;
    assert_eq!((code, v["expect"].clone()), (409, json!(null)), "{v}");
    let b = json!({"key": "days", "value": 3, "confirmed": true});
    assert_eq!(send("POST", b).await.0, 200);
    assert_eq!(history.settings().days, 3);
    assert_eq!(
        send("POST", json!({"key": "days", "value": 30})).await.0,
        200
    );
    let b = json!({"key": "record", "value": "off", "confirmed": true});
    assert_eq!(send("POST", b).await.0, 200);
    assert_eq!(history.settings().record, Record::Off);
    assert!(history.recorder("dev").is_none());

    // refused, with the file as it was
    let before = file();
    for b in [
        json!({"key": "days", "value": 0, "confirmed": true}),
        json!({"key": "listen", "value": "0.0.0.0:1"}),
        json!({"ctx": "nowhere", "key": "prod", "value": true}),
        json!({"ctx": "dev", "key": "prometheus", "value": "nonsense"}),
    ] {
        assert_eq!(send("POST", b.clone()).await.0, 400, "{b}");
    }
    assert_eq!(file(), before);

    // a hand edit is said and waits for a restart: another change neither applies it nor asks about it
    std::fs::write(&path, before.replace("read-only", "normal")).unwrap();
    assert_eq!(send("GET", json!({})).await.1["edited"], true);
    let (code, v) = send("POST", json!({"key": "git", "value": false})).await;
    assert_eq!((code, v["edited"].clone()), (200, json!(true)), "{v}");
    assert_eq!(v["clusters"][0]["policy"]["mode"], "read-only");
    assert!(!history.settings().git);
    // the protection still in force goes only with its name, whatever the file says
    let b = json!({"ctx": "dev", "key": "mode", "value": "normal"});
    let (code, v) = send("POST", b).await;
    assert_eq!((code, v["expect"].clone()), (409, json!("dev")), "{v}");
    std::fs::write(&path, "prod = [").unwrap();
    assert!(send("GET", json!({})).await.1["broken"].is_string());
    assert_eq!(
        send("POST", json!({"key": "git", "value": false})).await.0,
        400
    );
    assert_eq!(file(), "prod = [");
    let _ = std::fs::remove_dir_all(&dir);
}
