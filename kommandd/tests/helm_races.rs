//! Two changes at once, against a scripted `helm`: a real one can't be stopped at the right instant.
// The PATH is the process's: this file is its own test binary, and sets it before any thread starts.

use std::os::unix::fs::PermissionsExt;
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
use serde_json::{json, Value};
use tower::ServiceExt;

/// One folder per release, beside the script: `rev` is its revision, `moves` makes it change during a dry
/// run, `made` counts the real upgrades. An upgrade reads its values first, as helm does.
const HELM: &str = r#"#!/bin/sh
d="$(dirname "$0")/$2"; [ "$1" = get ] && d="$(dirname "$0")/$3"
case "$1" in
history) echo "[{\"revision\": $(cat "$d/rev"), \"status\": \"deployed\", \"chart\": \"c-1.0.0\"}]" ;;
get) echo '{}' ;;
upgrade) cat >/dev/null
  case "$*" in
  *--dry-run*) sleep 0.3
    [ -f "$d/moves" ] && echo 2 > "$d/rev"
    printf '%s' '{"manifest": "kind: ConfigMap\nmetadata: {name: a}\n", "hooks": [], "config": {}, "chart": {"metadata": {"version": "1.0.0"}}}' ;;
  *) echo x >> "$d/made"; sleep 0.5; echo 2 > "$d/rev" ;;
  esac ;;
esac
"#;

async fn post(app: &axum::Router, token: &str, b: Value) -> (StatusCode, Value) {
    let req = Request::post("/v1/helm/upgrade")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(b.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn a_release_that_moves_or_is_being_changed_is_not_changed_again() {
    let dir = std::env::temp_dir().join(format!("kommand-races-{}", std::process::id()));
    for name in ["twice", "moves"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("rev"), "1").unwrap();
    }
    std::fs::write(dir.join("moves/moves"), "").unwrap();
    let helm = dir.join("helm");
    std::fs::write(&helm, HELM).unwrap();
    std::fs::set_permissions(&helm, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap();
    std::env::set_var("PATH", format!("{}:{path}", dir.display()));
    let made = |n: &str| {
        let t = std::fs::read_to_string(dir.join(n).join("made")).unwrap_or_default();
        t.lines().count()
    };

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let token = token::load_or_create(&MemStore::default()).unwrap();
        let t = token.as_str().to_string();
        let kc = "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster: {server: 'http://127.0.0.1:1'}\ncontexts:\n- name: fake\n  context: {cluster: c, user: u}\nusers:\n- name: u\n  user: {token: t}\n";
        let app = router(AppState {
            token,
            config: kommandd::config::Live::new(config::parse("").unwrap()),
            kube: Arc::new(Kube::from_kubeconfig_yaml(kc).unwrap()),
            tables: Arc::default(),
            triage: Arc::default(),
            forwards: Arc::default(),
        });
        let body = |name: &str| json!({"ctx": "fake", "ns": "n", "name": name, "chart": "a/b", "version": "1.0.0", "values": "", "revision": 1, "dry_run": true, "confirm": {"confirmed": true}});
        let real = |name: &str, prints: &Value| {
            let mut b = body(name);
            b["dry_run"] = false.into();
            b["prints"] = prints.clone();
            b
        };
        let (st, d) = post(&app, &t, body("twice")).await;
        assert_eq!(st, StatusCode::OK, "{d}");
        let prints = &d["prints"];
        let (one, two) = tokio::join!(
            post(&app, &t, real("twice", prints)),
            post(&app, &t, real("twice", prints))
        );
        assert_eq!((one.0, two.0), (StatusCode::OK, StatusCode::CONFLICT), "{one:?} {two:?}");
        assert_eq!(made("twice"), 1);
        // free again, and at another revision now
        let (st, d) = post(&app, &t, real("twice", prints)).await;
        assert_eq!(st, StatusCode::CONFLICT);
        assert!(d["message"].as_str().unwrap().contains("changed"), "{d}");

        // someone else's helm, while the second dry run goes on
        let (st, d) = post(&app, &t, real("moves", prints)).await;
        assert_eq!((st, made("moves")), (StatusCode::CONFLICT, 0), "{d}");
    });
    let _ = std::fs::remove_dir_all(&dir);
}
