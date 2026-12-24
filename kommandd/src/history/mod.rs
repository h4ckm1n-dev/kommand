//! Chronologie: what changed, and when.
//!
//! The recorder listens to the triage session's watches (`triage::follow` hands it every object it
//! gets) and writes each meaningful change to `history.db` with the diff that undoes it.
//! `rebuild` adds what the cluster and git still know of the hours nobody recorded.
//!
//! Recording goes on with no view open (`record = "always"`), for the contexts looked at in the
//! last `KEEP`: a history with holes wherever nobody was looking would answer nothing. What it
//! costs the API server is one watch per kind (24, reopened every 5 minutes) and one `GET /version`
//! every 15 s, without which a frozen network looks like a quiet cluster; the rules then run every
//! 30 s only. An idle session whose login has expired is closed: a login page
//! must not open by itself.
//!
//! Only what is certain is written: an author when managedFields proves it, a time when someone
//! was watching. Otherwise no author, and the two times between which it happened. After a sleep
//! or a failed write, a time counts as recorded again only once every kind was listed anew.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

pub mod clean;
pub mod rebuild;
pub mod store;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::api::{
    autoscaling::v2::HorizontalPodAutoscaler,
    core::v1::{Node, Pod},
};
use kube::api::DynamicObject;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Notify};

use crate::apps::{own_group, App};
use crate::config::{HistorySettings, Record};
use crate::objects::{api_failure, api_for, not_found, plain, API_TIMEOUT};
use crate::server::{bad_request, failure, find_resource, AppState};
use crate::triage::rules::{builtin_res, crd_res, str_at, workload};
use crate::triage::steady::{self, Moment, Started, What};
use crate::triage::{now_s, Session, SourceState, MAX_WAIT};
use clean::{Change, Marks, Masker};
use rebuild::{Commit, Gathered, Git, Past};
use store::{Known, Light, New, NodeRow, Store, Writer, QUIET, TEMPLATE};

/// A context nobody looked at for this long is no longer recorded.
const KEEP: i64 = 7 * 86400;
/// An object that changes more often than this in an hour (a controller's status kept in a
/// ConfigMap) is then written every `BUSY_EVERY` only, with the net change.
const BUSY: u32 = 12;
const BUSY_EVERY: i64 = 300;
/// Busy objects held at once; beyond, the next change of the object catches up.
const HELD_MAX: usize = 500;
/// An event's count is written this often at most.
const EVENT_EVERY: i64 = 60;
/// The recorded range is written this often, and its end is never claimed beyond.
const RANGE_EVERY: i64 = 60;
/// The recorder's clock.
pub const TICK: Duration = Duration::from_secs(15);
/// More than this since the cluster last answered: the Mac slept or the network was cut, and what
/// comes next may date from then.
const GAP: i64 = 60;
/// After a failed write, tried again after this long, then twice as long each time.
const RETRY: i64 = 60;
/// Between two full lists asked by a network that comes and goes: doubles each time, up to the second,
/// after which a new cut counts as the first.
const RELIST: (i64, i64) = (15, 300);
const RETRY_MAX: i64 = 1800;
const MESSAGE_MAX: usize = 400;
const DIFF_MAX: usize = 1024 * 1024;

// ---- the history of every context ---------------------------------------------------------------

struct Rebuilt {
    at: Option<Instant>,
    running: bool,
    past: Arc<Vec<Past>>,
    notes: Vec<String>,
    /// In a row, of a part of it.
    failures: u32,
}

pub struct History {
    pub store: Store,
    masker: Masker,
    settings: RwLock<HistorySettings>,
    /// Counted each time recording stops or starts again: a recorder of before writes no more.
    epoch: AtomicU64,
    git: Git,
    revs: Mutex<HashMap<String, watch::Sender<u64>>>,
    dirty: Mutex<HashSet<String>>,
    wrote: Notify,
    full: Notify,
    /// Why the last write failed.
    error: Mutex<Option<String>>,
    /// Counted, with when what was lost began: every recorder must catch up.
    failures: AtomicU64,
    failed_at: Mutex<Vec<(u64, i64)>>,
    rebuilt: Mutex<HashMap<String, Rebuilt>>,
}

impl History {
    /// `key`: of the marks; it must not be kept in `dir`.
    pub fn open(dir: &Path, key: &[u8], settings: HistorySettings) -> anyhow::Result<Arc<History>> {
        let masker = Masker::new(key);
        let max = settings.max_mb as u64 * 1024 * 1024;
        let store = Store::open(dir, max, &masker.digest("fingerprint"))?;
        if !settings.git {
            let _ = std::fs::remove_dir_all(dir.join("git"));
        }
        Ok(Arc::new(History {
            store,
            masker,
            git: Git::new(dir.join("git")),
            settings: RwLock::new(settings),
            epoch: AtomicU64::new(0),
            revs: Mutex::default(),
            dirty: Mutex::default(),
            wrote: Notify::new(),
            full: Notify::new(),
            error: Mutex::default(),
            failures: AtomicU64::new(0),
            failed_at: Mutex::default(),
            rebuilt: Mutex::default(),
        }))
    }

    pub fn settings(&self) -> HistorySettings {
        self.settings.read().unwrap().clone()
    }

    fn git(&self) -> Option<&Git> {
        self.settings().git.then_some(&self.git)
    }

    /// New settings, at once. True when recording stopped or started again: the sessions open must start anew.
    pub fn set(&self, new: HistorySettings) -> anyhow::Result<bool> {
        self.store.limit(new.max_mb as u64 * 1024 * 1024)?;
        let old = std::mem::replace(&mut *self.settings.write().unwrap(), new.clone());
        if old.git != new.git {
            if !new.git {
                let _ = std::fs::remove_dir_all(&self.git.dir);
            }
            for r in self.rebuilt.lock().unwrap().values_mut() {
                r.at = None;
            }
        }
        let turned = (old.record == Record::Off) != (new.record == Record::Off);
        if turned {
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
        Ok(turned)
    }

    /// The writer's clock (one transaction a second at most) and the hourly clean-up.
    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                me.wrote.notified().await;
                tokio::time::sleep(Duration::from_secs(1)).await;
                me.flush();
            }
        });
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                let h = me.clone();
                let r = tokio::task::spawn_blocking(move || h.clean_up(now_s())).await;
                if let Ok(Err(e)) = r {
                    tracing::warn!("history: cleanup failed: {e:#}");
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(3600)) => {}
                    _ = me.full.notified() => tokio::time::sleep(Duration::from_secs(5)).await,
                }
            }
        });
    }

    /// Retention: old changes, contexts no longer used, repositories no longer read.
    pub fn clean_up(&self, now: i64) -> anyhow::Result<()> {
        match self.git() {
            Some(g) => g.sweep(),
            // a read under way when it was turned off may have made it again
            None => drop(std::fs::remove_dir_all(&self.git.dir)),
        }
        self.store.forget_unused(self.cutoff(now).min(now - KEEP))?;
        self.store.purge(self.cutoff(now))
    }

    fn cutoff(&self, now: i64) -> i64 {
        now - self.settings().days as i64 * 86400
    }

    /// Writes what is pending, then wakes the views of the contexts it is about.
    pub fn flush(&self) {
        let r = self.store.commit();
        self.note(r);
        let dirty = std::mem::take(&mut *self.dirty.lock().unwrap());
        for ctx in dirty {
            self.bump(&ctx);
        }
    }

    fn rev(&self, ctx: &str) -> watch::Receiver<u64> {
        let mut revs = self.revs.lock().unwrap();
        // from the clock, as triage's: a `since` of another run never matches
        let new = || watch::channel(now_s() as u64 * 1000).0;
        revs.entry(ctx.into()).or_insert_with(new).subscribe()
    }

    fn bump(&self, ctx: &str) {
        self.rev(ctx);
        if let Some(tx) = self.revs.lock().unwrap().get(ctx) {
            tx.send_modify(|r| *r += 1);
        }
    }

    fn touch(&self, ctx: &str) {
        self.dirty.lock().unwrap().insert(ctx.into());
        self.wrote.notify_one();
    }

    fn note(&self, r: anyhow::Result<()>) {
        let mut error = self.error.lock().unwrap();
        match r {
            Ok(()) => *error = None,
            Err(e) => {
                let hint = if store::damaged(&e) {
                    format!(
                        " (move {} away, then restart kommandd)",
                        self.store.path.display()
                    )
                } else {
                    String::new()
                };
                let e = format!("{e:#}{hint}");
                if error.as_ref() != Some(&e) {
                    tracing::warn!("history: write failed: {e}");
                }
                *error = Some(e);
                let n = self.failures.fetch_add(1, Ordering::SeqCst) + 1;
                let mut at = self.failed_at.lock().unwrap();
                at.push((n, self.store.began().min(now_s())));
                let extra = at.len().saturating_sub(64);
                at.drain(..extra);
                self.full.notify_one();
            }
        }
    }

    /// Someone looks at this context.
    pub fn used(&self, ctx: &str) {
        if self.settings().record != Record::Off {
            let r = self.store.used(ctx, now_s());
            self.note(r);
            self.wrote.notify_one();
        }
    }

    /// The contexts to record at startup.
    pub fn recent(&self) -> Vec<String> {
        match self.settings().record {
            Record::Always => self.store.used_since(now_s() - KEEP).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    pub fn recorder(self: &Arc<Self>, ctx: &str) -> Option<Recorder> {
        let epoch = self.epoch.load(Ordering::SeqCst); // before the settings: a change in between retires it
        if self.settings().record == Record::Off {
            return None;
        }
        self.note(self.store.know(ctx, now_s()));
        let last = self.store.last_recorded(ctx).unwrap_or_default();
        Some(Recorder {
            hist: self.clone(),
            epoch,
            ctx: ctx.into(),
            cluster: Default::default(),
            address: String::new(),
            health: Mutex::new(Health {
                failures: self.failures.load(Ordering::SeqCst),
                broken: None,
                delay: RETRY,
                followed: HashSet::new(),
                waiting: HashSet::new(),
                lost: HashMap::new(),
            }),
            relist: watch::channel(0).0,
            seen: Mutex::default(),
            held: Mutex::default(),
            clock: Mutex::new(Clock {
                last_ok: last,
                range: None,
                written: 0,
                cut: false,
                doubt: None,
                again: false,
                listed: 0,
                wait: 0,
            }),
        })
    }

    fn past(&self, ctx: &str) -> (Arc<Vec<Past>>, Vec<String>, bool) {
        match self.rebuilt.lock().unwrap().get(ctx) {
            Some(r) => (r.past.clone(), r.notes.clone(), r.running),
            None => Default::default(),
        }
    }

    /// Rebuilds in the background what is too old; the view is woken when it is there.
    fn refresh(self: &Arc<Self>, ctx: &str, client: kube::Client, session: &Arc<Session>) {
        // Argo CD's apps come first: their syncs are read from the session
        if !session.inner.argo_known() {
            return;
        }
        {
            let mut all = self.rebuilt.lock().unwrap();
            let r = all.entry(ctx.into()).or_insert_with(|| Rebuilt {
                at: None,
                running: false,
                past: Arc::default(),
                notes: Vec::new(),
                failures: 0,
            });
            // a part that failed is no answer to keep: tried again soon, then less and less
            let fresh = match r.failures {
                0 => rebuild::FRESH,
                n => rebuild::FRESH.min(Duration::from_secs(15 << n.min(5))),
            };
            if r.running || r.at.is_some_and(|t| t.elapsed() < fresh) {
                return;
            }
            r.running = true;
        }
        let argo = session
            .inner
            .with_apps(|_, argo| argo.values().cloned().collect::<Vec<_>>());
        let (me, ctx) = (self.clone(), ctx.to_string());
        tokio::spawn(async move {
            let cutoff = me.cutoff(now_s());
            let Gathered { past, notes } =
                rebuild::gather(client, &me.masker, &ctx, &argo, me.git(), cutoff).await;
            {
                let failed = notes.iter().any(|n| !n.contains(rebuild::SENDS_FILES));
                let mut all = me.rebuilt.lock().unwrap();
                let before = all.get(&ctx).map_or(0, |r| r.failures);
                let r = Rebuilt {
                    at: Some(Instant::now()),
                    running: false,
                    past: Arc::new(past),
                    notes,
                    failures: if failed { before + 1 } else { 0 },
                };
                all.insert(ctx.clone(), r);
            }
            me.bump(&ctx);
        });
    }
}

// ---- who did it --------------------------------------------------------------------------------

/// What kind of author a field manager is: "argo", "helm", "person", "controller" or "tool".
pub fn who(manager: &str) -> &'static str {
    let m = manager.to_lowercase();
    if m.contains("argocd") || m.contains("argo cd") {
        "argo"
    } else if m.starts_with("helm") {
        "helm"
    } else if m.starts_with("kubectl")
        || m.starts_with("kommandd")
        || [
            "k9s",
            "node-fetch",
            "mozilla",
            "lens",
            "freelens",
            "openlens",
            "headlamp",
        ]
        .contains(&m.as_str())
    {
        "person"
    } else if [
        "k3s",
        "k0s",
        "rke2",
        "kubelet",
        "cainjector",
        "horizontal-pod-autoscaler",
    ]
    .contains(&m.as_str())
        || [
            "kube-",
            "cert-manager",
            "traefik",
            "kyverno",
            "cloud-",
            "vpa-",
        ]
        .iter()
        .any(|p| m.starts_with(p))
        || m.contains("controller")
        || m.contains("operator")
    {
        "controller"
    } else {
        "tool"
    }
}

