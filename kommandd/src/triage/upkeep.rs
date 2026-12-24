//! Triage rules on what breaks nothing yet: backups, schedules, disks, routes that lead nowhere,
//! tools that were stopped, and what the cluster's own monitoring says. Pure, like `rules`.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::jiff::Timestamp;
use regex::Regex;
use serde_json::Value;

use super::cron;
use super::rules::{
    builtin_res, crd_res, link, names, plural, r, str_at, time_at, ArgoIndex, Incident, Link, Ref,
    Severity, Snapshot,
};
use super::steady;
use super::tools::{Alert, Disk};
use crate::apps::Workload;

/// A run this late didn't start: the controller looks at its schedules every 10 seconds.
const LATE_S: i64 = 600;
/// A route or a claim just made may come before what it needs.
const YOUNG_S: i64 = 120;
const FULL: f64 = 0.85;
const VERY_FULL: f64 = 0.95;

/// Tools whose stop shows nowhere else: the end of their controller's name, what they are called,
/// and what no longer happens.
const CONTROLLERS: [(&str, &str, &str); 11] = [
    (
        "trivy-operator",
        "Trivy Operator",
        "nothing new is scanned, and its reports only get older",
    ),
    (
        "kyverno-admission-controller",
        "Kyverno",
        "its policies are no longer applied to what is created",
    ),
    (
        "cert-manager",
        "cert-manager",
        "certificates are no longer renewed",
    ),
    ("velero", "Velero", "no backup is made"),
    ("k8up", "K8up", "no backup is made"),
    (
        "sealed-secrets",
        "Sealed Secrets",
        "new SealedSecrets are not opened",
    ),
    (
        "sealed-secrets-controller",
        "Sealed Secrets",
        "new SealedSecrets are not opened",
    ),
    (
        "external-secrets",
        "External Secrets",
        "secrets are no longer refreshed",
    ),
    (
        "argocd-application-controller",
        "Argo CD",
        "nothing is synced from git",
    ),
    ("alertmanager", "Alertmanager", "no alert is sent"),
    (
        "coredns",
        "CoreDNS",
        "names inside the cluster can't be looked up",
    ),
];

pub(super) fn rules(s: &Snapshot, now: i64, argo: &ArgoIndex, known: &[Incident]) -> Vec<Incident> {
    let mut out = Vec::new();
    for w in s.workloads.iter().filter(|w| w.kind == "CronJob") {
        out.extend(cronjob(w, now, argo, known));
    }
    out.extend(backups(s, now, argo));
    out.extend(volumes(s, argo));
    out.extend(disks(&s.found.disks, known));
    out.extend(routes(s, now, argo));
    out.extend(s.workloads.iter().filter_map(|w| stopped(w, argo)));
    // these tell of the past, or of a load: an alert on the same object is news
    let vague = |i: &&Incident| {
        steady::PAST.contains(&i.rule)
            || ["node_cpu", "probes_late", "restarts_often"].contains(&i.rule)
    };
    let told: Vec<&Incident> = known.iter().chain(&out).filter(|i| !vague(i)).collect();
    let alerts = alerts(&s.found.alerts, &told);
    out.extend(alerts);
    out
}

// ---- helpers -------------------------------------------------------------------------------

/// "2025-12-06 05:46 UTC"
pub(super) fn when(t: i64) -> String {
    let t = Timestamp::from_second(t).unwrap_or_default().to_string();
    format!("{} {} UTC", &t[..10], &t[11..16])
}

/// An incident about one object.
pub(super) fn about(
    rule: &'static str,
    severity: Severity,
    subject: Ref,
    title: String,
    cause: String,
    argo: Option<&ArgoIndex>,
) -> Incident {
    let mut chain = vec![link(subject.clone(), None)];
    chain.extend(argo.map(|a| a.links(&subject)).unwrap_or_default());
    let ns = subject.namespace.clone();
    Incident {
        id: format!(
            "{rule}:{}:{}/{}",
            subject.kind,
            ns.as_deref().unwrap_or(""),
            subject.name
        ),
        rule,
        severity,
        title,
        cause,
        subject,
        target: None,
        chain,
        count: 1,
        pods: Vec::new(),
        since: None,
        seen_only: false,
        due_to: None,
        reach: None,
        raw: String::new(),
        namespaces: ns.into_iter().collect(),
    }
}

