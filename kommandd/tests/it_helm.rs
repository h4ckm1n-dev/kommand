//! Integration: needs a real cluster and `helm`. `KOMMAND_IT_CONTEXT=<ctx> cargo test --test it_helm -- --ignored`.
//! A tiny chart, written to a temporary folder, installed in namespace `kommand-it-helm`, upgraded,
//! rolled back and uninstalled through the API; the namespace is deleted after.
//! Never point this at production.

mod local;

use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use k8s_openapi::api::core::v1::{ConfigMap, Namespace, Pod};
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, PostParams};
use serde_json::{json, Value};
use tower::ServiceExt;

const NS: &str = "kommand-it-helm";
const OLD: &str = "hunter22-old";
const NEW: &str = "correct-horse-new";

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
        let text = String::from_utf8_lossy(&bytes);
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    /// A GET on the release: `/v1/helm/<what>`.
    async fn get(&self, what: &str, more: &str) -> (StatusCode, Value) {
        let uri = format!("/v1/helm/{what}?ctx={}&ns={NS}&name=web{more}", ctx());
        self.send(Request::get(uri), Body::empty()).await
    }
    async fn post(&self, what: &str, more: Value) -> (StatusCode, Value) {
        let mut b = json!({"ctx": ctx(), "ns": NS, "name": "web", "confirm": {"confirmed": true}});
        b.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let uri = format!("/v1/helm/{what}");
        self.send(Request::post(uri), Body::from(b.to_string()))
            .await
    }
    /// The end of work answered 202, as the UI follows it.
    async fn end(&self, (mut st, mut r): (StatusCode, Value)) -> (StatusCode, Value) {
        while st == StatusCode::ACCEPTED {
            let uri = format!("/v1/helm/jobs/{}", r["job"].as_str().unwrap());
            (st, r) = self.send(Request::get(uri), Body::empty()).await;
        }
        (st, r)
    }
    async fn revision(&self) -> u64 {
        let (st, h) = self.get("history", "").await;
        assert_eq!(st, StatusCode::OK, "{h}");
        let l = h["revisions"].as_array().unwrap();
        l.iter()
            .map(|r| r["revision"].as_u64().unwrap())
            .max()
            .unwrap()
    }
}

fn chart() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kommand-it-chart-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("templates")).unwrap();
    let w = |p: &str, t: &str| std::fs::write(dir.join(p), t).unwrap();
    w("Chart.yaml", "apiVersion: v2\nname: tiny\nversion: 0.1.0\n");
    w(
        "values.yaml",
        "greeting: hello\npassword: none\nslow: false\n",
    );
    w("templates/all.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: tiny}\ndata:\n  greeting: {{ .Values.greeting | quote }}\n---\n# {{ .Values.password }}\napiVersion: v1\nkind: Secret\nmetadata: {name: tiny}\nstringData:\n  password: {{ .Values.password | quote }}\n");
    // every value as helm got it
    w("templates/seen.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: seen\n  annotations: {helm.sh/resource-policy: keep}\ndata:\n  values: {{ .Values.odd | toJson | quote }}\n");
    // an upgrade that takes longer than a request may
    w("templates/hook.yaml", "{{- if .Values.slow }}\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: slow\n  annotations: {helm.sh/hook: pre-upgrade, helm.sh/hook-delete-policy: 'before-hook-creation,hook-succeeded'}\nspec:\n  template:\n    spec:\n      restartPolicy: Never\n      containers: [{name: slow, image: 'busybox:1.36', command: [sleep, '30']}]\n{{- end }}\n");
    dir
}

