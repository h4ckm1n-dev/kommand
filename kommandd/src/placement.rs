//! Where the pods a drain evicts could run again: the volumes, node selectors,
//! required affinities and taints that keep them off the other nodes, the room left
//! there, and the workloads cut meanwhile. Pure. Not looked at: anti-affinity and
//! topology spread. Each pod is fitted alone; together, only totals are compared.

use std::collections::{BTreeMap, HashMap, HashSet};

use k8s_openapi::api::core::v1::{
    Node, NodeSelectorRequirement, NodeSelectorTerm, PersistentVolume, PersistentVolumeClaim, Pod,
    ResourceRequirements, Taint, Toleration,
};
use serde::Serialize;

use crate::{
    metrics::{bounds, Bounds},
    triage::rules,
};

type Labels = BTreeMap<String, String>;

/// What was read of the cluster besides the node's own pods. `None`: refused or failed.
#[derive(Default)]
pub struct Around {
    /// Every node, the drained one included.
    pub nodes: Option<Vec<Node>>,
    pub volumes: Option<(Vec<PersistentVolumeClaim>, Vec<PersistentVolume>)>,
    /// Every pod of the cluster.
    pub pods: Option<Vec<Pod>>,
}

/// Whether a pod can start again on another node.
#[derive(Debug, Clone, PartialEq)]
pub enum Again {
    Yes,
    /// Why not, in plain words.
    No(String),
    /// Something needed to tell could not be read.
    Unknown,
}

/// The totals, in cores and bytes, and what is cut.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Room {
    /// Other nodes that are ready and take new pods; `None` when unreadable.
    pub nodes: Option<usize>,
    /// Leaving pods that could start on one of them.
    pub moving: usize,
    /// How many of those nodes take at least one of these pods.
    pub on: usize,
    /// [CPU, memory] asked by these pods.
    pub asked: [f64; 2],
    /// [CPU, memory] free on the nodes counted in `on`; `None` when it can't be known.
    pub free: Option<[f64; 2]>,
    /// Workloads with no ready pod elsewhere; `None` when unreadable.
    pub cut: Option<usize>,
    /// Those of them that have a single pod.
    pub single: Option<usize>,
}

fn matches(r: &NodeSelectorRequirement, labels: &Labels) -> bool {
    let has = labels.get(&r.key);
    let values = r.values.as_deref().unwrap_or_default();
    let number = |f: fn(i64, i64) -> bool| {
        let pair = has.and_then(|v| v.parse().ok()).zip(values.first());
        pair.and_then(|(a, b)| Some(f(a, b.parse().ok()?)))
            .unwrap_or(false)
    };
    match r.operator.as_str() {
        "In" => has.is_some_and(|v| values.contains(v)),
        "NotIn" => !has.is_some_and(|v| values.contains(v)),
        "Exists" => has.is_some(),
        "DoesNotExist" => has.is_none(),
        "Gt" => number(|a, b| a > b),
        "Lt" => number(|a, b| a < b),
        _ => false,
    }
}

/// Terms are alternatives; an empty one matches nothing.
fn any_term(terms: &[NodeSelectorTerm], node: &Node) -> bool {
    let none = Labels::new();
    let labels = node.metadata.labels.as_ref().unwrap_or(&none);
    let name = node.metadata.name.clone().unwrap_or_default();
    let fields = Labels::from([("metadata.name".to_string(), name)]);
    terms.iter().any(|t| {
        let e = t.match_expressions.as_deref().unwrap_or_default();
        let f = t.match_fields.as_deref().unwrap_or_default();
        !(e.is_empty() && f.is_empty())
            && e.iter().all(|r| matches(r, labels))
            && f.iter().all(|r| matches(r, &fields))
    })
}

fn tolerates(l: &[Toleration], taint: &Taint) -> bool {
    l.iter().any(|t| {
        let exists = t.operator.as_deref() == Some("Exists");
        t.effect.as_ref().is_none_or(|e| *e == taint.effect)
            && match t.key.as_deref().unwrap_or_default() {
                "" => exists,
                k => {
                    let same =
                        t.value.as_deref().unwrap_or("") == taint.value.as_deref().unwrap_or("");
                    k == taint.key && (exists || same)
                }
            }
    })
}

