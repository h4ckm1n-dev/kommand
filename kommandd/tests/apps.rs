//! The application model on YAML fixtures: grouping, relations, health.

use kommandd::apps::{self, build, App, Level, Origin, World};
use kommandd::triage::rules::{evaluate, Snapshot};
use serde_json::Value;

fn y(s: &str) -> Value {
    serde_yaml::from_str(s).unwrap()
}

fn deploy(ns: &str, name: &str, meta: &str, ready: i64) -> Value {
    y(&format!(
        "metadata: {{name: {name}, namespace: {ns}, {meta}}}
spec:
  replicas: 2
  template:
    metadata: {{labels: {{app: {name}}}}}
    spec:
      imagePullSecrets: [{{name: ghcr}}]
      containers:
      - image: img:{name}
        env: [{{name: A, valueFrom: {{secretKeyRef: {{name: db, key: url}}}}}}]
        envFrom: [{{configMapRef: {{name: settings}}}}]
      volumes: [{{name: d, persistentVolumeClaim: {{claimName: data}}}}]
status: {{readyReplicas: {ready}}}"
    ))
}

fn argo(name: &str, resources: &str) -> Value {
    y(&format!(
        "apiVersion: argoproj.io/v1alpha1
kind: Application
metadata: {{name: {name}, namespace: argocd}}
spec: {{source: {{repoURL: git@x:infra.git, path: apps/{name}, targetRevision: production}}, destination: {{namespace: {name}-prod}}}}
status: {{health: {{status: Healthy}}, sync: {{status: Synced, revision: 0123456789}}, resources: {resources}}}"
    ))
}

fn find<'a>(apps: &'a [App], id: &str) -> &'a App {
    apps.iter().find(|a| a.id == id).unwrap_or_else(|| {
        panic!(
            "{id} not in {:?}",
            apps.iter().map(|a| &a.id).collect::<Vec<_>>()
        )
    })
}

#[test]
fn a_workload_goes_to_argo_then_its_owner_then_helm_then_labels_then_its_namespace() {
    let w: Vec<_> = [
        deploy(
            "shop-prod",
            "web",
            "labels: {app.kubernetes.io/part-of: other}",
            2,
        ),
        deploy(
            "mon",
            "vmagent-vm",
            "ownerReferences: [{kind: VMAgent, name: vm, controller: true}]",
            2,
        ),
        deploy(
            "kube-system",
            "traefik",
            "annotations: {meta.helm.sh/release-name: traefik}",
            2,
        ),
        deploy(
            "argocd",
            "server",
            "labels: {app.kubernetes.io/name: server, app.kubernetes.io/part-of: argocd}",
            2,
        ),
        deploy("kube-system", "coredns", "labels: {k8s-app: dns}", 2),
    ]
    .iter()
    .map(|o| apps::workload("Deployment", o))
    .collect();
    let a = [
        argo(
            "shop",
            "[{kind: Deployment, namespace: shop-prod, name: web}]",
        ),
        argo("monitoring", "[{kind: VMAgent, namespace: mon, name: vm}]"),
        argo("shop-bootstrap", "[{kind: Namespace, name: shop-prod}]"),
    ];
    let out = build(&World {
        workloads: w.iter().collect(),
        applications: a.iter().collect(),
        ..Default::default()
    });
    let got = |id: &str| {
        (
            find(&out, id).origin,
            find(&out, id).workloads,
            find(&out, id).name.as_str(),
        )
    };
    assert_eq!(got("argo:argocd/shop"), (Origin::Argo, 1, "shop"));
    assert_eq!(
        got("argo:argocd/monitoring"),
        (Origin::Argo, 1, "monitoring")
    );
    assert_eq!(
        got("helm:kube-system/traefik"),
        (Origin::Helm, 1, "traefik")
    );
    assert_eq!(got("label:argocd/argocd"), (Origin::Label, 1, "argocd"));
    assert_eq!(got("ns:kube-system"), (Origin::Namespace, 1, "kube-system"));
    assert_eq!(
        out.last().unwrap().id,
        "argo:argocd/shop-bootstrap",
        "nothing runs in it: last"
    );
}

