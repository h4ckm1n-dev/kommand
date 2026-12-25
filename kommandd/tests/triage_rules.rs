//! Triage rules on YAML fixtures: each rule fires on its case, stays quiet on
//! a healthy object, and says the cause in plain words.

use k8s_openapi::api::{batch::v1::Job, core::v1::Node, core::v1::Pod};
use kommandd::triage::rules::{evaluate, Incident, Severity, Snapshot};
use serde_json::Value;

const NOW: i64 = 1_765_000_000; // 2025-12-06T05:46:40Z

fn y<T: serde::de::DeserializeOwned>(s: &str) -> T {
    serde_yaml::from_str(s).unwrap()
}

#[derive(Default)]
struct World {
    pods: Vec<Pod>,
    nodes: Vec<Node>,
    jobs: Vec<Job>,
    certs: Vec<Value>,
    apps: Vec<Value>,
}

impl World {
    fn eval(&self) -> Vec<Incident> {
        evaluate(
            &Snapshot {
                pods: self.pods.iter().collect(),
                nodes: self.nodes.iter().collect(),
                jobs: self.jobs.iter().collect(),
                certificates: self.certs.iter().collect(),
                applications: self.apps.iter().collect(),
                ..Default::default()
            },
            NOW,
        )
    }
}

/// A Deployment pod (`web-5d9f8b7c4-<suffix>`) with the given container status.
fn web_pod(suffix: &str, status: &str) -> Pod {
    y(&format!(
        r#"
metadata:
  name: web-5d9f8b7c4-{suffix}
  namespace: shop
  labels: {{app: web, pod-template-hash: 5d9f8b7c4}}
  ownerReferences:
  - {{apiVersion: apps/v1, kind: ReplicaSet, name: web-5d9f8b7c4, uid: rs1, controller: true}}
spec:
  containers:
  - name: app
    image: ghcr.io/acme/web:1.2
    resources: {{limits: {{memory: 128Mi}}}}
status:
  phase: Running
  containerStatuses:
  - name: app
    image: ghcr.io/acme/web:1.2
    imageID: ""
    ready: false
    restartCount: 12
{status}
"#
    ))
}

const CRASH: &str = r#"
    state: {waiting: {reason: CrashLoopBackOff, message: "back-off 5m0s restarting failed container=app"}}
    lastState: {terminated: {exitCode: 1, reason: Error, message: "panic: missing DATABASE_URL"}}
"#;

const HEALTHY: &str = r#"
    state: {running: {startedAt: "2025-12-06T05:00:00Z"}}
"#;

const ARGO_APP: &str = r#"
apiVersion: argoproj.io/v1alpha1
kind: Application
metadata: {name: shop, namespace: argocd}
spec:
  source: {repoURL: "https://github.com/acme/infra", path: apps/shop, targetRevision: production}
status:
  health: {status: Healthy}
  sync: {status: Synced, revision: 0123456789abcdef}
  resources:
  - {group: apps, version: v1, kind: Deployment, namespace: shop, name: web, status: Synced, health: {status: Healthy}}
"#;