struct Manager<'a> {
    name: &'a str,
    at: i64,
    status: bool,
    fields: &'a Value,
}

fn managers(o: &Value) -> Vec<Manager<'_>> {
    let list = o
        .pointer("/metadata/managedFields")
        .and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|m| {
            Some(Manager {
                name: m["manager"].as_str()?,
                at: time(m["time"].as_str())?,
                status: m["subresource"] == "status",
                fields: &m["fieldsV1"],
            })
        })
        .collect()
}

fn time(v: Option<&str>) -> Option<i64> {
    Some(v?.parse::<k8s_openapi::jiff::Timestamp>().ok()?.as_second())
}

/// `spec.template.spec.containers[web].image`, a few of them.
pub(crate) fn field_names(f: &Value, at: String, out: &mut Vec<String>) {
    let Some(m) = f.as_object() else { return };
    let subs: Vec<_> = m.iter().filter(|(k, _)| k.as_str() != ".").collect();
    if subs.is_empty() {
        if !at.contains("restartedAt") && !at.contains("last-applied") && !at.is_empty() {
            out.push(at);
        }
        return;
    }
    for (k, v) in subs {
        let next = if let Some(name) = k.strip_prefix("f:") {
            if at.is_empty() {
                name.into()
            } else {
                format!("{at}.{name}")
            }
        } else if let Some(key) = k.strip_prefix("k:") {
            let key: Value = serde_json::from_str(key).unwrap_or_default();
            let id = key
                .as_object()
                .and_then(|m| m.values().next())
                .map(|v| v.as_str().map_or(v.to_string(), Into::into));
            format!("{at}[{}]", id.unwrap_or_default())
        } else {
            at.clone() // a set's value: the list's name is enough
        };
        field_names(v, next, out);
    }
}

/// What someone other than Argo CD and controllers set after Argo CD last wrote the object.
fn by_hand(o: &Value) -> Option<String> {
    let all = managers(o);
    let argo = all
        .iter()
        .filter(|m| who(m.name) == "argo" && !m.status)
        .map(|m| m.at)
        .max()?;
    let m = all
        .iter()
        .filter(|m| !m.status && m.at > argo && matches!(who(m.name), "person" | "tool" | "helm"))
        .max_by_key(|m| m.at)?;
    let mut fields = Vec::new();
    field_names(m.fields, String::new(), &mut fields);
    fields.dedup();
    fields.truncate(8);
    (!fields.is_empty()).then(|| json!({"by": m.name, "at": m.at, "fields": fields}).to_string())
}

// ---- recording ---------------------------------------------------------------------------------

/// What is written of an object, taken from it once.
struct Obs {
    kind: &'static str,
    res: Option<String>,
    uid: String,
    ns: String,
    name: String,
    app: String,
    rv: Option<String>,
    created: Option<i64>,
    writers: Vec<Writer>,
    manual: Option<String>,
    state: Value,
}

struct Seen {
    hash: u64,
    /// Of who wrote it, the status apart.
    by: u64,
    /// Some of its changes were not written one by one: the next row has several.
    late: bool,
    hour: i64,
    n: u32,
    written: i64,
}

struct Clock {
    /// Until when everything was being watched.
    last_ok: Option<i64>,
    range: Option<i64>,
    written: i64,
    /// The cluster did not answer the last time it was asked.
    cut: bool,
    /// Until when it answered, before that: what is told may date from then, until every kind is
    /// listed again.
    doubt: Option<i64>,
    /// Everything has to be listed again, once it answers.
    again: bool,
    /// When that was last asked, and how long to wait before the next time.
    listed: i64,
    wait: i64,
}

/// Whether what the recorder believes still holds.
struct Health {
    /// Of the history's failures, those already dealt with.
    failures: u64,
    /// Writing failed: when to try again.
    broken: Option<i64>,
    delay: i64,
    /// The kinds listed at least once, and those to list again before a time counts as recorded.
    followed: HashSet<String>,
    waiting: HashSet<String>,
    /// The kinds no longer followed, and until when they were.
    lost: HashMap<String, i64>,
}

/// Records one context, fed by its triage session.
pub struct Recorder {
    hist: Arc<History>,
    epoch: u64,
    ctx: String,
    /// Set once the cluster behind the context's name is known.
    cluster: tokio::sync::OnceCell<()>,
    /// A mark of the server's address and certificate, for who may not read kube-system.
    address: String,
    health: Mutex<Health>,
    /// Asks the watches to start over from a full list.
    relist: watch::Sender<u64>,
    seen: Mutex<HashMap<String, Seen>>,
    /// Last state of the busy objects, waiting for their turn.
    held: Mutex<HashMap<String, Obs>>,
    clock: Mutex<Clock>,
}

const BOOT: &str = "start:boot:";
const AGENT: &str = "start:agent:";

/// The lines about nodes, as what happened to them.
fn moments(rows: Vec<NodeRow>) -> Vec<Moment> {
    let mut out: Vec<Moment> = Vec::new();
    for row in rows {
        let new = |what| Moment {
            node: row.name.clone(),
            what,
            at: row.at,
            until: None,
        };
        let key = row.key.as_deref().unwrap_or("");
        if key.starts_with(BOOT) {
            out.push(new(What::Boot));
        } else if key.starts_with("event:") && row.summary.starts_with("Rebooted:") {
            out.push(new(What::BootTold));
        } else if key.starts_with(AGENT) {
            out.push(new(What::Agent));
        }
        for c in &row.diff {
            match c.path.as_str() {
                "/status/kubeletVersion" => out.push(new(What::Upgrade)),
                "/status/conditions/Ready" if c.new == Some(json!("True")) => {
                    let mut l = out.iter_mut().rev();
                    // the one still open, if its beginning was seen
                    if let Some(m) = l.find(|m| m.what == What::Lost && m.node == row.name) {
                        m.until.get_or_insert(row.at);
                    }
                }
                "/status/conditions/Ready" if c.old == Some(json!("True")) => {
                    out.push(new(What::Lost))
                }
                _ => {}
            }
        }
    }
    out
}

fn has_controller(o: &Value) -> bool {
    let l = o
        .pointer("/metadata/ownerReferences")
        .and_then(Value::as_array);
    l.into_iter().flatten().any(|r| r["controller"] == true)
}

/// Objects not recorded for themselves: made by a workload that is (pods, a CronJob's jobs), or
/// Helm's own storage, whose payload has the values of the chart.
fn skipped(kind: &str, o: &Value) -> bool {
    let name = str_at(o, "/metadata/name").unwrap_or("");
    match kind {
        "Pod" | "Job" => has_controller(o),
        "Secret" | "ConfigMap" => {
            name.starts_with("sh.helm.release.")
                || str_at(o, "/type") == Some("helm.sh/release.v1")
                || str_at(o, "/metadata/labels/owner") == Some("helm")
                || name == "kube-root-ca.crt"
        }
        _ => false,
    }
}

impl Obs {
    fn of(masker: &Masker, ctx: &str, kind: &'static str, o: &Value) -> Option<Obs> {
        let own = |p| str_at(o, p).map(String::from);
        let writers = managers(o)
            .iter()
            .map(|m| (m.name.to_string(), m.at, m.status))
            .collect();
        Some(Obs {
            kind,
            res: match kind {
                "Certificate" => crd_res(o, "certificates"),
                "Application" => crd_res(o, "applications"),
                "IngressRoute" => crd_res(o, "ingressroutes"),
                "HTTPRoute" => crd_res(o, "httproutes"),
                "SealedSecret" => crd_res(o, "sealedsecrets"),
                k => builtin_res(k).map(Into::into),
            },
            uid: own("/metadata/uid")?,
            ns: own("/metadata/namespace").unwrap_or_default(),
            name: own("/metadata/name")?,
            app: own_group(o).0,
            rv: own("/metadata/resourceVersion"),
            created: time(str_at(o, "/metadata/creationTimestamp")),
            writers,
            manual: by_hand(o),
            state: masker.clean(ctx, kind, o, None),
        })
    }

    fn row<'a>(&'a self, at: i64, what: &'a str) -> New<'a> {
        New {
            at,
            what,
            uid: &self.uid,
            kind: self.kind,
            res: self.res.as_deref(),
            ns: &self.ns,
            name: &self.name,
            app: &self.app,
            rv: self.rv.as_deref(),
            n: 1,
            ..New::default()
        }
    }
}

/// Something is gone between the two: managedFields keeps no trace of who removed a field.
fn removes(old: &Option<Value>, new: &Option<Value>) -> bool {
    fn gone(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => {
                a.iter().any(|(k, v)| b.get(k).is_none_or(|w| gone(v, w)))
            }
            (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
                a.iter().zip(b).any(|(v, w)| gone(v, w))
            }
            (Value::Array(a), Value::Array(b)) => a.iter().any(|v| !b.contains(v)),
            (Value::Object(_) | Value::Array(_), _) => true,
            _ => false,
        }
    }
    match (old, new) {
        (Some(_), None) => true,
        (Some(a), Some(b)) => gone(a, b),
        _ => false,
    }
}

/// Who made `changes`, when managedFields proves it: the only one whose entry is not the one we
/// had. `one`: a single write, seen as it happened; after several, a removal has no known author.
fn author<'a>(
    known: &Known,
    obs: &'a Obs,
    changes: &[Change],
    one: bool,
) -> Option<(&'a str, i64)> {
    let of_status = changes.iter().all(|c| c.path.starts_with("/status"));
    let new = || {
        obs.writers
            .iter()
            .filter(|w| (of_status || !w.2) && !known.writers.contains(w))
    };
    // status entries move with each heartbeat, which is not kept: never a single write
    if (!one || of_status) && changes.iter().any(|c| removes(&c.old, &c.new)) {
        return None;
    }
    let last = new().max_by_key(|w| w.1)?;
    new()
        .all(|w| w.0 == last.0)
        .then_some((last.0.as_str(), last.1))
}

