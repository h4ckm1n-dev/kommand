//! Integration: needs a real cluster. `KOMMAND_IT_CONTEXT=<ctx> cargo test --test it_security -- --ignored`.
//! RBAC answers against the API server's own (SubjectAccessReview), hygiene on a careless Deployment,
//! operators that are not installed, a custom action and a custom column. Namespace `kommand-it-sec`,
//! deleted after. Never point this at production.

mod local;

use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use k8s_openapi::api::{
    apps::v1::Deployment,
    authorization::v1::SubjectAccessReview,
    core::v1::{Namespace, ServiceAccount},
    rbac::v1::{Role, RoleBinding},
};
use kommandd::{
    config,
    kube::Kube,
    server::{router, AppState},
    token::{self, MemStore},
};
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use serde_json::{json, Value};
use tower::ServiceExt;

const NS: &str = "kommand-it-sec";

fn ctx() -> String {
    local::context()
}

struct App {
    router: axum::Router,
    token: String,
}

fn app(toml: &str) -> App {
    let token = token::load_or_create(&MemStore::default()).unwrap();
    let t = token.as_str().to_string();
    let state = AppState {
        token,
        config: kommandd::config::Live::new(config::parse(toml).unwrap()),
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
    async fn get(&self, uri: &str) -> Value {
        let (st, v) = self.send(Request::get(uri), Body::empty()).await;
        assert_eq!(st, StatusCode::OK, "{uri}: {v}");
        v
    }
    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.send(Request::post(uri), Body::from(body.to_string()))
            .await
    }
}

async fn put<K>(api: Api<K>, v: Value)
where
    K: Clone + serde::de::DeserializeOwned + serde::Serialize + std::fmt::Debug,
{
    let _ = api
        .create(&PostParams::default(), &serde_json::from_value(v).unwrap())
        .await;
}

/// Whether one of the holders is this account, by any of its names.
fn holds(holders: &Value, ns: &str, name: &str) -> bool {
    let groups = [
        "system:serviceaccounts".to_string(),
        format!("system:serviceaccounts:{ns}"),
        "system:authenticated".to_string(),
    ];
    holders.as_array().unwrap().iter().any(|h| {
        let w = &h["who"];
        match w["kind"].as_str().unwrap() {
            "ServiceAccount" => w["namespace"] == ns && w["name"] == name,
            "Group" => groups.iter().any(|g| w["name"] == g.as_str()),
            _ => w["name"] == format!("system:serviceaccount:{ns}:{name}").as_str(),
        }
    })
}