#[test]
fn healthy_world_has_no_incident() {
    let w = World {
        pods: vec![web_pod("a", HEALTHY)],
        nodes: vec![y(r#"
metadata: {name: node-1}
status:
  conditions:
  - {type: Ready, status: "True"}
  - {type: MemoryPressure, status: "False"}
"#)],
        apps: vec![y(ARGO_APP)],
        ..Default::default()
    };
    assert_eq!(w.eval(), vec![]);
}

#[test]
fn crash_loop_groups_pods_by_deployment_and_links_argo_and_git() {
    let w = World {
        pods: vec![
            web_pod("b", CRASH),
            web_pod("a", CRASH),
            web_pod("c", HEALTHY),
        ],
        apps: vec![y(ARGO_APP)],
        ..Default::default()
    };
    let inc = w.eval();
    assert_eq!(inc.len(), 1, "{inc:#?}");
    let i = &inc[0];
    assert_eq!(i.rule, "crash_loop");
    assert_eq!(i.severity, Severity::Critical);
    assert_eq!(i.id, "crash_loop:Deployment:shop/web");
    assert_eq!(i.title, "web: 2 pods — keeps crashing");
    assert_eq!(
        i.cause,
        "The container \"app\" stops (code 1) and restarts in a loop: 12 restarts."
    );
    assert_eq!(i.count, 2);
    assert_eq!(i.subject.kind, "Deployment");
    assert_eq!(i.subject.res.as_deref(), Some("apps/v1/deployments"));
    assert_eq!(
        i.target.as_ref().unwrap().name,
        "web-5d9f8b7c4-a",
        "first pod by name"
    );
    assert!(i.raw.contains("panic: missing DATABASE_URL"));
    let chain: Vec<_> = i
        .chain
        .iter()
        .map(|l| (l.obj.kind.as_str(), l.obj.name.as_str()))
        .collect();
    assert_eq!(
        chain,
        [
            ("Pod", "web-5d9f8b7c4-a"),
            ("Deployment", "web"),
            ("Application", "shop"),
            ("Git", "https://github.com/acme/infra"),
        ]
    );
    assert_eq!(
        i.chain[3].note.as_deref(),
        Some("apps/shop on production @ 0123456")
    );
    assert_eq!(
        i.chain[2].obj.res.as_deref(),
        Some("argoproj.io/v1alpha1/applications")
    );
}

#[test]
fn oom_in_a_crash_loop_names_the_memory_limit() {
    let w = World {
        pods: vec![web_pod(
            "a",
            r#"
    state: {waiting: {reason: CrashLoopBackOff}}
    lastState: {terminated: {exitCode: 137, reason: OOMKilled}}
"#,
        )],
        ..Default::default()
    };
    let i = &w.eval()[0];
    assert_eq!((i.rule, i.severity), ("oom_killed", Severity::Critical));
    assert_eq!(
        i.cause,
        "The container \"app\" exceeds its memory limit (128Mi) and is killed (OOMKilled): 12 restarts."
    );
}

#[test]
fn an_init_container_s_own_memory_limit_is_the_one_named() {
    let pod = r#"
metadata: {name: web-1, namespace: shop}
spec:
  initContainers: [{name: warm, image: x, resources: {limits: {memory: 24Mi}}}]
  containers: [{name: app, image: x}]
status:
  phase: Pending
  initContainerStatuses:
  - {name: warm, ready: false, restartCount: 4, image: x, imageID: "", state: {waiting: {reason: CrashLoopBackOff}}, lastState: {terminated: {exitCode: 137, reason: OOMKilled}}}
"#;
    let w = World {
        pods: vec![serde_yaml::from_str(pod).unwrap()],
        ..Default::default()
    };
    let i = &w.eval()[0];
    assert!(i.cause.contains("its memory limit (24Mi)"), "{}", i.cause);
}

#[test]
fn a_recent_oom_is_a_warning_an_old_one_is_nothing() {
    let at = |t: &str| {
        format!(
            r#"
    state: {{running: {{startedAt: "2025-12-06T05:40:00Z"}}}}
    lastState: {{terminated: {{exitCode: 137, reason: OOMKilled, finishedAt: "{t}"}}}}
"#
        )
    };
    let recent = World {
        pods: vec![web_pod("a", &at("2025-12-06T05:30:00Z"))],
        ..Default::default()
    };
    let i = &recent.eval()[0];
    assert_eq!((i.rule, i.severity), ("oom_killed", Severity::Warning));
    assert_eq!(i.title, "web was killed for lack of memory");
    let old = World {
        pods: vec![web_pod("a", &at("2025-12-05T05:30:00Z"))],
        ..Default::default()
    };
    assert!(old.eval().is_empty());
}

#[test]
fn image_pull_says_the_tag_does_not_exist() {
    let w = World {
        pods: vec![web_pod(
            "a",
            r#"
    state: {waiting: {reason: ImagePullBackOff, message: 'Back-off pulling image "ghcr.io/acme/web:1.2": manifest unknown'}}
"#,
        )],
        ..Default::default()
    };
    let i = &w.eval()[0];
    assert_eq!(i.rule, "image_pull");
    assert_eq!(
        i.cause,
        "Could not pull the image \"ghcr.io/acme/web:1.2\": the image or its tag does not exist."
    );
}

#[test]
fn config_error_names_the_missing_secret_key_and_chains_to_the_secret() {
    let w = World {
        pods: vec![web_pod(
            "a",
            r#"
    state: {waiting: {reason: CreateContainerConfigError, message: "couldn't find key url in Secret shop/db"}}
"#,
        )],
        apps: vec![y(ARGO_APP)],
        ..Default::default()
    };
    let i = &w.eval()[0];
    assert_eq!(i.rule, "config");
    assert_eq!(i.cause, "The Secret \"db\" has no key \"url\".");
    let secret = &i.chain[2];
    assert_eq!(
        (secret.obj.kind.as_str(), secret.obj.name.as_str()),
        ("Secret", "db")
    );
    assert_eq!(secret.obj.namespace.as_deref(), Some("shop"));
    assert_eq!(secret.note.as_deref(), Some("key \"url\" missing"));
    assert_eq!(
        i.chain[3].obj.kind, "Application",
        "Argo after the config object"
    );

    let w = World {
        pods: vec![web_pod(
            "a",
            r#"
    state: {waiting: {reason: CreateContainerConfigError, message: 'configmap "settings" not found'}}
"#,
        )],
        ..Default::default()
    };
    assert_eq!(
        w.eval()[0].cause,
        "The ConfigMap \"settings\" was not found."
    );
}

#[test]
fn unschedulable_after_a_minute_only() {
    let pending = |t: &str| -> Pod {
        y(&format!(
            r#"
metadata: {{name: big, namespace: shop, creationTimestamp: "{t}"}}
status:
  phase: Pending
  conditions:
  - {{type: PodScheduled, status: "False", reason: Unschedulable, lastTransitionTime: "{t}",
     message: "0/2 nodes are available: 2 Insufficient cpu."}}
"#
        ))
    };
    let fresh = World {
        pods: vec![pending("2025-12-06T05:46:00Z")],
        ..Default::default()
    };
    assert!(fresh.eval().is_empty(), "40 s: not yet");
    let w = World {
        pods: vec![pending("2025-12-06T05:40:00Z")],
        ..Default::default()
    };
    let i = &w.eval()[0];
    assert_eq!((i.rule, i.severity), ("unschedulable", Severity::Warning));
    assert_eq!(i.subject.kind, "Pod", "a bare pod is its own subject");
    assert_eq!(i.title, "big is waiting for a node");
    assert_eq!(
        i.cause,
        "No node can take the pod: 0/2 nodes are available: 2 Insufficient cpu."
    );
    assert_eq!(i.since, Some(NOW - 400));
}

#[test]
fn node_not_ready_and_pressure() {
    let w = World {
        nodes: vec![y(r#"
metadata: {name: node-1}
status:
  conditions:
  - {type: Ready, status: Unknown, reason: NodeStatusUnknown, message: "Kubelet stopped posting node status.",
     lastTransitionTime: "2025-12-06T05:00:00Z"}
  - {type: MemoryPressure, status: "True", message: "low memory", lastTransitionTime: "2025-12-06T04:00:00Z"}
  - {type: DiskPressure, status: "True", message: "low disk", lastTransitionTime: "2025-12-06T04:30:00Z"}
"#)],
        ..Default::default()
    };
    let inc = w.eval();
    assert_eq!(inc.len(), 2);
    assert_eq!(inc[0].rule, "node_not_ready");
    assert_eq!(
        inc[0].cause,
        "The node node-1 no longer accepts pods: the kubelet has stopped reporting."
    );
    assert_eq!(inc[0].raw, "Kubelet stopped posting node status.");
    assert_eq!(inc[1].rule, "node_pressure");
    assert_eq!(
        inc[1].cause,
        "The node node-1 is short of memory and disk: the kubelet may evict pods."
    );
    assert_eq!(inc[1].since, Some(NOW - 6400));
}

fn job(name: &str, created: &str, failed: bool) -> Job {
    let cond = if failed {
        r#"{type: Failed, status: "True", reason: BackoffLimitExceeded, message: "Job has reached the specified backoff limit"}"#
    } else {
        r#"{type: Complete, status: "True"}"#
    };
    y(&format!(
        r#"
metadata:
  name: {name}
  namespace: ops
  creationTimestamp: "{created}"
  ownerReferences:
  - {{apiVersion: batch/v1, kind: CronJob, name: backup, uid: cj1, controller: true}}
status:
  conditions: [{cond}]
"#
    ))
}

#[test]
fn failed_job_counts_only_when_it_is_the_latest_run_of_its_cronjob() {
    let w = World {
        jobs: vec![
            job("backup-1", "2025-12-06T01:00:00Z", true),
            job("backup-2", "2025-12-06T02:00:00Z", false),
        ],
        ..Default::default()
    };
    assert!(w.eval().is_empty(), "a later run succeeded");
    let w = World {
        jobs: vec![
            job("backup-1", "2025-12-06T01:00:00Z", false),
            job("backup-2", "2025-12-06T02:00:00Z", true),
        ],
        ..Default::default()
    };
    let i = &w.eval()[0];
    assert_eq!(i.rule, "job_failed");
    assert_eq!(
        i.cause,
        "The job backup-2 failed: too many failures (backoffLimit reached)."
    );
    assert_eq!(i.chain[1].obj.kind, "CronJob");
}

#[test]
fn a_crash_looping_cronjob_pod_is_filed_under_the_cronjob() {
    let mut pod = web_pod("a", CRASH);
    pod.metadata.namespace = Some("ops".into());
    pod.metadata.owner_references = Some(vec![y(
        "{apiVersion: batch/v1, kind: Job, name: backup-2, uid: j2, controller: true}",
    )]);
    let w = World {
        pods: vec![pod],
        jobs: vec![job("backup-2", "2025-12-06T02:00:00Z", false)],
        ..Default::default()
    };
    let i = &w.eval()[0];
    assert_eq!(
        (i.subject.kind.as_str(), i.subject.name.as_str()),
        ("CronJob", "backup")
    );
    let kinds: Vec<_> = i.chain.iter().map(|l| l.obj.kind.as_str()).collect();
    assert_eq!(kinds, ["Pod", "Job", "CronJob"]);
}

fn cert(not_after: &str, renewal: &str, ready: &str) -> Value {
    y(&format!(
        r#"
apiVersion: cert-manager.io/v1
kind: Certificate
metadata: {{name: shop-tls, namespace: shop}}
spec:
  secretName: shop-tls
  issuerRef: {{name: letsencrypt, kind: ClusterIssuer}}
status:
  notAfter: "{not_after}"
  renewalTime: "{renewal}"
  conditions:
  - {{type: Ready, status: "{ready}", message: "Issuing certificate as Secret does not exist", lastTransitionTime: "2025-12-06T05:00:00Z"}}
"#
    ))
}

#[test]
fn certificate_expiry_thresholds_and_late_renewal() {
    let fine = World {
        certs: vec![cert("2026-02-01T00:00:00Z", "2026-01-01T00:00:00Z", "True")],
        ..Default::default()
    };
    assert!(fine.eval().is_empty());

    let soon = World {
        certs: vec![cert("2025-12-16T05:46:40Z", "2025-11-16T00:00:00Z", "True")],
        ..Default::default()
    };
    let i = &soon.eval()[0];
    assert_eq!((i.rule, i.severity), ("cert_expiry", Severity::Warning));
    assert_eq!(
        i.cause,
        "The certificate shop-tls expires on 2025-12-16 (in 10 days); the renewal planned on 2025-11-16 did not happen."
    );
    let kinds: Vec<_> = i
        .chain
        .iter()
        .map(|l| (l.obj.kind.as_str(), l.obj.namespace.as_deref()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("Certificate", Some("shop")),
            ("Secret", Some("shop")),
            ("ClusterIssuer", None)
        ]
    );

    let close = World {
        certs: vec![cert("2025-12-07T05:46:40Z", "2025-12-10T00:00:00Z", "True")],
        ..Default::default()
    };
    assert_eq!(close.eval()[0].severity, Severity::Critical, "1 day left");

    let broken = World {
        certs: vec![cert(
            "2025-12-01T00:00:00Z",
            "2025-11-01T00:00:00Z",
            "False",
        )],
        ..Default::default()
    };
    let i = &broken.eval()[0];
    assert_eq!((i.rule, i.severity), ("cert_not_ready", Severity::Critical));
    assert!(
        i.cause
            .starts_with("The certificate shop-tls is not ready: Issuing certificate"),
        "{}",
        i.cause
    );
    assert!(i.cause.contains("expired on 2025-12-01"), "{}", i.cause);
}

#[test]
fn argo_degraded_and_out_of_sync_name_the_resources() {
    let mut app: Value = y(ARGO_APP);
    app["status"]["health"] = serde_json::json!({"status": "Degraded"});
    app["status"]["sync"]["status"] = "OutOfSync".into();
    app["status"]["resources"] = serde_json::json!([
        {"kind": "Deployment", "namespace": "shop", "name": "web", "status": "OutOfSync", "health": {"status": "Degraded"}},
        {"kind": "ConfigMap", "namespace": "shop", "name": "web-cfg", "status": "OutOfSync"},
    ]);
    let w = World {
        apps: vec![app.clone()],
        ..Default::default()
    };
    let inc = w.eval();
    assert_eq!(inc.len(), 2);
    assert_eq!(
        (inc[0].rule, inc[0].severity),
        ("argo_health", Severity::Critical)
    );
    assert_eq!(
        inc[0].cause,
        "The Argo CD application shop is degraded: at fault: Deployment web."
    );
    assert_eq!(
        (inc[1].rule, inc[1].severity),
        ("argo_sync", Severity::Warning)
    );
    assert_eq!(
        inc[1].cause,
        "The state of the cluster differs from git for shop; different from git: Deployment web, ConfigMap web-cfg."
    );

    app["status"]["operationState"] =
        serde_json::json!({"phase": "Failed", "message": "one or more objects failed to apply"});
    let w = World {
        apps: vec![app],
        ..Default::default()
    };
    let sync = w
        .eval()
        .into_iter()
        .find(|i| i.rule == "argo_sync")
        .unwrap();
    assert_eq!(sync.severity, Severity::Critical);
    assert!(sync
        .cause
        .starts_with("The last sync of shop failed: one or more objects failed to apply"));
}

#[test]
fn critical_sorts_before_warning_and_terminating_pods_are_ignored() {
    let mut gone = web_pod("z", CRASH);
    gone.metadata.deletion_timestamp = Some(y("\"2025-12-06T05:40:00Z\""));
    let w = World {
        pods: vec![gone, web_pod("a", CRASH)],
        jobs: vec![job("backup-2", "2025-12-06T02:00:00Z", true)],
        ..Default::default()
    };
    let inc = w.eval();
    assert_eq!(
        inc.iter().map(|i| i.rule).collect::<Vec<_>>(),
        ["crash_loop", "job_failed"]
    );
    assert_eq!(inc[0].count, 1);
}

#[test]
fn a_crash_looping_container_between_back_offs_still_counts() {
    // the kubelet shows it Terminated (or Running) for a moment between two CrashLoopBackOff
    let between = |restarts: i32, finished: &str| {
        let mut p = web_pod(
            "b",
            &format!(
                r#"
    state: {{terminated: {{exitCode: 3, reason: Error, finishedAt: "{finished}"}}}}
"#
            ),
        );
        p.status
            .as_mut()
            .unwrap()
            .container_statuses
            .as_mut()
            .unwrap()[0]
            .restart_count = restarts;
        p
    };
    let w = World {
        pods: vec![web_pod("a", CRASH), between(4, "2025-12-06T05:46:00Z")],
        ..Default::default()
    };
    let inc = w.eval();
    assert_eq!(inc.len(), 1);
    assert_eq!((inc[0].rule, inc[0].count), ("crash_loop", 2));

    let once = World {
        pods: vec![between(1, "2025-12-06T05:46:00Z")],
        ..Default::default()
    };
    assert!(once.eval().is_empty(), "one restart is not a loop");
    let long_ago = World {
        pods: vec![between(9, "2025-12-06T04:00:00Z")],
        ..Default::default()
    };
    assert!(long_ago.eval().is_empty(), "last failure over 10 min ago");
}

#[test]
fn registry_403_and_unnamed_argo_degradation_still_say_something() {
    let w = World {
        pods: vec![web_pod(
            "a",
            r#"
    state: {waiting: {reason: ImagePullBackOff, message: 'failed to authorize: failed to fetch oauth token: unexpected status from GET request to https://ghcr.io/token: 403 Forbidden'}}
"#,
        )],
        ..Default::default()
    };
    assert!(w.eval()[0]
        .cause
        .ends_with("the registry refuses access (imagePullSecrets?)."));

    let mut app: Value = y(ARGO_APP);
    app["status"]["health"] = serde_json::json!({"status": "Degraded"});
    let w = World {
        apps: vec![app],
        ..Default::default()
    };
    assert_eq!(
        w.eval()[0].cause,
        "The Argo CD application shop is degraded: Argo CD does not name the resource at fault; see the incidents of shop."
    );
    assert_eq!(w.eval()[0].namespaces, ["shop"]);
}

#[test]
fn since_comes_from_the_cluster_when_it_says_so() {
    let mut p = web_pod("a", CRASH);
    p.status.as_mut().unwrap().conditions = Some(vec![y(
        r#"{type: Ready, status: "False", lastTransitionTime: "2025-12-06T05:16:40Z"}"#,
    )]);
    let unsure = World {
        pods: vec![p.clone()],
        ..Default::default()
    };
    assert_eq!(unsure.eval()[0].since, None, "12 restarts take longer");
    let c = &mut p
        .status
        .as_mut()
        .unwrap()
        .container_statuses
        .as_mut()
        .unwrap()[0];
    c.restart_count = 5;
    c.last_state = Some(y(
        r#"{terminated: {exitCode: 1, startedAt: "2025-12-06T05:40:00Z", finishedAt: "2025-12-06T05:40:01Z"}}"#,
    ));
    let mut app: Value = y(ARGO_APP);
    app["status"]["health"] =
        serde_json::json!({"status": "Degraded", "lastTransitionTime": "2025-12-06T04:46:40Z"});
    let w = World {
        pods: vec![p],
        apps: vec![app],
        ..Default::default()
    };
    let inc = w.eval();
    let by = |rule| inc.iter().find(|i| i.rule == rule).unwrap().since;
    assert_eq!(by("crash_loop"), Some(NOW - 1800), "pod not Ready since");
    assert_eq!(by("argo_health"), Some(NOW - 3600));
}

#[test]
fn running_but_not_ready_counts_after_ten_minutes_and_only_when_nothing_else_explains_it() {
    let eval = |status: &str, since: &str, started: Option<bool>| {
        let mut p = web_pod("a", status);
        let st = p.status.as_mut().unwrap();
        st.conditions = Some(vec![y(&format!(
            r#"{{type: Ready, status: "False", message: "unready", lastTransitionTime: "{since}"}}"#
        ))]);
        st.container_statuses.as_mut().unwrap()[0].started = started;
        World {
            pods: vec![p],
            ..Default::default()
        }
        .eval()
    };
    let inc = eval(HEALTHY, "2025-12-06T05:16:40Z", Some(true));
    assert_eq!(inc.len(), 1);
    assert_eq!(
        (inc[0].rule, inc[0].severity),
        ("not_ready", Severity::Warning)
    );
    assert_eq!(inc[0].title, "web is running but not ready");
    assert_eq!(inc[0].since, Some(NOW - 1800));
    assert!(inc[0].cause.contains("readinessProbe"), "{}", inc[0].cause);
    let starting = eval(HEALTHY, "2025-12-06T05:16:40Z", Some(false));
    assert!(starting[0].cause.contains("startupProbe"));
    assert!(
        eval(HEALTHY, "2025-12-06T05:40:00Z", Some(true)).is_empty(),
        "still starting"
    );
    let crash = eval(CRASH, "2025-12-06T05:16:40Z", Some(false));
    assert_eq!(
        crash.iter().map(|i| i.rule).collect::<Vec<_>>(),
        ["crash_loop"]
    );
}

#[test]
fn not_ready_counts_from_the_container_s_start_and_a_clean_exit_loop_stays_a_crash_loop() {
    let eval = |status: &str, restarts: i32| {
        let mut p = web_pod("a", status);
        let st = p.status.as_mut().unwrap();
        st.conditions = Some(vec![y(
            r#"{type: Ready, status: "False", lastTransitionTime: "2025-12-06T05:16:40Z"}"#,
        )]);
        st.container_statuses.as_mut().unwrap()[0].restart_count = restarts;
        let w = World {
            pods: vec![p],
            ..Default::default()
        };
        w.eval().iter().map(|i| i.rule).collect::<Vec<_>>()
    };
    let just = r#"    state: {running: {startedAt: "2025-12-06T05:46:30Z"}}"#;
    assert!(
        eval(just, 0).is_empty(),
        "30 min pulling its image, up for 10 s"
    );
    let clean = r#"
    state: {running: {startedAt: "2025-12-06T05:46:30Z"}}
    lastState: {terminated: {exitCode: 0, reason: Completed, finishedAt: "2025-12-06T05:45:00Z"}}"#;
    assert_eq!(eval(clean, 5), ["crash_loop"]);
    let done = r#"    state: {terminated: {exitCode: 0, reason: Completed, finishedAt: "2025-12-06T05:45:00Z"}}"#;
    assert!(
        eval(done, 5).is_empty(),
        "a job's container that ended well"
    );
    let old_oom = r#"
    state: {running: {startedAt: "2025-12-06T05:00:00Z"}}
    lastState: {terminated: {exitCode: 137, reason: OOMKilled, finishedAt: "2025-12-06T04:59:00Z"}}"#;
    assert_eq!(eval(old_oom, 1), ["not_ready", "oom_killed"]); // same severity: by title
}

// ---- what breaks nothing yet: backups, schedules, disks, routes, tools, alerts -----------------

use kommandd::apps;
use kommandd::triage::tools::{alert_sources, alerts, disks, fill, meanings, Found, Speaks};
use std::sync::Arc;

/// The incidents of a cluster made of these objects, one YAML document each, and of what its tools say.
fn upkeep(yaml: &str, found: Found) -> Vec<Incident> {
    let (mut pods, mut jobs, mut w, mut services, mut routes, mut claims) =
        (vec![], vec![], vec![], vec![], vec![], vec![]);
    for doc in yaml.split("\n---\n") {
        let o: Value = y(doc);
        match o["kind"].as_str().unwrap() {
            "Pod" => pods.push(serde_json::from_value::<Pod>(o).unwrap()),
            "Job" => jobs.push(serde_json::from_value::<Job>(o).unwrap()),
            "Service" => services.push(apps::service(&o)),
            "Ingress" => routes.push(apps::ingress(&o)),
            "PersistentVolumeClaim" => claims.push(apps::claim(&o)),
            "CronJob" => w.push(apps::workload("CronJob", &o)),
            "Deployment" => w.push(apps::workload("Deployment", &o)),
            k => panic!("{k}"),
        }
    }
    evaluate(
        &Snapshot {
            pods: pods.iter().collect(),
            jobs: jobs.iter().collect(),
            workloads: w.iter().collect(),
            services: services.iter().collect(),
            routes: routes.iter().collect(),
            claims: claims.iter().collect(),
            found: Arc::new(found),
            ..Default::default()
        },
        NOW,
    )
}

fn cron(name: &str, spec: &str, status: &str) -> String {
    format!(
        r#"kind: CronJob
metadata: {{name: {name}, namespace: shop, creationTimestamp: "2025-11-01T00:00:00Z"}}
spec: {{schedule: "0 2 * * *", {spec} jobTemplate: {{spec: {{template: {{spec: {{containers: [{{name: a, image: "ghcr.io/acme/tools:1"}}]}}}}}}}}}}
status: {{{status}}}"#
    )
}

fn rules(l: &[Incident]) -> Vec<&'static str> {
    l.iter().map(|i| i.rule).collect()
}

#[test]
fn a_suspended_backup_is_told_and_another_suspended_job_is_not() {
    let l = upkeep(&cron("backup-db", "suspend: true,", ""), Found::default());
    assert_eq!(rules(&l), ["backup_off"]);
    assert_eq!(l[0].severity, Severity::Warning);
    assert_eq!(l[0].cause, "The backup backup-db is suspended: it no longer runs. The cluster has no record of any run.");
    assert!(upkeep(&cron("send-mails", "suspend: true,", ""), Found::default()).is_empty());
    assert!(upkeep(
        &cron("backup-cleanup", "suspend: true,", ""),
        Found::default()
    )
    .is_empty());
}

#[test]
fn a_run_that_did_not_start() {
    let good =
        r#"lastScheduleTime: "2025-12-06T02:00:00Z", lastSuccessfulTime: "2025-12-06T02:01:00Z""#;
    assert!(upkeep(&cron("mails", "", good), Found::default()).is_empty());
    let late =
        r#"lastScheduleTime: "2025-12-04T02:00:00Z", lastSuccessfulTime: "2025-12-04T02:01:00Z""#;
    let l = upkeep(&cron("mails", "", late), Found::default());
    assert_eq!(rules(&l), ["cron_missed"]);
    assert!(
        l[0].cause
            .contains("should have run on 2025-12-05 02:00 UTC")
            && l[0].cause.contains("since 2025-12-04 02:00"),
        "{}",
        l[0].cause
    );
    // one run longer than its interval is not stuck; two are
    let going = |day| {
        format!(r#"lastScheduleTime: "2025-12-{day}T02:00:00Z", active: [{{name: mails-1}}]"#)
    };
    assert!(upkeep(
        &cron("mails", "concurrencyPolicy: Forbid,", &going("05")),
        Found::default()
    )
    .is_empty());
    let l = upkeep(
        &cron("mails", "concurrencyPolicy: Forbid,", &going("04")),
        Found::default(),
    );
    assert!(
        l[0].cause.contains("The run mails-1 is still going"),
        "{}",
        l[0].cause
    );
}

#[test]
fn a_backup_that_runs_without_succeeding() {
    let status =
        r#"lastScheduleTime: "2025-12-06T02:00:00Z", lastSuccessfulTime: "2025-12-01T02:01:00Z""#;
    let l = upkeep(&cron("backup-db", "", status), Found::default());
    assert_eq!(rules(&l), ["backup_failed"]);
    assert!(
        l[0].cause
            .ends_with("The last good backup is from 2025-12-01 02:01 UTC."),
        "{}",
        l[0].cause
    );
    assert!(
        upkeep(&cron("mails", "", status), Found::default()).is_empty(),
        "only backups"
    );
    // its failed Job is still there: told once, with the last good one
    let job = r#"kind: Job
metadata:
  name: backup-db-1
  namespace: shop
  creationTimestamp: "2025-12-06T02:00:00Z"
  ownerReferences: [{apiVersion: batch/v1, kind: CronJob, name: backup-db, uid: c, controller: true}]
status: {conditions: [{type: Failed, status: "True", reason: BackoffLimitExceeded}]}"#;
    let l = upkeep(
        &format!("{}\n---\n{job}", cron("backup-db", "", status)),
        Found::default(),
    );
    assert_eq!(rules(&l), ["job_failed"]);
    assert!(
        l[0].cause
            .ends_with("The last good backup is from 2025-12-01 02:01 UTC."),
        "{}",
        l[0].cause
    );
}

fn found(key: &str, objects: &[&str]) -> Found {
    Found {
        objects: [(key.to_string(), objects.iter().map(|o| y(o)).collect())].into(),
        ..Default::default()
    }
}
const NOTHING: &str =
    "kind: PersistentVolumeClaim\nmetadata: {name: ok, namespace: shop}\nstatus: {phase: Bound}";

#[test]
fn backup_tools() {
    let velero = |name: &str, day: &str, phase: &str| {
        format!(
            r#"{{apiVersion: velero.io/v1, metadata: {{name: {name}, namespace: velero, creationTimestamp: "2025-12-{day}T01:00:00Z", labels: {{velero.io/schedule-name: nightly}}}}, status: {{phase: {phase}, errors: 2}}}}"#
        )
    };
    let (a, b) = (
        velero("n-1", "04", "Completed"),
        velero("n-2", "05", "PartiallyFailed"),
    );
    let l = upkeep(NOTHING, found("velero.io/Backup", &[&a, &b]));
    assert_eq!(rules(&l), ["backup_failed"]);
    assert_eq!(l[0].cause, "The last backup failed: only partly saved, 2 errors. The last good backup is from 2025-12-04 01:00 UTC.");
    assert_eq!(l[0].subject.res.as_deref(), Some("velero.io/v1/backups"));
    // a good one since, or one still going, says nothing new
    let c = velero("n-3", "06", "Completed");
    assert!(upkeep(NOTHING, found("velero.io/Backup", &[&a, &b, &c])).is_empty());

    let l = upkeep(NOTHING, found("velero.io/BackupStorageLocation", &["{apiVersion: velero.io/v1, metadata: {name: default, namespace: velero}, status: {phase: Unavailable, message: no such bucket}}"]));
    assert_eq!(
        (l[0].rule, l[0].severity),
        ("backup_failed", Severity::Critical)
    );

    let schedule = |more: &str| {
        format!(
            r#"{{apiVersion: velero.io/v1, metadata: {{name: nightly, namespace: velero, creationTimestamp: "2025-11-01T00:00:00Z"}}, spec: {{schedule: "0 1 * * *"{more}}}, status: {{lastBackup: "2025-12-06T01:00:00Z"}}}}"#
        )
    };
    assert!(upkeep(NOTHING, found("velero.io/Schedule", &[&schedule("")])).is_empty());
    assert_eq!(
        rules(&upkeep(
            NOTHING,
            found("velero.io/Schedule", &[&schedule(", paused: true")])
        )),
        ["backup_off"]
    );

    let l = upkeep(
        NOTHING,
        found(
            "postgresql.cnpg.io/Cluster",
            &[
                r#"{apiVersion: postgresql.cnpg.io/v1, metadata: {name: db, namespace: shop}, status: {conditions: [{type: ContinuousArchiving, status: "False", message: "exit status 1", lastTransitionTime: "2025-12-05T01:00:00Z"}]}}"#,
            ],
        ),
    );
    assert_eq!(rules(&l), ["backup_failed"]);
    let k8up = r#"{apiVersion: k8up.io/v1, metadata: {name: b, namespace: shop, creationTimestamp: "2025-12-05T01:00:00Z"}, status: {conditions: [{type: Completed, status: "True", reason: Failed, message: "job failed"}]}}"#;
    assert_eq!(
        rules(&upkeep(NOTHING, found("k8up.io/Backup", &[k8up]))),
        ["backup_failed"]
    );
    let snap = r#"{apiVersion: snapshot.storage.k8s.io/v1, metadata: {name: s, namespace: shop, creationTimestamp: "2025-12-05T01:00:00Z"}, spec: {source: {persistentVolumeClaimName: data}}, status: {readyToUse: false, error: {message: "quota"}}}"#;
    assert_eq!(
        rules(&upkeep(
            NOTHING,
            found("snapshot.storage.k8s.io/VolumeSnapshot", &[snap])
        )),
        ["backup_failed"]
    );
}

#[test]
fn storage() {
    let l = upkeep("kind: PersistentVolumeClaim\nmetadata: {name: data, namespace: shop}\nstatus: {phase: Lost}", Found::default());
    assert_eq!(
        (l[0].rule, l[0].severity),
        ("volume_lost", Severity::Critical)
    );
    let v = |r: &str| {
        format!("{{apiVersion: longhorn.io/v1beta2, metadata: {{name: pvc-1, namespace: longhorn-system}}, status: {{robustness: {r}, kubernetesStatus: {{pvcName: data, namespace: shop}}}}}}")
    };
    let l = upkeep(NOTHING, found("longhorn.io/Volume", &[&v("degraded")]));
    assert_eq!(
        (
            l[0].rule,
            l[0].subject.name.as_str(),
            l[0].chain[1].obj.name.as_str()
        ),
        ("volume_degraded", "data", "pvc-1")
    );
    assert!(
        upkeep(NOTHING, found("longhorn.io/Volume", &[&v("unknown")])).is_empty(),
        "detached"
    );
}

#[test]
fn full_disks() {
    let body: Value = y(r#"
node: {fs: {capacityBytes: 100000000000, availableBytes: 12000000000, inodes: 100, inodesFree: 90}}
pods:
- volume:
  - {name: a, pvcRef: {namespace: shop, name: on-the-node}, capacityBytes: 100000000000, availableBytes: 12000000000}
  - {name: b, pvcRef: {namespace: shop, name: own}, capacityBytes: 5000000000, availableBytes: 100000000}
  - {name: c, pvcRef: {namespace: shop, name: files}, capacityBytes: 6000000000, availableBytes: 5000000000, inodes: 100, inodesFree: 10}
  - {name: d, pvcRef: {namespace: shop, name: fine}, capacityBytes: 6000000000, availableBytes: 5000000000}
  - {name: e, capacityBytes: 1000, availableBytes: 0}
"#);
    let l = upkeep(
        NOTHING,
        Found {
            disks: disks("node-1", &body),
            ..Default::default()
        },
    );
    let got: Vec<_> = l
        .iter()
        .map(|i| (i.rule, i.subject.name.as_str(), i.severity))
        .collect();
    assert_eq!(
        got,
        [
            ("volume_full", "own", Severity::Critical),
            ("volume_full", "files", Severity::Warning),
            ("disk_full", "node-1", Severity::Warning),
        ]
    );
    assert!(
        l[2].cause.contains("88 % of its space is used")
            && l[2].cause.contains("on the same disk: on-the-node"),
        "{}",
        l[2].cause
    );
    assert!(l[1].cause.contains("inodes"));
}

#[test]
fn routes_that_lead_nowhere() {
    let route = |svc: &str| {
        format!(
            r#"kind: Ingress
metadata: {{name: web, namespace: shop, creationTimestamp: "2025-11-01T00:00:00Z"}}
spec: {{rules: [{{host: shop.acme.dev, http: {{paths: [{{path: /, backend: {{service: {{name: {svc}}}}}}}]}}}}]}}"#
        )
    };
    let service = r#"kind: Service
metadata: {name: web, namespace: shop, creationTimestamp: "2025-11-01T00:00:00Z"}
spec: {selector: {app: web}, ports: [{port: 80}]}"#;
    let other = "kind: Pod\nmetadata: {name: other, namespace: shop, labels: {app: other}}";
    let l = upkeep(
        &[&route("gone"), service, other].join("\n---\n"),
        Found::default(),
    );
    assert_eq!(
        (l[0].rule, l[0].severity, l[0].title.as_str()),
        (
            "route_dead",
            Severity::Critical,
            "shop.acme.dev leads nowhere"
        )
    );
    let l = upkeep(
        &[&route("web"), service, other].join("\n---\n"),
        Found::default(),
    );
    assert_eq!(
        (l[0].rule, l[0].severity),
        ("route_dead", Severity::Warning)
    );
    // an app set to zero is someone's choice
    let zero = "kind: Deployment\nmetadata: {name: web, namespace: shop}\nspec: {replicas: 0, template: {metadata: {labels: {app: web}}}}";
    assert!(upkeep(
        &[&route("web"), service, other, zero].join("\n---\n"),
        Found::default()
    )
    .is_empty());
}

#[test]
fn a_stopped_tool() {
    let d = |name: &str, n: u8| {
        format!("kind: Deployment\nmetadata: {{name: {name}, namespace: tools}}\nspec: {{replicas: {n}}}")
    };
    let l = upkeep(&d("prod-trivy-operator", 0), Found::default());
    assert_eq!(
        (l[0].rule, l[0].title.as_str()),
        ("tool_stopped", "Trivy Operator is stopped")
    );
    for (name, n) in [
        ("trivy-operator", 1),
        ("web", 0),
        ("argocd-dex-server", 0),
        ("mycert-manager", 0),
    ] {
        assert!(
            !rules(&upkeep(&d(name, n), Found::default())).contains(&"tool_stopped"),
            "{name}"
        );
    }
}

#[test]
fn alerts_are_told_once_and_only_problems() {
    let body: Value = y(r#"
- {labels: {alertname: Watchdog, severity: none}, annotations: {}, startsAt: "2025-12-01T00:00:00Z"}
- {labels: {alertname: TargetDown, severity: warning, namespace: shop, job: api}, annotations: {summary: "10% of the targets are down."}, startsAt: "2025-12-05T00:00:00.123Z"}
- {labels: {alertname: TargetDown, severity: critical, namespace: shop, job: web}, annotations: {}, startsAt: "2025-12-04T00:00:00Z"}
- {labels: {alertname: KubePersistentVolumeFillingUp, severity: warning, namespace: shop, persistentvolumeclaim: data}, annotations: {}, startsAt: "2025-12-04T00:00:00Z"}
- {labels: {alertname: Fyi, severity: info}, annotations: {}, startsAt: "2025-12-04T00:00:00Z"}
"#);
    let lost = "kind: PersistentVolumeClaim\nmetadata: {name: data, namespace: shop}\nstatus: {phase: Lost}";
    let l = upkeep(
        lost,
        Found {
            alerts: alerts(Speaks::Alertmanager, &body).unwrap(),
            ..Default::default()
        },
    );
    assert_eq!(
        rules(&l),
        ["alert", "volume_lost"],
        "the claim's alert is told by its own rule"
    );
    assert_eq!(l[0].severity, Severity::Critical);
    assert_eq!(l[0].cause, "10% of the targets are down. It fires 2 times.");
    let metrics: Value = y("{data: {result: [{metric: {alertname: KubeCPUOvercommit, severity: warning}, value: [1, \"1\"]}]}}");
    let l = upkeep(
        NOTHING,
        Found {
            alerts: alerts(Speaks::Metrics, &metrics).unwrap(),
            ..Default::default()
        },
    );
    assert_eq!((l[0].rule, l[0].since), ("alert", None));
    assert_eq!(alerts(Speaks::Metrics, &y("{status: error}")), None);
}

#[test]
fn an_alert_without_words_takes_its_rule_s() {
    let rule: Value = y(
        r#"{spec: {groups: [{rules: [{record: x}, {alert: Down, annotations: {summary: "{{ $labels.job }} is down, {{ $value | humanize }} of it"}}]}]}}"#,
    );
    let text = meanings(&[rule]).remove("Down").unwrap();
    assert_eq!(
        fill(&text, &[("job".to_string(), "api".to_string())].into()),
        "api is down, … of it"
    );
}

#[test]
fn where_alerts_are_asked_for() {
    let s = |name: &str, port: u16| {
        apps::service(&y(&format!(
            "metadata: {{name: {name}, namespace: mon}}\nspec: {{ports: [{{port: {port}}}]}}"
        )))
    };
    let l = [
        s("vmsingle-vm", 8428),
        s("web", 9093),
        s("alertmanager-operated", 9093),
        s("prometheus-node-exporter", 9100),
    ];
    let got = alert_sources(&l.iter().collect::<Vec<_>>());
    assert_eq!(
        got,
        [
            (
                Speaks::Alertmanager,
                "/api/v1/namespaces/mon/services/alertmanager-operated:9093/proxy".to_string()
            ),
            (
                Speaks::Metrics,
                "/api/v1/namespaces/mon/services/vmsingle-vm:8428/proxy".to_string()
            ),
        ]
    );
}

// ---- nodes that broke and mended themselves ---------------------------------------------------

mod steady_nodes {
    use super::*;
    use kommandd::triage::steady::{tie, Moment, Started, What};
    use kommandd::triage::tools::{started, Alert};

    const H: i64 = 3600;

    /// Ready for a month, unless told otherwise.
    fn node(name: &str, role: &str, version: &str, ready_since: i64) -> Node {
        let at = |t: i64| k8s_openapi::jiff::Timestamp::from_second(t).unwrap();
        y(&format!(
            "metadata: {{name: {name}, creationTimestamp: \"{}\", labels: {{{role}}}}}\nstatus:\n  \
             nodeInfo: {{kubeletVersion: {version}, architecture: '', bootID: '', containerRuntimeVersion: '', kernelVersion: '', \
             kubeProxyVersion: '', machineID: '', operatingSystem: '', osImage: '', systemUUID: ''}}\n  \
             conditions: [{{type: Ready, status: \"True\", lastTransitionTime: \"{}\"}}]",
            at(NOW - 60 * 24 * H),
            at(ready_since),
        ))
    }
    const SERVER: &str = "node-role.kubernetes.io/control-plane: \"true\"";
    const K3S: &str = "v1.36.5+k3s1";
    const LONG: i64 = NOW - 30 * 24 * H;

    fn started_at(node: &str, boot: i64, agent: i64) -> Started {
        Started {
            node: node.into(),
            boot: Some(boot),
            agent: Some(agent),
        }
    }
    fn moment(node: &str, what: What, at: i64, until: Option<i64>) -> Moment {
        Moment {
            node: node.into(),
            what,
            at,
            until,
        }
    }
    fn eval(
        nodes: &[Node],
        pods: &[Pod],
        started: Vec<Started>,
        past: Vec<Moment>,
    ) -> Vec<Incident> {
        let found = Found {
            started,
            ..Default::default()
        };
        evaluate(
            &Snapshot {
                nodes: nodes.iter().collect(),
                pods: pods.iter().collect(),
                found: found.into(),
                past,
                ..Default::default()
            },
            NOW,
        )
    }
    fn rules(l: &[Incident]) -> Vec<&str> {
        l.iter().map(|i| i.rule).collect()
    }

    #[test]
    fn a_kubelet_tells_when_it_and_its_machine_started() {
        let body = y(r#"
node:
  startTime: "2025-10-01T00:00:00Z"
  systemContainers: [{name: pods, startTime: "2025-10-01T00:00:20Z"}, {name: kubelet, startTime: "2025-12-01T00:00:00Z"}]
"#);
        let s = started("server-1", &body);
        assert_eq!(s.boot, Some(1_759_276_800));
        assert_eq!(s.agent, Some(1_764_547_200));
        let none = started("server-1", &Value::Null);
        assert_eq!((none.boot, none.agent), (None, None));
    }

    #[test]
    fn k3s_that_restarts_is_not_a_reboot_and_stays_shown_for_a_day() {
        let nodes = [node("server-1", SERVER, K3S, LONG)];
        let at = NOW - 6 * H;
        let l = eval(&nodes, &[], vec![started_at("server-1", LONG, at)], vec![]);
        assert_eq!(rules(&l), ["node_agent_restarted"]);
        assert_eq!(l[0].title, "k3s restarted on server-1");
        assert_eq!((l[0].since, l[0].severity), (Some(at), Severity::Warning));
        assert!(l[0].cause.contains("did not reboot"), "{}", l[0].cause);
        assert!(
            l[0].cause.contains("Its API server stopped with it"),
            "{}",
            l[0].cause
        );

        let l = eval(
            &nodes,
            &[],
            vec![started_at("server-1", LONG, NOW - 25 * H)],
            vec![],
        );
        assert!(l.is_empty(), "{:?}", rules(&l));
        // an agent's API is elsewhere
        let l = eval(
            &[node("agent-1", "", K3S, LONG)],
            &[],
            vec![started_at("agent-1", LONG, at)],
            vec![],
        );
        assert!(!l[0].cause.contains("API"), "{}", l[0].cause);
    }

    #[test]
    fn restarts_are_counted_with_the_history_each_once() {
        let nodes = [node("server-1", SERVER, K3S, LONG)];
        let past = |hours: &[i64]| -> Vec<Moment> {
            let of = |h: &i64| moment("server-1", What::Agent, NOW - h * H, None);
            hours.iter().map(of).collect()
        };
        // the last one is in both
        let live = || vec![started_at("server-1", LONG, NOW - 2 * H + 5)];
        let l = eval(&nodes, &[], live(), past(&[50, 2]));
        assert!(l[0].cause.contains("saw this 2 times"), "{}", l[0].cause);
        assert_eq!(l[0].severity, Severity::Warning);
        let l = eval(&nodes, &[], live(), past(&[20, 10, 2]));
        assert!(l[0].cause.contains("saw this 3 times"), "{}", l[0].cause);
        assert_eq!(l[0].severity, Severity::Critical);
        // older than a week: not counted
        let l = eval(&nodes, &[], live(), past(&[24 * 8, 2]));
        assert!(!l[0].cause.contains("saw this"), "{}", l[0].cause);
    }

    #[test]
    fn a_reboot_explains_the_kubelet_and_the_absence_that_came_with_it() {
        let boot = NOW - 3 * H;
        let nodes = [node("agent-1", "", K3S, boot + 90)];
        let past = vec![
            moment("agent-1", What::Lost, boot - 40, Some(boot + 90)),
            moment("agent-1", What::BootTold, boot + 80, None),
        ];
        let l = eval(
            &nodes,
            &[],
            vec![started_at("agent-1", boot, boot + 60)],
            past,
        );
        assert_eq!(rules(&l), ["node_rebooted"]);
        assert!(
            !l[0].cause.contains("saw this"),
            "one reboot: {}",
            l[0].cause
        );
    }

    #[test]
    fn a_machine_that_reboots_again_and_again_is_counted_each_time() {
        const M: i64 = 60;
        let nodes = [node("agent-1", "", K3S, NOW - 9 * M)];
        let start = |ago: i64| started_at("agent-1", NOW - ago * M, NOW - ago * M + 40);
        let boot = |ago: i64| moment("agent-1", What::Boot, NOW - ago * M, None);
        let told = |ago: i64| moment("agent-1", What::BootTold, NOW - ago * M + 45, None);
        // each start and its event: six, not twelve
        let past = [60, 50, 40, 30, 20, 10].iter();
        let l = eval(
            &nodes,
            &[],
            vec![start(10)],
            past.flat_map(|m| [boot(*m), told(*m)]).collect(),
        );
        assert_eq!(rules(&l), ["node_rebooted"]);
        assert!(l[0].cause.contains("saw this 6 times"), "{}", l[0].cause);
        assert_eq!(
            (l[0].since, l[0].severity),
            (Some(NOW - 10 * M), Severity::Critical)
        );
        // the first one happened between two readings: only its event tells
        let l = eval(
            &nodes,
            &[],
            vec![start(10)],
            vec![told(30), boot(10), told(10)],
        );
        assert_eq!(rules(&l), ["node_rebooted"]);
        assert!(l[0].cause.contains("saw this 2 times"), "{}", l[0].cause);
    }

    #[test]
    fn a_start_hides_neither_the_outage_it_ended_nor_the_next_ones() {
        let at = NOW - 3 * H;
        let nodes = [node("agent-1", "", K3S, at + 60)];
        let lost = |from, to| moment("agent-1", What::Lost, from, Some(to));
        let live = || vec![started_at("agent-1", LONG, at)];
        let l = eval(&nodes, &[], live(), vec![lost(at - 2 * H, at + 60)]);
        assert_eq!(rules(&l), ["node_dropped_out", "node_agent_restarted"]);
        assert!(l[0].cause.contains("for 121 minutes"), "{}", l[0].cause);
        // out for a moment, as it starts: the same thing
        let l = eval(&nodes, &[], live(), vec![lost(at - 20, at + 60)]);
        assert_eq!(rules(&l), ["node_agent_restarted"]);
        // and out again later
        let again = [3, 7, 12].map(|m| lost(at + m * 60 + 1, at + m * 60 + 50));
        let l = eval(&nodes, &[], live(), again.into());
        let out = l.iter().find(|i| i.rule == "node_dropped_out").unwrap();
        assert!(out.cause.contains("saw this 3 times"), "{}", out.cause);
        assert_eq!(out.severity, Severity::Critical);
    }

    #[test]
    fn nodes_that_dropped_out_as_the_server_restarted_go_with_it() {
        let at = NOW - 3 * H;
        let nodes = [
            node("server-1", SERVER, K3S, LONG),
            node("agent-1", "", K3S, at + 80),
            node("agent-2", "", K3S, at + 80),
        ];
        let past = ["agent-1", "agent-2"].map(|n| moment(n, What::Lost, at, Some(at + 80)));
        let l = eval(
            &nodes,
            &[],
            vec![started_at("server-1", LONG, at)],
            past.into(),
        );
        let id = &l
            .iter()
            .find(|i| i.rule == "node_agent_restarted")
            .unwrap()
            .id;
        assert_eq!(
            l.iter().filter(|i| i.due_to.as_ref() == Some(id)).count(),
            2
        );
    }

    #[test]
    fn a_node_that_dropped_out_is_told_with_or_without_a_history() {
        let (from, to) = (NOW - 17 * H, NOW - 17 * H + 144);
        let nodes = [
            node("agent-1", "", K3S, to),
            node("server-1", SERVER, K3S, LONG),
        ];
        let l = eval(&nodes, &[], vec![], vec![]);
        assert_eq!(rules(&l), ["node_dropped_out"]);
        assert!(
            l[0].cause.contains("since when isn't known"),
            "{}",
            l[0].cause
        );

        let past = || vec![moment("agent-1", What::Lost, from, Some(to))];
        let l = eval(&nodes, &[], vec![], past());
        assert!(l[0].cause.contains("for 2 minutes"), "{}", l[0].cause);
        assert_eq!(l[0].since, Some(from));
        // a history that slept saw it back hours later: one absence, as long as the cluster says
        let slept = vec![moment("agent-1", What::Lost, from, Some(to + 9 * H))];
        let l = eval(&nodes, &[], vec![], slept);
        assert!(l[0].cause.contains("for 2 minutes"), "{}", l[0].cause);
        assert!(!l[0].cause.contains("saw this"), "{}", l[0].cause);
        // the server restarted meanwhile: said, not claimed as the cause
        let l = eval(
            &nodes,
            &[],
            vec![started_at("server-1", LONG, to - 10)],
            past(),
        );
        let i = l.iter().find(|i| i.rule == "node_dropped_out").unwrap();
        assert!(i.cause.contains("at about the same time"), "{}", i.cause);
    }

    #[test]
    fn what_is_expected_stays_quiet() {
        let at = NOW - 2 * H;
        // a node that joined, an upgrade, a cluster on a laptop
        let mut new = node("new", "", K3S, at);
        new.metadata.creation_timestamp = Some(y("\"2025-12-06T03:40:00Z\""));
        assert!(eval(&[new], &[], vec![started_at("new", at - 600, at)], vec![]).is_empty());
        let up = vec![moment("server-1", What::Upgrade, at + 30, None)];
        let server = [node("server-1", SERVER, K3S, at + 40)];
        let l = eval(&server, &[], vec![started_at("server-1", LONG, at)], up);
        assert!(l.is_empty(), "{:?}", rules(&l));
        // seen hours later, by a Kommand that slept meanwhile
        let late = vec![moment("server-1", What::Upgrade, NOW - 60, None)];
        let l = eval(&server, &[], vec![started_at("server-1", LONG, at)], late);
        assert!(l.is_empty(), "{:?}", rules(&l));
        for desk in ["orbstack", "kind-control-plane", "dev-control-plane"] {
            let mut n = [node(desk, SERVER, K3S, at)];
            if desk.starts_with("dev") {
                n[0].spec = Some(y("providerID: kind://docker/dev/dev-control-plane"));
            }
            assert!(eval(&n, &[], vec![started_at(desk, at, at)], vec![]).is_empty());
        }
        // still out: the rule of now says it
        let mut out = node("agent-1", "", K3S, at);
        out.status.as_mut().unwrap().conditions.as_mut().unwrap()[0].status = "Unknown".into();
        let l = eval(
            &[out],
            &[],
            vec![],
            vec![moment("agent-1", What::Lost, at, None)],
        );
        assert_eq!(rules(&l), ["node_not_ready"]);
    }

    #[test]
    fn an_alert_on_a_node_shows_though_it_restarted_earlier() {
        let found = Found {
            started: vec![started_at("server-1", LONG, NOW - 6 * H)],
            alerts: vec![Alert {
                labels: [
                    ("alertname", "KubeletTooManyPods"),
                    ("severity", "critical"),
                    ("node", "server-1"),
                ]
                .map(|(k, v)| (k.into(), v.into()))
                .into(),
                text: None,
                since: Some(NOW - 60),
            }],
            ..Default::default()
        };
        let nodes = [node("server-1", SERVER, K3S, LONG)];
        let l = evaluate(
            &Snapshot {
                nodes: nodes.iter().collect(),
                found: found.into(),
                ..Default::default()
            },
            NOW,
        );
        assert_eq!(rules(&l), ["alert", "node_agent_restarted"]);
    }

    #[test]
    fn crashes_that_began_with_it_are_tied_to_it() {
        let at = NOW - 2 * H;
        let on = |suffix: &str, node: &str, since: &str| {
            let mut p = web_pod(suffix, CRASH);
            p.spec.as_mut().unwrap().node_name = Some(node.into());
            p.metadata.labels = None;
            p.metadata.owner_references = None;
            p.status.as_mut().unwrap().conditions = Some(y(&format!(
                "[{{type: Ready, status: \"False\", lastTransitionTime: \"{since}\"}}]"
            )));
            let c = &mut p
                .status
                .as_mut()
                .unwrap()
                .container_statuses
                .as_mut()
                .unwrap()[0];
            let end = c.last_state.as_mut().unwrap().terminated.as_mut().unwrap();
            end.finished_at = Some(y(&format!("\"{since}\"")));
            // its last run began after the pod stopped being Ready: that is when the loop began
            end.started_at = end.finished_at.clone();
            p
        };
        // NOW - 2 h = 03:46:40
        let pods = [
            on("same", "agent-1", "2025-12-06T03:47:30Z"),
            on("other", "server-1", "2025-12-06T03:47:30Z"),
            on("before", "agent-1", "2025-12-06T01:00:00Z"),
        ];
        let nodes = [node("agent-1", "", K3S, LONG)];
        let mut l = eval(&nodes, &pods, vec![started_at("agent-1", LONG, at)], vec![]);
        tie(&mut l, &pods.iter().collect::<Vec<_>>());
        let i = l.iter().find(|i| i.rule == "node_agent_restarted").unwrap();
        let tied: Vec<_> = l
            .iter()
            .filter(|x| x.due_to.as_ref() == Some(&i.id))
            .map(|x| x.subject.name.as_str())
            .collect();
        assert_eq!(tied, ["web-5d9f8b7c4-same"]);
        assert!(
            i.cause
                .contains("1 pod restarted around then: shop/web-5d9f8b7c4-same"),
            "{}",
            i.cause
        );
        assert_eq!(i.chain.len(), 2);

        // a server alone: other nodes feel it at once, not minutes later; and each restart has its own
        let nodes = [node("server-1", SERVER, K3S, LONG)];
        let pods = [
            on("soon", "agent-1", "2025-12-06T03:47:30Z"),
            on("later", "agent-1", "2025-12-06T03:52:00Z"),
            on("earlier", "agent-1", "2025-12-06T00:47:00Z"),
        ];
        let past = vec![moment("server-1", What::Agent, at - 3 * H, None)];
        let mut l = eval(&nodes, &pods, vec![started_at("server-1", LONG, at)], past);
        tie(&mut l, &pods.iter().collect::<Vec<_>>());
        let mut tied: Vec<_> = l
            .iter()
            .filter(|x| x.due_to.is_some())
            .map(|x| x.subject.name.as_str())
            .collect();
        tied.sort_unstable();
        assert_eq!(tied, ["web-5d9f8b7c4-earlier", "web-5d9f8b7c4-soon"]);
    }
}

// ---- what works, but badly ----------------------------------------------------------------------

mod overloaded {
    use super::*;
    use k8s_openapi::api::core::v1::Event;
    use kommandd::triage::overload::{late_probe, CpuWait, LateProbe};
    use kommandd::triage::tools::cpu_wait;

    fn eval(pods: &[Pod], found: Found, late: Vec<LateProbe>) -> Vec<Incident> {
        evaluate(
            &Snapshot {
                pods: pods.iter().collect(),
                found: found.into(),
                late,
                ..Default::default()
            },
            NOW,
        )
    }
    fn waits(share: f64) -> Found {
        Found {
            cpu: vec![CpuWait {
                node: "n1".into(),
                share,
            }],
            ..Default::default()
        }
    }
    /// `n` pods on n1, whose probes had no answer `ago` seconds ago.
    fn slow(n: usize, ago: i64) -> (Vec<Pod>, Vec<LateProbe>) {
        let pod = |i| {
            y(&format!(
                "metadata: {{name: p{i}, namespace: shop}}\nspec: {{nodeName: n1, containers: []}}"
            ))
        };
        let late = |i| LateProbe {
            namespace: "shop".into(),
            pod: format!("p{i}"),
            at: NOW - ago,
        };
        ((0..n).map(pod).collect(), (0..n).map(late).collect())
    }

    #[test]
    fn a_node_that_waits_for_its_cpu() {
        let body = y("node: {cpu: {psi: {some: {avg300: 70.82}, full: {avg300: 0}}}}");
        assert_eq!(cpu_wait("n1", &body), waits(70.82).cpu.pop());
        assert_eq!(
            cpu_wait("n1", &y("node: {cpu: {}}")),
            None,
            "an older kubelet"
        );
        let l = eval(&[], waits(70.82), vec![]);
        assert_eq!(
            (l[0].rule, l[0].title.as_str()),
            ("node_cpu", "n1 is short of CPU")
        );
        assert!(l[0].cause.contains("71 %"), "{}", l[0].cause);
        assert!(eval(&[], waits(39.0), vec![]).is_empty());
    }

    #[test]
    fn many_late_probes_are_the_nodes_problem_and_go_with_its_cpu() {
        let event = |reason: &str, message: &str| -> Option<LateProbe> {
            late_probe(&y::<Event>(&format!(
                "metadata: {{}}\nreason: {reason}\nmessage: '{message}'\nlastTimestamp: \"2025-12-06T05:40:00Z\"\ninvolvedObject: {{kind: Pod, namespace: shop, name: p1}}"
            )))
        };
        let get = "Readiness probe failed: Get \"http://10.0.0.1/\": ";
        assert_eq!(
            event("Unhealthy", &format!("{get}context deadline exceeded"))
                .unwrap()
                .at,
            NOW - 400
        );
        assert!(event("Unhealthy", "Liveness probe failed: command timed out: x").is_some());
        assert_eq!(
            event("Unhealthy", &format!("{get}connection refused")),
            None
        );
        assert_eq!(event("BackOff", "timed out"), None);

        let (pods, late) = slow(5, 60);
        let l = eval(&pods, Found::default(), late.clone());
        assert_eq!((l[0].rule, l[0].due_to.as_ref()), ("probes_late", None));
        assert!(l[0].cause.contains("5 pods on n1"), "{}", l[0].cause);
        let l = eval(&pods, waits(70.0), late);
        let id = |rule| l.iter().find(|i| i.rule == rule).unwrap();
        assert_eq!(id("probes_late").due_to.as_ref(), Some(&id("node_cpu").id));

        for (n, ago) in [(4, 60), (5, 1900)] {
            let (pods, late) = slow(n, ago);
            assert!(
                eval(&pods, Found::default(), late).is_empty(),
                "{n} pods, {ago} s ago"
            );
        }
        assert!(
            eval(&[], Found::default(), slow(5, 60).1).is_empty(),
            "pods that went"
        );
    }

    /// Runs now, restarted `n` times in `days`, last `hours` ago with `code`.
    fn restarted(suffix: &str, n: i32, days: i64, hours: i64, code: i32) -> Pod {
        let at = |t: i64| k8s_openapi::jiff::Timestamp::from_second(t).unwrap();
        let mut p = web_pod(suffix, &format!("    state: {{running: {{startedAt: \"{0}\"}}}}\n    lastState: {{terminated: {{exitCode: {code}, finishedAt: \"{0}\"}}}}", at(NOW - hours * 3600)));
        p.metadata.creation_timestamp = Some(y(&format!("\"{}\"", at(NOW - days * 86400))));
        let c = &mut p
            .status
            .as_mut()
            .unwrap()
            .container_statuses
            .as_mut()
            .unwrap()[0];
        (c.restart_count, c.ready) = (n, true);
        p
    }

    #[test]
    fn restarts_that_never_make_a_crash_loop() {
        let one = |n, days, hours, code| {
            let l = eval(
                &[restarted("a", n, days, hours, code)],
                Found::default(),
                vec![],
            );
            l.into_iter().map(|i| (i.rule, i.cause)).collect::<Vec<_>>()
        };
        let l = one(300, 48, 17, 0);
        assert_eq!(l[0].0, "restarts_often");
        assert!(
            l[0].1.contains("restarted 300 times in 48 days"),
            "{}",
            l[0].1
        );
        assert!(one(10, 5, 5, 0).is_empty(), "twice a day");
        assert!(one(9, 1, 5, 1).is_empty(), "too few");
        assert!(one(300, 48, 25, 0).is_empty(), "quiet for a day");
        assert_eq!(one(12, 0, 5, 1).len(), 1, "young pod");

        // once for the workload, by the worst
        let pods = [restarted("a", 20, 2, 5, 1), restarted("b", 40, 2, 5, 137)];
        let l = eval(&pods, Found::default(), vec![]);
        assert_eq!((l.len(), l[0].count), (1, 2));
        assert_eq!(l[0].subject.name, "web");
        assert!(l[0].cause.contains("40 times"), "{}", l[0].cause);
        // while it crashes, that rule says it
        let mut crash = restarted("a", 40, 2, 0, 1);
        crash
            .status
            .as_mut()
            .unwrap()
            .container_statuses
            .as_mut()
            .unwrap()[0]
            .ready = false;
        let l = eval(&[crash], Found::default(), vec![]);
        assert_eq!(l.iter().map(|i| i.rule).collect::<Vec<_>>(), ["crash_loop"]);
    }

    #[test]
    fn an_autoscaler_that_cannot_scale_but_not_one_put_to_sleep() {
        let hpa = |reason: &str, at: &str| {
            let o = format!("{{apiVersion: autoscaling/v2, metadata: {{name: web, namespace: shop}}, spec: {{scaleTargetRef: {{kind: Deployment, name: web}}}}, status: {{conditions: [{{type: AbleToScale, status: 'True'}}, {{type: ScalingActive, status: 'False', reason: {reason}, message: no metrics., lastTransitionTime: '{at}'}}]}}}}");
            eval(
                &[],
                found("autoscaling/HorizontalPodAutoscaler", &[&o]),
                vec![],
            )
        };
        let l = hpa("FailedGetResourceMetric", "2025-12-06T05:00:00Z");
        assert_eq!(
            (l[0].rule, l[0].severity),
            ("autoscaler_stuck", Severity::Warning)
        );
        assert!(
            l[0].cause.ends_with("whatever the load: no metrics."),
            "{}",
            l[0].cause
        );
        assert!(hpa("ScalingDisabled", "2025-12-06T05:00:00Z").is_empty());
        assert!(
            hpa("FailedGetResourceMetric", "2025-12-06T05:42:00Z").is_empty(),
            "4 minutes"
        );
    }
}