fn hash_of(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

impl Recorder {
    /// `address`: what the kubeconfig says of the server.
    pub fn at(mut self, address: &str) -> Recorder {
        self.address = self.hist.masker.digest(&format!("cluster\0{address}"));
        self
    }

    /// Recording was turned off since: what still holds this recorder (a long poll) must not make it write.
    fn retired(&self) -> bool {
        self.epoch != self.hist.epoch.load(Ordering::SeqCst)
    }

    /// Which cluster this is, once: a context's name may come to mean another one.
    pub async fn identify(&self, client: kube::Client) -> kube::Result<()> {
        let ask = || async {
            let api: kube::Api<k8s_openapi::api::core::v1::Namespace> = kube::Api::all(client);
            match api.get_metadata_opt("kube-system").await {
                Ok(ns) => {
                    self.claim(&ns.and_then(|n| n.metadata.uid).unwrap_or_default());
                    Ok(())
                }
                // not allowed to know: told by its address
                Err(kube::Error::Api(e)) if e.code == 403 => {
                    self.claim("");
                    Ok(())
                }
                Err(e) => Err(e),
            }
        };
        self.cluster.get_or_try_init(ask).await.map(|_| ())
    }

    /// `uid`: of its kube-system namespace, empty when unknown.
    pub fn claim(&self, uid: &str) {
        if self.retired() {
            return;
        }
        match self.hist.store.claim(&self.ctx, uid, &self.address) {
            Ok(false) => {}
            Ok(true) => {
                self.clock.lock().unwrap().last_ok =
                    self.hist.store.last_recorded(&self.ctx).unwrap_or_default();
                self.hist.touch(&self.ctx);
            }
            Err(e) => self.hist.note(Err(e)),
        }
    }

    /// Changes when the watches must start over from a full list.
    pub fn relists(&self) -> watch::Receiver<u64> {
        self.relist.subscribe()
    }

    /// A kind is no longer followed (its watch failed): nothing to wait for from it.
    pub fn lost(&self, kind: &str) {
        let last = self.clock.lock().unwrap().last_ok;
        let mut h = self.health.lock().unwrap();
        if let (true, Some(t)) = (h.followed.remove(kind), last) {
            h.lost.entry(kind.into()).or_insert(t);
        }
        h.waiting.remove(kind);
    }

    /// Everything has to be listed again before we know where we are.
    fn start_over(&self) {
        self.seen.lock().unwrap().clear();
        self.held.lock().unwrap().clear();
        let ask = {
            let mut h = self.health.lock().unwrap();
            h.waiting = h.followed.clone();
            !h.waiting.is_empty()
        };
        if ask {
            self.relist.send_modify(|n| *n += 1);
        }
    }

    /// Whether changes may have been missed. A write failed since the last call: what was lost
    /// with it is forgotten, and the recorded time ends before it.
    fn behind(&self, now: i64) -> bool {
        let lost = {
            let mut h = self.health.lock().unwrap();
            let all = self.hist.failures.load(Ordering::SeqCst);
            if h.failures == all {
                return h.broken.is_some() || !h.waiting.is_empty();
            }
            let from = std::mem::replace(&mut h.failures, all);
            if h.broken.is_none() {
                h.broken = Some(now + h.delay);
                h.delay = (h.delay * 2).min(RETRY_MAX);
            }
            let at = self.hist.failed_at.lock().unwrap();
            at.iter().filter(|(n, _)| *n > from).map(|(_, t)| *t).min()
        };
        self.seen.lock().unwrap().clear();
        self.held.lock().unwrap().clear();
        let mut c = self.clock.lock().unwrap();
        c.last_ok = c.last_ok.map(|t| t.min(lost.unwrap_or(t) - 1));
        if let (Some(id), Some(last)) = (c.range.take(), c.last_ok) {
            // may fail too: its end then stays where it was last written, which is earlier
            let _ = self.hist.store.end_range(id, last);
        }
        true
    }

    /// Since when something of `kind` may have happened unseen, if that is not just now.
    fn unseen_since(&self, kind: &str, now: i64) -> Option<i64> {
        let lost = self.health.lock().unwrap().lost.get(kind).copied();
        let all = self.away_since(now);
        lost.into_iter().chain(all).min()
    }

    fn away_since(&self, now: i64) -> Option<i64> {
        let c = self.clock.lock().unwrap();
        let last = c.last_ok?;
        c.doubt.or((now - last > GAP).then_some(last))
    }

    /// An object as the watch gives it; `listed`: from a full list, so it may have changed while
    /// nobody was watching.
    pub fn observe(&self, kind: &'static str, o: &Value, listed: bool, now: i64) {
        if self.retired() {
            return;
        }
        if skipped(kind, o) {
            return;
        }
        let listed = self.behind(now) || listed;
        let Some(obs) = Obs::of(&self.hist.masker, &self.ctx, kind, o) else {
            return;
        };
        let hash = hash_of((obs.state.to_string(), &obs.manual));
        let own: Vec<&Writer> = obs.writers.iter().filter(|w| !w.2).collect();
        let by = hash_of(own);
        let (late, since) = {
            let mut seen = self.seen.lock().unwrap();
            let s = seen.entry(obs.uid.clone()).or_insert(Seen {
                hash: 0,
                by: 0,
                late: false,
                hour: now,
                n: 0,
                written: 0,
            });
            if s.hash == hash {
                // nothing worth a row, but the next author is told from who wrote until now
                if s.by != by && !s.late {
                    s.by = by;
                    drop(seen);
                    let r = self
                        .hist
                        .store
                        .set_writers(&self.ctx, &obs.uid, &obs.writers);
                    self.hist.note(r);
                    self.hist.wrote.notify_one();
                }
                return;
            }
            (s.hash, s.by) = (hash, by);
            if now - s.hour >= 3600 {
                (s.hour, s.n) = (now, 0);
            }
            if s.n >= BUSY && now - s.written < BUSY_EVERY {
                s.late = true;
                drop(seen);
                let mut held = self.held.lock().unwrap();
                if held.len() < HELD_MAX || held.contains_key(&obs.uid) {
                    held.insert(obs.uid.clone(), obs);
                }
                return;
            }
            let since = s.late.then_some(s.written);
            s.n += 1;
            s.written = now;
            (std::mem::take(&mut s.late), since)
        };
        self.held.lock().unwrap().remove(&obs.uid);
        self.write(&obs, listed || late, since, now);
    }

    /// `late`: possibly several changes in one; `since`: when the object was last written, if some
    /// were held back.
    fn write(&self, obs: &Obs, late: bool, since: Option<i64>, now: i64) {
        if self.retired() {
            return;
        }
        match self.record(obs, late, since, now) {
            Ok(true) => self.hist.touch(&self.ctx),
            Ok(false) => {}
            Err(e) => self.hist.note(Err(e)),
        }
    }

    fn record(&self, obs: &Obs, late: bool, since: Option<i64>, now: i64) -> anyhow::Result<bool> {
        let store = &self.hist.store;
        let manual = obs.manual.as_deref();
        let known = store
            .known(&self.ctx, &obs.uid)?
            .filter(|k| k.deleted.is_none());
        let Some(known) = known else {
            // made since the retention's start: its creation is dated. Older: where we start from.
            let at = obs.created.unwrap_or(now).min(now);
            let recent = at >= self.hist.cutoff(now);
            // its maker wrote it in the second it was made, alone; what is seen later may differ
            let mut makers = obs
                .writers
                .iter()
                .filter(|w| !w.2 && obs.created.is_some_and(|c| w.1 <= c + 1))
                .map(|w| w.0.as_str());
            let maker = makers.next().filter(|m| makers.all(|o| o == *m));
            let row = New {
                actor: maker,
                summary: if late || now - at > GAP {
                    "Created (shown as first seen)"
                } else {
                    "Created"
                },
                ..obs.row(if recent { at } else { now }, "created")
            };
            store.save(&self.ctx, &row, &obs.state, manual, &obs.writers)?;
            if recent {
                store.add(&self.ctx, &row)?;
            }
            return Ok(true);
        };
        let changes = clean::diff(&known.state, &obs.state);
        if changes.is_empty() {
            let own = |l: &[Writer]| l.iter().filter(|w| !w.2).cloned().collect::<Vec<_>>();
            if known.manual != obs.manual || own(&known.writers) != own(&obs.writers) {
                let row = obs.row(known.at, "");
                store.save(&self.ctx, &row, &obs.state, manual, &obs.writers)?;
                self.hist.wrote.notify_one();
            }
            return Ok(false);
        }
        let by = author(&known, obs, &changes, !late);
        let unseen = [
            self.unseen_since(obs.kind, now),
            since.filter(|s| now - s > GAP),
        ];
        let (at, after) = match by {
            // the watch was late (the Mac slept), or the change was made while we were away
            Some((_, t)) if t <= now && (late || unseen[0].is_some() || now - t > GAP) => (t, None),
            Some(_) => (now, None),
            None => (now, unseen.into_iter().flatten().min()),
        };
        let told = clean::tell(obs.kind, &changes);
        let row = New {
            after: after.map(|t| t.max(known.at)),
            actor: by.map(|(m, _)| m),
            flags: if told.template { TEMPLATE } else { 0 } | if told.quiet { QUIET } else { 0 },
            summary: &told.summary,
            diff: Some(&changes),
            ..obs.row(at.max(known.at), "changed")
        };
        store.save(&self.ctx, &row, &obs.state, manual, &obs.writers)?;
        store.add(&self.ctx, &row)?;
        Ok(true)
    }

    /// Gone, as the watch tells it: now, or since the last time we know someone was watching.
    pub fn deleted(&self, uid: &str, now: i64) {
        if self.retired() {
            return;
        }
        self.behind(now);
        let since = self.seen.lock().unwrap().remove(uid).map(|s| s.written);
        // its last change was waiting: written first, the deletion undoes to it
        let held = self.held.lock().unwrap().remove(uid);
        if let Some(o) = held {
            self.write(&o, true, since, now);
        }
        self.gone(uid, now, self.away_since(now));
    }

    fn gone(&self, uid: &str, now: i64, after: Option<i64>) {
        let run = || -> anyhow::Result<bool> {
            let store = &self.hist.store;
            let Some((kind, res, ns, name, app)) = store.identity(&self.ctx, uid)? else {
                return Ok(false);
            };
            store.add(
                &self.ctx,
                &New {
                    at: now,
                    after,
                    what: "deleted",
                    uid,
                    kind: &kind,
                    res: res.as_deref(),
                    ns: &ns,
                    name: &name,
                    app: &app,
                    n: 1,
                    summary: "Deleted",
                    ..New::default()
                },
            )?;
            store.mark_deleted(&self.ctx, uid, now)?;
            Ok(true)
        };
        match run() {
            Ok(true) => self.hist.touch(&self.ctx),
            Ok(false) => {}
            Err(e) => self.hist.note(Err(e)),
        }
    }

    /// A kind was listed in full: what we knew and is not there was deleted meanwhile.
    pub fn listed(&self, kind: &str, there: impl Fn(&str) -> bool, now: i64) {
        if self.retired() {
            return;
        }
        self.behind(now);
        match self.hist.store.alive(&self.ctx, kind) {
            Ok(alive) => {
                let last = self.clock.lock().unwrap().last_ok;
                let lost = self.health.lock().unwrap().lost.get(kind).copied();
                let after = lost.into_iter().chain(last).min();
                for uid in alive.into_iter().filter(|u| !there(u)) {
                    self.seen.lock().unwrap().remove(&uid);
                    self.held.lock().unwrap().remove(&uid);
                    self.gone(&uid, now, after);
                }
            }
            Err(e) => self.hist.note(Err(e)),
        }
        let mut h = self.health.lock().unwrap();
        h.followed.insert(kind.into());
        h.waiting.remove(kind);
        h.lost.remove(kind);
    }

    /// A pod's restarts, one line per container and hour. The kubelet keeps the last one: read
    /// from a list, it also tells of the hours nobody recorded.
    pub fn restarts(&self, pod: &Pod, now: i64) {
        if self.retired() {
            return;
        }
        let Some(uid) = pod.metadata.uid.as_deref() else {
            return;
        };
        let all = pod
            .status
            .as_ref()
            .and_then(|s| s.container_statuses.as_deref())
            .unwrap_or_default();
        let total: i32 = all.iter().map(|c| c.restart_count).sum();
        if total == 0 {
            return;
        }
        {
            let key = format!("restarts:{uid}");
            let mut seen = self.seen.lock().unwrap();
            if seen.get(&key).is_some_and(|s| s.hash == total as u64) {
                return;
            }
            seen.insert(
                key,
                Seen {
                    hash: total as u64,
                    by: 0,
                    late: false,
                    hour: 0,
                    n: 0,
                    written: 0,
                },
            );
        }
        let (owner, _) = workload(pod, &HashMap::new());
        let name = pod.metadata.name.as_deref().unwrap_or("?");
        let app = own_group(&json!({"metadata": {"namespace": pod.metadata.namespace,
            "labels": pod.metadata.labels, "annotations": pod.metadata.annotations}}))
        .0;
        for c in all.iter().filter(|c| c.restart_count > 0) {
            let end = c.last_state.as_ref().and_then(|s| s.terminated.as_ref());
            let at = end
                .and_then(|t| t.finished_at.as_ref())
                .map_or(now, |t| t.0.as_second().min(now));
            if at < self.hist.cutoff(now) {
                continue;
            }
            let why = end.map_or(String::new(), |t| match t.reason.as_deref() {
                Some("OOMKilled") => ", memory exceeded (OOMKilled)".into(),
                _ => format!(", exit code {}", t.exit_code),
            });
            let times = if c.restart_count > 1 {
                format!(", {} times in all", c.restart_count)
            } else {
                String::new()
            };
            let row = New {
                at,
                what: "restart",
                uid,
                kind: &owner.kind,
                res: owner.res.as_deref(),
                ns: owner.namespace.as_deref().unwrap_or(""),
                name: &owner.name,
                app: &app,
                n: c.restart_count as i64,
                summary: &format!("Pod {name}: container {} restarted{times}{why}", c.name),
                key: Some(&format!("restart:{uid}:{}:{}", c.name, at / 3600)),
                ..New::default()
            };
            let r = self.hist.store.add(&self.ctx, &row);
            self.hist.note(r);
            self.hist.touch(&self.ctx);
        }
    }

    /// A node's last starts, each written once: the kubelet tells only of the last one.
    pub fn started(&self, n: &Node, s: &Started, now: i64) {
        if self.retired() {
            return;
        }
        let Some(uid) = n.metadata.uid.as_deref() else {
            return;
        };
        let hash = hash_of((s.boot, s.agent));
        let told = Seen {
            hash,
            by: 0,
            late: false,
            hour: 0,
            n: 0,
            written: 0,
        };
        let before = self
            .seen
            .lock()
            .unwrap()
            .insert(format!("starts:{uid}"), told);
        if before.is_some_and(|b| b.hash == hash) {
            return; // asked every few minutes, for the same answer
        }
        let joined = n.metadata.creation_timestamp.as_ref();
        let joined = joined.map_or(0, |t| t.0.as_second());
        let what = steady::service(steady::version(n));
        let lines = [
            (BOOT, s.boot, "the machine rebooted".to_string()),
            (AGENT, s.agent, format!("{what} started again")),
        ];
        for (key, at, summary) in lines {
            let Some(at) = at.filter(|t| *t > joined && *t <= now) else {
                continue;
            };
            // after a boot, its kubelet's start says nothing more
            let booted = key == AGENT && s.boot.is_some_and(|b| (0..=900).contains(&(at - b)));
            // a start's time can move by a second between two answers
            let as_what = if key == BOOT { What::Boot } else { What::Agent };
            let known = self
                .node_moments(at - 120)
                .iter()
                .any(|m| m.node == s.node && m.what == as_what && (m.at - at).abs() <= 120);
            if at < self.hist.cutoff(now) || booted || known {
                continue;
            }
            let row = New {
                at,
                what: "restart",
                uid,
                kind: "Node",
                res: builtin_res("Node"),
                name: &s.node,
                n: 1,
                summary: &summary,
                key: Some(&format!("{key}{uid}:{}", at / 60)),
                ..New::default()
            };
            let r = self.hist.store.add(&self.ctx, &row);
            self.hist.note(r);
            self.hist.touch(&self.ctx);
        }
    }

    /// What is written of the nodes since `from`.
    pub fn node_moments(&self, from: i64) -> Vec<Moment> {
        match self.hist.store.of_nodes(&self.ctx, from) {
            Ok(rows) => moments(rows),
            Err(e) => {
                tracing::warn!("history: nodes not read: {e:#}");
                Vec::new()
            }
        }
    }

    /// A Warning event; `pod`: the live pod it is about, whose workload takes the line.
    pub fn event(&self, e: &Value, pod: Option<&Pod>, now: i64) {
        if self.retired() {
            return;
        }
        let Some(uid) = str_at(e, "/metadata/uid") else {
            return;
        };
        let at = [
            "/series/lastObservedTime",
            "/lastTimestamp",
            "/eventTime",
            "/metadata/creationTimestamp",
        ]
        .iter()
        .find_map(|p| time(str_at(e, p)))
        .unwrap_or(now)
        .min(now);
        let n = e
            .pointer("/series/count")
            .or(e.get("count"))
            .and_then(Value::as_i64)
            .unwrap_or(1);
        if at < self.hist.cutoff(now) {
            return;
        }
        {
            let mut seen = self.seen.lock().unwrap();
            let s = seen.entry(format!("event:{uid}")).or_insert(Seen {
                hash: 0,
                by: 0,
                late: false,
                hour: 0,
                n: 0,
                written: i64::MIN / 2,
            });
            if now - s.written < EVENT_EVERY {
                return;
            }
            s.written = now;
        }
        let o = &e["involvedObject"];
        let get = |k: &str| o[k].as_str().unwrap_or("");
        let owner = pod.map(|p| workload(p, &HashMap::new()).0);
        let (kind, res, name) = match &owner {
            Some(w) => (w.kind.as_str(), w.res.as_deref(), w.name.as_str()),
            None => (get("kind"), builtin_res(get("kind")), get("name")),
        };
        let meta = pod.map(|p| json!({"namespace": get("namespace"), "labels": p.metadata.labels}));
        let app =
            own_group(&json!({"metadata": meta.unwrap_or(json!({"namespace": get("namespace")}))}))
                .0;
        let message: String = str_at(e, "/message")
            .unwrap_or("")
            .chars()
            .take(MESSAGE_MAX)
            .collect();
        let message = self
            .hist
            .masker
            .text(&format!("{}\0event", self.ctx), &message);
        let on = if kind == get("kind") {
            String::new()
        } else {
            format!("{} {}: ", get("kind"), get("name"))
        };
        let row = New {
            at,
            what: "event",
            uid,
            kind,
            res,
            ns: get("namespace"),
            name,
            app: &app,
            n,
            summary: &format!("{on}{}: {message}", str_at(e, "/reason").unwrap_or("?")),
            key: Some(&format!("event:{uid}")),
            ..New::default()
        };
        let r = self.hist.store.add(&self.ctx, &row);
        self.hist.note(r);
        self.hist.touch(&self.ctx);
    }

    /// An event or a pod the cluster dropped: nothing to record, nothing to remember.
    pub fn forget(&self, uid: &str) {
        let mut seen = self.seen.lock().unwrap();
        seen.remove(&format!("event:{uid}"));
        seen.remove(&format!("restarts:{uid}"));
    }

    /// Whether the cluster answered, asked before each tick: watches that say nothing look the same
    /// on a quiet cluster and on a dead network.
    pub fn answered(&self, yes: bool) {
        let mut c = self.clock.lock().unwrap();
        if !yes {
            c.cut = true;
            c.doubt = c.doubt.or(c.last_ok);
        } else if std::mem::take(&mut c.cut) {
            // however short: a change of network leaves the watches dead without a word
            c.again = true;
        }
    }

    /// Every `TICK`. `watching`: every kind is being followed; the range recorded grows only then,
    /// and stops where the Mac slept, the cluster was lost or a write failed.
    /// Answers whether the time is being recorded.
    pub fn tick(&self, watching: bool, now: i64) -> bool {
        if self.retired() {
            return false;
        }
        self.behind(now);
        self.recover(now);
        let due: Vec<(Obs, i64)> = {
            let mut seen = self.seen.lock().unwrap();
            let mut held = self.held.lock().unwrap();
            let ready = |s: Option<&Seen>| s.is_none_or(|s| now - s.written >= BUSY_EVERY);
            let uids: Vec<String> = held
                .keys()
                .filter(|u| ready(seen.get(*u)))
                .cloned()
                .collect();
            uids.iter()
                .filter_map(|u| {
                    let since = seen.get_mut(u).map_or(now, |s| {
                        s.late = false;
                        std::mem::replace(&mut s.written, now)
                    });
                    Some((held.remove(u)?, since))
                })
                .collect()
        };
        for (o, since) in due {
            self.write(&o, true, Some(since), now);
        }
        match self.range(watching, now) {
            Ok(()) => self.clock.lock().unwrap().range.is_some(),
            Err(e) => {
                self.hist.note(Err(e));
                false
            }
        }
    }

    /// After a failed write: once writing works, everything is listed again.
    fn recover(&self, now: i64) {
        let due = self.health.lock().unwrap().broken;
        if due.is_none_or(|t| now < t) {
            return;
        }
        let works = self.hist.store.probe();
        {
            let mut h = self.health.lock().unwrap();
            if let Err(e) = &works {
                tracing::debug!("history: still can't write: {e:#}");
                h.broken = Some(now + h.delay);
                h.delay = (h.delay * 2).min(RETRY_MAX);
                return;
            }
            h.broken = None;
        }
        *self.hist.error.lock().unwrap() = None;
        self.start_over();
    }

    fn range(&self, watching: bool, now: i64) -> anyhow::Result<()> {
        let again = {
            let mut c = self.clock.lock().unwrap();
            let store = &self.hist.store;
            let slept = c.last_ok.is_some_and(|t| now - t > GAP);
            if let (Some(id), Some(last)) = (c.range, c.last_ok) {
                if !watching || slept || c.again {
                    store.end_range(id, last)?;
                    c.range = None;
                    c.again |= slept || c.doubt.is_some();
                    self.hist.touch(&self.ctx);
                } else if !c.cut && now - c.written >= RANGE_EVERY {
                    store.end_range(id, now)?;
                    c.written = now;
                    self.hist.wrote.notify_one();
                }
            }
            if c.cut {
                return Ok(());
            }
            if c.again && now < c.listed + c.wait {
                return Ok(()); // it comes and goes: not every list again each time
            }
            if c.again {
                c.wait = if now - c.listed > 2 * RELIST.1 {
                    RELIST.0
                } else {
                    (c.wait * 2).min(RELIST.1)
                };
                c.listed = now;
            }
            std::mem::take(&mut c.again)
        };
        if again {
            // the watches may be dead without knowing it, or about to tell old news
            self.start_over();
        }
        if !watching || self.behind(now) {
            return Ok(());
        }
        if self.clock.lock().unwrap().range.is_none() {
            // what was just listed must be on the disk before the time counts as recorded
            self.hist.flush();
            if self.behind(now) {
                return Ok(());
            }
            let id = self.hist.store.start_range(&self.ctx, now)?;
            self.hist.flush(); // a view that reads "recording" finds the range
            if self.behind(now) {
                return Ok(());
            }
            let mut c = self.clock.lock().unwrap();
            (c.range, c.written, c.doubt) = (Some(id), now, None);
            self.health.lock().unwrap().delay = RETRY;
            self.hist.touch(&self.ctx);
        }
        self.clock.lock().unwrap().last_ok = Some(now);
        Ok(())
    }

    /// Whether the present is being recorded.
    pub fn recording(&self) -> bool {
        self.clock.lock().unwrap().range.is_some()
    }

    /// Whether to go on with no view open.
    pub fn keeps_on(&self) -> bool {
        self.hist.settings().record == Record::Always && self.hist.recent().contains(&self.ctx)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.behind(now_s());
        let held = std::mem::take(&mut *self.held.lock().unwrap());
        for o in held.into_values() {
            let since = self.seen.lock().unwrap().get(&o.uid).map(|s| s.written);
            self.write(&o, true, since, now_s());
        }
        let c = self.clock.lock().unwrap();
        if let (Some(id), Some(last)) = (c.range, c.last_ok) {
            let r = self.hist.store.end_range(id, last);
            self.hist.note(r);
        }
        self.hist.touch(&self.ctx);
    }
}

// ---- lanes: which application each change belongs to ---------------------------------------------

#[derive(Default)]
struct Lanes {
    by_object: HashMap<(String, String, String), String>,
    names: HashMap<String, String>,
    namespaces: HashMap<String, Vec<String>>,
    /// Argo CD app name → lane.
    argo: HashMap<String, String>,
}

const CLUSTER: &str = "cluster";

impl Lanes {
    fn new(apps: &[App], argo: &HashMap<String, Value>) -> Lanes {
        let mut l = Lanes::default();
        for a in argo.values() {
            let (ns, name) = (
                str_at(a, "/metadata/namespace").unwrap_or(""),
                str_at(a, "/metadata/name").unwrap_or(""),
            );
            let id = format!("argo:{ns}/{name}");
            for r in a
                .pointer("/status/resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let get = |k: &str| r[k].as_str().unwrap_or("").to_string();
                l.by_object
                    .insert((get("kind"), get("namespace"), get("name")), id.clone());
            }
            l.argo.insert(name.into(), id.clone());
            l.names.insert(id, name.into());
        }
        for a in apps {
            let d = &a.detail;
            let objs = (d.workloads.iter().map(|x| &x.obj))
                .chain(d.services.iter().map(|x| &x.obj))
                .chain(d.routes.iter().map(|x| &x.obj))
                .chain(d.config.iter().map(|x| &x.obj))
                .chain(d.certificates.iter().map(|x| &x.obj))
                .chain(d.storage.iter().map(|x| &x.obj));
            for o in objs {
                let key = (
                    o.kind.clone(),
                    o.namespace.clone().unwrap_or_default(),
                    o.name.clone(),
                );
                l.by_object.entry(key).or_insert_with(|| a.id.clone());
            }
            l.names.insert(a.id.clone(), a.name.clone());
            l.namespaces
                .insert(a.id.clone(), a.namespaces.iter().cloned().collect());
        }
        l
    }

    fn of(&self, kind: &str, ns: &str, name: &str, own: &str) -> String {
        if kind == "Application" {
            return format!("argo:{ns}/{name}");
        }
        let key = (kind.to_string(), ns.to_string(), name.to_string());
        if let Some(id) = self.by_object.get(&key) {
            return id.clone();
        }
        if ns.is_empty() {
            return CLUSTER.into();
        }
        match own.strip_prefix("argo:?/").and_then(|a| self.argo.get(a)) {
            Some(id) => id.clone(),
            None => own.into(),
        }
    }

    fn name(&self, id: &str) -> String {
        if id == CLUSTER {
            return "Cluster".into();
        }
        self.names.get(id).cloned().unwrap_or_else(|| {
            let rest = id.split_once(':').map_or(id, |(_, r)| r);
            rest.rsplit('/').next().unwrap_or(rest).into()
        })
    }

    fn in_ns(&self, lane: &str, item_ns: &str, ns: &str) -> bool {
        ns.is_empty()
            || item_ns.is_empty()
            || item_ns == ns
            || self
                .namespaces
                .get(lane)
                .is_some_and(|l| l.iter().any(|n| n == ns))
    }
}

/// One line of the merged history: recorded, or rebuilt.
#[derive(Clone)]
enum Item {
    Seen(Light, String),
    Past(usize, String),
}

struct Merged {
    items: Vec<Item>,
    past: Arc<Vec<Past>>,
    lanes: Lanes,
    /// More changes than are looked at: the time where they start.
    cut: Option<i64>,
}

impl Merged {
    fn at(&self, i: &Item) -> i64 {
        match i {
            Item::Seen(l, _) => l.at,
            Item::Past(p, _) => self.past[*p].at,
        }
    }
    fn id(&self, i: &Item) -> String {
        match i {
            Item::Seen(l, _) => format!("c{}", l.id),
            Item::Past(p, _) => self.past[*p].id.clone(),
        }
    }
    fn lane<'a>(&self, i: &'a Item) -> &'a str {
        match i {
            Item::Seen(_, l) | Item::Past(_, l) => l,
        }
    }
    fn is(&self, i: &Item, object: &(&str, &str, &str)) -> bool {
        *object
            == match i {
                Item::Seen(l, _) => (l.kind.as_str(), l.ns.as_str(), l.name.as_str()),
                Item::Past(p, _) => {
                    let p = &self.past[*p];
                    (p.kind.as_str(), p.ns.as_str(), p.name.as_str())
                }
            }
    }
    /// The entries of one lane, or of the lane `object` (`Kind/ns/name`) is in, its own only when it has none;
    /// `made`: without what broke.
    fn wanted(&self, app: &str, object: &str, made: bool) -> Vec<&Item> {
        let mut parts = object.splitn(3, '/');
        let o = (
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
        );
        let lane = if object.is_empty() {
            app.to_string()
        } else {
            self.lanes.of(o.0, o.1, o.2, "")
        };
        let alone = !object.is_empty() && (lane.is_empty() || lane == CLUSTER);
        self.items
            .iter()
            .filter(|i| match alone {
                true => self.is(i, &o),
                false => lane.is_empty() || self.lane(i) == lane,
            })
            .filter(|i| !made || self.tone(i) != "warn")
            .collect()
    }
    /// "warn" (something broke), "person" (by hand), "sync" (a deployment) or "change".
    fn tone(&self, i: &Item) -> &'static str {
        match i {
            Item::Seen(l, _) if matches!(l.what.as_str(), "event" | "restart") => "warn",
            Item::Seen(l, _) => match l.actor.as_deref().map(who) {
                Some("person" | "tool") => "person",
                Some("argo" | "helm") => "sync",
                _ => "change",
            },
            Item::Past(p, _) => match self.past[*p].actor.as_deref().map(who) {
                Some("argo" | "helm") => "sync",
                _ => "change",
            },
        }
    }
}