// ---- schedules ------------------------------------------------------------------------------

/// Whether a CronJob saves something, by its name or its images: the cluster has no word for it.
fn is_backup(w: &Workload) -> bool {
    static WORDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)back-?up|bkup|bkp|(pg|my|mongo|sql|db)[-_]?dump|dumpall|restic|borg|pgbackrest|wal-g|barman|kopia|etcd-snapshot|\bdump\b")
            .unwrap()
    });
    // the registry and its folders name who made the image, not what it does
    let image = |i: &String| WORDS.is_match(i.rsplit('/').next().unwrap_or(i));
    // cleaning old backups, or checking them, saves nothing
    static NOT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)clean|prune|purge|delete|check|verif|monitor|restore|report").unwrap()
    });
    !NOT.is_match(&w.meta.name) && (WORDS.is_match(&w.meta.name) || w.images.iter().any(image))
}

/// For the cause of a failed run; empty when the CronJob isn't a backup.
pub(super) fn last_good_backup(workloads: &[&Workload], ns: &str, name: &str) -> String {
    let w = workloads
        .iter()
        .find(|w| w.kind == "CronJob" && w.meta.ns == ns && w.meta.name == name);
    match w.filter(|w| is_backup(w)) {
        None => String::new(),
        Some(w) => format!(" {}", good(w.runs.last_good)),
    }
}

fn good(at: Option<i64>) -> String {
    match at {
        Some(t) => format!("The last good backup is from {}.", when(t)),
        None => "The cluster has no record of a good backup.".into(),
    }
}

fn cronjob(w: &Workload, now: i64, argo: &ArgoIndex, known: &[Incident]) -> Option<Incident> {
    let name = &w.meta.name;
    let subject = r("CronJob", builtin_res("CronJob"), Some(&w.meta.ns), name);
    let backup = is_backup(w);
    if w.suspended {
        let ran = match w.runs.last {
            Some(t) => format!(
                "Its last run was on {}. {}",
                when(t),
                good(w.runs.last_good)
            ),
            None => "The cluster has no record of any run.".into(),
        };
        return backup.then(|| {
            let cause = format!("The backup {name} is suspended: it no longer runs. {ran}");
            about(
                "backup_off",
                Severity::Warning,
                subject,
                format!("{name} is suspended"),
                cause,
                Some(argo),
            )
        });
    }
    let schedule = w.schedule.as_deref()?;
    let from = w.runs.last.or(w.meta.created)?;
    let waits = w.runs.forbid && !w.runs.active.is_empty();
    let runs = if waits { 2 } else { 1 }; // one run longer than its interval is not a stuck one
    let zone = w.runs.zone.as_deref();
    let (due, doubt) = cron::due(schedule, zone, from, w.runs.last, runs)?;
    if due + doubt + LATE_S < now {
        let why = match w.runs.active.first() {
            Some(j) if waits => format!(
                "The run {j} is still going, and the next ones wait for it (concurrencyPolicy: Forbid)."
            ),
            _ => match w.runs.last {
                Some(t) => format!("Nothing has started since {}.", when(t)),
                None => "It has never run.".into(),
            },
        };
        let good = if backup {
            format!(" {}", good(w.runs.last_good))
        } else {
            String::new()
        };
        let mut i = about(
            "cron_missed",
            Severity::Warning,
            subject,
            format!("{name} did not run when planned"),
            format!(
                "The CronJob {name} should have run on {} ({schedule}). {why}{good}",
                when(due)
            ),
            Some(argo),
        );
        i.since = Some(due);
        return Some(i);
    }
    // it runs, and nothing good comes out: its failed Jobs may be gone already
    let last = w.runs.last.filter(|_| backup && w.runs.active.is_empty())?;
    let told = known
        .iter()
        .any(|i| i.rule == "job_failed" && i.chain.iter().any(|l| l.obj == subject));
    let since = w.runs.last_good.or(w.meta.created)?;
    // two runs without a good one: the last may only just have ended
    let (second, doubt) = cron::due(schedule, zone, since, Some(last), 2)?;
    if told || last + LATE_S > now || second + doubt > last {
        return None;
    }
    Some(about(
        "backup_failed",
        Severity::Warning,
        subject,
        format!("{name} runs without succeeding"),
        format!(
            "The backup {name} last ran on {} and did not succeed. {}",
            when(last),
            good(w.runs.last_good)
        ),
        Some(argo),
    ))
}

