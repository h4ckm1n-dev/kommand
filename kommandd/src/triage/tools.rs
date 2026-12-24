//! What the cluster's own tools say, when it has them: backup tools, Longhorn, the disks as the
//! kubelets see them, and the active alerts. Found by itself, read by turns while a view is open:
//! none of it needs to be known to the second, and a watch on each would weigh on the cluster.

use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Weak};
use std::time::Duration;

use futures::StreamExt;
use regex::Regex;
use serde_json::Value;
use tokio::time::Instant;

use super::overload::CpuWait;
use super::rules::{time_at, Severity};
use super::steady::Started;
use super::{Inner, SourceState, SourceStatus, IDLE, REFUSED};
use crate::apps::Service;
use crate::discovery::{self, ResourceInfo};
use crate::kube::{classify, Failure};

const EVERY: Duration = Duration::from_secs(60);
/// Disks fill slowly, and each node is asked; what is installed changes rarely.
const SLOW: Duration = Duration::from_secs(300);
const TIMEOUT: Duration = Duration::from_secs(15);
const NODES_AT_ONCE: usize = 8;
const PAGE: u32 = 500;

/// (tool, API group, kinds): the tools read through their objects. One more line here is one more tool.
const KINDS: [(&str, &str, &[&str]); 6] = [
    (
        "Velero",
        "velero.io",
        &["Backup", "Schedule", "BackupStorageLocation"],
    ),
    ("K8up", "k8up.io", &["Backup"]),
    (
        "CloudNativePG",
        "postgresql.cnpg.io",
        &["Cluster", "Backup", "ScheduledBackup"],
    ),
    ("Longhorn", "longhorn.io", &["Volume"]),
    ("Autoscalers", "autoscaling", &["HorizontalPodAutoscaler"]),
    (
        "Volume snapshots",
        "snapshot.storage.k8s.io",
        &["VolumeSnapshot"],
    ),
];

/// Where alert rules are written: what an alert means, when the alert itself doesn't say.
const RULES: [(&str, &str); 2] = [
    ("monitoring.coreos.com", "PrometheusRule"),
    ("operator.victoriametrics.com", "VMRule"),
];