#[tokio::test]
#[ignore]
async fn who_can_agrees_with_the_api_server_and_a_careless_workload_is_reported() {
    let c = Kube::from_kubeconfig()
        .unwrap()
        .client(&ctx())
        .await
        .unwrap();
    let nss: Api<Namespace> = Api::all(c.clone());
    put(nss.clone(), json!({"metadata": {"name": NS}})).await;
    let sas: Api<ServiceAccount> = Api::namespaced(c.clone(), NS);
    for n in ["reader", "viewer"] {
        put(sas.clone(), json!({"metadata": {"name": n}})).await;
    }
    put(
        Api::<Role>::namespaced(c.clone(), NS),
        json!({"metadata": {"name": "one-secret"}, "rules": [
        {"apiGroups": [""], "resources": ["secrets"], "resourceNames": ["db"], "verbs": ["get"]},
        {"apiGroups": [""], "resources": ["pods", "pods/log"], "verbs": ["get", "list"]}]}),
    )
    .await;
    let rbs: Api<RoleBinding> = Api::namespaced(c.clone(), NS);
    // `view` is an aggregated role
    for (n, kind, role, sa) in [
        ("one", "Role", "one-secret", "reader"),
        ("two", "ClusterRole", "view", "viewer"),
    ] {
        put(
            rbs.clone(),
            json!({"metadata": {"name": n},
            "roleRef": {"apiGroup": "rbac.authorization.k8s.io", "kind": kind, "name": role},
            "subjects": [{"kind": "ServiceAccount", "name": sa, "namespace": NS}]}),
        )
        .await;
    }

    let a = app("[[actions]]\nname = \"show\"\nkinds = [\"Deployment\"]\nargv = [\"kubectl\", \"--context\", \"{ctx}\", \"-n\", \"{ns}\", \"get\", \"deploy\", \"{name}\"]\ntag = \"read\"\n[[actions]]\nname = \"break\"\nargv = [\"false\", \"{name}\"]\n[[columns]]\nres = \"apps/v1/deployments\"\nname = \"Équipe\"\nlabel = \"team\"\n");
    // the API server's own answer, for every account of the cluster
    let reviews: Api<SubjectAccessReview> = Api::all(c.clone());
    let accounts = Api::<ServiceAccount>::all(c.clone())
        .list(&ListParams::default())
        .await
        .unwrap()
        .items;
    let asks = [
        ("get", "", "secrets", "", "db", NS),
        ("get", "", "secrets", "", "other", NS),
        ("list", "", "pods", "", "", NS),
        ("list", "", "pods", "", "", "default"),
        ("get", "", "pods", "log", "x", NS),
        ("create", "", "pods", "exec", "x", NS),
        ("list", "apps", "deployments", "", "", NS),
        ("delete", "apps", "deployments", "", "x", "kube-system"),
        ("list", "", "nodes", "", "", ""),
        ("get", "", "namespaces", "", NS, NS),
    ];
    let (mut compared, mut allowed) = (0, 0);
    for (verb, group, res, sub, name, ns) in asks {
        let full = [res, sub]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("/");
        let r = a
            .get(&format!(
                "/v1/rbac/who-can?ctx={}&verb={verb}&res={full}&ns={ns}&name={name}",
                ctx()
            ))
            .await;
        assert_eq!(r["known"], true, "{full}");
        for sa in &accounts {
            let (sn, sname) = (
                sa.metadata.namespace.as_deref().unwrap(),
                sa.metadata.name.as_deref().unwrap(),
            );
            let review = json!({"spec": {"user": format!("system:serviceaccount:{sn}:{sname}"),
                "groups": ["system:serviceaccounts", format!("system:serviceaccounts:{sn}"), "system:authenticated"],
                "resourceAttributes": {"verb": verb, "group": group, "resource": res, "subresource": sub, "name": name, "namespace": ns}}});
            let truth = reviews
                .create(
                    &PostParams::default(),
                    &serde_json::from_value(review).unwrap(),
                )
                .await
                .unwrap()
                .status
                .unwrap()
                .allowed;
            assert_eq!(
                holds(&r["holders"], sn, sname),
                truth,
                "{sn}/{sname} {verb} {full} {name} in {ns:?}"
            );
            compared += 1;
            allowed += usize::from(truth);
        }
    }
    eprintln!("{compared} answers compared, {allowed} allowed");
    assert!(allowed >= 4, "the comparison must see some rights");

    let me = a
        .get(&format!(
            "/v1/rbac/can-i?ctx={}&verb=create&res=deploy&ns={NS}",
            ctx()
        ))
        .await;
    assert_eq!(
        (&me["allowed"], &me["asked"]),
        (&json!(true), &json!("deployments (apps)"))
    );
    let mine = a
        .get(&format!("/v1/rbac/rules?ctx={}&ns={NS}", ctx()))
        .await;
    assert!(!mine["rules"].as_array().unwrap().is_empty());
    let sa = a
        .get(&format!(
            "/v1/rbac/account?ctx={}&ns={NS}&name=reader",
            ctx()
        ))
        .await;
    assert_eq!(sa["grants"][0]["role"], "Role one-secret", "{sa}");
    assert_eq!(sa["grants"][0]["rules"][0]["only"], json!(["db"]));

    // hygiene, a custom column and a custom action on one careless Deployment (no pod is started)
    let deps: Api<Deployment> = Api::namespaced(c.clone(), NS);
    put(deps, json!({"metadata": {"name": "sale", "labels": {"team": "blue"}}, "spec": {"replicas": 0,
        "selector": {"matchLabels": {"app": "sale"}}, "template": {"metadata": {"labels": {"app": "sale"}},
        "spec": {"hostNetwork": true, "containers": [{"name": "c", "image": "busybox"}]}}}})).await;
    let h = a.get(&format!("/v1/hygiene?ctx={}&ns={NS}", ctx())).await;
    assert_eq!(h["checked"], 1, "{h}");
    let rules: Vec<&str> = h["apps"][0]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["rule"].as_str().unwrap())
        .collect();
    assert_eq!(
        rules,
        [
            "host_namespace",
            "floating_image",
            "no_memory_limit",
            "no_requests",
            "no_probe"
        ]
    );
    let t = a
        .get(&format!(
            "/v1/table?ctx={}&res=apps/v1/deployments&ns={NS}",
            ctx()
        ))
        .await;
    assert_eq!(
        t["columns"].as_array().unwrap().last().unwrap()["name"],
        "Équipe",
        "{t}"
    );
    assert_eq!(
        t["rows"][0]["cells"].as_array().unwrap().last().unwrap(),
        "blue"
    );
    let act = |n: &str| json!({"action": n, "ctx": ctx(), "res": "apps/v1/deployments", "ns": NS, "name": "sale"});
    let (st, r) = a.post("/v1/actions/custom", act("show")).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["argv"].as_array().unwrap().last().unwrap(), "sale");
    let (st, _) = a.post("/v1/actions/custom", act("break")).await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED, "danger by default");

    let r = a.get(&format!("/v1/policy-reports?ctx={}", ctx())).await;
    assert_eq!(r["installed"], false, "no Kyverno on a test cluster");
    let (st, r) = a
        .post(
            "/v1/seal",
            json!({"ctx": ctx(), "ns": NS, "name": "s", "values": {"k": "clear-value"}}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{r}");

    let _ = nss.delete(NS, &DeleteParams::default()).await;
}
