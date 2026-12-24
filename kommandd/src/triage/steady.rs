//! What broke and mended itself: a machine that rebooted, a k3s or kubelet that started again, a node
//! that dropped out for a while. Every other rule reads the state of now, where nothing of it is left.
//! The start times come from the kubelets (`tools::started`), the earlier times from the history.

use std::collections::HashMap;

use k8s_openapi::api::core::v1::{Node, Pod};

use super::rules::{link, names, plural, r, Incident, Link, Severity, Snapshot};
use super::upkeep::{about, when};

/// Shown this long after the last time.
const SHOWN_S: i64 = 86_400;
/// Counted over this long.
pub const COUNTED_S: i64 = 7 * 86_400;
/// This many times in a day is an outage that goes on, not an accident.
const OFTEN: usize = 3;
/// A kubelet tells of the reboot it finds when it comes up, this long after it at most.
const TOLD_S: i64 = 1800;
const SAME_START_S: i64 = 120;
/// What a node goes through as it joins, reboots or is upgraded is part of that.
const AROUND_S: i64 = 900;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// The machine started, by its own clock.
    Boot,
    /// It had rebooted, says an event written once its kubelet was back.
    BootTold,
    /// Its kubelet did: with k3s, all of k3s.
    Agent,
    /// Not Ready, from `at` to `until`.
    Lost,
    /// Another version of Kubernetes: what restarts then was meant to.
    Upgrade,
}

/// Something that happened to a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    pub node: String,
    pub what: What,
    pub at: i64,
    /// `Lost`: when it was Ready again, if it was.
    pub until: Option<i64>,
}

/// When a node's machine and kubelet last started, as its kubelet says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Started {
    pub node: String,
    pub boot: Option<i64>,
    pub agent: Option<i64>,
}

/// The rules below: over by themselves, they say nothing of what is wrong now.
pub const PAST: [&str; 3] = ["node_rebooted", "node_agent_restarted", "node_dropped_out"];

/// When and where what began may come from this: on its node, or for a moment anywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    pub node: String,
    /// The API server went with it: other nodes felt it too.
    pub wide: bool,
    /// (from, to), each time it happened.
    pub spans: Vec<(i64, i64)>,
}

/// A cluster on somebody's own computer: it stops when the computer does.
fn on_a_desk(n: &Node, node: &str, only: bool) -> bool {
    let id = n.spec.as_ref().and_then(|s| s.provider_id.as_deref());
    id.is_some_and(|p| p.starts_with("kind://"))
        || ["orbstack", "docker-desktop", "minikube", "colima"].contains(&node)
        || ["kind-", "k3d-", "minikube-"]
            .iter()
            .any(|p| node.starts_with(p))
        || only && node.starts_with("lima-")
}

/// What to call the service that runs the kubelet.
pub fn service(version: &str) -> &'static str {
    if version.contains("+k3s") {
        "k3s"
    } else if version.contains("+rke2") {
        "RKE2"
    } else {
        "The kubelet"
    }
}

pub fn version(n: &Node) -> &str {
    let i = n.status.as_ref().and_then(|s| s.node_info.as_ref());
    i.map_or("", |i| i.kubelet_version.as_str())
}

/// Sorted, each start once: the earliest time told of it.
fn distinct(mut l: Vec<i64>, apart: i64) -> Vec<i64> {
    l.sort_unstable();
    l.dedup_by(|b, a| *b - *a <= apart);
    l
}

/// What happened to one node, without what explains itself.
#[derive(Default)]
struct Past {
    boots: Vec<i64>,
    agents: Vec<i64>,
    /// (from, when known; to)
    lost: Vec<(Option<i64>, i64)>,
}