// ---- backup tools ---------------------------------------------------------------------------

/// A Job that K8up made for one of its Backups.
pub(super) fn owned_by_a_backup(j: &Job) -> bool {
    j.metadata
        .owner_references
        .iter()
        .flatten()
        .any(|o| o.api_version.starts_with("k8up.io/"))
}

/// A CRD object as something the UI can open.
fn custom(o: &Value, kind: &str, plural: &str) -> Ref {
    r(
        kind,
        crd_res(o, plural).as_deref(),
        str_at(o, "/metadata/namespace"),
        str_at(o, "/metadata/name").unwrap_or("?"),
    )
}

/// How one backup ended: `Some(Ok)`, `Some(Err(why))`, or `None` while it runs.
type Ended = Option<Result<(), String>>;
/// (when, the object, how it ended)
type Run<'a> = (i64, &'a Value, Result<(), String>);

fn condition<'a>(o: &'a Value, kind: &str) -> Option<&'a Value> {
    o.pointer("/status/conditions")?
        .as_array()?
        .iter()
        .find(|c| c["type"] == kind)
}

fn velero(o: &Value) -> Ended {
    let count = |p: &str| o.pointer(p).and_then(Value::as_i64).unwrap_or(0);
    let phase = str_at(o, "/status/phase")?;
    let why = || {
        str_at(o, "/status/failureReason")
            .or_else(|| {
                o.pointer("/status/validationErrors/0")
                    .and_then(Value::as_str)
            })
            .map(Into::into)
            .unwrap_or_else(|| plural(count("/status/errors"), "error", "errors"))
    };
    match phase {
        "Completed" => Some(Ok(())),
        "PartiallyFailed" => Some(Err(format!("only partly saved, {}", why()))),
        "Failed" | "FailedValidation" => Some(Err(why())),
        _ => None,
    }
}

fn k8up(o: &Value) -> Ended {
    let c = condition(o, "Completed").filter(|c| c["status"] == "True")?;
    Some(match str_at(c, "/reason") {
        Some("Failed") => Err(str_at(c, "/message").unwrap_or("its job failed").into()),
        _ => Ok(()),
    })
}

fn cnpg(o: &Value) -> Ended {
    match str_at(o, "/status/phase")? {
        "completed" => Some(Ok(())),
        "failed" => Some(Err(str_at(o, "/status/error")
            .unwrap_or("no reason given")
            .into())),
        _ => None,
    }
}

fn snapshot(o: &Value) -> Ended {
    if o.pointer("/status/readyToUse") == Some(&Value::Bool(true)) {
        return Some(Ok(()));
    }
    str_at(o, "/status/error/message").map(|m| Err(m.into()))
}

struct Tool {
    name: &'static str,
    /// Where `Found::objects` has its backups.
    key: &'static str,
    kind: &'static str,
    plural: &'static str,
    ended: fn(&Value) -> Ended,
    /// What a backup is one of: only the last of a series counts.
    series: &'static [&'static str],
}

const TOOLS: [Tool; 4] = [
    Tool {
        name: "Velero",
        key: "velero.io/Backup",
        kind: "Backup",
        plural: "backups",
        ended: velero,
        series: &["/metadata/labels/velero.io~1schedule-name"],
    },
    Tool {
        name: "K8up",
        key: "k8up.io/Backup",
        kind: "Backup",
        plural: "backups",
        ended: k8up,
        series: &["/metadata/ownerReferences/0/name"],
    },
    Tool {
        name: "CloudNativePG",
        key: "postgresql.cnpg.io/Backup",
        kind: "Backup",
        plural: "backups",
        ended: cnpg,
        series: &["/spec/cluster/name"],
    },
    Tool {
        name: "Volume snapshot",
        key: "snapshot.storage.k8s.io/VolumeSnapshot",
        kind: "VolumeSnapshot",
        plural: "volumesnapshots",
        ended: snapshot,
        series: &["/spec/source/persistentVolumeClaimName"],
    },
];