#[tokio::test]
#[ignore]
async fn a_release_from_values_to_uninstall() {
    let client = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    let nss: Api<Namespace> = Api::all(client);
    let _ = nss
        .create(
            &PostParams::default(),
            &serde_json::from_value(json!({"metadata": {"name": NS}})).unwrap(),
        )
        .await;
    let dir = chart();
    let chart = dir.to_str().unwrap();
    let helm = |args: Vec<String>| async move {
        let out = tokio::process::Command::new("helm")
            .args(args)
            .args(["--kube-context", &ctx(), "-n", NS])
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let set = format!("password={OLD},port=8080");
    // names and texts YAML 1.1 reads as something else
    let odd = r#"odd={"no":1,"on":"yes","y":"012","1_0":[null,true,"12:30:45"],"a: b":"x\ny"}"#;
    let install = ["install", "web", chart, "--set", &set, "--set-json", odd].map(String::from);
    helm(install.into()).await;

    let a = app("");
    let (st, l) = a.get("releases", "").await;
    assert_eq!(st, StatusCode::OK, "{l}");
    assert_eq!(l["releases"][0]["name"], "web", "{l}");
    assert_eq!(l["releases"][0]["status"], "deployed");

    // masked unless asked (a mark is random hex: it can hold "8080")
    let (_, v) = a.get("values", "").await;
    let masked = v["text"].as_str().unwrap().to_string();
    assert!(
        !masked.contains(OLD) && !masked.contains("port: 8080"),
        "{masked}"
    );
    let (_, v) = a.get("values", "&reveal=true").await;
    assert!(v["text"].as_str().unwrap().contains(OLD));
    let (_, m) = a.get("manifest", "").await;
    let m = m["text"].as_str().unwrap();
    assert!(!m.contains(OLD) && m.contains("greeting: hello"), "{m}");

    // sent back as it came, nothing changes: the names neither
    let same = json!({"chart": chart, "values": masked, "revision": 1, "dry_run": true});
    let (st, d) = a.post("upgrade", same).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(
        (&d["values"], &d["objects"]),
        (&json!(""), &json!("")),
        "{d}"
    );
    let inside = json!({"chart": chart, "revision": 1, "dry_run": true,
        "values": format!("url: \"pg://u:{}@h\"\n", masked.split("password: ").nth(1).unwrap().lines().next().unwrap())});
    assert_eq!(a.post("upgrade", inside).await.0, StatusCode::BAD_REQUEST);
    // what helm reads is what shows, whatever was typed
    let yes = json!({"chart": chart, "revision": 1, "dry_run": true, "values": format!("{masked}new: yes\n")});
    let (_, d) = a.post("upgrade", yes).await;
    assert!(d["values"].as_str().unwrap().contains("+new: true"), "{d}");

    // a dry run shows the change and makes none; a mark left as it is keeps its value
    let edit = format!("{masked}greeting: goodbye\n");
    let up = |more: Value| {
        let mut b = json!({"chart": chart, "values": edit, "revision": 1});
        b.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        b
    };
    let (st, d) = a.post("upgrade", up(json!({"dry_run": true}))).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let objects = d["objects"].as_str().unwrap();
    assert!(objects.contains("=== ConfigMap tiny"), "{objects}");
    assert!(
        !objects.contains("Secret"),
        "its value did not change: {objects}"
    );
    assert!(
        objects.contains("-  greeting: hello\n+  greeting: goodbye"),
        "{objects}"
    );
    assert_eq!(d["version"], "0.1.0");
    let prints = d["prints"].clone();
    assert_eq!(a.revision().await, 1, "dry run");

    // policy comes first, and the real change needs the version the diff was made with
    let ro = app("mode = \"read-only\"");
    for (what, b) in [
        ("upgrade", up(json!({"version": "0.1.0", "prints": prints}))),
        ("rollback", json!({"revision": 1, "current": 1})),
        ("uninstall", json!({"current": 1})),
    ] {
        assert_eq!(ro.post(what, b).await.0, StatusCode::FORBIDDEN, "{what}");
    }
    let (st, _) = a
        .post(
            "upgrade",
            up(json!({"version": "0.1.0", "prints": prints, "confirm": {}})),
        )
        .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);
    let (st, _) = app("prod = true")
        .post("uninstall", json!({"current": 1}))
        .await;
    assert_eq!(
        st,
        StatusCode::PRECONDITION_FAILED,
        "strict: the name typed"
    );
    assert_eq!(
        a.post("upgrade", up(json!({}))).await.0,
        StatusCode::BAD_REQUEST
    );

    // the chart changed on disk since the diff
    let file = dir.join("templates/all.yaml");
    let before = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        before.replace("name: tiny}\ndata:", "name: tiny}\nimmutable: false\ndata:"),
    )
    .unwrap();
    let (st, d) = a
        .post("upgrade", up(json!({"version": "0.1.0", "prints": prints})))
        .await;
    assert_eq!(
        (st, &d["raw"]),
        (StatusCode::CONFLICT, &json!("ConfigMap tiny")),
        "{d}"
    );
    assert_eq!(a.revision().await, 1);
    std::fs::write(&file, before).unwrap();

    let (st, d) = a
        .end(
            a.post("upgrade", up(json!({"version": "0.1.0", "prints": prints})))
                .await,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(a.revision().await, 2);
    let (_, v) = a.get("values", "&reveal=true").await;
    let v = v["text"].as_str().unwrap();
    assert!(
        v.contains(OLD) && v.contains("port: 8080") && v.contains("goodbye"),
        "{v}"
    );
    for kept in [
        "\"no\": 1\n",
        "\"on\": \"yes\"\n",
        "\"y\": \"012\"\n",
        "\"1_0\":\n",
        "\"12:30:45\"",
        "\"a: b\": |-\n",
    ] {
        assert!(v.contains(kept), "{kept}: {v}");
    }
    // the same edit again started from revision 1
    let (st, _) = a
        .post("upgrade", up(json!({"version": "0.1.0", "prints": prints})))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // a new secret value shows as a change, never as text, in the diff
    let b = up(json!({"revision": 2, "dry_run": true, "values": format!("password: {NEW}\n")}));
    let (st, d) = a.post("upgrade", b).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let all = d.to_string();
    assert!(all.contains("=== Secret tiny"), "{d}");
    assert!(!all.contains(NEW) && !all.contains(OLD), "{d}");

    let (_, d) = a.get("diff", "&revision=1&to=2").await;
    assert!(
        d["text"].as_str().unwrap().contains("+  greeting: goodbye"),
        "{d}"
    );
    // decided while looking at revision 1
    for (what, b) in [
        ("rollback", json!({"revision": 1, "current": 1})),
        ("uninstall", json!({"current": 1})),
    ] {
        assert_eq!(a.post(what, b).await.0, StatusCode::CONFLICT, "{what}");
    }
    assert_eq!(a.revision().await, 2);
    let (st, d) = a
        .end(
            a.post("rollback", json!({"revision": 1, "current": 2}))
                .await,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(a.revision().await, 3);
    let (_, d) = a.get("diff", "&revision=1").await;
    assert_eq!(d["text"], "", "the current revision is the first again");

    // longer than a request: answered at once, and helm still finishes
    let slow = json!({"revision": 3, "values": "slow: true\n"});
    let mut b = up(slow.clone());
    b["dry_run"] = true.into();
    let (_, d) = a.end(a.post("upgrade", b).await).await;
    assert!(
        d["objects"]
            .as_str()
            .unwrap()
            .contains("=== Hook Job slow (created)"),
        "{d}"
    );
    assert_eq!(d["runs"], json!(["Hook Job slow (pre-upgrade)"]));
    let mut b = up(slow);
    b["version"] = "0.1.0".into();
    b["prints"] = d["prints"].clone();
    let t0 = std::time::Instant::now();
    let (st, d) = a.post("upgrade", b).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{d}");
    assert!(t0.elapsed().as_secs() < 29, "before the client gives up");
    // someone else's change meanwhile: refused, with the way out
    let (st, busy) = a
        .end(
            a.post("rollback", json!({"revision": 1, "current": 3}))
                .await,
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{busy}");
    let (st, d) = a.end((StatusCode::ACCEPTED, d)).await;
    assert_eq!(st, StatusCode::OK, "the job gives the real end: {d}");
    let mut status = Value::Null;
    for _ in 0..60 {
        let (_, l) = a.get("releases", "").await;
        status = l["releases"][0]["status"].clone();
        if status == "deployed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    assert_eq!(status, "deployed");
    assert_eq!(a.revision().await, 4);

    let (_, l) = a.get("leftovers", "").await;
    assert!(
        l["stays"][0]
            .as_str()
            .unwrap()
            .starts_with("ConfigMap seen (the chart"),
        "{l}"
    );
    // two changes decided on the same revision: one is made
    let mut b = up(json!({"revision": 4, "dry_run": true, "values": "greeting: ciao\n"}));
    let (_, d) = a.post("upgrade", b.clone()).await;
    b["dry_run"] = false.into();
    b["version"] = "0.1.0".into();
    b["prints"] = d["prints"].clone();
    let (one, two) = tokio::join!(a.post("upgrade", b.clone()), a.post("upgrade", b));
    let codes = [one.0, two.0];
    assert!(
        codes.contains(&StatusCode::OK) && codes.contains(&StatusCode::CONFLICT),
        "{one:?} {two:?}"
    );
    assert_eq!(a.revision().await, 5);

    let (st, d) = a
        .end(a.post("uninstall", json!({"current": 5})).await)
        .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let (st, d) = a.get("history", "").await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{d}");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(dir.with_extension("leaky"));
    let _ = nss.delete(NS, &DeleteParams::default()).await;
}

/// A failed upgrade, then a failed rollback, then a first install that failed: what each next diff says.
#[tokio::test]
#[ignore]
async fn a_failed_attempt_is_not_what_the_cluster_has() {
    const NS2: &str = "kommand-it-helm-failed";
    let client = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    let nss: Api<Namespace> = Api::all(client.clone());
    let ns = json!({"metadata": {"name": NS2}});
    let _ = nss
        .create(&PostParams::default(), &serde_json::from_value(ns).unwrap())
        .await;
    let dir = std::env::temp_dir().join(format!("kommand-it-failed-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("templates")).unwrap();
    let w = |p: &str, t: &str| std::fs::write(dir.join(p), t).unwrap();
    w("Chart.yaml", "apiVersion: v2\nname: tiny\nversion: 0.1.0\n");
    // with `bad`, a hook fails: after the objects for an upgrade, before them for a rollback
    w("templates/a.yaml", "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\ndata: {v: {{ .Values.v | quote }}}\n");
    w("templates/hook.yaml", "{{- if .Values.bad }}\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: h\n  annotations: {helm.sh/hook: 'post-upgrade,pre-rollback,post-install'}\nspec:\n  backoffLimit: 0\n  template:\n    spec: {restartPolicy: Never, containers: [{name: h, image: 'busybox:1.36', command: ['false']}]}\n{{- end }}\n");
    w("templates/extra.yaml", "{{- if .Values.extra }}\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: extra}\n{{- end }}\n");
    w("templates/refused.yaml", "{{- if .Values.refused }}\napiVersion: v1\nkind: Service\nmetadata: {name: r}\nspec: {ports: [{port: 70000}]}\n{{- end }}\n");
    w("templates/pvc.yaml", "apiVersion: v1\nkind: PersistentVolumeClaim\nmetadata: {name: d}\nspec: {accessModes: [ReadWriteOnce], resources: {requests: {storage: 1Mi}}}\n");
    let chart = dir.to_str().unwrap().to_string();
    let helm = |args: Vec<String>, good: bool| async move {
        let out = tokio::process::Command::new("helm")
            .args(args)
            .args(["--kube-context", &ctx(), "-n", NS2])
            .output()
            .await
            .unwrap();
        let e = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.success(), good, "{e}");
    };
    let set = |what: &str, name: &str, v: &str| {
        [what, name, &chart, "--set", v].map(String::from).to_vec()
    };
    let a = app("");
    let post = |what: &'static str, name: &'static str, more: Value| {
        let mut b = more;
        b["ctx"] = ctx().into();
        b["ns"] = NS2.into();
        b["name"] = name.into();
        b["confirm"] = json!({"confirmed": true});
        let a = &a;
        async move {
            let uri = format!("/v1/helm/{what}");
            let r = a.send(Request::post(uri), Body::from(b.to_string())).await;
            a.end(r).await
        }
    };
    let get = |what: &'static str, more: String| {
        let uri = format!("/v1/helm/{what}?ctx={}&ns={NS2}&name=web{more}", ctx());
        let a = &a;
        async move { a.send(Request::get(uri), Body::empty()).await.1 }
    };

    helm(set("install", "web", "v=one"), true).await;
    helm(set("upgrade", "web", "v=two,bad=true"), false).await;
    let next =
        |rev: u32| json!({"chart": chart, "values": "v: two\n", "revision": rev, "dry_run": true});
    let (st, d) = post("upgrade", "web", next(2)).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let objects = d["objects"].as_str().unwrap();
    assert!(
        objects.contains("-  v: one\n+  v: two"),
        "compared to revision 1, not to the attempt that wanted the same: {d}"
    );
    assert!(!d["values"].as_str().unwrap().is_empty(), "{d}");
    let note = d["note"].as_str().unwrap();
    assert!(
        note.contains("Revision 2") && note.contains("revision 1, the last live one"),
        "{note}"
    );
    let v = get("diff", "&revision=1&to=2".into()).await;
    assert!(
        v["warnings"][0].as_str().unwrap().contains("Revision 2"),
        "{v}"
    );

    // its hook fails before anything goes back: helm leaves it pending, refuses all but a rollback
    helm(["rollback", "web", "2"].map(String::from).to_vec(), false).await;
    let (st, d) = post("upgrade", "web", next(3)).await;
    assert_eq!(st, StatusCode::CONFLICT, "{d}");
    assert!(d["message"].as_str().unwrap().contains("(u)"), "{d}");
    let back = json!({"revision": 1, "current": 3});
    let (st, d) = post("rollback", "web", back).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let (_, d) = post("upgrade", "web", next(4)).await;
    assert_eq!(d["note"], Value::Null, "in service again: {d}");

    // an object the cluster refuses, then a rollback to that very revision: none is in service after
    helm(
        set("upgrade", "web", "v=two,refused=true,extra=true"),
        false,
    )
    .await;
    helm(["rollback", "web", "5"].map(String::from).to_vec(), false).await;
    // another chart, as two releases can't own the same objects
    let leaky = dir.with_extension("leaky");
    std::fs::create_dir_all(leaky.join("templates")).unwrap();
    let l = |p: &str, t: &str| std::fs::write(leaky.join(p), t).unwrap();
    l(
        "Chart.yaml",
        "apiVersion: v2\nname: leaky\nversion: 0.1.0\n",
    );
    // the cluster quotes a label it refuses; a typed list leaves its items' kind out
    l("templates/label.yaml", "{{- if .Values.pw }}\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: lb, labels: {l: {{ printf \"%s bad!\" .Values.pw | quote }}}}\n{{- end }}\n");
    l("templates/bye.yaml", "{{- if .Values.listed }}\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: bye, annotations: {helm.sh/hook: pre-delete}, labels: {l: {{ printf \"%s bad!\" .Values.listed | quote }}}}\n{{- end }}\n");
    l("templates/list.yaml", "{{- if .Values.listed }}\napiVersion: v1\nkind: SecretList\nitems:\n- metadata: {name: s}\n  stringData: {k: {{ .Values.listed }}}\n{{- end }}\n");
    let leaky = leaky.to_str().unwrap().to_string();
    let install = ["install", "leak", &leaky, "--set", "listed=hunter22-list"];
    helm(install.map(String::from).to_vec(), true).await;
    let leak = |what: &str| format!("/v1/helm/{what}?ctx={}&ns={NS2}&name=leak", ctx());
    let (_, m) = a.send(Request::get(leak("manifest")), Body::empty()).await;
    assert!(
        m["text"].as_str().unwrap().contains("Secret") && !m.to_string().contains("hunter22"),
        "{m}"
    );
    let bad = json!({"chart": leaky, "values": "pw: hunter22\n", "revision": 1, "dry_run": true});
    let (st, d) = post("upgrade", "leak", bad.clone()).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let mut sure = bad;
    sure["dry_run"] = json!(false);
    sure["prints"] = d["prints"].clone();
    sure["version"] = d["version"].clone();
    let (st, d) = post("upgrade", "leak", sure).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{d}");
    assert!(
        d["message"].as_str().unwrap().contains("part of it")
            && !d.to_string().contains("hunter22"),
        "{d}"
    );
    let (_, h) = a.send(Request::get(leak("history")), Body::empty()).await;
    assert!(
        h.to_string().contains("failed: ") && !h.to_string().contains("hunter22"),
        "{h}"
    );
    helm(["rollback", "leak", "1"].map(String::from).to_vec(), true).await;
    let (st, d) = post("uninstall", "leak", json!({"current": 3})).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{d}");
    assert!(
        d["raw"].as_str().unwrap().contains("Invalid value") && !d.to_string().contains("hunter22"),
        "{d}"
    );

    let h = get("history", String::new()).await;
    let l = h["revisions"].as_array().unwrap();
    assert_eq!(
        l[4]["status"], "superseded",
        "failed, yet no longer told by its status: {h}"
    );
    let (st, d) = post("upgrade", "web", next(6)).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let objects = d["objects"].as_str().unwrap();
    assert!(objects.contains("-  v: one\n+  v: two"), "{d}");
    assert!(!objects.contains("extra"), "helm won't delete it: {d}");
    let note = d["note"].as_str().unwrap();
    assert!(
        note.contains("Revision 6") && note.contains("revision 4"),
        "{note}"
    );
    assert!(
        note.contains("won't remove") && note.contains("ConfigMap extra"),
        "{note}"
    );

    // the real one, from there
    let mut b = next(6);
    b["dry_run"] = false.into();
    b["version"] = d["version"].clone();
    b["prints"] = d["prints"].clone();
    let (st, d) = post("upgrade", "web", b).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let (_, d) = post("upgrade", "web", next(7)).await;
    assert_eq!(
        (&d["note"], &d["objects"]),
        (&Value::Null, &json!("")),
        "{d}"
    );

    let maps: Api<ConfigMap> = Api::namespaced(client.clone(), NS2);
    assert!(maps.get_opt("extra").await.unwrap().is_some(), "as said");

    // the claim it deletes, and what becomes of its data
    // bound only once a pod wants it
    let pods: Api<Pod> = Api::namespaced(client.clone(), NS2);
    let pod = json!({"metadata": {"name": "p"}, "spec": {"terminationGracePeriodSeconds": 0,
        "volumes": [{"name": "d", "persistentVolumeClaim": {"claimName": "d"}}],
        "containers": [{"name": "p", "image": "busybox:1.36", "command": ["sleep", "600"], "volumeMounts": [{"name": "d", "mountPath": "/d"}]}]}});
    let pod = serde_json::from_value(pod).unwrap();
    pods.create(&PostParams::default(), &pod).await.unwrap();
    let mut takes = String::new();
    for _ in 0..60 {
        let l = get("leftovers", String::new()).await;
        takes = l["takes"][0].as_str().unwrap().into();
        if !takes.contains("unknown") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    println!("{takes}");
    assert!(
        takes.starts_with("PersistentVolumeClaim d:") && takes.contains("reclaimPolicy Delete"),
        "{takes}"
    );
    pods.delete("p", &DeleteParams::default()).await.unwrap();

    // another release, never in service; the first one's objects make way
    helm(["uninstall", "web"].map(String::from).to_vec(), true).await;
    maps.delete("extra", &DeleteParams::default())
        .await
        .unwrap();
    helm(set("install", "first", "v=one,bad=true,extra=true"), false).await;
    let (st, d) = post("upgrade", "first", next(1)).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert!(
        d["objects"]
            .as_str()
            .unwrap()
            .contains("=== ConfigMap a (created)"),
        "{d}"
    );
    assert!(d["note"].as_str().unwrap().contains("ever live"), "{d}");
    let objects = d["objects"].as_str().unwrap();
    assert!(objects.contains("=== ConfigMap extra (deleted)"), "{d}");
    let mut b = next(1);
    b["dry_run"] = false.into();
    b["version"] = d["version"].clone();
    b["prints"] = d["prints"].clone();
    let (st, d) = post("upgrade", "first", b).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert!(maps.get_opt("extra").await.unwrap().is_none(), "as said");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(dir.with_extension("leaky"));
    let _ = nss.delete(NS2, &DeleteParams::default()).await;
}