const TONES: [&str; 4] = ["change", "sync", "person", "warn"];

/// The recorded changes and the rebuilt ones, each fact once, newest first.
fn merge(
    seen: Vec<Light>,
    past: Arc<Vec<Past>>,
    lanes: Lanes,
    ns: &str,
    from: i64,
    to: i64,
) -> Merged {
    let cut = (seen.len() == store::MAX_ROWS)
        .then(|| seen.last().map(|l| l.at))
        .flatten();
    // Deployment… → when its template was seen to change; Argo CD app → when it was synced
    type Spans = Vec<(i64, i64)>;
    let mut rolled: HashMap<(&str, &str, &str), Spans> = HashMap::new();
    for l in seen
        .iter()
        .filter(|l| l.flags & TEMPLATE != 0 || l.what == "created")
    {
        // the first revision comes with its object; a later one soon after is news
        let near = if l.what == "created" { 2 } else { 15 };
        let from = l.after.unwrap_or(l.at) - near;
        rolled
            .entry((&l.kind, &l.ns, &l.name))
            .or_default()
            .push((from, l.at + near));
    }
    let mut synced: HashMap<(&str, &str), Vec<i64>> = HashMap::new();
    for p in past.iter().filter(|p| p.what == "sync") {
        synced.entry((&p.ns, &p.name)).or_default().push(p.at);
    }
    let mut items: Vec<Item> = Vec::with_capacity(seen.len());
    for (i, p) in past.iter().enumerate() {
        let known = p.what == "rollout"
            && rolled
                .get(&(p.kind.as_str(), p.ns.as_str(), p.name.as_str()))
                .is_some_and(|l| l.iter().any(|(a, b)| (*a..=*b).contains(&p.at)));
        if !known && (cut.unwrap_or(from).max(from)..=to).contains(&p.at) {
            items.push(Item::Past(i, lanes.of(&p.kind, &p.ns, &p.name, &p.app)));
        }
    }
    let said_by_sync = |l: &Light| {
        l.flags & QUIET != 0
            && synced
                .get(&(l.ns.as_str(), l.name.as_str()))
                .is_some_and(|t| t.iter().any(|t| (t - l.at).abs() <= 180))
    };
    let keep: Vec<bool> = seen.iter().map(|l| !said_by_sync(l)).collect();
    drop((rolled, synced));
    for (l, _) in seen.into_iter().zip(keep).filter(|(_, k)| *k) {
        let lane = lanes.of(&l.kind, &l.ns, &l.name, &l.app);
        items.push(Item::Seen(l, lane));
    }
    let mut m = Merged {
        items: Vec::new(),
        past,
        lanes,
        cut,
    };
    items.retain(|i| {
        let ns_of = match i {
            Item::Seen(l, _) => &l.ns,
            Item::Past(p, _) => &m.past[*p].ns,
        };
        m.lanes.in_ns(m.lane(i), ns_of, ns)
    });
    // recorded ids grow with time; a rebuilt entry goes before a recorded one of the same second
    let order = |i: &Item| match i {
        Item::Seen(l, _) => (l.at, 0, l.id),
        Item::Past(p, _) => (m.past[*p].at, 1, -(*p as i64)),
    };
    items.sort_by_key(|i| std::cmp::Reverse(order(i)));
    m.items = items;
    m
}