/// The scheduler's own rules on labels and taints.
fn takes(node: &Node, pod: &Pod) -> bool {
    let Some(spec) = &pod.spec else { return true };
    let none = Labels::new();
    let labels = node.metadata.labels.as_ref().unwrap_or(&none);
    let wanted = spec
        .affinity
        .as_ref()
        .and_then(|a| a.node_affinity.as_ref())
        .and_then(|a| {
            a.required_during_scheduling_ignored_during_execution
                .as_ref()
        });
    let tolerations = spec.tolerations.as_deref().unwrap_or_default();
    let mut taints = node.spec.iter().flat_map(|s| s.taints.iter().flatten());
    spec.node_selector
        .iter()
        .flatten()
        .all(|(k, v)| labels.get(k) == Some(v))
        && wanted.is_none_or(|w| any_term(&w.node_selector_terms, node))
        && taints.all(|t| t.effect == "PreferNoSchedule" || tolerates(tolerations, t))
}

fn condition(l: impl Iterator<Item = (String, String)>) -> bool {
    l.into_iter().any(|(t, s)| t == "Ready" && s == "True")
}

/// Ready and taking new pods.
fn open(node: &Node) -> bool {
    let conditions = node
        .status
        .iter()
        .flat_map(|s| s.conditions.iter().flatten());
    let closed = node.spec.as_ref().and_then(|s| s.unschedulable) == Some(true);
    !closed && condition(conditions.map(|c| (c.type_.clone(), c.status.clone())))
}

fn ready(pod: &Pod) -> bool {
    let conditions = pod
        .status
        .iter()
        .flat_map(|s| s.conditions.iter().flatten());
    pod.metadata.deletion_timestamp.is_none()
        && condition(conditions.map(|c| (c.type_.clone(), c.status.clone())))
}

fn finished(pod: &Pod) -> bool {
    let phase = pod.status.as_ref().and_then(|s| s.phase.as_deref());
    matches!(phase, Some("Succeeded" | "Failed"))
}

/// What the scheduler reserves for a pod: its containers and sidecars together, or its
/// biggest init container; a container that asks nothing counts for nothing.
fn asked(pod: &Pod) -> [f64; 2] {
    let Some(spec) = &pod.spec else {
        return [0.0; 2];
    };
    let of = |r: Option<&ResourceRequirements>| -> Bounds {
        bounds(r.and_then(|r| r.requests.as_ref()))
    };
    let (sidecars, inits): (Vec<_>, Vec<_>) = spec
        .init_containers
        .iter()
        .flatten()
        .partition(|c| c.restart_policy.as_deref() == Some("Always"));
    let own = of(spec.resources.as_ref());
    let overhead = bounds(spec.overhead.as_ref());
    [0, 1].map(|i| {
        let one = |r: Option<&ResourceRequirements>| of(r)[i].unwrap_or(0.0);
        let together: f64 = (spec.containers.iter())
            .chain(sidecars.iter().copied())
            .map(|c| one(c.resources.as_ref()))
            .sum();
        let start = inits.iter().map(|c| one(c.resources.as_ref()));
        own[i].unwrap_or_else(|| start.fold(together, f64::max)) + overhead[i].unwrap_or(0.0)
    })
}

/// The volume of a claim, once bound.
enum Bound<'a> {
    /// Not bound yet: it can be made anywhere.
    Free,
    To(&'a PersistentVolume),
    Unknown,
}

pub struct Placement<'a> {
    around: &'a Around,
    node: &'a str,
    /// The nodes that could take the pods.
    others: Vec<&'a Node>,
    claims: HashMap<(&'a str, &'a str), &'a PersistentVolumeClaim>,
    volumes: HashMap<&'a str, &'a PersistentVolume>,
    /// [CPU, memory] free on each of `others`; `None` when the pods can't be read.
    free: Option<HashMap<&'a str, [f64; 2]>>,
}

fn name(node: &Node) -> &str {
    node.metadata.name.as_deref().unwrap_or_default()
}