fn past(n: &Node, name: &str, s: &Snapshot, now: i64) -> Past {
    let joined = n
        .metadata
        .creation_timestamp
        .as_ref()
        .map_or(0, |t| t.0.as_second());
    let counts = |t: i64| t > joined + AROUND_S && t <= now && t > now - COUNTED_S;
    let of = |w: What| s.past.iter().filter(move |m| m.node == name && m.what == w);
    let live = s.found.started.iter().find(|x| x.node == name);
    let near = |l: &[i64], from: i64, to: i64| l.iter().any(|t| (from..=to).contains(t));

    // all of them first: one too old to count still explains what came with it
    let boots: Vec<i64> = of(What::Boot).map(|m| m.at).collect();
    let mut boots = distinct(
        boots.into_iter().chain(live.and_then(|x| x.boot)).collect(),
        SAME_START_S,
    );
    // each event tells of one boot: one that no start explains happened while Kommand was away
    let mut unexplained = boots.clone();
    for t in distinct(of(What::BootTold).map(|m| m.at).collect(), 0) {
        match unexplained
            .iter()
            .rposition(|b| (t - TOLD_S..=t + 60).contains(b))
        {
            Some(i) => drop(unexplained.remove(i)),
            None => boots.push(t),
        }
    }
    boots.sort_unstable();
    let upgrades: Vec<i64> = of(What::Upgrade).map(|m| m.at).collect();
    let agents: Vec<i64> = of(What::Agent).map(|m| m.at).collect();
    let agents: Vec<i64> = distinct(
        agents
            .into_iter()
            .chain(live.and_then(|x| x.agent))
            .collect(),
        SAME_START_S,
    )
    .into_iter()
    .filter(|t| !near(&boots, t - AROUND_S, t + 60))
    .collect();

    let mut lost: Vec<(Option<i64>, i64)> = of(What::Lost)
        .filter_map(|m| Some((Some(m.at), m.until?)))
        .collect();
    let conds = n.status.as_ref().and_then(|s| s.conditions.as_ref());
    let back = conds
        .into_iter()
        .flatten()
        .find(|c| c.type_ == "Ready" && c.status == "True")
        .and_then(|c| Some(c.last_transition_time.as_ref()?.0.as_second()));
    if let Some(t) = back {
        let inside = |l: &&mut (Option<i64>, i64)| {
            l.0.unwrap_or(l.1) - SAME_START_S <= t && t <= l.1 + SAME_START_S
        };
        match lost.iter_mut().find(inside) {
            // the cluster knows better than a history that slept when the node came back
            Some(l) => l.1 = l.1.min(t.max(l.0.unwrap_or(t))),
            None => lost.push((None, t)),
        }
    }
    lost.retain(|(from, to)| {
        // a start takes the node away for a moment: not for long, nor again minutes later
        let short = from.is_none_or(|f| to - f <= AROUND_S);
        let since = from.map_or(to - AROUND_S, |f| f - SAME_START_S);
        let explained = short
            && [&boots, &agents, &upgrades]
                .iter()
                .any(|l| near(l, since, *to));
        counts(*to) && !explained
    });
    lost.sort_unstable_by_key(|l| l.1);
    // another version means another start: the last one before it was seen, however late that was
    let meant: Vec<i64> = upgrades
        .iter()
        .filter_map(|u| {
            let all = boots.iter().chain(&agents);
            all.copied().filter(|t| *t <= u + AROUND_S).max()
        })
        .collect();
    let kept = |l: Vec<i64>| -> Vec<i64> {
        let own = |t: &i64| counts(*t) && !meant.contains(t);
        l.into_iter().filter(own).collect()
    };
    Past {
        boots: kept(boots),
        agents: kept(agents),
        lost,
    }
}

/// "", or how often it came back.
fn times(n: usize) -> String {
    if n < 2 {
        String::new()
    } else {
        format!(" Kommand saw this {n} times in 7 days.")
    }
}

/// The containers that stopped between two times, as "namespace/pod", on `node` or on all of them.
fn stopped_with(s: &Snapshot, node: Option<&str>, from: i64, to: i64) -> String {
    let mut l: Vec<String> = Vec::new();
    for p in &s.pods {
        let on = p.spec.as_ref().and_then(|s| s.node_name.as_deref());
        if node.is_some() && on != node {
            continue;
        }
        let all = p
            .status
            .as_ref()
            .and_then(|s| s.container_statuses.as_ref());
        let hit = all.into_iter().flatten().any(|c| {
            let end = c.last_state.as_ref().and_then(|s| s.terminated.as_ref());
            end.and_then(|t| t.finished_at.as_ref())
                .is_some_and(|t| (from..=to).contains(&t.0.as_second()))
        });
        if hit {
            l.push(format!(
                "{}/{}",
                p.metadata.namespace.as_deref().unwrap_or(""),
                p.metadata.name.as_deref().unwrap_or("?")
            ));
        }
    }
    if l.is_empty() {
        return String::new();
    }
    l.sort();
    let n = plural(l.len() as i64, "pod", "pods");
    format!(" {n} restarted around then: {}.", names(&l))
}