// ---- answers -----------------------------------------------------------------------------------

#[derive(Serialize)]
struct Entry {
    id: String,
    at: i64,
    /// Happened between `after` and `at`: nobody was recording.
    after: Option<i64>,
    what: String,
    kind: String,
    res: Option<String>,
    ns: String,
    name: String,
    app: String,
    actor: Option<String>,
    by: Option<&'static str>,
    tone: &'static str,
    summary: String,
    n: i64,
    /// Rebuilt from the cluster or git, not seen live.
    rebuilt: bool,
}

fn entry(h: &History, ctx: &str, m: &Merged, i: &Item) -> Option<Entry> {
    let tone = m.tone(i);
    Some(match i {
        Item::Seen(l, lane) => {
            let (f, _) = h.store.full(ctx, l.id).ok()??;
            Entry {
                id: m.id(i),
                at: l.at,
                after: l.after,
                what: l.what.clone(),
                kind: l.kind.clone(),
                res: f.res,
                ns: l.ns.clone(),
                name: l.name.clone(),
                app: lane.clone(),
                by: l.actor.as_deref().map(who),
                actor: l.actor.clone(),
                tone,
                summary: f.summary,
                n: f.n,
                rebuilt: false,
            }
        }
        Item::Past(p, lane) => {
            let p = &m.past[*p];
            Entry {
                id: p.id.clone(),
                at: p.at,
                after: None,
                what: p.what.into(),
                kind: p.kind.clone(),
                res: p.res.clone(),
                ns: p.ns.clone(),
                name: p.name.clone(),
                app: lane.clone(),
                by: p.actor.as_deref().map(who),
                actor: p.actor.clone(),
                tone,
                summary: p.summary.clone(),
                n: 1,
                rebuilt: true,
            }
        }
    })
}

#[derive(Deserialize)]
pub struct ListQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
    /// Keeps one lane's entries (all lanes are always counted).
    #[serde(default)]
    app: String,
    /// Keeps the entries of the application of this object: `Kind/ns/name`.
    #[serde(default)]
    object: String,
    /// Leaves out what broke (events, restarts) and what only happened (a status).
    #[serde(default)]
    made: bool,
    /// The window: this long, up to now.
    #[serde(default)]
    hours: Option<u32>,
    #[serde(default)]
    buckets: Option<i64>,
    /// The last entry of the page before.
    #[serde(default)]
    cursor: String,
    #[serde(default)]
    limit: Option<usize>,
    since: Option<u64>,
    #[serde(default)]
    wait: u64,
}

type Opened = (Arc<History>, Arc<Session>);