/// One filesystem, as a share used of 0 to 1. `claim`: (namespace, name), absent for the node's own.
#[derive(Debug, Clone, PartialEq)]
pub struct Disk {
    pub node: String,
    pub claim: Option<(String, String)>,
    pub bytes: f64,
    pub inodes: f64,
    pub capacity: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Alert {
    pub labels: BTreeMap<String, String>,
    /// What its rule says, when known.
    pub text: Option<String>,
    pub since: Option<i64>,
}

impl Alert {
    pub fn label(&self, k: &str) -> Option<&str> {
        self.labels
            .get(k)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// `None`: not a problem. Watchdog always fires, to prove that alerts work.
    pub fn severity(&self) -> Option<Severity> {
        if matches!(
            self.label("alertname"),
            Some("Watchdog" | "InfoInhibitor" | "DeadMansSwitch")
        ) {
            return None;
        }
        match self.label("severity").map(str::to_lowercase).as_deref() {
            Some("critical" | "page" | "error" | "emergency") => Some(Severity::Critical),
            Some("info" | "none" | "debug" | "notice" | "ok") => None,
            _ => Some(Severity::Warning),
        }
    }
}

/// Everything read, as of the last turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// `group/Kind` → its objects.
    pub objects: HashMap<String, Vec<Value>>,
    pub disks: Vec<Disk>,
    /// When each node that answered last started.
    pub started: Vec<Started>,
    /// Of the nodes whose kernel and kubelet measure it.
    pub cpu: Vec<CpuWait>,
    pub alerts: Vec<Alert>,
    /// How each reading went; what the cluster doesn't have is left out.
    pub sources: Vec<SourceStatus>,
}

impl Found {
    /// Before the first turn: not known yet is not "nothing found".
    pub fn unread() -> Found {
        let mut s = status("Tools", None);
        s.state = SourceState::Loading;
        Found {
            sources: vec![s],
            ..Default::default()
        }
    }
}

fn status(kind: &'static str, failed: Option<(String, String)>) -> SourceStatus {
    let (message, raw) = failed.unzip();
    SourceStatus {
        kind,
        state: if message.is_some() {
            SourceState::Error
        } else {
            SourceState::Ok
        },
        message: message.map(|m| format!("{kind}: {m}")),
        raw,
        settled: true,
    }
}

/// (plain words, raw text) of a failed request.
fn why(e: &kube::Error) -> (String, String) {
    let text = match e {
        kube::Error::Api(s) if s.code == 403 => REFUSED.to_string(),
        _ => classify(e).message().to_string(),
    };
    (text, e.to_string())
}

async fn get(client: &kube::Client, path: &str) -> Result<Value, (String, String)> {
    let req = http::Request::get(path)
        .body(Vec::new())
        .map_err(|e| ("bad address".into(), e.to_string()))?;
    match tokio::time::timeout(TIMEOUT, client.request::<Value>(req)).await {
        Ok(r) => r.map_err(|e| why(&e)),
        Err(_) => Err((
            Failure::Unreachable.message().into(),
            "no answer within 15 s".into(),
        )),
    }
}

async fn list(client: &kube::Client, res: &ResourceInfo) -> Result<Vec<Value>, (String, String)> {
    let api: kube::Api<kube::api::DynamicObject> =
        kube::Api::all_with(client.clone(), &res.api_resource());
    let mut lp = kube::api::ListParams::default().limit(PAGE);
    let mut out = Vec::new();
    loop {
        let page = tokio::time::timeout(TIMEOUT, api.list(&lp))
            .await
            .map_err(|_| {
                (
                    Failure::Unreachable.message().to_string(),
                    "no answer within 15 s".to_string(),
                )
            })?
            .map_err(|e| why(&e))?;
        out.extend(page.items.into_iter().map(super::to_json));
        match page.metadata.continue_.filter(|c| !c.is_empty()) {
            Some(c) => lp = lp.continue_token(&c),
            None => return Ok(out),
        }
    }
}

// ---- disks ----------------------------------------------------------------------------------

/// The filesystems of a kubelet's `/stats/summary`.
pub fn disks(node: &str, body: &Value) -> Vec<Disk> {
    let share = |fs: &Value, free: &str, all: &str| match (fs[free].as_f64(), fs[all].as_f64()) {
        (Some(free), Some(all)) if all > 0.0 => (1.0 - free / all).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let disk = |fs: &Value, claim| {
        let capacity = fs["capacityBytes"].as_u64().filter(|c| *c > 0)?;
        Some(Disk {
            node: node.into(),
            claim,
            bytes: share(fs, "availableBytes", "capacityBytes"),
            inodes: share(fs, "inodesFree", "inodes"),
            capacity,
        })
    };
    let array = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut out: Vec<Disk> = disk(&body["node"]["fs"], None).into_iter().collect();
    for pod in array(&body["pods"]) {
        for v in array(&pod["volume"]) {
            let at = |k: &str| v["pvcRef"][k].as_str().map(str::to_string);
            if let (Some(ns), Some(name)) = (at("namespace"), at("name")) {
                out.extend(disk(&v, Some((ns, name))));
            }
        }
    }
    out
}

/// When the machine and its kubelet started, in the same answer.
pub fn started(node: &str, body: &Value) -> Started {
    let system = body.pointer("/node/systemContainers");
    let kubelet = system
        .and_then(Value::as_array)
        .and_then(|l| l.iter().find(|c| c["name"] == "kubelet"));
    Started {
        node: node.into(),
        boot: time_at(body, "/node/startTime"),
        agent: kubelet.and_then(|c| time_at(c, "/startTime")),
    }
}

/// The kernel's pressure figure, given by recent kubelets.
pub fn cpu_wait(node: &str, body: &Value) -> Option<CpuWait> {
    let share = body.pointer("/node/cpu/psi/some/avg300")?.as_f64()?;
    Some(CpuWait {
        node: node.into(),
        share,
    })
}

type Kubelets = (Vec<Disk>, Vec<Started>, Vec<CpuWait>, SourceStatus);

async fn ask_kubelets(client: &kube::Client, nodes: Vec<String>) -> Kubelets {
    let all = nodes.len();
    let mut answers = futures::stream::iter(nodes)
        .map(|n| async move {
            let r = get(client, &format!("/api/v1/nodes/{n}/proxy/stats/summary")).await;
            r.map(|b| (disks(&n, &b), started(&n, &b), cpu_wait(&n, &b)))
        })
        .buffer_unordered(NODES_AT_ONCE);
    let (mut out, mut starts, mut cpu) = (Vec::new(), Vec::new(), Vec::new());
    let (mut failed, mut first) = (0, None);
    while let Some(r) = answers.next().await {
        match r {
            Ok((l, s, c)) => {
                cpu.extend(c);
                out.extend(l);
                starts.push(s);
            }
            Err(e) => {
                failed += 1;
                let refused = e.0 == REFUSED;
                first.get_or_insert(e);
                if refused {
                    break; // the same right for every node
                }
            }
        }
    }
    drop(answers);
    out.sort_by(|a, b| (&a.node, &a.claim).cmp(&(&b.node, &b.claim)));
    starts.sort_by(|a, b| a.node.cmp(&b.node));
    cpu.sort_by(|a, b| a.node.cmp(&b.node));
    let failed = first.map(|(m, raw)| match m.as_str() {
        REFUSED => (format!("{REFUSED} (get nodes/proxy): disks, CPU and restarts of the nodes"), raw),
        _ => (
            format!("{failed} of {all} nodes did not say how full they are, if they lack CPU or when they started"),
            raw,
        ),
    });
    (out, starts, cpu, status("Disks", failed))
}

// ---- alerts ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Speaks {
    Alertmanager,
    /// Prometheus' query API (VictoriaMetrics too).
    Metrics,
}

/// Where alerts can be asked for, the best first: Alertmanager knows what is silenced, the metrics
/// don't. Paths go through the API server, with the administrator's own rights.
pub fn alert_sources(services: &[&Service]) -> Vec<(Speaks, String)> {
    let mut out: Vec<(u8, String, Speaks)> = Vec::new();
    for s in services {
        let name = s.meta.name.as_str();
        let label = s
            .meta
            .labels
            .get("app.kubernetes.io/name")
            .map(String::as_str)
            .unwrap_or("");
        let is = |words: &[&str]| words.iter().any(|w| label == *w || name.contains(w));
        let port = |l: &[i64]| s.ports.iter().copied().find(|p| l.contains(p));
        let found =
            if let Some(p) = port(&[9093]).filter(|_| is(&["alertmanager", "vmalertmanager"])) {
                Some((0, p, Speaks::Alertmanager))
            } else {
                port(&[9090, 8428])
                    .filter(|_| {
                        is(&[
                            "prometheus",
                            "vmsingle",
                            "victoria-metrics",
                            "victoria-metrics-single",
                        ])
                    })
                    .map(|p| (1, p, Speaks::Metrics))
            };
        if let Some((rank, port, speaks)) = found {
            out.push((
                rank,
                format!(
                    "/api/v1/namespaces/{}/services/{name}:{port}/proxy",
                    s.meta.ns
                ),
                speaks,
            ));
        }
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.into_iter()
        .map(|(_, path, speaks)| (speaks, path))
        .collect()
}

/// The active alerts of an answer; `None` when it is not one.
pub fn alerts(speaks: Speaks, body: &Value) -> Option<Vec<Alert>> {
    let labels = |v: &Value| {
        let o = v.as_object().into_iter().flatten();
        o.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect()
    };
    match speaks {
        Speaks::Alertmanager => Some(
            body.as_array()?
                .iter()
                .map(|a| Alert {
                    labels: labels(&a["labels"]),
                    text: ["summary", "description", "message"]
                        .iter()
                        .find_map(|k| a["annotations"][k].as_str().filter(|s| !s.is_empty()))
                        .map(Into::into),
                    since: time_at(a, "/startsAt"),
                })
                .collect(),
        ),
        Speaks::Metrics => Some(
            body.pointer("/data/result")?
                .as_array()?
                .iter()
                .map(|s| Alert {
                    labels: labels(&s["metric"]),
                    ..Default::default()
                })
                .collect(),
        ),
    }
}

/// Alert name → what its rule says of it.
pub fn meanings(rules: &[Value]) -> HashMap<String, String> {
    let list = |v: &Value, p: &str| {
        v.pointer(p)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut out = HashMap::new();
    for rule in rules
        .iter()
        .flat_map(|o| list(o, "/spec/groups"))
        .flat_map(|g| list(&g, "/rules"))
    {
        let text = ["summary", "description", "message"]
            .iter()
            .find_map(|k| rule["annotations"][k].as_str());
        if let (Some(name), Some(text)) = (rule["alert"].as_str(), text) {
            out.entry(name.to_string())
                .or_insert_with(|| text.to_string());
        }
    }
    out
}

/// A rule's text for one alert: its labels in place, and "…" for what only the monitoring can work out.
pub fn fill(text: &str, labels: &BTreeMap<String, String>) -> String {
    static HOLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{\{-?\s*(.*?)\s*-?\}\}").unwrap());
    HOLE.replace_all(text, |c: &regex::Captures| {
        let label = c[1].strip_prefix("$labels.").and_then(|l| labels.get(l));
        label.cloned().unwrap_or_else(|| "…".into())
    })
    .into_owned()
}

/// Gives the alerts that say nothing what their rule says. Rules not read leave them as they are.
async fn explain(client: &kube::Client, rules: &[ResourceInfo], alerts: &mut [Alert]) {
    if alerts.iter().all(|a| a.text.is_some()) {
        return;
    }
    let mut said = HashMap::new();
    for res in rules {
        match list(client, res).await {
            Ok(l) => said.extend(meanings(&l)),
            Err((_, raw)) => tracing::debug!(raw, "triage: alert rules not read"),
        }
    }
    for a in alerts.iter_mut().filter(|a| a.text.is_none()) {
        let text = a.label("alertname").and_then(|n| said.get(n));
        a.text = text.map(|t| fill(t, &a.labels));
    }
}

async fn read_alerts(
    client: &kube::Client,
    from: Vec<(Speaks, String)>,
) -> Option<(Vec<Alert>, SourceStatus)> {
    let mut failed: Option<(Speaks, (String, String))> = None;
    let mut best: Option<(Speaks, Vec<Alert>)> = None;
    for (speaks, base) in from {
        // the metrics don't know what is silenced: asked only when no Alertmanager answers
        if best.as_ref().is_some_and(|(s, _)| *s != speaks) {
            break;
        }
        let path = match speaks {
            Speaks::Alertmanager => "/api/v2/alerts?active=true&silenced=false&inhibited=false",
            Speaks::Metrics => "/api/v1/query?query=ALERTS%7Balertstate%3D%22firing%22%7D",
        };
        match get(client, &format!("{base}{path}")).await {
            Ok(body) => match alerts(speaks, &body) {
                Some(l) => {
                    let all = &mut best.get_or_insert((speaks, Vec::new())).1;
                    // an HA pair says the same twice; two of them may be for different teams
                    for a in l {
                        if !all.iter().any(|x| x.labels == a.labels) {
                            all.push(a);
                        }
                    }
                }
                None => {
                    let e = ("unexpected answer".into(), format!("{base}{path}"));
                    failed = failed.filter(|(s, _)| *s == speaks).or(Some((speaks, e)));
                }
            },
            Err((m, raw)) => {
                let m = if m == REFUSED {
                    format!("{REFUSED} (get services/proxy)")
                } else {
                    "your monitoring does not answer".into()
                };
                failed = failed
                    .filter(|(s, _)| *s == speaks)
                    .or(Some((speaks, (m, raw))));
            }
        }
    }
    match best {
        // one of those that should know did not answer: its alerts are missing
        Some((s, l)) => {
            let e = failed.filter(|(f, _)| *f == s).map(|(_, e)| e);
            Some((l, status("Alerts", e)))
        }
        None => failed.map(|(_, e)| (Vec::new(), status("Alerts", Some(e)))),
    }
}

// ---- the clock ------------------------------------------------------------------------------

/// Reads by turns for as long as the session lives and is looked at. `client` must not retry by
/// itself: a monitoring that is down answers 503 through the API server.
pub(super) async fn poll(client: kube::Client, inner: Weak<Inner>) {
    let mut kinds: Vec<Kind> = Vec::new();
    let mut rules: Vec<ResourceInfo> = Vec::new();
    let mut slow: Option<Instant> = None;
    let mut unseen: Option<Instant> = None;
    let mut before = Found::default();
    let mut undiscovered: Option<SourceStatus> = None;
    loop {
        let Some(me) = inner.upgrade() else { return };
        // the nodes and Services come from the session's own watches: let them be read first
        if me.idle_for() >= IDLE || !me.nodes_and_services_settled() {
            // nobody looks, but the history goes on: a start is told by the kubelet until the next one only
            let due = unseen.is_none_or(|t| t.elapsed() >= SLOW);
            if due && me.recording() && me.nodes_and_services_settled() {
                let (nodes, _) = me.tool_places();
                drop(me);
                let (_, starts, _, _) = ask_kubelets(&client, nodes).await;
                unseen = Some(Instant::now());
                let Some(me) = inner.upgrade() else { return };
                me.record_starts(&starts);
                continue;
            }
            drop(me);
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        let (nodes, from) = me.tool_places();
        drop(me);

        let again = slow.is_none_or(|t| t.elapsed() >= SLOW);
        if again {
            match tokio::time::timeout(TIMEOUT, discover(&client)).await {
                Ok(Ok(l)) => ((kinds, rules), undiscovered) = (l, None),
                // what was known stays; the next turn asks again
                Ok(Err(e)) => {
                    undiscovered = Some(status(
                        "Tools",
                        Some((
                            "the cluster's kinds could not be read".into(),
                            format!("{e:#}"),
                        )),
                    ))
                }
                Err(_) => {
                    undiscovered = Some(status(
                        "Tools",
                        Some((
                            "the cluster's kinds could not be read".into(),
                            "no answer within 15 s".into(),
                        )),
                    ))
                }
            }
        }
        let disks = async {
            if again {
                Some(ask_kubelets(&client, nodes).await)
            } else {
                None
            }
        };
        // a handful of small lists
        let reads: Vec<_> = kinds
            .iter()
            .map(|k| read(client.clone(), k.clone()))
            .collect();
        let objects = futures::future::join_all(reads);
        let (disks, objects, alerts) = futures::join!(disks, objects, read_alerts(&client, from));

        let mut now = Found {
            sources: undiscovered.iter().cloned().collect(),
            ..Default::default()
        };
        let (l, starts, cpu, s) = disks.unwrap_or_else(|| {
            let s = before.sources.iter().find(|s| s.kind == "Disks").cloned();
            (
                std::mem::take(&mut before.disks),
                std::mem::take(&mut before.started),
                std::mem::take(&mut before.cpu),
                s.unwrap_or_else(|| status("Disks", None)),
            )
        });
        now.disks = l;
        now.started = starts;
        now.cpu = cpu;
        now.sources.push(s);
        for (tool, key, r) in objects {
            let failed = match r {
                Ok(l) => {
                    now.objects.insert(key, l);
                    None
                }
                Err((m, raw)) => Some((
                    format!("{} not read, {m}", key.rsplit('/').next().unwrap_or(&key)),
                    raw,
                )),
            };
            match now.sources.iter_mut().find(|s| s.kind == tool) {
                Some(s) if s.state == SourceState::Ok => *s = status(tool, failed),
                Some(_) => {}
                None => now.sources.push(status(tool, failed)),
            }
        }
        if let Some((mut l, s)) = alerts {
            explain(&client, &rules, &mut l).await;
            now.alerts = l;
            now.sources.push(s);
        }
        if again && undiscovered.is_none() {
            slow = Some(Instant::now());
        }
        for s in now.sources.iter().filter(|s| s.state == SourceState::Error) {
            tracing::debug!(tool = s.kind, raw = s.raw, "triage: tool not read");
        }
        let Some(me) = inner.upgrade() else { return };
        me.record_starts(&now.started);
        me.set_found(now.clone());
        drop(me);
        before = now;
        tokio::time::sleep(EVERY).await;
    }
}

type Kind = (&'static str, String, ResourceInfo);

async fn read(
    client: kube::Client,
    (tool, key, res): Kind,
) -> (&'static str, String, Result<Vec<Value>, (String, String)>) {
    (tool, key, list(&client, &res).await)
}

async fn discover(client: &kube::Client) -> anyhow::Result<(Vec<Kind>, Vec<ResourceInfo>)> {
    let there = client.list_api_groups().await?;
    let mut out = Vec::new();
    for (tool, group, kinds) in KINDS {
        if !there.groups.iter().any(|g| g.name == group) {
            continue;
        }
        for kind in kinds {
            if let Some(res) = discovery::find_kind(client, group, kind).await? {
                out.push((tool, format!("{group}/{kind}"), res));
            }
        }
    }
    let mut rules = Vec::new();
    for (group, kind) in RULES {
        if there.groups.iter().any(|g| g.name == group) {
            rules.extend(discovery::find_kind(client, group, kind).await?);
        }
    }
    Ok((out, rules))
}