fn backups(s: &Snapshot, now: i64, argo: &ArgoIndex) -> Vec<Incident> {
    let mut out = Vec::new();
    let objects = |k: &str| {
        s.found
            .objects
            .get(k)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    for t in &TOOLS {
        // (namespace, series) → its backups that ended
        let mut series: BTreeMap<(&str, &str), Vec<Run>> = BTreeMap::new();
        for o in objects(t.key) {
            let (Some(at), Some(end)) = (time_at(o, "/metadata/creationTimestamp"), (t.ended)(o))
            else {
                continue;
            };
            let of = t.series.iter().find_map(|p| str_at(o, p)).unwrap_or("");
            let ns = str_at(o, "/metadata/namespace").unwrap_or("");
            series.entry((ns, of)).or_default().push((at, o, end));
        }
        for ((_, of), mut l) in series {
            l.sort_by_key(|x| std::cmp::Reverse(x.0));
            let Some((at, o, Err(why))) = l.first() else {
                continue;
            };
            let last_good = l.iter().find(|x| x.2.is_ok()).map(|x| x.0);
            let subject = custom(o, t.kind, t.plural);
            let what = if of.is_empty() {
                subject.name.clone()
            } else {
                of.to_string()
            };
            let mut i = about(
                "backup_failed",
                Severity::Warning,
                subject,
                format!("{}: backup of {what} failed", t.name),
                format!(
                    "The last backup failed: {}. {}",
                    why.trim_end_matches('.'),
                    good(last_good)
                ),
                Some(argo),
            );
            // the same incident from one failed run to the next
            i.id = format!(
                "backup_failed:{}:{}/{what}",
                t.name,
                i.subject.namespace.as_deref().unwrap_or("")
            );
            i.since = Some(*at);
            i.raw = why.clone();
            out.push(i);
        }
    }

    for o in objects("velero.io/BackupStorageLocation") {
        if str_at(o, "/status/phase") != Some("Unavailable") {
            continue;
        }
        let subject = custom(o, "BackupStorageLocation", "backupstoragelocations");
        let why = str_at(o, "/status/message").unwrap_or("Velero gives no reason");
        let mut i = about(
            "backup_failed",
            Severity::Critical,
            subject.clone(),
            format!("Velero can't reach its storage {}", subject.name),
            format!(
                "No backup can be written or restored there: {}.",
                why.trim_end_matches('.')
            ),
            Some(argo),
        );
        i.raw = why.into();
        out.push(i);
    }
    for (key, kind, plural, tool, off, last) in [
        (
            "velero.io/Schedule",
            "Schedule",
            "schedules",
            "Velero",
            "/spec/paused",
            "/status/lastBackup",
        ),
        (
            "postgresql.cnpg.io/ScheduledBackup",
            "ScheduledBackup",
            "scheduledbackups",
            "CloudNativePG",
            "/spec/suspend",
            "/status/lastScheduleTime",
        ),
    ] {
        for o in objects(key) {
            let subject = custom(o, kind, plural);
            let name = subject.name.clone();
            let ran = time_at(o, last);
            if o.pointer(off) == Some(&Value::Bool(true)) {
                let ran = ran.map_or("The cluster has no record of any run.".into(), |t| {
                    format!("Its last run was on {}.", when(t))
                });
                let cause =
                    format!("The {tool} schedule {name} is paused: it no longer runs. {ran}");
                out.push(about(
                    "backup_off",
                    Severity::Warning,
                    subject,
                    format!("{name} is paused"),
                    cause,
                    Some(argo),
                ));
                continue;
            }
            let Some(from) = ran.or(time_at(o, "/metadata/creationTimestamp")) else {
                continue;
            };
            let schedule = str_at(o, "/spec/schedule").unwrap_or("");
            let Some(due) = cron::next(schedule, None, from).filter(|d| d + LATE_S < now) else {
                continue;
            };
            let refused = o
                .pointer("/status/validationErrors/0")
                .and_then(Value::as_str);
            let why = match (refused, ran) {
                (Some(e), _) => {
                    format!("{tool} refuses the schedule: {}.", e.trim_end_matches('.'))
                }
                (None, Some(t)) => format!("Nothing has started since {}.", when(t)),
                (None, None) => "It has never run.".into(),
            };
            let mut i = about(
                "cron_missed",
                Severity::Warning,
                subject,
                format!("{name} did not run when planned"),
                format!(
                    "The {tool} schedule {name} should have run on {} ({schedule}). {why}",
                    when(due)
                ),
                Some(argo),
            );
            i.since = Some(due);
            out.push(i);
        }
    }
    for o in objects("postgresql.cnpg.io/Cluster") {
        let Some(c) = condition(o, "ContinuousArchiving").filter(|c| c["status"] == "False") else {
            continue;
        };
        let subject = custom(o, "Cluster", "clusters");
        let why = str_at(c, "/message").unwrap_or("no reason given");
        let mut i = about(
            "backup_failed",
            Severity::Warning,
            subject.clone(),
            format!("{}: its changes are not archived", subject.name),
            format!(
                "PostgreSQL can't archive its log (WAL): the database can't be restored to a point after its last backup, and the log fills the volume. {}.",
                why.trim_end_matches('.')
            ),
            Some(argo),
        );
        i.since = time_at(c, "/lastTransitionTime");
        i.raw = why.into();
        out.push(i);
    }
    out
}

// ---- storage --------------------------------------------------------------------------------

fn volumes(s: &Snapshot, argo: &ArgoIndex) -> Vec<Incident> {
    let mut out = Vec::new();
    for c in s.claims.iter().filter(|c| c.phase == "Lost") {
        let name = &c.meta.name;
        out.push(about(
            "volume_lost",
            Severity::Critical,
            r("PersistentVolumeClaim", builtin_res("PersistentVolumeClaim"), Some(&c.meta.ns), name),
            format!("{name} lost its volume"),
            format!("The volume the claim {name} was bound to no longer exists: its data can't be reached."),
            Some(argo),
        ));
    }
    for o in s
        .found
        .objects
        .get("longhorn.io/Volume")
        .into_iter()
        .flatten()
    {
        let (severity, word, why) = match str_at(o, "/status/robustness") {
            Some("faulted") => (
                Severity::Critical,
                "faulted",
                "no usable copy of its data is left",
            ),
            Some("degraded") => (
                Severity::Warning,
                "degraded",
                "it has fewer copies than asked: one more failure could lose data",
            ),
            _ => continue,
        };
        let volume = custom(o, "Volume", "volumes");
        let ns = str_at(o, "/status/kubernetesStatus/namespace");
        let claim = str_at(o, "/status/kubernetesStatus/pvcName").filter(|_| ns.is_some());
        let mut i = match claim {
            Some(c) => {
                let subject = r(
                    "PersistentVolumeClaim",
                    builtin_res("PersistentVolumeClaim"),
                    ns,
                    c,
                );
                about(
                    "volume_degraded",
                    severity,
                    subject,
                    format!("{c} is {word}"),
                    format!("Longhorn says the volume of {c} is {word}: {why}."),
                    Some(argo),
                )
            }
            None => about(
                "volume_degraded",
                severity,
                volume.clone(),
                format!("{} is {word}", volume.name),
                format!("Longhorn says this volume is {word}: {why}."),
                Some(argo),
            ),
        };
        if claim.is_some() {
            i.chain.insert(
                1,
                Link {
                    obj: volume,
                    note: Some("its volume".into()),
                },
            );
        }
        out.push(i);
    }
    out
}

/// `full`: "91 % full", and whether it is its files or its bytes.
fn full(d: &Disk) -> Option<(Severity, String)> {
    let (used, what) = if d.inodes > d.bytes {
        (d.inodes, "of its files (inodes)")
    } else {
        (d.bytes, "of its space")
    };
    let severity = match used {
        u if u >= VERY_FULL => Severity::Critical,
        u if u >= FULL => Severity::Warning,
        _ => return None,
    };
    Some((severity, format!("{:.0} % {what} is used", used * 100.0)))
}

fn disks(disks: &[Disk], known: &[Incident]) -> Vec<Incident> {
    let mut out = Vec::new();
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    for d in disks {
        let Some((severity, used)) = full(d) else {
            continue;
        };
        let size = format!("{:.0} GB", d.capacity as f64 / 1e9);
        let Some((ns, claim)) = &d.claim else {
            // the kubelet says it itself, and already evicts pods
            if known
                .iter()
                .any(|i| i.rule == "node_pressure" && i.subject.name == d.node)
            {
                continue;
            }
            let shared: Vec<String> = disks
                .iter()
                .filter(|c| c.node == d.node && on_node_disk(c, disks))
                .filter_map(|c| c.claim.as_ref().map(|(_, n)| n.clone()))
                .collect();
            let also = if shared.is_empty() {
                String::new()
            } else {
                format!(" These claims are on the same disk: {}.", names(&shared))
            };
            out.push(about(
                "disk_full",
                severity,
                r("Node", builtin_res("Node"), None, &d.node),
                format!("{}: disk almost full", d.node),
                format!("{used} on the {size} disk of {}. Kubernetes starts to evict pods when less than 10 % is left.{also}", d.node),
                None,
            ));
            continue;
        };
        // mounted on several nodes, it is still one volume
        if on_node_disk(d, disks) || !seen.insert((ns, claim)) {
            continue;
        }
        out.push(about(
            "volume_full",
            severity,
            r(
                "PersistentVolumeClaim",
                builtin_res("PersistentVolumeClaim"),
                Some(ns),
                claim,
            ),
            format!("{claim} is almost full"),
            format!("{used} on the {size} volume of {claim}."),
            None,
        ));
    }
    out
}

/// A claim kept in a folder of its node (local-path, hostPath): its figures are the node's.
fn on_node_disk(d: &Disk, all: &[Disk]) -> bool {
    d.claim.is_some()
        && all
            .iter()
            .any(|n| n.claim.is_none() && n.node == d.node && n.capacity == d.capacity)
}

// ---- routes ---------------------------------------------------------------------------------

fn routes(s: &Snapshot, now: i64, argo: &ArgoIndex) -> Vec<Incident> {
    let mut out = Vec::new();
    if s.services.is_empty() {
        return out;
    }
    for rt in s
        .routes
        .iter()
        .filter(|x| x.meta.created.is_none_or(|t| now - t > YOUNG_S))
    {
        let name = &rt.meta.name;
        let host = rt.hosts.first().unwrap_or(name);
        // the worst of its Services speaks for the route
        let dead = rt.services.iter().filter_map(|(ns, svc)| {
            let found = s
                .services
                .iter()
                .find(|x| &x.meta.ns == ns && &x.meta.name == svc);
            match found {
                None => Some((
                    Severity::Critical,
                    ns,
                    svc,
                    "not found",
                    format!("the Service {svc}, which does not exist in {ns}"),
                )),
                Some(x) if x.meta.created.is_some_and(|t| now - t <= YOUNG_S) => None,
                Some(x) => x.dangling(&s.workloads, &s.pods).then(|| {
                    (
                        Severity::Warning,
                        ns,
                        svc,
                        "matches no pod",
                        format!("the Service {svc}, whose selector matches no pod and no workload"),
                    )
                }),
            }
        });
        let Some((severity, ns, svc, note, why)) = dead.min_by_key(|x| x.0) else {
            continue;
        };
        let mut i = about(
            "route_dead",
            severity,
            r(&rt.kind, rt.res.as_deref(), Some(&rt.meta.ns), name),
            format!("{host} leads nowhere"),
            format!("The {} {name} sends {host} to {why}.", rt.kind),
            Some(argo),
        );
        i.chain.insert(
            1,
            link(
                r("Service", builtin_res("Service"), Some(ns), svc),
                Some(note.into()),
            ),
        );
        out.push(i);
    }
    out
}

// ---- tools ----------------------------------------------------------------------------------

fn stopped(w: &Workload, argo: &ArgoIndex) -> Option<Incident> {
    if !matches!(w.kind, "Deployment" | "StatefulSet") || w.replicas?.1 != 0 {
        return None;
    }
    let name = &w.meta.name;
    let (_, tool, lost) = CONTROLLERS.iter().find(|(end, ..)| {
        name.strip_suffix(end)
            .is_some_and(|before| before.is_empty() || before.ends_with('-'))
    })?;
    Some(about(
        "tool_stopped",
        Severity::Warning,
        r(w.kind, builtin_res(w.kind), Some(&w.meta.ns), name),
        format!("{tool} is stopped"),
        format!("{name} is set to 0 replicas: {lost}."),
        Some(argo),
    ))
}

// ---- alerts ---------------------------------------------------------------------------------

/// Labels that name an object, and its kind.
const ALERT_OBJECTS: [(&str, &str); 9] = [
    ("pod", "Pod"),
    ("deployment", "Deployment"),
    ("statefulset", "StatefulSet"),
    ("daemonset", "DaemonSet"),
    ("cronjob", "CronJob"),
    ("job_name", "Job"),
    ("persistentvolumeclaim", "PersistentVolumeClaim"),
    ("horizontalpodautoscaler", "HorizontalPodAutoscaler"),
    ("node", "Node"),
];

/// An alert and the object it names.
type Fired<'a> = (&'a Alert, Option<Ref>);