fn add(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

fn free<'a>(others: &[&'a Node], pods: &[Pod]) -> HashMap<&'a str, [f64; 2]> {
    let mut used: HashMap<&str, [f64; 2]> = HashMap::new();
    for p in pods.iter().filter(|p| !finished(p)) {
        if let Some(n) = p.spec.as_ref().and_then(|s| s.node_name.as_deref()) {
            let u = used.entry(n).or_default();
            *u = add(*u, asked(p));
        }
    }
    let left = |n: &Node| {
        let has = bounds(n.status.as_ref().and_then(|s| s.allocatable.as_ref()));
        let u = used.get(name(n)).copied().unwrap_or_default();
        [0, 1].map(|i| (has[i].unwrap_or(0.0) - u[i]).max(0.0))
    };
    others.iter().map(|n| (name(n), left(n))).collect()
}

impl<'a> Placement<'a> {
    pub fn new(around: &'a Around, node: &'a str) -> Self {
        let others: Vec<&Node> = (around.nodes.iter().flatten())
            .filter(|n| n.metadata.name.as_deref() != Some(node) && open(n))
            .collect();
        let read = around.volumes.as_ref();
        Placement {
            around,
            node,
            free: around.pods.as_ref().map(|l| free(&others, l)),
            others,
            claims: (read.iter().flat_map(|(c, _)| c))
                .filter_map(|c| {
                    let m = &c.metadata;
                    Some(((m.namespace.as_deref()?, m.name.as_deref()?), c))
                })
                .collect(),
            volumes: (read.iter().flat_map(|(_, v)| v))
                .filter_map(|v| Some((v.metadata.name.as_deref()?, v)))
                .collect(),
        }
    }

