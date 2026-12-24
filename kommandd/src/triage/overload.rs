//! What works, but badly: a node where programs wait for the CPU, probes that get their answer too
//! late, containers that keep restarting without being in a crash loop, autoscalers that can't scale.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use k8s_openapi::api::{batch::v1::Job, core::v1::Event};
use regex::Regex;

use super::rules::{
    builtin_res, names, r, str_at, time_at, workload, ArgoIndex, Incident, Severity, Snapshot,
};
use super::upkeep::{about, when};

/// Share of the last 5 minutes when something waited for a CPU, in %.
/// ponytail: one threshold for all sizes; "some" climbs with the number of programs, so judge by
/// core count if large nodes prove too talkative.
const CPU_WAIT: f64 = 50.0;
/// This many pods of one node, this lately: one alone is its own problem (`not_ready`).
const PROBED_PODS: usize = 5;
const PROBED_S: i64 = 1800;
/// Restarts in all, and per day of the pod's life.
/// ponytail: an average, so a quiet old pod that starts to restart shows late; the history's hourly
/// counts would tell it sooner.
const RESTARTS: i32 = 10;
const RESTARTS_A_DAY: i64 = 3;
const DAY: i64 = 86_400;
/// metrics-server restarting is not an autoscaler's problem.
const UNSCALED_S: i64 = 600;

/// How much a node's programs wait for its CPU, in % of the last 5 minutes.
#[derive(Debug, Clone, PartialEq)]
pub struct CpuWait {
    pub node: String,
    pub share: f64,
}

/// A probe that had no answer in time, from its event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LateProbe {
    pub namespace: String,
    pub pod: String,
    pub at: i64,
}

static LATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"probe failed: .*(deadline exceeded|timed out|timeout|request canceled)").unwrap()
});

/// `None` for any other event: a refused connection says the program is down, not slow.
pub fn late_probe(e: &Event) -> Option<LateProbe> {
    let o = &e.involved_object;
    if e.reason.as_deref() != Some("Unhealthy")
        || o.kind.as_deref() != Some("Pod")
        || !LATE.is_match(e.message.as_deref()?)
    {
        return None;
    }
    let series = e
        .series
        .as_ref()
        .and_then(|s| s.last_observed_time.as_ref());
    let at = series
        .map(|t| t.0.as_second())
        .or(e.last_timestamp.as_ref().map(|t| t.0.as_second()))
        .or(e.event_time.as_ref().map(|t| t.0.as_second()))?;
    Some(LateProbe {
        namespace: o.namespace.clone()?,
        pod: o.name.clone()?,
        at,
    })
}

pub(super) fn rules(
    s: &Snapshot,
    now: i64,
    jobs: &HashMap<(&str, &str), &Job>,
    argo: &ArgoIndex,
    known: &[Incident],
) -> Vec<Incident> {
    let mut out = cpu(s);
    let late = probes(s, now, &out);
    out.extend(late);
    out.extend(restarts(s, now, jobs, argo, known));
    out.extend(autoscalers(s, now, argo));
    out
}

fn cpu(s: &Snapshot) -> Vec<Incident> {
    let short = s.found.cpu.iter().filter(|c| c.share >= CPU_WAIT);
    short
        .map(|c| {
            let mut i = about(
                "node_cpu",
                Severity::Warning,
                r("Node", builtin_res("Node"), None, &c.node),
                format!("{} is short of CPU", c.node),
                format!(
                    "On {}, something was waiting for a free CPU {:.0} % of the last 5 minutes: what runs there answers late, probes and the kubelet included.",
                    c.node, c.share
                ),
                None,
            );
            i.raw = format!("cpu pressure, some avg300: {:.1}", c.share);
            i
        })
        .collect()
}

fn probes(s: &Snapshot, now: i64, cpu: &[Incident]) -> Vec<Incident> {
    let on: HashMap<(&str, &str), &str> = s
        .pods
        .iter()
        .filter(|p| p.metadata.deletion_timestamp.is_none())
        .filter_map(|p| {
            let m = &p.metadata;
            let node = p.spec.as_ref()?.node_name.as_deref()?;
            Some(((m.namespace.as_deref()?, m.name.as_deref()?), node))
        })
        .collect();
    let mut late: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for p in s.late.iter().filter(|p| now - p.at <= PROBED_S) {
        if let Some(node) = on.get(&(p.namespace.as_str(), p.pod.as_str())) {
            let pod = format!("{}/{}", p.namespace, p.pod);
            late.entry(node).or_default().insert(pod);
        }
    }
    late.retain(|_, pods| pods.len() >= PROBED_PODS);
    late.into_iter()
        .map(|(node, pods)| {
            let pods: Vec<String> = pods.into_iter().collect();
            let mut i = about(
                "probes_late",
                Severity::Warning,
                r("Node", builtin_res("Node"), None, node),
                format!("Probes time out on {node}"),
                format!(
                    "In the last 30 minutes, the probes of {} pods on {node} had no answer in time: {}. So many at once points to the node or its network rather than to each application. Kubernetes takes a pod out of its Services, or restarts it, when its probes go on failing.",
                    pods.len(),
                    names(&pods)
                ),
                None,
            );
            i.raw = pods.join("\n");
            let same = cpu.iter().find(|c| c.subject.name == node);
            i.due_to = same.map(|c| c.id.clone());
            i
        })
        .collect()
}