fn alerts(alerts: &[Alert], told: &[&Incident]) -> Vec<Incident> {
    let object = |a: &Alert| {
        ALERT_OBJECTS.iter().find_map(|(label, kind)| {
            let ns = (*kind != "Node").then(|| a.label("namespace")).flatten();
            (*kind == "Node" || ns.is_some()).then_some(())?;
            Some(r(kind, builtin_res(kind), ns, a.label(label)?))
        })
    };
    // Triage says it already, with its cause
    let known = |o: &Ref| {
        told.iter()
            .any(|i| i.pods.contains(o) || i.subject == *o || i.chain.iter().any(|l| l.obj == *o))
    };
    let mut by: BTreeMap<(&str, &str), Vec<Fired>> = BTreeMap::new();
    for a in alerts {
        let o = object(a);
        if a.severity().is_none() || o.as_ref().is_some_and(known) {
            continue;
        }
        by.entry((
            a.label("alertname").unwrap_or("?"),
            a.label("namespace").unwrap_or(""),
        ))
        .or_default()
        .push((a, o));
    }
    by.into_iter()
        .filter_map(|((name, ns), l)| {
            let severity = l.iter().filter_map(|(a, _)| a.severity()).min()?;
            let ns = Some(ns).filter(|n| !n.is_empty());
            let mut objs: Vec<Ref> = l.iter().filter_map(|(_, o)| o.clone()).collect();
            objs.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
            objs.dedup();
            let text = l.iter().find_map(|(a, _)| a.text.as_deref());
            let mut cause = match text {
                Some(t) => format!("{}.", t.trim().trim_end_matches('.')),
                None => format!("The alert {name} fires; its rule, in your monitoring, says why."),
            };
            if l.len() > 1 {
                cause.push_str(&format!(" It fires {} times.", l.len()));
            }
            let subject = match &objs[..] {
                [one] => one.clone(),
                _ => r("Alert", None, ns, name),
            };
            let mut i = about(
                "alert",
                severity,
                subject,
                format!("Alert {name}"),
                cause,
                None,
            );
            i.id = format!("alert:{name}:{}", ns.unwrap_or(""));
            if objs.len() > 1 {
                i.chain
                    .extend(objs.into_iter().take(5).map(|o| link(o, None)));
            }
            i.since = l.iter().filter_map(|(a, _)| a.since).min();
            i.namespaces = ns.map(Into::into).into_iter().collect();
            Some(i)
        })
        .collect()
}