    fn volume(&self, ns: &str, claim: &str) -> Bound<'a> {
        let Some(c) = self.claims.get(&(ns, claim)) else {
            return Bound::Unknown;
        };
        match c.spec.as_ref().and_then(|s| s.volume_name.as_deref()) {
            None | Some("") => Bound::Free,
            Some(v) => self.volumes.get(v).map_or(Bound::Unknown, |v| Bound::To(v)),
        }
    }

    /// The other open nodes that take the pod, whatever room they have, and whether
    /// everything needed to tell could be read; or why there is none.
    fn takers(&self, pod: &Pod) -> Result<(Vec<&'a Node>, bool), String> {
        let ns = pod.metadata.namespace.as_deref().unwrap_or_default();
        let mut can = self.others.clone();
        let mut known = true;
        // a generic ephemeral volume isn't here: its claim goes with the pod, another is made
        let claims = (pod.spec.iter())
            .flat_map(|s| s.volumes.iter().flatten())
            .filter_map(|v| v.persistent_volume_claim.as_ref());
        for c in claims {
            let pv = match self.volume(ns, &c.claim_name) {
                Bound::Free => continue,
                Bound::Unknown => {
                    known = false;
                    continue;
                }
                Bound::To(pv) => pv,
            };
            let required = (pv.spec.as_ref())
                .and_then(|s| s.node_affinity.as_ref())
                .and_then(|a| a.required.as_ref());
            if let Some(r) = required {
                can.retain(|n| any_term(&r.node_selector_terms, n));
                if can.is_empty() {
                    return Err(format!(
                        "volume {} unreachable from the other open nodes",
                        c.claim_name
                    ));
                }
            }
        }
        can.retain(|n| takes(n, pod));
        if can.is_empty() {
            return Err("no other open node suits it".into());
        }
        Ok((can, known))
    }

    pub fn again(&self, pod: &Pod) -> Again {
        if self.around.nodes.is_none() {
            return Again::Unknown;
        }
        if self.others.is_empty() {
            return Again::No("no other open node".into());
        }
        let (can, known) = match self.takers(pod) {
            Ok(t) => t,
            Err(why) => return Again::No(why),
        };
        // unreadable pods: said for the whole plan (`unread`)
        if let Some(free) = &self.free {
            let wants = asked(pod);
            let fits = |n: &&Node| (0..2).all(|i| wants[i] <= free[name(n)][i]);
            if !can.iter().any(fits) {
                return Again::No("not enough room on another open node".into());
            }
        }
        if known {
            Again::Yes
        } else {
            Again::Unknown
        }
    }

    /// `leaving`: the pods evicted that something will recreate; `moving`: those of
    /// them not known to be stuck. Only these ask for room elsewhere.
    pub fn room(&self, leaving: &[&Pod], moving: &[&Pod]) -> Room {
        let on: HashSet<&str> = (moving.iter())
            .filter_map(|p| self.takers(p).ok())
            .flat_map(|(can, _)| can.into_iter().map(name))
            .collect();
        let mut room = Room {
            nodes: self.around.nodes.as_ref().map(|_| self.others.len()),
            moving: moving.len(),
            on: on.len(),
            asked: moving.iter().map(|p| asked(p)).fold([0.0; 2], add),
            ..Default::default()
        };
        let Some(all) = &self.around.pods else {
            return room;
        };
        if room.nodes.is_some() {
            let free = self.free.iter().flatten();
            let free = free.filter(|(n, _)| on.contains(*n)).map(|(_, f)| *f);
            room.free = Some(free.fold([0.0; 2], add));
        }
        let no_jobs = HashMap::new();
        let owner = |p: &Pod| {
            let top = rules::workload(p, &no_jobs).0;
            (p.metadata.namespace.clone(), top.kind, top.name)
        };
        let gone: HashSet<&str> = (leaving.iter())
            .filter_map(|p| p.metadata.uid.as_deref())
            .collect();
        // a Job's pod is run again, nothing is served meanwhile
        let cut: HashSet<_> = leaving
            .iter()
            .filter(|p| ready(p))
            .map(|p| owner(p))
            .collect();
        let mut pods: HashMap<_, usize> = HashMap::new();
        let mut elsewhere = HashSet::new();
        for p in all.iter().filter(|p| !finished(p)) {
            let o = owner(p);
            if !cut.contains(&o) {
                continue;
            }
            let stays = !gone.contains(p.metadata.uid.as_deref().unwrap_or_default());
            if stays && ready(p) {
                elsewhere.insert(o.clone());
            }
            *pods.entry(o).or_default() += 1;
        }
        let cut: Vec<_> = (cut.into_iter())
            .filter(|o| o.1 != "Job" && !elsewhere.contains(o))
            .collect();
        room.single = Some(cut.iter().filter(|o| pods.get(*o) <= Some(&1)).count());
        room.cut = Some(cut.len());
        room
    }

    /// What could not be read, in plain words.
    pub fn unread(&self) -> Vec<&'static str> {
        let a = self.around;
        let known = |n: &Node| n.metadata.name.as_deref() == Some(self.node);
        [
            (a.nodes.is_none(), "nodes"),
            (a.volumes.is_none(), "volumes"),
            (a.pods.is_none(), "pods of the other nodes"),
            // a list that lacks the node being drained can't be trusted for the others
            (
                a.nodes.as_ref().is_some_and(|l| !l.iter().any(known)),
                "incomplete list of nodes",
            ),
        ]
        .into_iter()
        .filter_map(|(bad, what)| bad.then_some(what))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn obj<T: serde::de::DeserializeOwned>(v: Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    fn node(name: &str, spec: Value, ready: &str) -> Node {
        obj(
            json!({"metadata": {"name": name, "labels": {"kubernetes.io/hostname": name, "disk": "ssd", "gen": "7"}}, "spec": spec,
            "status": {"allocatable": {"cpu": "2", "memory": "4Gi"}, "conditions": [{"type": "Ready", "status": ready}]}}),
        )
    }
    fn pod(name: &str, on: &str, spec: Value) -> Pod {
        let mut s = json!({"nodeName": on, "containers": [{"name": "c", "resources": {"requests": {"cpu": "500m", "memory": "1Gi"}}}]});
        s.as_object_mut()
            .unwrap()
            .extend(spec.as_object().unwrap().clone());
        let app = name.split('-').next().unwrap();
        obj(
            json!({"metadata": {"name": name, "namespace": "shop", "uid": name,
              "ownerReferences": [{"apiVersion": "apps/v1", "kind": "StatefulSet", "name": app, "uid": app, "controller": true}]},
            "spec": s, "status": {"phase": "Running", "conditions": [{"type": "Ready", "status": "True"}]}}),
        )
    }
    fn on(host: &str) -> Value {
        json!({"nodeSelectorTerms": [{"matchExpressions": [{"key": "kubernetes.io/hostname", "operator": "In", "values": [host]}]}]})
    }
    fn claim(name: &str, volume: Option<&str>) -> PersistentVolumeClaim {
        obj(
            json!({"metadata": {"name": name, "namespace": "shop"}, "spec": {"volumeName": volume}}),
        )
    }
    fn volume(name: &str, host: Option<&str>) -> PersistentVolume {
        obj(
            json!({"metadata": {"name": name}, "spec": {"nodeAffinity": host.map(|h| json!({"required": on(h)}))}}),
        )
    }
    fn with(claim: &str) -> Value {
        json!({"volumes": [{"name": "d", "persistentVolumeClaim": {"claimName": claim}}]})
    }
    fn around(nodes: Vec<Node>) -> Around {
        Around {
            nodes: Some(nodes),
            volumes: Some((
                vec![
                    claim("here", Some("pv-a")),
                    claim("there", Some("pv-b")),
                    claim("net", Some("pv-n")),
                    claim("new", None),
                    claim("odd", Some("pv-gone")),
                ],
                vec![
                    volume("pv-a", Some("a")),
                    volume("pv-b", Some("b")),
                    volume("pv-n", None),
                ],
            )),
            pods: Some(vec![]),
        }
    }
    const NO: fn(&Again) -> bool = |a| matches!(a, Again::No(_));

    #[test]
    fn a_volume_pinned_to_the_node_keeps_its_pod_from_starting_elsewhere() {
        let a = around(vec![
            node("a", json!({}), "True"),
            node("b", json!({}), "True"),
        ]);
        let p = Placement::new(&a, "a");
        let again = |spec: Value| p.again(&pod("db-0", "a", spec));
        assert_eq!(
            again(with("here")),
            Again::No("volume here unreachable from the other open nodes".into())
        );
        for free in ["there", "net", "new"] {
            assert_eq!(again(with(free)), Again::Yes, "{free}");
        }
        assert_eq!(again(with("odd")), Again::Unknown);
        assert_eq!(again(with("absent")), Again::Unknown);
        assert_eq!(
            again(json!({"volumes": [{"name": "e", "ephemeral": {}}]})),
            Again::Yes
        );
        let blind = Around {
            volumes: None,
            ..around(a.nodes.clone().unwrap())
        };
        let p = Placement::new(&blind, "a");
        assert_eq!(p.again(&pod("db-0", "a", with("here"))), Again::Unknown);
        assert_eq!(
            p.again(&pod("db-0", "a", json!({}))),
            Again::Yes,
            "no volume, nothing to read"
        );
        assert_eq!(p.unread(), ["volumes"]);
    }

    #[test]
    fn selectors_affinity_and_taints_against_the_other_open_nodes() {
        let taint = json!({"taints": [{"key": "gpu", "value": "yes", "effect": "NoSchedule"}]});
        let a = around(vec![node("a", json!({}), "True"), node("b", taint, "True")]);
        let p = Placement::new(&a, "a");
        let tol = |t: Value| json!({"tolerations": [t]});
        let plus = |mut v: Value| {
            v["tolerations"] = json!([{"operator": "Exists"}]);
            p.again(&pod("web-0", "a", v))
        };
        assert!(NO(&p.again(&pod("web-0", "a", json!({})))), "tainted");
        for t in [
            json!({"operator": "Exists"}),
            json!({"key": "gpu", "operator": "Exists"}),
            json!({"key": "gpu", "value": "yes", "effect": "NoSchedule"}),
        ] {
            assert_eq!(
                p.again(&pod("web-0", "a", tol(t.clone()))),
                Again::Yes,
                "{t}"
            );
        }
        for t in [
            json!({"key": "gpu", "value": "no"}),
            json!({"key": "gpu", "operator": "Exists", "effect": "NoExecute"}),
        ] {
            assert!(NO(&p.again(&pod("web-0", "a", tol(t.clone())))), "{t}");
        }
        let aff = |r: Value| json!({"affinity": {"nodeAffinity": {"requiredDuringSchedulingIgnoredDuringExecution": r}}});
        let term = |k: &str, op: &str, v: Value| {
            aff(
                json!({"nodeSelectorTerms": [{"matchExpressions": [{"key": k, "operator": op, "values": v}]}]}),
            )
        };
        for yes in [
            json!({"nodeSelector": {"disk": "ssd"}}),
            aff(on("b")),
            term("gen", "Gt", json!(["6"])),
            term("x", "DoesNotExist", Value::Null),
            term("disk", "NotIn", json!(["hdd"])),
        ] {
            assert_eq!(plus(yes.clone()), Again::Yes, "{yes}");
        }
        for no in [
            json!({"nodeSelector": {"disk": "hdd"}}),
            aff(on("a")),
            aff(json!({"nodeSelectorTerms": [{}]})),
            term("gen", "Lt", json!(["7"])),
            term("x", "Exists", Value::Null),
        ] {
            assert!(NO(&plus(no.clone())), "{no}");
        }
    }

    #[test]
    fn closed_and_unready_nodes_take_nothing() {
        let shut = json!({"unschedulable": true});
        let a = around(vec![
            node("a", json!({}), "True"),
            node("b", shut, "True"),
            node("c", json!({}), "Unknown"),
        ]);
        let p = Placement::new(&a, "a");
        assert_eq!(
            p.again(&pod("web-0", "a", json!({}))),
            Again::No("no other open node".into())
        );
        assert_eq!(p.room(&[], &[]).nodes, Some(0));
        let p = Around::default();
        let p = Placement::new(&p, "a");
        assert_eq!(p.again(&pod("web-0", "a", json!({}))), Again::Unknown);
        let web = pod("web-0", "a", json!({}));
        let r = p.room(&[&web], &[&web]);
        assert_eq!(
            (r.nodes, r.free, r.cut),
            (None, None, None),
            "unknown isn't zero"
        );
        assert_eq!(p.unread(), ["nodes", "volumes", "pods of the other nodes"]);
    }

    #[test]
    fn room_and_workloads_cut() {
        let mut a = around(vec![
            node("a", json!({}), "True"),
            node("b", json!({}), "True"),
        ]);
        let here = [
            pod("db-0", "a", json!({})),
            pod("web-0", "a", json!({})),
            pod("duo-0", "a", json!({})),
            pod("duo-1", "a", json!({})),
        ];
        let init =
            json!({"initContainers": [{"name": "i", "resources": {"requests": {"cpu": "1500m"}}}]});
        a.pods = Some(
            here.iter()
                .cloned()
                .chain([pod("web-1", "b", init)])
                .collect(),
        );
        let leaving: Vec<&Pod> = here.iter().collect();
        let r = Placement::new(&a, "a").room(&leaving, &leaving[1..]);
        assert_eq!(
            (r.moving, r.asked),
            (3, [1.5, 3.0 * 1024f64.powi(3)]),
            "a stuck pod takes no room"
        );
        assert_eq!(
            r.free,
            Some([0.5, 3.0 * 1024f64.powi(3)]),
            "the biggest init container counts"
        );
        assert_eq!(
            (r.cut, r.single),
            (Some(2), Some(1)),
            "db and duo; web has a pod on b"
        );
    }

    #[test]
    fn a_pod_needs_one_node_that_takes_it_and_has_room() {
        let taints = json!({"taints": [{"key": "control-plane", "effect": "NoSchedule"}]});
        let mut a = around(vec![
            node("a", json!({}), "True"),
            node("b", json!({}), "True"),
            node("c", json!({}), "True"),
            node("cp", taints, "True"),
        ]);
        // 1.5 free on b and on c, 2 on cp, which takes none of these pods
        a.pods = Some(vec![pod("x-0", "b", json!({})), pod("y-0", "c", json!({}))]);
        let p = Placement::new(&a, "a");
        let asks = |cpu: &str| {
            let c = json!([{"name": "c", "resources": {"requests": {"cpu": cpu}}}]);
            pod("big-0", "a", json!({"containers": c}))
        };
        assert_eq!(p.again(&asks("1500m")), Again::Yes);
        assert_eq!(
            p.again(&asks("1800m")),
            Again::No("not enough room on another open node".into()),
            "3 in total, but on two nodes"
        );
        let r = p.room(&[], &[&asks("1500m")]);
        assert_eq!((r.nodes, r.on), (Some(3), 2));
        assert_eq!(r.free.unwrap()[0], 3.0, "not the tainted node");
        a.pods = None;
        let p = Placement::new(&a, "a");
        assert_eq!(p.again(&asks("9")), Again::Yes, "said as unread");
        assert_eq!(p.unread(), ["pods of the other nodes"]);
    }
}