fn restarts(
    s: &Snapshot,
    now: i64,
    jobs: &HashMap<(&str, &str), &Job>,
    argo: &ArgoIndex,
    known: &[Incident],
) -> Vec<Incident> {
    let mut out: BTreeMap<String, (i32, Incident)> = BTreeMap::new();
    for p in &s.pods {
        let m = &p.metadata;
        let Some(born) = m.creation_timestamp.as_ref().map(|t| t.0.as_second()) else {
            continue;
        };
        if m.deletion_timestamp.is_some() {
            continue;
        }
        let days = ((now - born) / DAY).max(1);
        let st = p.status.as_ref();
        // a sidecar can be an init container that stays
        let all = st.and_then(|s| s.container_statuses.as_ref());
        let init = st.and_then(|s| s.init_container_statuses.as_ref());
        for c in all.into_iter().chain(init).flatten() {
            let n = c.restart_count;
            let Some(end) = c.last_state.as_ref().and_then(|s| s.terminated.as_ref()) else {
                continue;
            };
            let Some(last) = end.finished_at.as_ref().map(|t| t.0.as_second()) else {
                continue;
            };
            if n < RESTARTS || i64::from(n) < RESTARTS_A_DAY * days || now - last > DAY {
                continue;
            }
            let (subject, chain) = workload(p, jobs);
            let pod = chain[0].obj.clone();
            // told already: it crashes now
            let told = known
                .iter()
                .any(|i| matches!(i.rule, "crash_loop" | "oom_killed") && i.pods.contains(&pod));
            if told {
                continue;
            }
            let why = match (end.reason.as_deref(), end.exit_code) {
                (Some("OOMKilled"), _) => "it was killed for lack of memory".into(),
                (_, 0) => "it ended without an error (exit code 0), as when it is asked to stop, by a failed liveness probe for example".into(),
                (_, 143) => "it was asked to stop (exit code 143), by a failed liveness probe for example".into(),
                (_, 137) => "it was killed (exit code 137)".into(),
                (_, 255) => "exit code 255, which is also what a container lost with its node shows".into(),
                (_, code) => format!("exit code {code}"),
            };
            let over = if days == 1 {
                "a day".into()
            } else {
                format!("{days} days")
            };
            let mut i = about(
                "restarts_often",
                Severity::Warning,
                subject.clone(),
                format!("{} restarts often", subject.name),
                format!(
                    "The container {} restarted {n} times in {over}. The last time, on {}, {why}.",
                    c.name,
                    when(last)
                ),
                None,
            );
            i.chain = chain;
            i.chain.extend(argo.links(&subject));
            i.pods = vec![pod.clone()];
            i.target = Some(pod);
            i.raw = end.message.clone().unwrap_or_default();
            // the workload's most restarted container speaks for it
            match out.get_mut(&i.id) {
                Some((most, kept)) => {
                    let mut pods = std::mem::take(&mut kept.pods);
                    if !pods.contains(&i.pods[0]) {
                        pods.extend(i.pods.iter().cloned());
                    }
                    if n > *most {
                        (*most, *kept) = (n, i);
                    }
                    kept.count = pods.len();
                    kept.pods = pods;
                }
                None => {
                    out.insert(i.id.clone(), (n, i));
                }
            }
        }
    }
    out.into_values().map(|(_, i)| i).collect()
}

fn autoscalers(s: &Snapshot, now: i64, argo: &ArgoIndex) -> Vec<Incident> {
    let all = s.found.objects.get("autoscaling/HorizontalPodAutoscaler");
    let stuck = |o: &serde_json::Value| {
        let l = o.pointer("/status/conditions")?.as_array()?;
        // ScalingDisabled: its application is at 0 replicas, on purpose
        let c = l.iter().find(|c| {
            matches!(str_at(c, "/type"), Some("AbleToScale" | "ScalingActive"))
                && str_at(c, "/status") == Some("False")
                && str_at(c, "/reason") != Some("ScalingDisabled")
        })?;
        let since = time_at(c, "/lastTransitionTime")?;
        if now - since < UNSCALED_S {
            return None;
        }
        let name = str_at(o, "/metadata/name")?;
        let kind = str_at(o, "/spec/scaleTargetRef/kind").unwrap_or("workload");
        let target = str_at(o, "/spec/scaleTargetRef/name").unwrap_or("?");
        let raw = str_at(c, "/message").unwrap_or("").to_string();
        let mut i = about(
            "autoscaler_stuck",
            Severity::Warning,
            r(
                "HorizontalPodAutoscaler",
                builtin_res("HorizontalPodAutoscaler"),
                str_at(o, "/metadata/namespace"),
                name,
            ),
            format!("{name} no longer scales"),
            format!(
                "The autoscaler {name} can't adjust {kind} {target}, which keeps its number of pods whatever the load: {}.",
                raw.trim_end_matches('.')
            ),
            Some(argo),
        );
        i.since = Some(since);
        i.raw = raw;
        Some(i)
    };
    all.into_iter().flatten().filter_map(stuck).collect()
}