/// What a node went through lately.
pub(super) fn rules(s: &Snapshot, now: i64) -> Vec<Incident> {
    let mut out = Vec::new();
    let nodes: Vec<(&Node, &str, Past, bool)> = s
        .nodes
        .iter()
        .filter_map(|n| {
            let name = n.metadata.name.as_deref()?;
            let role = |k: &str| {
                let l = n.metadata.labels.as_ref();
                l.is_some_and(|l| l.contains_key(&format!("node-role.kubernetes.io/{k}")))
            };
            // k3s is one process: the API stops with it
            let api = version(n).contains("+k3s") && (role("control-plane") || role("master"));
            (!on_a_desk(n, name, s.nodes.len() == 1))
                .then(|| (*n, name, past(n, name, s, now), api))
        })
        .collect();
    // several servers: the others go on answering
    let alone = nodes.iter().filter(|n| n.3).count() == 1;
    let api_starts: Vec<(i64, String)> = nodes
        .iter()
        .filter(|n| n.3)
        .flat_map(|(_, name, p, _)| {
            let of = |rule: &'static str| move |t: &i64| (*t, format!("{rule}:Node:/{name}"));
            let agents = p.agents.iter().map(of("node_agent_restarted"));
            agents.chain(p.boots.iter().map(of("node_rebooted")))
        })
        .collect();

    for (n, name, p, api) in &nodes {
        let alone = *api && alone;
        let mut add = |rule, all: Vec<(i64, i64)>, title: String, cause: String, wide: bool| {
            let Some((from, last)) = all.last().copied().filter(|t| now - t.1 <= SHOWN_S) else {
                return;
            };
            let often = all.iter().filter(|t| now - t.1 <= SHOWN_S).count() >= OFTEN;
            let on = (!wide).then_some(*name);
            let cause = format!(
                "{cause}{}{}",
                times(all.len()),
                stopped_with(s, on, from - 120, last + 300)
            );
            let subject = r("Node", Some("v1/nodes"), None, name);
            let severity = if often {
                Severity::Critical
            } else {
                Severity::Warning
            };
            let mut i = about(rule, severity, subject, title, cause, None);
            i.since = Some(from);
            i.raw = all
                .iter()
                .rev()
                .map(|t| when(t.1))
                .collect::<Vec<_>>()
                .join("\n");
            i.reach = Some(Reach {
                node: name.to_string(),
                wide,
                spans: all,
            });
            out.push(i);
        };
        let starts = |l: &[i64]| l.iter().map(|t| (*t, *t)).collect::<Vec<_>>();
        let down = if *api {
            " Its API server stopped with it."
        } else {
            ""
        };
        if let Some(t) = p.boots.last() {
            let cause = format!("The machine {name} started again on {}.{down}", when(*t));
            let title = format!("{name} rebooted");
            add("node_rebooted", starts(&p.boots), title, cause, alone);
        }
        if let Some(t) = p.agents.last() {
            let what = service(version(n));
            let up = if p.boots.iter().any(|b| (0..=SHOWN_S).contains(&(t - b))) {
                ""
            } else {
                "; the machine itself did not reboot"
            };
            let cause = format!("{what} started again on {name} on {}{up}.{down}", when(*t));
            let title = format!("{what} restarted on {name}");
            add(
                "node_agent_restarted",
                starts(&p.agents),
                title,
                cause,
                alone,
            );
        }
        if let Some((from, to)) = p.lost.last() {
            let mut cause = match from {
                Some(f) => format!(
                    "The node {name} stopped being Ready on {}, for {}.",
                    when(*f),
                    if to - f < 60 {
                        plural(to - f, "second", "seconds")
                    } else {
                        plural((to - f) / 60, "minute", "minutes")
                    }
                ),
                None => format!(
                    "The node {name} was not Ready until {}; since when isn't known.",
                    when(*to)
                ),
            };
            let from = from.unwrap_or(*to);
            let with = api_starts
                .iter()
                .find(|(t, _)| (from - 600..=to + 600).contains(t));
            if with.is_some() {
                cause.push_str(" The control plane restarted at about the same time.");
            }
            let all = p.lost.iter().map(|l| (l.0.unwrap_or(l.1), l.1)).collect();
            let title = format!("{name} dropped out and came back");
            add("node_dropped_out", all, title, cause, false);
            if let (Some((_, id)), Some(i)) = (with, out.last_mut()) {
                if i.rule == "node_dropped_out" && i.subject.name == **name {
                    i.due_to = Some(id.clone());
                }
            }
        }
    }

    // that restart may be shown no more
    let shown: Vec<String> = out.iter().map(|i| i.id.clone()).collect();
    for i in &mut out {
        i.due_to.take_if(|id| !shown.contains(id));
    }
    out
}

/// Ties the crashes of now to what their node went through as they began. Run once each has its
/// start, first seen included: a pod without a readiness probe has no other.
pub fn tie(all: &mut [Incident], pods: &[&Pod]) {
    // one that came with another's is told there
    let hits: Vec<(String, Reach)> = all
        .iter()
        .filter_map(|i| Some((i.due_to.clone().unwrap_or(i.id.clone()), i.reach.clone()?)))
        .collect();
    if hits.is_empty() {
        return;
    }
    let on: HashMap<(&str, &str), &str> = pods
        .iter()
        .filter_map(|p| {
            let m = &p.metadata;
            let node = p.spec.as_ref()?.node_name.as_deref()?;
            Some(((m.namespace.as_deref()?, m.name.as_deref()?), node))
        })
        .collect();
    let mut tied: HashMap<String, Vec<Link>> = HashMap::new();
    for i in all
        .iter_mut()
        .filter(|i| matches!(i.rule, "crash_loop" | "not_ready"))
    {
        let Some(t) = i.since else { continue };
        let there = |node: &str| {
            i.pods.iter().any(|p| {
                let key = (p.namespace.as_deref().unwrap_or(""), p.name.as_str());
                on.get(&key) == Some(&node)
            })
        };
        let hit = hits.iter().find(|(_, r)| {
            let during = |after: i64| {
                let mut l = r.spans.iter();
                l.any(|(from, to)| (from - 120..=to + after).contains(&t))
            };
            during(600) && there(&r.node) || r.wide && during(120)
        });
        if let Some((id, _)) = hit {
            i.due_to = Some(id.clone());
            let l = link(i.subject.clone(), Some("broken since then".into()));
            tied.entry(id.clone()).or_default().push(l);
        }
    }
    for i in all.iter_mut() {
        i.chain.extend(tied.remove(&i.id).unwrap_or_default());
    }
}