#[test]
fn relations_go_from_the_host_to_the_storage_and_stay_in_the_namespace() {
    let w = [
        apps::workload("Deployment", &deploy("shop-prod", "web", "", 2)),
        apps::workload("StatefulSet", &y("metadata: {name: db, namespace: shop-prod}
spec: {replicas: 1, volumeClaimTemplates: [{metadata: {name: pg}}], template: {metadata: {labels: {app: db}}, spec: {containers: [{image: postgres}]}}}
status: {readyReplicas: 1}")),
    ];
    let svc = |ns: &str, name: &str, app: &str| {
        apps::service(&y(&format!("metadata: {{name: {name}, namespace: {ns}}}\nspec: {{selector: {{app: {app}}}, ports: [{{port: 80}}]}}")))
    };
    let services = [
        svc("shop-prod", "web", "web"),
        svc("elsewhere", "web", "web"),
        svc("shop-prod", "orphan", "nothing"),
    ];
    let routes = [
        apps::ingress_route(&y("apiVersion: traefik.io/v1alpha1
metadata: {name: shop, namespace: shop-prod}
spec: {routes: [{match: 'Host(`shop.la`) || (Host(`www.shop.la`, `m.shop.la`) && PathPrefix(`/a`))', services: [{name: web, port: 80}]}], tls: {secretName: shop-tls}}")),
        apps::ingress(&y("metadata: {name: other, namespace: elsewhere}\nspec: {rules: [{host: no.la, http: {paths: [{backend: {service: {name: web}}}]}}]}")),
        apps::http_route(&y("apiVersion: gateway.networking.k8s.io/v1\nmetadata: {name: gw, namespace: shop-prod}\nspec: {hostnames: [gw.la], rules: [{backendRefs: [{name: web, port: 80}]}]}")),
    ];
    let claim = |n: &str| {
        apps::claim(&y(&format!("metadata: {{name: {n}, namespace: shop-prod}}\nspec: {{storageClassName: local}}\nstatus: {{phase: Bound, capacity: {{storage: 5Gi}}}}")))
    };
    let claims = [
        claim("data"),
        claim("pg-db-0"),
        claim("pg-db-x"),
        claim("unused"),
    ];
    let cert = y("apiVersion: cert-manager.io/v1
metadata: {name: shop, namespace: shop-prod}
spec: {secretName: shop-tls}
status: {notAfter: '2027-01-01T00:00:00Z', conditions: [{type: Ready, status: 'True'}]}");
    let a = argo("shop", "[{kind: Deployment, namespace: shop-prod, name: web}, {kind: StatefulSet, namespace: shop-prod, name: db}, {kind: Service, namespace: shop-prod, name: orphan, status: OutOfSync}, {kind: ConfigMap, namespace: shop-prod, name: old, status: OutOfSync, requiresPruning: true}, {kind: Job, namespace: shop-prod, name: migrate, hook: true}]");
    let other = serde_yaml::from_str("metadata: {name: x, namespace: shop-prod}").unwrap();
    let out = build(&World {
        pods: vec![&other],
        workloads: w.iter().collect(),
        services: services.iter().collect(),
        routes: routes.iter().collect(),
        claims: claims.iter().collect(),
        certificates: vec![&cert],
        applications: vec![&a],
        ..Default::default()
    });
    assert_eq!(out.len(), 1);
    let app = &out[0];
    assert_eq!((app.level, app.workloads, app.ready), (Level::Ok, 2, 2));
    assert_eq!(
        app.hosts.iter().map(String::as_str).collect::<Vec<_>>(),
        ["gw.la", "m.shop.la", "shop.la", "www.shop.la"]
    );
    let mut late = a.clone();
    late["status"]["sync"] = serde_json::json!({"status": "Synced"});
    late["status"]["health"] = serde_json::json!({"status": "Progressing"});
    late["status"]["operationState"] = serde_json::json!({"phase": "Failed"});
    let git = build(&World {
        applications: vec![&late],
        ..Default::default()
    })[0]
        .git
        .clone()
        .unwrap();
    assert_eq!(
        (git.sync.as_deref(), git.health.as_deref(), git.failed),
        (Some("Synced"), Some("Progressing"), true)
    );
    let d = &app.detail;
    assert_eq!(
        d.services
            .iter()
            .map(|s| (s.obj.name.as_str(), s.workloads.len(), s.dangling))
            .collect::<Vec<_>>(),
        [("web", 1, false), ("orphan", 0, true)],
        "a declared service that reaches nothing shows"
    );
    assert_eq!(d.routes.len(), 2);
    assert_eq!(
        d.routes[0].obj.res.as_deref(),
        Some("traefik.io/v1alpha1/ingressroutes")
    );
    assert_eq!(
        d.config
            .iter()
            .map(|c| c.obj.name.as_str())
            .collect::<Vec<_>>(),
        ["settings", "db", "ghcr"]
    );
    assert_eq!(
        d.storage
            .iter()
            .map(|c| c.obj.name.as_str())
            .collect::<Vec<_>>(),
        ["data", "pg-db-0"]
    );
    assert!(d.certificates[0].ready);
    assert_eq!(d.certificates[0].routes, ["shop"]);
    let git = d.git.as_ref().unwrap();
    assert_eq!(git.drift, ["Service orphan"]);
    assert_eq!(git.prune, ["ConfigMap old"]);
    assert_eq!(git.hooks, ["Job migrate"]);
    assert_eq!(
        (git.path.as_deref(), git.branch.as_deref()),
        (Some("apps/shop"), Some("production"))
    );
}

#[test]
fn health_is_the_worst_incident_else_missing_replicas() {
    let w = [
        apps::workload("Deployment", &deploy("a", "web", "", 1)),
        apps::workload("Deployment", &deploy("b", "web", "", 2)),
        apps::workload("Deployment", &deploy("c", "web", "", 0)),
        apps::workload("CronJob", &y("metadata: {name: nightly, namespace: d}\nspec: {schedule: '0 3 * * *', suspend: true}")),
    ];
    let pod = serde_yaml::from_str(
        "metadata: {name: web-5d9f8b7c4-x, namespace: c, labels: {pod-template-hash: 5d9f8b7c4}, ownerReferences: [{apiVersion: apps/v1, kind: ReplicaSet, name: web-5d9f8b7c4, uid: u, controller: true}]}
status: {phase: Pending, containerStatuses: [{name: c, image: i, imageID: '', ready: false, restartCount: 5, state: {waiting: {reason: CrashLoopBackOff}}}]}",
    )
    .unwrap();
    let incidents = evaluate(
        &Snapshot {
            pods: vec![&pod],
            ..Default::default()
        },
        0,
    );
    assert_eq!(incidents.len(), 1);
    let out = build(&World {
        workloads: w.iter().collect(),
        incidents: &incidents,
        ..Default::default()
    });
    assert_eq!(
        out.iter()
            .map(|a| (a.name.as_str(), a.level))
            .collect::<Vec<_>>(),
        [
            ("c", Level::Critical),
            ("a", Level::Warning),
            ("b", Level::Ok),
            ("d", Level::Ok)
        ]
    );
    assert_eq!(out[1].reason.as_deref(), Some("web: 1/2 ready"));
    assert_eq!(out[0].detail.incidents.len(), 1);
    assert!(out[3].detail.workloads[0].suspended);
}

#[test]
fn a_service_of_one_app_reaching_another_s_pods_is_not_dangling() {
    let w = apps::workload(
        "Deployment",
        &deploy("kube-system", "coredns", "labels: {}", 2),
    );
    let s = apps::service(&y("metadata: {name: vm-core-dns, namespace: kube-system}
spec: {selector: {app: coredns}, ports: [{port: 9153}]}"));
    let a = argo(
        "monitoring",
        "[{kind: Service, namespace: kube-system, name: vm-core-dns}]",
    );
    let out = build(&World {
        workloads: vec![&w],
        services: vec![&s],
        applications: vec![&a],
        ..Default::default()
    });
    let d = &find(&out, "argo:argocd/monitoring").detail.services[0];
    assert!(d.workloads.is_empty() && !d.dangling);
}

#[test]
fn a_degraded_argo_app_also_names_the_workload_short_of_replicas() {
    let w = apps::workload("Deployment", &deploy("shop-prod", "jobs", "labels: {}", 0));
    let mut a = argo(
        "shop",
        "[{kind: Deployment, namespace: shop-prod, name: jobs}]",
    );
    a["status"]["health"]["status"] = "Degraded".into();
    let incidents = evaluate(
        &Snapshot {
            applications: vec![&a],
            ..Default::default()
        },
        0,
    );
    let out = build(&World {
        workloads: vec![&w],
        applications: vec![&a],
        incidents: &incidents,
        ..Default::default()
    });
    assert_eq!(
        out[0].reason.as_deref(),
        Some("shop is degraded · jobs: 0/2 ready")
    );
}

#[test]
fn a_critical_app_without_a_known_workload_comes_first_and_its_service_has_pods() {
    let fine = apps::workload("Deployment", &deploy("fine", "web", "labels: {}", 2));
    let mut a = argo("db", "[{kind: Cluster, namespace: db-prod, name: pg}, {kind: Service, namespace: db-prod, name: pg-rw}]");
    a["status"]["health"]["status"] = "Degraded".into();
    let s = apps::service(&y("metadata: {name: pg-rw, namespace: db-prod}
spec: {selector: {role: primary}}"));
    let pod =
        serde_yaml::from_str("metadata: {name: pg-1, namespace: db-prod, labels: {role: primary}}")
            .unwrap();
    let incidents = evaluate(
        &Snapshot {
            applications: vec![&a],
            ..Default::default()
        },
        0,
    );
    let out = build(&World {
        pods: vec![&pod],
        workloads: vec![&fine],
        services: vec![&s],
        applications: vec![&a],
        incidents: &incidents,
        ..Default::default()
    });
    assert_eq!((out[0].name.as_str(), out[0].workloads), ("db", 0));
    assert_ne!(out[0].level, Level::Ok);
    assert!(!out[0].detail.services[0].dangling);
}

#[test]
fn a_broken_certificate_is_its_app_s_problem() {
    let w = apps::workload("Deployment", &deploy("shop", "web", "labels: {}", 2));
    let s = apps::service(&y("metadata: {name: web, namespace: shop}
spec: {selector: {app: web}}"));
    let i = apps::ingress(&y("metadata: {name: web, namespace: shop}
spec: {tls: [{secretName: web-tls}], rules: [{host: a.la, http: {paths: [{backend: {service: {name: web}}}]}}]}"));
    let c = y("apiVersion: cert-manager.io/v1
kind: Certificate
metadata: {name: web, namespace: shop, creationTimestamp: '2020-01-01T00:00:00Z'}
spec: {secretName: web-tls}
status: {notAfter: '2021-01-01T00:00:00Z', conditions: [{type: Ready, status: 'False', reason: Expired, message: expired, lastTransitionTime: '2021-01-01T00:00:00Z'}]}");
    let incidents = evaluate(
        &Snapshot {
            certificates: vec![&c],
            ..Default::default()
        },
        1_800_000_000,
    );
    assert_eq!(incidents.len(), 1);
    let out = build(&World {
        workloads: vec![&w],
        services: vec![&s],
        routes: vec![&i],
        certificates: vec![&c],
        incidents: &incidents,
        ..Default::default()
    });
    assert_ne!(out[0].level, Level::Ok);
    assert_eq!(out[0].detail.routes[0].services, ["shop/web"]);
}

#[test]
fn a_helm_release_over_two_namespaces_is_one_app() {
    let rel = "annotations: {meta.helm.sh/release-name: x, meta.helm.sh/release-namespace: a}";
    let w = ["a", "b"].map(|ns| apps::workload("Deployment", &deploy(ns, "web", rel, 2)));
    let out = build(&World {
        workloads: w.iter().collect(),
        ..Default::default()
    });
    assert_eq!((out.len(), out[0].id.as_str()), (1, "helm:a/x"));
}

#[test]
fn a_declared_route_to_a_missing_service_shows_and_warns() {
    let w = apps::workload("Deployment", &deploy("shop-prod", "web", "labels: {}", 2));
    let s = apps::service(&y("metadata: {name: web, namespace: shop-prod}
spec: {selector: {app: web}}"));
    let i = apps::ingress(&y("metadata: {name: in, namespace: shop-prod}
spec: {rules: [{host: a.la, http: {paths: [{backend: {service: {name: wbe}}}]}}]}"));
    let a = argo("shop", "[{kind: Deployment, namespace: shop-prod, name: web}, {kind: Ingress, namespace: shop-prod, name: in}]");
    let mut world = World {
        workloads: vec![&w],
        services: vec![&s],
        routes: vec![&i],
        applications: vec![&a],
        ..Default::default()
    };
    let out = build(&world);
    assert_eq!(out[0].level, Level::Warning);
    assert_eq!(
        out[0].reason.as_deref(),
        Some("in: service shop-prod/wbe not found")
    );
    world.services.clear();
    assert_eq!(
        build(&world)[0].level,
        Level::Ok,
        "services not read: nothing to say"
    );
}

#[test]
fn what_is_set_to_zero_or_suspended_is_not_counted_as_running() {
    let off = |mut o: Value| {
        o["spec"]["replicas"] = 0.into();
        o
    };
    let cron = |suspend: bool| {
        y(&format!("metadata: {{name: dump, namespace: shop}}\nspec: {{schedule: '0 1 * * *', suspend: {suspend}}}"))
    };
    let count = |w: &[(&'static str, Value)]| {
        let workloads: Vec<_> = w.iter().map(|(k, o)| apps::workload(k, o)).collect();
        let l = build(&World {
            workloads: workloads.iter().collect(),
            ..Default::default()
        });
        (l[0].workloads, l[0].ready, l[0].level)
    };
    let (web, api) = (deploy("shop", "web", "", 0), deploy("shop", "api", "", 2));
    assert_eq!(
        count(&[("Deployment", off(web.clone())), ("CronJob", cron(true))]),
        (0, 0, Level::Ok)
    );
    assert_eq!(
        count(&[("Deployment", off(web.clone())), ("Deployment", api)]),
        (1, 1, Level::Ok)
    );
    assert_eq!(
        count(&[("Deployment", off(web.clone())), ("CronJob", cron(false))]).0,
        1
    );
    // down is not stopped
    assert_eq!(count(&[("Deployment", web)]), (1, 0, Level::Warning));
}