async fn opened(state: &AppState, ctx: &str) -> Result<Opened, Response> {
    if !state.kube.contexts().iter().any(|c| c == ctx) {
        return Err(bad_request(format!("Unknown context: {ctx}")).into_response());
    }
    let h = state
        .triage
        .history()
        .map_err(|why| plain(StatusCode::SERVICE_UNAVAILABLE, "History unavailable", &why))?;
    let session = state
        .triage
        .open(&state.kube, ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    Ok((h, session))
}

fn internal(e: anyhow::Error) -> Response {
    plain(
        StatusCode::INTERNAL_SERVER_ERROR,
        "History unreadable",
        &format!("{e:#}"),
    )
}

/// Reads and merges off the async threads: a long history takes a while.
async fn merged(o: &Opened, ctx: &str, ns: &str, from: i64, to: i64) -> Result<Merged, Response> {
    let (h, session) = (o.0.clone(), o.1.clone());
    let (ctx, ns) = (ctx.to_string(), ns.to_string());
    tokio::task::spawn_blocking(move || {
        let lanes = session.inner.with_apps(Lanes::new);
        let seen = h.store.between(&ctx, from, to)?;
        Ok(merge(seen, h.past(&ctx).0, lanes, &ns, from, to))
    })
    .await
    .map_err(|e| internal(e.into()))?
    .map_err(internal)
}

/// `GET /v1/history`: the lanes (with where their changes fall in the window), the recorded
/// ranges, and a page of entries. Long-polled on `since`.
pub async fn list(
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, Response> {
    let o = opened(&state, &q.ctx).await?;
    let (h, session) = (&o.0, &o.1);
    let client = state
        .kube
        .client(&q.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    h.refresh(&q.ctx, client, session);
    let mut rx = h.rev(&q.ctx);
    if let Some(since) = q.since {
        let wait = Duration::from_secs(q.wait).min(MAX_WAIT);
        let _ = tokio::time::timeout(wait, rx.wait_for(|r| *r != since)).await;
    }
    let rev = *rx.borrow();
    let now = now_s();
    let hours = q.hours.unwrap_or(24).clamp(1, h.settings().days * 24) as i64;
    let from = now - hours * 3600;
    let m = merged(&o, &q.ctx, &q.ns, from, now).await?;

    let buckets = q.buckets.unwrap_or(120).clamp(10, 400);
    let width = ((now - from) as f64 / buckets as f64).max(1.0);
    let rank = |t: &str| TONES.iter().position(|x| *x == t).unwrap_or(0);
    // per slice: how many, and the strongest tone
    type Slices = BTreeMap<i64, (usize, usize)>;
    let mut lanes: BTreeMap<&str, (usize, Slices)> = BTreeMap::new();
    for i in &m.items {
        let lane = lanes.entry(m.lane(i)).or_default();
        lane.0 += 1;
        let b = (((m.at(i) - from) as f64 / width) as i64).clamp(0, buckets - 1);
        let mark = lane.1.entry(b).or_default();
        *mark = (mark.0 + 1, mark.1.max(rank(m.tone(i))));
    }
    let mut lanes: Vec<Value> = lanes
        .into_iter()
        .map(|(id, (n, marks))| {
            let marks: Vec<Value> = marks
                .into_iter()
                .map(|(b, (n, t))| json!([b, n, TONES[t]]))
                .collect();
            json!({"id": id, "name": m.lanes.name(id), "n": n, "marks": marks})
        })
        .collect();
    lanes.sort_by_key(|l| {
        (
            l["id"] == CLUSTER,
            l["name"].as_str().unwrap_or("").to_lowercase(),
        )
    });

    let limit = q.limit.unwrap_or(200).clamp(1, 1000);
    let mine = m.wanted(&q.app, &q.object, q.made);
    let start = match q.cursor.split_once('@') {
        None => 0,
        Some((at, id)) => {
            let at: i64 = at
                .parse()
                .map_err(|_| bad_request("Unknown page".into()).into_response())?;
            // the entry itself may be gone (retention): then what is older
            match mine.iter().position(|i| m.id(i) == id) {
                Some(p) => p + 1,
                None => mine.partition_point(|i| m.at(i) >= at),
            }
        }
    };
    let page: Vec<&Item> = (mine.iter().skip(start).copied())
        .filter(|i| !q.made || made(h, &q.ctx, i))
        .take(limit)
        .collect();
    let next = (page.last())
        .filter(|i| page.len() == limit && mine.last().is_some_and(|l| m.id(l) != m.id(i)))
        .map(|i| format!("{}@{}", m.at(i), m.id(i)));
    let entries: Vec<Entry> = page
        .into_iter()
        .filter_map(|i| entry(h, &q.ctx, &m, i))
        .collect();

    let (_, mut notes, rebuilding) = h.past(&q.ctx);
    for s in session
        .inner
        .source_statuses()
        .iter()
        .filter(|s| s.state == SourceState::Error)
    {
        notes.push(format!(
            "{}, not recorded",
            s.message.as_deref().unwrap_or(s.kind)
        ));
    }
    if let Some(e) = h.error.lock().unwrap().as_ref() {
        notes.push(format!("The history can't be written: {e}"));
    }
    if let Some(t) = m.cut {
        notes.push(format!(
            "More than {} changes: the oldest of the period are not shown",
            store::MAX_ROWS
        ));
        tracing::debug!(t, "history cut");
    }
    Ok(Json(json!({
        "rev": rev, "from": from, "to": now, "buckets": buckets,
        "ranges": h.store.ranges(&q.ctx, from).map_err(internal)?,
        "record": h.settings().record, "days": h.settings().days,
        "recording": session.inner.recording(), "kinds": session.inner.recorded_kinds(), "rebuilding": rebuilding || !session.inner.argo_known(),
        "lanes": lanes, "total": mine.len(), "entries": entries, "next": next, "notes": notes,
    })))
}

#[derive(Deserialize)]
pub struct ChangeQuery {
    ctx: String,
    id: String,
}

fn unified(before: &str, after: &str) -> String {
    let d = similar::TextDiff::from_lines(before, after)
        .unified_diff()
        .context_radius(3)
        .header("before", "after")
        .to_string();
    if d.len() <= DIFF_MAX {
        return d;
    }
    let end = (0..=DIFF_MAX)
        .rev()
        .find(|i| d.is_char_boundary(*i))
        .unwrap_or(0);
    format!("{}\n… diff cut at 1 MB", &d[..end])
}

/// The diff of fields known apart from their object (a kept revision has only the pod template).
fn fields_diff(changes: &[Change]) -> String {
    let mut out = String::new();
    for c in changes {
        for (sign, v) in [('-', &c.old), ('+', &c.new)] {
            let Some(v) = v else { continue };
            let text = match v {
                Value::String(s) => s.clone(),
                v => serde_yaml::to_string(v)
                    .unwrap_or_default()
                    .trim_end()
                    .to_string(),
            };
            let name = c.path[1..].replace("~1", "/");
            if text.contains('\n') {
                out.push_str(&format!("{sign} {name}:\n"));
                text.lines()
                    .for_each(|l| out.push_str(&format!("{sign}   {l}\n")));
            } else {
                out.push_str(&format!("{sign} {name}: {text}\n"));
            }
        }
    }
    out
}

const NO_SECRET: &str = "A Secret can't be put back: Kommand never records its values, only the names of its keys. Take the value from where it is kept (repository, vault), then edit the Secret.";

/// Why a recorded change can't be gone back on, if so.
fn stuck(what: &str, kind: &str, res: Option<&str>) -> Option<&'static str> {
    match what {
        _ if kind == "Secret" => Some(NO_SECRET),
        "created" => {
            Some("Before this change, the object did not exist: to go back to that, delete it.")
        }
        "deleted" => Some(
            "The object was deleted: Kommand does not create it again. Its last YAML is in the diff.",
        ),
        "changed" if res.is_some() => None,
        "changed" => Some("Object without a known API."),
        _ => Some("This is not a change to an object."),
    }
}

/// `GET /v1/history/change`: one entry's diff, or the commits of a sync.
pub async fn change(
    State(state): State<AppState>,
    Query(q): Query<ChangeQuery>,
) -> Result<Json<Value>, Response> {
    let (h, _) = opened(&state, &q.ctx).await?;
    let gone = || not_found("This change is no longer in the history".into());
    if let Some(id) = q.id.strip_prefix('c').and_then(|i| i.parse::<i64>().ok()) {
        let (f, _) = h
            .store
            .full(&q.ctx, id)
            .map_err(internal)?
            .ok_or_else(gone)?;
        let l = &f.light;
        let diff = if matches!(l.what.as_str(), "created" | "changed" | "deleted") {
            let (before, after) = h.store.around(&q.ctx, &f.uid, id).map_err(internal)?;
            unified(&clean::yaml(before.as_ref()), &clean::yaml(after.as_ref()))
        } else {
            String::new()
        };
        let why = stuck(&l.what, &l.kind, f.res.as_deref());
        return Ok(Json(json!({
            "id": q.id, "diff": diff, "rv": f.rv, "commits": [], "restorable": why.is_none(), "why": why,
        })));
    }
    let past = h.past(&q.ctx).0;
    let p = past.iter().find(|p| p.id == q.id).ok_or_else(gone)?;
    let commits: &[Commit] = &p.commits;
    Ok(Json(json!({
        "id": q.id, "diff": fields_diff(&p.diff), "rv": null, "commits": commits, "restorable": false,
        "why": "Rebuilt from the cluster: the state before was not recorded. For a deployment, see its history in Resources (h, then u).",
    })))
}

/// A change that came before something, with its diff or its commits.
pub(crate) struct Before {
    pub at: i64,
    pub after: Option<i64>,
    pub kind: String,
    pub ns: String,
    pub name: String,
    pub summary: String,
    pub actor: Option<String>,
    pub detail: String,
}

/// Whether an entry is something made: a status is what happened, not what was changed; and an object
/// first seen was there before.
fn made(h: &History, ctx: &str, i: &Item) -> bool {
    let Item::Seen(l, _) = i else { return true };
    match h.store.full(ctx, l.id).ok().flatten() {
        Some((f, _)) if l.what == "created" => !f.summary.contains("first seen"),
        Some((_, d)) => {
            l.kind == "Node" || d.is_empty() || !d.iter().all(|c| c.path.starts_with("/status"))
        }
        None => false,
    }
}

/// The last changes made to `objects` (kind, ns, name) and to the first one's application, up to `began`
/// (now when not known), and what the history can't tell. A Secret's says its keys only.
pub(crate) async fn before(
    state: &AppState,
    ctx: &str,
    objects: Vec<(String, String, String)>,
    began: Option<i64>,
) -> Result<(Vec<Before>, Vec<String>), String> {
    const LAST: usize = 5;
    let failed = |_| "the history could not be read.".to_string();
    let o = opened(state, ctx).await.map_err(failed)?;
    let client = state.kube.client(ctx).await.map_err(|e| format!("{e:#}"))?;
    o.0.refresh(ctx, client, &o.1);
    let until = began.unwrap_or_else(now_s);
    // a pod is said unready a little before or after what made it so
    let m = merged(&o, ctx, "", until - 7 * 86400, until + 120)
        .await
        .map_err(failed)?;
    let h = &o.0;
    let mine: HashSet<String> = objects
        .first()
        .map(|(k, n, x)| m.wanted("", &format!("{k}/{n}/{x}"), true))
        .into_iter()
        .flatten()
        .map(|i| m.id(i))
        .collect();
    let made = |i: &Item| made(h, ctx, i);
    let uses = |i: &Item| {
        m.tone(i) != "warn"
            && objects
                .iter()
                .any(|(k, n, x)| m.is(i, &(k.as_str(), n.as_str(), x.as_str())))
    };
    // its own first, with what they changed; then those made beside it, in one line
    let own = m
        .items
        .iter()
        .filter(|i| uses(i) && made(i))
        .take(LAST)
        .map(|i| (i, true));
    let beside = m
        .items
        .iter()
        .filter(|i| mine.contains(&m.id(i)) && !uses(i) && m.at(i) < until && made(i));
    let mut out = Vec::new();
    for (i, own) in own.chain(beside.take(LAST).map(|i| (i, false))) {
        let detail = match i {
            _ if !own => String::new(),
            // what it was then is close to what it is now, which is shown
            Item::Seen(l, _) if l.what == "created" => String::new(),
            Item::Seen(l, _) => {
                let full = h.store.full(ctx, l.id).ok().flatten();
                let around = full.and_then(|(f, _)| h.store.around(ctx, &f.uid, l.id).ok());
                let (a, b) = around.unwrap_or_default();
                unified(&clean::yaml(a.as_ref()), &clean::yaml(b.as_ref()))
            }
            Item::Past(p, _) => {
                let p = &m.past[*p];
                let commits = p
                    .commits
                    .iter()
                    .map(|c| format!("commit {} by {}: {}\n", c.sha, c.author, c.subject));
                commits.collect::<String>() + &fields_diff(&p.diff)
            }
        };
        let Some(e) = entry(h, ctx, &m, i) else {
            continue;
        };
        out.push(Before {
            at: e.at,
            after: e.after,
            kind: e.kind,
            ns: e.ns,
            name: e.name,
            summary: e.summary,
            actor: e.actor,
            detail,
        });
    }
    let (_, mut notes, rebuilding) = h.past(ctx);
    if h.settings().record == Record::Off {
        notes.push(
            "Kommand's history is turned off: only changes the cluster itself remembers are shown."
                .into(),
        );
    } else {
        let ranges = h
            .store
            .ranges(ctx, until - 7 * 86400)
            .map_err(|e| format!("{e:#}"))?;
        if !recorded_at(&ranges, o.1.inner.recording(), until) {
            notes.push(
                "Kommand was not recording when it began: a change just before may be missing."
                    .into(),
            );
        }
    }
    if rebuilding {
        notes.push("Kommand was still reading the older changes: some may be missing.".into());
    }
    Ok((out, notes))
}

#[derive(Deserialize)]
pub struct CompareQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
    #[serde(default)]
    app: String,
    from: i64,
    to: i64,
}

/// Objects and text of one comparison: well under the 8 MiB a mod can read.
const COMPARE_MAX: usize = 200;
/// Whether `t` was recorded. The range being recorded is written every `RANGE_EVERY` only: until
/// then it reaches further than the file says. A closed one doesn't.
fn recorded_at(ranges: &[(i64, i64)], recording: bool, t: i64) -> bool {
    let open = recording
        && ranges
            .last()
            .is_some_and(|r| r.0 <= t && t <= r.1 + RANGE_EVERY);
    open || ranges.iter().any(|r| r.0 <= t && t <= r.1)
}

const COMPARE_BYTES: usize = 2 * 1024 * 1024;

/// `GET /v1/history/compare`: the net change of each object between two moments.
pub async fn compare(
    State(state): State<AppState>,
    Query(q): Query<CompareQuery>,
) -> Result<Json<Value>, Response> {
    let (h, session) = opened(&state, &q.ctx).await?;
    tokio::task::spawn_blocking(move || {
        let lanes = session.inner.with_apps(Lanes::new);
        compared(&h, &q, lanes, session.inner.recording(), store::MAX_ROWS)
    })
    .await
    .map_err(|e| internal(e.into()))?
    .map(Json)
    .map_err(internal)
}

/// At most `limit` objects looked at, the last changed first.
fn compared(
    h: &History,
    q: &CompareQuery,
    lanes: Lanes,
    recording: bool,
    limit: usize,
) -> anyhow::Result<Value> {
    let (asked, to) = (q.from.min(q.to), q.from.max(q.to));
    let rows = h.store.changed(&q.ctx, asked + 1, to, limit)?;
    // those left out last changed by then: from there on, nothing is missing
    let cut = (rows.len() == limit)
        .then(|| rows.last().map(|l| l.at))
        .flatten();
    let from = cut.unwrap_or(asked);
    let ranges = h.store.ranges(&q.ctx, from)?;
    let at = |t: i64| recorded_at(&ranges, recording, t);
    // what is compared starts and ends with what was recorded
    let since = ranges.first().map(|r| r.0.max(from)).filter(|t| *t <= to);
    let (sure_from, sure_to) = (cut.is_none() && at(from), at(to));

    let (mut out, mut bytes, mut more) = (Vec::new(), 0, 0);
    for l in rows.iter().filter(|l| l.at > from) {
        let lane = lanes.of(&l.kind, &l.ns, &l.name, &l.app);
        if !(q.app.is_empty() || lane == q.app) || !lanes.in_ns(&lane, &l.ns, &q.ns) {
            continue;
        }
        if out.len() >= COMPARE_MAX || bytes >= COMPARE_BYTES {
            more += 1;
            continue;
        }
        let (mut a, mut b) = (None, None);
        for uid in h.store.uids(&q.ctx, &l.kind, &l.ns, &l.name)? {
            a = h.store.state_at(&q.ctx, &uid, from)?.or(a);
            b = h.store.state_at(&q.ctx, &uid, to)?.or(b);
        }
        if a == b {
            continue; // changed and changed back
        }
        let summary = match (&a, &b) {
            (None, _) => "Created".to_string(),
            (_, None) => "Deleted".into(),
            (Some(a), Some(b)) => clean::tell(&l.kind, &clean::diff(a, b)).summary,
        };
        let diff = unified(&clean::yaml(a.as_ref()), &clean::yaml(b.as_ref()));
        bytes += diff.len();
        out.push(
            json!({"kind": l.kind, "ns": l.ns, "name": l.name, "summary": summary, "diff": diff}),
        );
    }
    Ok(json!({
        "from": asked, "to": to, "objects": out, "more": more, "ranges": ranges,
        "since": since, "sure_from": sure_from, "sure_to": sure_to, "cut": cut.is_some(),
    }))
}

/// `GET /v1/history/restore`: the live object with the fields of before change `id` put back, and
/// the live object it starts from: what the editor sends to `/v1/actions/apply`, whose dry-run
/// diff, policy and Argo CD warning then apply. Nothing is changed here.
pub async fn restore(
    State(state): State<AppState>,
    Query(q): Query<ChangeQuery>,
) -> Result<Json<Value>, Response> {
    let (h, _) = opened(&state, &q.ctx).await?;
    let id = q.id.strip_prefix('c').and_then(|i| i.parse::<i64>().ok());
    let id = id.ok_or_else(|| {
        bad_request("This change was not recorded live: its state before is not known".into())
            .into_response()
    })?;
    let (f, _) = h
        .store
        .full(&q.ctx, id)
        .map_err(internal)?
        .ok_or_else(|| not_found("This change is no longer in the history".into()))?;
    let l = &f.light;
    if let Some(why) = stuck(&l.what, &l.kind, f.res.as_deref()) {
        return Err(bad_request(why.into()).into_response());
    }
    let (before, after) = h.store.around(&q.ctx, &f.uid, id).map_err(internal)?;
    let mut before =
        before.ok_or_else(|| not_found("The state before is no longer in the history".into()))?;
    let res = find_resource(&state, &q.ctx, f.res.as_deref().unwrap_or("")).await?;
    let client = state
        .kube
        .client(&q.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let api = api_for(client.clone(), &res, &l.ns)?;
    let live = tokio::time::timeout(API_TIMEOUT, api.get_opt(&l.name))
        .await
        .map_err(|_| {
            failure(
                StatusCode::GATEWAY_TIMEOUT,
                &anyhow::anyhow!("timed out after 15 s"),
            )
        })?
        .map_err(|e| api_failure(e, "read", &res, &l.ns))?;
    let Some(mut live) = live else {
        return Err(not_found(format!(
            "{} {} no longer exists: Kommand does not create a deleted object again",
            l.kind, l.name
        )));
    };
    if live.metadata.uid.as_deref() != Some(f.uid.as_str()) {
        return Err(bad_request(format!(
            "{} {} was deleted then created again since (or this context points to another cluster): it is no longer the same object, Kommand does not put the old state back on it",
            l.kind, l.name
        ))
        .into_response());
    }
    live.metadata.managed_fields = None;
    let base = serde_yaml::to_string(&live).map_err(|e| internal(e.into()))?;
    let live = serde_json::to_value(&live).map_err(|e| internal(e.into()))?;
    let mut marks = Marks::new();
    let now = h.masker.clean(&q.ctx, &l.kind, &live, Some(&mut marks));
    let warning = if replicas(&now) == replicas(&before) {
        None
    } else {
        let scaler = scaler_of(client, &l.kind, &l.ns, &l.name).await;
        keep_scale(&now, &mut before, after.as_ref(), scaler)
    };
    let back = clean::go_back(&live, &now, &before, &marks).map_err(|lost| {
        bad_request(format!(
            "Can't go back: a value that looks like a credential has changed since, and the history does not keep it ({}). Edit the object by hand.",
            lost.iter().take(3).map(|p| p[1..].to_string()).collect::<Vec<_>>().join(", ")
        ))
        .into_response()
    })?;
    let back: DynamicObject = serde_json::from_value(back).map_err(|e| internal(e.into()))?;
    let yaml = serde_yaml::to_string(&back).map_err(|e| internal(e.into()))?;
    Ok(Json(
        json!({"yaml": yaml, "base": base, "at": l.at, "warning": warning}),
    ))
}

fn replicas(o: &Value) -> Option<i64> {
    o.pointer("/spec/replicas").and_then(Value::as_i64)
}

/// The autoscaler that sets an object's replicas; `Err`: can't tell.
async fn scaler_of(
    client: kube::Client,
    kind: &str,
    ns: &str,
    name: &str,
) -> Result<Option<String>, ()> {
    let api: kube::Api<HorizontalPodAutoscaler> = kube::Api::namespaced(client, ns);
    let every = kube::api::ListParams::default();
    let all = tokio::time::timeout(API_TIMEOUT, api.list(&every));
    let all = all.await.map_err(|_| ())?.map_err(|_| ())?;
    Ok(all.items.into_iter().find_map(|h| {
        let t = &h.spec.scale_target_ref;
        (t.kind == kind && t.name == name).then_some(h.metadata.name)?
    }))
}

/// Going back must not undo what an autoscaler decided, nor silently a later scaling. Changes
/// `before`; answers what to tell the user.
fn keep_scale(
    now: &Value,
    before: &mut Value,
    after: Option<&Value>,
    scaler: Result<Option<String>, ()>,
) -> Option<String> {
    let (live, then) = (replicas(now)?, replicas(before)?);
    let undo = format!("Going back also sets replicas from {live} to {then}");
    match scaler {
        Ok(Some(hpa)) => {
            before["spec"]["replicas"] = json!(live);
            Some(format!(
                "Replicas left at {live}: the autoscaler {hpa} decides them."
            ))
        }
        Err(()) => Some(format!(
            "{undo}. Can't tell whether an autoscaler decides them."
        )),
        // that very change is the one being undone
        Ok(None) if after.and_then(replicas) == Some(live) => None,
        Ok(None) => Some(format!("{undo}, a scaling done since.")),
    }
}

/// An app Argo CD could not compare with its repository: nothing is known of its differences.
fn not_compared(a: &Value) -> Option<Value> {
    if matches!(
        str_at(a, "/status/sync/status"),
        Some("Synced" | "OutOfSync")
    ) {
        return None;
    }
    let (ns, name) = (
        str_at(a, "/metadata/namespace")?,
        str_at(a, "/metadata/name")?,
    );
    Some(json!({
        "app": format!("argo:{ns}/{name}"), "app_name": name, "kind": "Application", "ns": ns, "name": name,
        "to": str_at(a, "/spec/destination/namespace"), "res": crd_res(a, "applications"),
        "out_of_sync": false, "prune": false, "not_compared": true,
    }))
}

#[derive(Deserialize)]
pub struct DriftQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
    #[serde(default)]
    app: String,
}

/// `GET /v1/history/drift`: what differs from git, as Argo CD says, and what was changed by hand
/// on the objects it manages.
pub async fn drift(
    State(state): State<AppState>,
    Query(q): Query<DriftQuery>,
) -> Result<Json<Value>, Response> {
    let (h, session) = opened(&state, &q.ctx).await?;
    let mut out: BTreeMap<(String, String, String, String), Value> = BTreeMap::new();
    let mut managed: HashMap<(String, String, String), String> = HashMap::new();
    session.inner.with_apps(|_, argo| {
        for a in argo.values() {
            let (ns, name) = (str_at(a, "/metadata/namespace").unwrap_or(""), str_at(a, "/metadata/name").unwrap_or(""));
            if let Some(v) = not_compared(a) {
                out.insert((name.into(), String::new(), ns.into(), name.into()), v);
            }
            for r in a.pointer("/status/resources").and_then(Value::as_array).into_iter().flatten() {
                let get = |k: &str| r[k].as_str().unwrap_or("").to_string();
                let key = (get("kind"), get("namespace"), get("name"));
                let id = format!("argo:{ns}/{name}");
                if get("status") == "OutOfSync" {
                    let (k, n, o) = key.clone();
                    out.insert((name.into(), k.clone(), n.clone(), o.clone()), json!({
                        "app": id, "app_name": name, "kind": k, "ns": n, "name": o, "res": builtin_res(&k),
                        "out_of_sync": true, "prune": r["requiresPruning"] == true,
                    }));
                }
                managed.insert(key, id);
            }
        }
    });
    for (kind, res, ns, name, manual) in h.store.manual(&q.ctx).map_err(internal)? {
        let Some(app) = managed.get(&(kind.clone(), ns.clone(), name.clone())) else {
            continue;
        };
        let app_name = app.rsplit('/').next().unwrap_or("").to_string();
        let v = out.entry((app_name.clone(), kind.clone(), ns.clone(), name.clone())).or_insert_with(|| {
            json!({"app": app, "app_name": app_name, "kind": kind, "ns": ns, "name": name, "out_of_sync": false, "prune": false})
        });
        v["res"] = json!(res);
        v["manual"] = serde_json::from_str(&manual).unwrap_or(Value::Null);
    }
    let items: Vec<Value> = out
        .into_values()
        .filter(|v| {
            // an app not compared is told wherever it deploys
            (q.app.is_empty() || v["app"] == q.app)
                && (q.ns.is_empty() || v["ns"] == "" || v["ns"] == q.ns || v["to"] == q.ns)
        })
        .take(1000)
        .collect();
    Ok(Json(
        json!({"items": items, "argo": session.inner.argo_present()}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_back_leaves_an_autoscaler_alone_and_tells_of_a_later_scaling() {
        let o = |n: i64| json!({"spec": {"replicas": n}});
        let go = |live: i64, after: i64, scaler| {
            let mut before = o(2);
            let said = keep_scale(&o(live), &mut before, Some(&o(after)), scaler);
            (before["spec"]["replicas"].as_i64().unwrap(), said)
        };
        let (n, said) = go(7, 2, Ok(Some("web-hpa".into())));
        assert_eq!(n, 7);
        assert!(said.unwrap().contains("web-hpa"));
        let (n, said) = go(7, 2, Ok(None));
        assert_eq!(n, 2);
        assert!(said.unwrap().contains("from 7 to 2"));
        assert_eq!(go(5, 5, Ok(None)), (2, None), "the scaling being undone");
        assert!(go(5, 5, Err(())).1.unwrap().contains("Can't tell"));
    }

    #[test]
    fn an_object_finds_its_applications_changes_whatever_broke_meanwhile() {
        let light = |id, what: &str, kind: &str, name: &str, lane: &str| {
            let l = Light {
                id,
                what: what.into(),
                kind: kind.into(),
                ns: "shop".into(),
                name: name.into(),
                ..Light::default()
            };
            Item::Seen(l, lane.into())
        };
        let mut lanes = Lanes::default();
        for k in [("Deployment", "web"), ("ConfigMap", "env")] {
            lanes
                .by_object
                .insert((k.0.into(), "shop".into(), k.1.into()), "app:web".into());
        }
        let mut items: Vec<Item> = (0..500)
            .map(|i| light(i, "event", "Deployment", "web", "app:web"))
            .collect();
        items.push(light(500, "changed", "ConfigMap", "env", "app:web"));
        items.push(light(501, "changed", "Deployment", "api", "app:api"));
        items.push(light(502, "changed", "Job", "dump", ""));
        let m = Merged {
            items,
            past: Arc::default(),
            lanes,
            cut: None,
        };
        let ids = |app: &str, object: &str, made| -> Vec<String> {
            m.wanted(app, object, made)
                .iter()
                .map(|i| m.id(i))
                .collect()
        };
        assert_eq!(ids("", "Deployment/shop/web", true), ["c500"]);
        assert_eq!(ids("", "Deployment/shop/web", false).len(), 501);
        assert_eq!(
            ids("", "Job/shop/dump", true),
            ["c502"],
            "in no application: its own"
        );
        assert!(ids("", "Node//node-1", true).is_empty());
        assert_eq!(ids("app:api", "", true), ["c501"]);
        assert_eq!(ids("", "", true).len(), 3);
    }

    #[test]
    fn the_lines_about_a_node_say_what_happened_to_it() {
        let row =
            |at, key: Option<&str>, summary: &str, path: &str, old: Value, new: Value| NodeRow {
                at,
                name: "agent-1".into(),
                summary: summary.into(),
                key: key.map(Into::into),
                diff: vec![Change {
                    path: path.into(),
                    old: Some(old),
                    new: Some(new),
                }],
            };
        const READY: &str = "/status/conditions/Ready";
        let l = moments(vec![
            row(5, None, "", READY, json!("Unknown"), json!("True")), // its beginning wasn't seen
            row(10, None, "", READY, json!("True"), json!("Unknown")),
            row(20, None, "", READY, json!("Unknown"), json!("False")),
            row(30, None, "", READY, json!("False"), json!("True")),
            row(
                40,
                Some("event:x"),
                "Rebooted: Node agent-1",
                "",
                json!(1),
                json!(1),
            ),
            row(
                50,
                Some("event:y"),
                "ImageGCFailed: no",
                "",
                json!(1),
                json!(1),
            ),
            row(60, Some("start:agent:u:1"), "", "", json!(1), json!(1)),
            row(
                70,
                None,
                "",
                "/status/kubeletVersion",
                json!("a"),
                json!("b"),
            ),
            row(80, None, "", READY, json!("True"), json!("Unknown")),
        ]);
        let got: Vec<_> = l.iter().map(|m| (m.what, m.at, m.until)).collect();
        assert_eq!(
            got,
            [
                (What::Lost, 10, Some(30)),
                (What::BootTold, 40, None),
                (What::Agent, 60, None),
                (What::Upgrade, 70, None),
                (What::Lost, 80, None),
            ]
        );
    }

    #[test]
    fn a_status_alone_is_not_something_made() {
        let dir = std::env::temp_dir().join(format!("kommand-made-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let h = History::open(&dir, b"k", HistorySettings::default()).unwrap();
        let r = h.recorder("ctx").unwrap();
        let t = now_s();
        let job = |failed: &str| json!({"kind": "Job", "metadata": {"name": "j", "namespace": "n", "uid": "j"}, "status": {"conditions": [{"type": "Failed", "status": failed}]}});
        let cm = |v: &str| json!({"kind": "ConfigMap", "data": {"a": v}, "metadata": {"name": "c", "namespace": "n", "uid": "c"}});
        for (kind, a, b) in [
            ("Job", job("False"), job("True")),
            ("ConfigMap", cm("1"), cm("2")),
        ] {
            r.observe(kind, &a, true, t - 5);
            r.observe(kind, &b, false, t);
        }
        r.tick(true, t + 60);
        let seen = h.store.between("ctx", 0, t + 60).unwrap();
        let kinds: Vec<String> = (seen.into_iter())
            .filter(|l| l.what == "changed")
            .map(|l| (l.kind.clone(), Item::Seen(l, String::new())))
            .inspect(|(k, i)| assert_eq!(made(&h, "ctx", i), k == "ConfigMap", "{k}"))
            .map(|(k, _)| k)
            .collect();
        assert_eq!(kinds.len(), 2, "{kinds:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recorder_writes_nothing_once_recording_was_turned_off() {
        let dir = std::env::temp_dir().join(format!("kommand-retired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let on = HistorySettings::default();
        let off = HistorySettings {
            record: Record::Off,
            ..on.clone()
        };
        let h = History::open(&dir, b"k", on.clone()).unwrap();
        let old = h.recorder("ctx").unwrap();
        let cm = |name: &str| json!({"kind": "ConfigMap", "data": {"a": "1"}, "metadata": {"name": name, "namespace": "n", "uid": name}});
        let there = |name: &str| h.store.known("ctx", name).unwrap().is_some();
        let t = now_s();
        old.observe("ConfigMap", &cm("a"), true, t);
        assert!(there("a") && h.set(off).unwrap());
        assert!(h.recorder("ctx").is_none() && !old.tick(true, t));
        old.observe("ConfigMap", &cm("b"), false, t);
        old.deleted("a", t);
        assert!(!there("b"));
        // on again: only the new recorder writes, else each change would be there twice
        assert!(h.set(on.clone()).unwrap() && !h.set(on).unwrap());
        old.observe("ConfigMap", &cm("b"), false, t);
        assert!(!there("b"));
        h.recorder("ctx")
            .unwrap()
            .observe("ConfigMap", &cm("b"), true, t);
        assert!(there("b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_comparison_loses_no_change_among_many_events_and_says_where_it_is_cut() {
        let dir = std::env::temp_dir().join(format!("kommand-compare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let h = History::open(&dir, b"k", HistorySettings::default()).unwrap();
        let r = h.recorder("ctx").unwrap();
        let t = now_s() - 10_000;
        let cm = |name: &str, v: &str| {
            json!({"kind": "ConfigMap", "data": {"a": v},
            "metadata": {"name": name, "namespace": "n", "uid": name, "creationTimestamp": "2020-01-01T00:00:00Z"}})
        };
        for name in ["a", "b", "c"] {
            r.observe("ConfigMap", &cm(name, "1"), true, t);
        }
        r.listed("ConfigMap", |_| true, t);
        for i in 0..=500 {
            r.tick(true, t + i * 15);
        }
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            r.observe("ConfigMap", &cm(name, "2"), false, t + 100 + 100 * i as i64);
        }
        for i in 0..50_500 {
            let e = New {
                at: t + 1000 + i / 100,
                what: "event",
                uid: "e",
                kind: "Pod",
                ns: "n",
                name: "p",
                n: 1,
                ..New::default()
            };
            h.store.add("ctx", &e).unwrap();
        }
        h.flush();
        let q = CompareQuery {
            ctx: "ctx".into(),
            ns: String::new(),
            app: String::new(),
            from: t + 15,
            to: t + 3000,
        };
        let get = |limit| {
            let v = compared(&h, &q, Lanes::default(), true, limit).unwrap();
            let names: Vec<_> = v["objects"]
                .as_array()
                .unwrap()
                .iter()
                .map(|o| o["name"].to_string())
                .collect();
            (names.join(""), v)
        };
        let (names, v) = get(store::MAX_ROWS);
        assert_eq!(names, r#""c""b""a""#, "{v}");
        assert_eq!((&v["sure_from"], &v["cut"]), (&json!(true), &json!(false)));
        // cut: complete from there on, and said
        let (names, v) = get(2);
        assert_eq!(names, r#""c""#);
        assert_eq!(v["since"], t + 200);
        assert_eq!((&v["sure_from"], &v["cut"]), (&json!(false), &json!(true)));
        drop(r);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_closed_range_says_nothing_of_the_minute_after_it() {
        let r = [(100, 200), (1000, 1100)];
        assert!(recorded_at(&r, true, 150) && recorded_at(&r, true, 1130));
        assert!(!recorded_at(&r, true, 230) && !recorded_at(&r, false, 1130));
    }

    #[test]
    fn an_app_argo_could_not_compare_is_not_called_identical() {
        let app = |s: Value| json!({"apiVersion": "argoproj.io/v1alpha1", "metadata": {"namespace": "argocd", "name": "a"}, "status": {"sync": s}});
        assert_eq!(not_compared(&app(json!({"status": "Synced"}))), None);
        assert_eq!(not_compared(&app(json!({"status": "OutOfSync"}))), None);
        for s in [json!({"status": "Unknown"}), json!({})] {
            let v = not_compared(&app(s)).unwrap();
            assert_eq!(
                (&v["not_compared"], &v["app"]),
                (&json!(true), &json!("argo:argocd/a"))
            );
        }
    }
}
