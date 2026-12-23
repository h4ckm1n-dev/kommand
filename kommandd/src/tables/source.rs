//! Kubernetes I/O for a table session: paged list in Table format, then a
//! metadata watch whose changed objects are re-fetched one by one as Table rows.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use futures::{FutureExt, StreamExt};
use http::header::{HeaderValue, ACCEPT};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{ListMeta, ObjectMeta};
use kube::{
    api::{Api, DynamicObject, GetParams, ListParams},
    core::PartialObjectMeta,
    runtime::watcher::{self, watcher, Event},
    Resource,
};
use serde::Deserialize;
use serde_json::Value;
use tokio::time::Instant;

use super::{
    rows::{Column, Row},
    ErrorKind, Shared, TableError,
};
use crate::{
    custom,
    discovery::ResourceInfo,
    kube::{classify, Failure},
};

pub const ACCEPT_TABLE: &str = "application/json;as=Table;v=v1;g=meta.k8s.io";
/// Rows per list request (`limit` + `continue`).
pub const LIST_PAGE: u32 = 500;
/// After a watch restart, more changed objects than this are re-listed in
/// pages instead of fetched one by one.
const REFETCH_MAX: usize = 100;
/// Parallel single-object fetches.
const FETCH_CONCURRENCY: usize = 16;
/// Watch events coalesced into one state update (one `rev` bump).
const BATCH_MAX: usize = 512;
const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// A re-list with no new watch error for this long clears a watch error.
const RECOVER_GRACE: Duration = Duration::from_secs(3);
/// Watch restart backoff after a failure (doubling).
const WATCH_RETRY_MIN: Duration = Duration::from_millis(800);
const WATCH_RETRY_MAX: Duration = Duration::from_secs(30);
/// Ceiling for one list page or one object fetch (the client itself has no
/// read timeout, so a dead connection would hang forever).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Server-side watch length; kube's watcher gives up on a silent watch 5 s
/// after it, then reconnects.
const WATCH_TIMEOUT_SECS: u32 = 55;
/// A watch quiet for this long is checked with a one-row list: kube's
/// watcher retries a hanging reconnect silently, forever.
const PROBE_EVERY: Duration = Duration::from_secs(60);

/// A failed request: API or transport error, or no answer in time.
#[derive(Debug)]
pub enum Fail {
    Kube(kube::Error),
    Timeout(Duration),
}

impl From<kube::Error> for Fail {
    fn from(e: kube::Error) -> Fail {
        Fail::Kube(e)
    }
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Kube(e) => e.fmt(f),
            Fail::Timeout(d) => write!(f, "no response within {} s", d.as_secs_f32()),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Table {
    #[serde(default)]
    metadata: ListMeta,
    #[serde(default)]
    column_definitions: Vec<Column>,
    #[serde(default)]
    rows: Vec<TableRow>,
}

#[derive(Deserialize)]
struct TableRow {
    #[serde(default)]
    cells: Vec<Value>,
    /// `PartialObjectMetadata` (the default `includeObject=Metadata`).
    object: Option<PartialObject>,
}

#[derive(Deserialize)]
struct PartialObject {
    #[serde(default)]
    metadata: ObjectMeta,
}

impl TableRow {
    fn into_row(self) -> Option<Row> {
        let m = self.object?.metadata;
        Some(Row {
            uid: m.uid?,
            name: m.name.unwrap_or_default(),
            namespace: m.namespace,
            cells: self.cells,
            created: m.creation_timestamp.map(|t| t.0.as_second()),
            read_at: crate::triage::now_s(),
            resource_version: m.resource_version.unwrap_or_default(),
        })
    }
}

/// Ask the API server for the Table rendering (its own columns, like kubectl).
fn as_table(
    req: Result<http::Request<Vec<u8>>, kube::core::request::Error>,
    whole: bool,
) -> Result<http::Request<Vec<u8>>, kube::Error> {
    let mut req = req.map_err(kube::Error::BuildRequest)?;
    if whole {
        let uri = req.uri().to_string();
        let sign = if uri.contains('?') { '&' } else { '?' };
        let uri = format!(
            "{}{sign}includeObject=Object",
            uri.trim_end_matches(['?', '&'])
        );
        *req.uri_mut() = uri.parse().expect("the same address, one parameter more");
    }
    req.headers_mut()
        .insert(ACCEPT, HeaderValue::from_static(ACCEPT_TABLE));
    Ok(req)
}

/// The user's columns: a label, an annotation or a field of each row's object, empty when it has none. `fields`: for each row,
/// what its paths give, in the order of `extra`.
fn add_columns(t: &mut Table, extra: &[custom::Column], fields: &[Vec<String>]) {
    if extra.is_empty() {
        return;
    }
    // a page may come without its column definitions
    if !t.column_definitions.is_empty() {
        t.column_definitions.extend(extra.iter().map(|c| Column {
            name: c.name.clone(),
            r#type: "string".into(),
            priority: 0,
        }));
    }
    for (i, row) in t.rows.iter_mut().enumerate() {
        let mut fields = fields.get(i).into_iter().flatten();
        let m = row.object.as_ref().map(|o| &o.metadata);
        for c in extra {
            if c.path.is_some() {
                row.cells
                    .push(fields.next().cloned().unwrap_or_default().into());
                continue;
            }
            let (from, key) = match (&c.label, &c.annotation) {
                (Some(l), _) => (m.and_then(|m| m.labels.as_ref()), l),
                (_, a) => (
                    m.and_then(|m| m.annotations.as_ref()),
                    a.as_ref().unwrap_or(&c.name),
                ),
            };
            let v = from.and_then(|f| f.get(key)).cloned().unwrap_or_default();
            row.cells.push(v.into());
        }
    }
}

fn rows_of(t: Vec<TableRow>) -> Vec<Row> {
    t.into_iter().filter_map(TableRow::into_row).collect()
}

/// Where a session reads from: one resource, one scope, one label selector.
pub struct Source {
    client: kube::Client,
    res: ResourceInfo,
    /// `None` = all namespaces, or a cluster-scoped resource.
    ns: Option<String>,
    labels: String,
    timeout: Duration,
    /// The user's columns on this resource, after the server's.
    extra: Vec<custom::Column>,
}

impl Source {
    pub fn new(client: kube::Client, res: ResourceInfo, ns: &str, labels: &str) -> Source {
        let ns = (res.namespaced && !ns.is_empty()).then(|| ns.to_string());
        Source {
            client,
            res,
            ns,
            labels: labels.to_string(),
            timeout: REQUEST_TIMEOUT,
            extra: Vec::new(),
        }
    }

    /// Adds those of `all` that are for this resource.
    pub fn with_columns(mut self, all: &[custom::Column]) -> Source {
        self.extra = all
            .iter()
            .filter(|c| c.res == self.res.id)
            .cloned()
            .collect();
        self
    }

    /// Per-request ceiling (default `REQUEST_TIMEOUT`).
    pub fn with_timeout(mut self, timeout: Duration) -> Source {
        self.timeout = timeout;
        self
    }

    async fn send(&self, req: http::Request<Vec<u8>>) -> Result<Table, Fail> {
        let late = |_| Fail::Timeout(self.timeout);
        if !self.whole() {
            let t = tokio::time::timeout(self.timeout, self.client.request::<Table>(req));
            let mut t = t.await.map_err(late)?.map_err(Fail::Kube)?;
            add_columns(&mut t, &self.extra, &[]);
            return Ok(t);
        }
        let v = tokio::time::timeout(self.timeout, self.client.request::<Value>(req));
        let v = v.await.map_err(late)?.map_err(Fail::Kube)?;
        let paths = self.extra.iter().filter_map(|c| c.path.as_deref());
        let paths: Vec<_> = paths.filter_map(custom::steps).collect();
        let rows = v["rows"].as_array().map_or(&[][..], |l| l);
        let fields: Vec<Vec<String>> = rows
            .iter()
            .map(|r| {
                paths
                    .iter()
                    .map(|p| custom::cell(&r["object"], p))
                    .collect()
            })
            .collect();
        let t = serde_json::from_value::<Table>(v);
        let mut t = t.map_err(|e| Fail::Kube(kube::Error::SerdeError(e)))?;
        add_columns(&mut t, &self.extra, &fields);
        Ok(t)
    }

    /// A column reads a field of the objects: they are asked for whole.
    fn whole(&self) -> bool {
        self.extra.iter().any(|c| c.path.is_some())
    }

    fn url(&self) -> String {
        DynamicObject::url_path(&self.res.api_resource(), self.ns.as_deref())
    }

    async fn list_page(&self, cont: Option<&str>, limit: u32) -> Result<Table, Fail> {
        let mut lp = ListParams::default().limit(limit);
        if !self.labels.is_empty() {
            lp = lp.labels(&self.labels);
        }
        if let Some(c) = cont {
            lp = lp.continue_token(c);
        }
        let req = kube::core::Request::new(self.url()).list(&lp);
        self.send(as_table(req, self.whole())?).await
    }

    /// Cheap liveness check: a one-row list.
    async fn probe(&self) -> Result<(), Fail> {
        self.list_page(None, 1).await.map(|_| ())
    }

    /// One object as a Table row; `None` when it no longer exists.
    async fn get_row(&self, ns: Option<&str>, name: &str) -> Result<Option<Row>, Fail> {
        let url = DynamicObject::url_path(&self.res.api_resource(), ns);
        let req = kube::core::Request::new(url).get(name, &GetParams::default());
        match self.send(as_table(req, self.whole())?).await {
            Ok(t) => Ok(rows_of(t.rows).into_iter().next()),
            Err(Fail::Kube(kube::Error::Api(st))) if st.code == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// All pages. `on_page(columns, rows, first, last)`.
    async fn pages(
        &self,
        mut on_page: impl FnMut(Vec<Column>, Vec<Row>, bool, bool),
    ) -> Result<(), Fail> {
        let mut cont: Option<String> = None;
        let mut first = true;
        loop {
            let t = self.list_page(cont.as_deref(), LIST_PAGE).await?;
            cont = t.metadata.continue_.filter(|c| !c.is_empty());
            on_page(t.column_definitions, rows_of(t.rows), first, cont.is_none());
            if cont.is_none() {
                return Ok(());
            }
            first = false;
        }
    }

    /// `"secrets"` for the core group, `"certificates.cert-manager.io"` otherwise.
    fn what(&self) -> String {
        if self.res.group.is_empty() {
            self.res.plural.clone()
        } else {
            format!("{}.{}", self.res.plural, self.res.group)
        }
    }

    /// Plain error for a failed list.
    pub fn error(&self, e: &Fail) -> TableError {
        self.error_for("list", e)
    }

    /// Plain error for a failed watch; `None` for `410 Gone`, a normal
    /// desync that the watcher repairs at once by re-listing.
    pub fn watch_error(&self, e: &watcher::Error) -> Option<TableError> {
        let mut err = match e {
            watcher::Error::WatchError(st) if st.code == 410 => return None,
            watcher::Error::WatchError(st) => {
                self.kube_error("watch", &kube::Error::Api(st.clone()))
            }
            watcher::Error::InitialListFailed(k) => self.kube_error("list", k),
            watcher::Error::WatchStartFailed(k) | watcher::Error::WatchFailed(k) => {
                self.kube_error("watch", k)
            }
            watcher::Error::NoResourceVersion => TableError {
                kind: ErrorKind::Unreachable,
                message: format!("Live updates are not possible: {}", self.what()),
                raw: String::new(),
            },
        };
        err.raw = e.to_string();
        Some(err)
    }

    /// Plain error for a failed `verb` (list, get, watch).
    pub fn error_for(&self, verb: &str, e: &Fail) -> TableError {
        match e {
            Fail::Kube(k) => self.kube_error(verb, k),
            Fail::Timeout(d) => TableError {
                kind: ErrorKind::Unreachable,
                message: format!("Cluster unreachable (no answer in {} s)", d.as_secs_f32()),
                raw: e.to_string(),
            },
        }
    }

    fn kube_error(&self, verb: &str, e: &kube::Error) -> TableError {
        let raw = e.to_string();
        let (kind, message) = match e {
            kube::Error::Api(st) if st.code == 403 => {
                let place = match (&self.ns, self.res.namespaced) {
                    (Some(ns), _) => format!(" in {ns}"),
                    (None, true) => " (all namespaces)".to_string(),
                    (None, false) => String::new(),
                };
                (
                    ErrorKind::Forbidden,
                    format!("Access denied: {verb} {}{place}", self.what()),
                )
            }
            kube::Error::Api(st) if st.code == 404 => (
                ErrorKind::NotFound,
                format!("Resource not found: {}", self.what()),
            ),
            // e.g. a malformed label selector: retrying will not help.
            kube::Error::Api(st) if matches!(st.code, 400 | 422) => (
                ErrorKind::BadRequest,
                format!("Request refused by the cluster: {}", st.message),
            ),
            kube::Error::Api(st) if st.code == 429 => (
                ErrorKind::Unreachable,
                "Cluster overloaded, trying again…".into(),
            ),
            kube::Error::Api(st) if st.code >= 500 => (
                ErrorKind::Unreachable,
                "Cluster error, trying again…".into(),
            ),
            _ => match classify(e) {
                Failure::Credentials => {
                    (ErrorKind::Forbidden, Failure::Credentials.message().into())
                }
                f => (ErrorKind::Unreachable, f.message().into()),
            },
        };
        TableError { kind, message, raw }
    }

    fn api(&self) -> Api<PartialObjectMeta<DynamicObject>> {
        let ar = self.res.api_resource();
        match &self.ns {
            Some(ns) => Api::namespaced_with(self.client.clone(), ns, &ar),
            None => Api::all_with(self.client.clone(), &ar),
        }
    }
}

/// Session body: initial load (retried with backoff), then follow changes
/// until the session is dropped (which aborts this task).
pub async fn run(shared: std::sync::Arc<Shared>, src: Source) {
    let mut backoff = RETRY_MIN;
    loop {
        let res = src
            .pages(|columns, rows, first, last| {
                shared.update(|st| {
                    if first {
                        st.columns = columns;
                        st.replace_rows(rows);
                        st.error = None;
                    } else {
                        st.extend_rows(rows);
                    }
                    st.loaded = true;
                    st.complete = last;
                    true
                })
            })
            .await;
        match res {
            Ok(()) => break,
            Err(e) => {
                let err = src.error(&e);
                tracing::warn!(res = %src.res.id, error = %err.raw, "table: list failed");
                shared.update(|st| {
                    st.loaded = true;
                    st.complete = false;
                    st.set_error(err)
                });
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(RETRY_MAX);
            }
        }
    }
    follow(&shared, &src).await;
}

/// (namespace, name) of an object to fetch.
type Target = (Option<String>, String);

/// Between `Init` and `InitDone` (watch (re)start): uids seen, objects to fetch.
#[derive(Default)]
struct Resync {
    seen: HashSet<String>,
    changed: Vec<(String, Target)>,
}

fn target(m: &PartialObjectMeta<DynamicObject>) -> Option<(String, Target)> {
    let md = &m.metadata;
    Some((md.uid.clone()?, (md.namespace.clone(), md.name.clone()?)))
}

/// Follow changes for as long as the session lives. Any failure (watch, a
/// fetch, a re-list, a timeout) is shown in the session's `error` and the run
/// restarts from scratch (fresh list, then watch) with backoff: kube's
/// watcher alone would only retry the watch call, never re-list, and send
/// nothing once it works again on a quiet resource. The fresh list repairs
/// any row a failed fetch left stale (resourceVersion differs).
async fn follow(shared: &Shared, src: &Source) {
    let mut backoff = WATCH_RETRY_MIN;
    loop {
        let (healthy, err) = watch_until_failure(shared, src).await;
        tracing::warn!(res = %src.res.id, error = %err.raw, "table: watch interrupted");
        shared.update(|st| st.set_error(err));
        if healthy {
            backoff = WATCH_RETRY_MIN;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(WATCH_RETRY_MAX);
    }
}

/// One watcher run: metadata list + watch; fetch each changed object as a
/// Table row. Each batch of events is one state update and at most one `rev`
/// bump. Returns at the first failure: whether the run was healthy at some
/// point (resets the retry backoff), and the error to show.
async fn watch_until_failure(shared: &Shared, src: &Source) -> (bool, TableError) {
    let cfg = watcher::Config::default().timeout(WATCH_TIMEOUT_SECS);
    let cfg = if src.labels.is_empty() {
        cfg
    } else {
        cfg.labels(&src.labels)
    };
    // kube 5's replacement for `metadata_watcher`: metadata-only list/watch.
    let stream = watcher(src.api(), cfg);
    futures::pin_mut!(stream);
    let mut init: Option<Resync> = None;
    // A re-list not followed by an error within `RECOVER_GRACE` means the
    // watch is up (a quiet watch sends nothing to prove it).
    let mut clear_at: Option<Instant> = None;
    let mut healthy = false;
    // Listing (until `InitDone`): each page must come within the request
    // timeout. Watching: silence is normal, so probe instead.
    let mut listing = true;
    let mut last = Instant::now();

    loop {
        let quiet_limit = if listing { src.timeout } else { PROBE_EVERY };
        let first = tokio::select! {
            ev = stream.next() => match ev {
                Some(ev) => ev,
                None => return (healthy, src.error_for("watch", &Fail::Timeout(src.timeout))),
            },
            _ = until(clear_at) => {
                clear_at = None;
                healthy = true;
                shared.update(|st| st.error.take().is_some());
                continue;
            }
            _ = tokio::time::sleep_until(last + quiet_limit) => {
                if listing {
                    return (healthy, src.error_for("list", &Fail::Timeout(src.timeout)));
                }
                if let Err(e) = src.probe().await {
                    return (healthy, src.error_for("list", &e));
                }
                last = Instant::now();
                continue;
            }
        };
        last = Instant::now();
        let mut batch = vec![first];
        while batch.len() < BATCH_MAX {
            match stream.next().now_or_never() {
                Some(Some(ev)) => batch.push(ev),
                _ => break,
            }
        }

        let mut fetch: HashMap<String, Target> = HashMap::new();
        let mut removed: Vec<String> = Vec::new();
        let mut relist = false;
        // Last word on the watch's health in this batch.
        let mut health = Health::Unknown;
        for ev in batch {
            match ev {
                Err(e) => {
                    // 410 Gone is not a failure: the watcher re-lists by itself.
                    match src.watch_error(&e) {
                        Some(err) => health = Health::Failed(err),
                        None => tracing::debug!(res = %src.res.id, error = %e, "table: watch"),
                    }
                }
                Ok(Event::Init) => {
                    listing = true;
                    init = Some(Default::default());
                }
                Ok(Event::InitApply(m)) => {
                    if let (Some(r), Some((uid, t))) = (&mut init, target(&m)) {
                        r.seen.insert(uid.clone());
                        if shared.is_stale(&uid, m.metadata.resource_version.as_deref()) {
                            r.changed.push((uid, t));
                        }
                    }
                }
                Ok(Event::InitDone) => {
                    listing = false;
                    health = Health::Resynced;
                    if let Some(r) = init.take() {
                        removed.extend(shared.uids_not_in(&r.seen));
                        if r.changed.len() > REFETCH_MAX {
                            relist = true;
                        } else {
                            fetch.extend(r.changed);
                        }
                    }
                }
                Ok(Event::Apply(m)) => {
                    health = Health::Live;
                    if let Some((uid, t)) = target(&m) {
                        if shared.is_stale(&uid, m.metadata.resource_version.as_deref()) {
                            fetch.insert(uid, t);
                        }
                    }
                }
                Ok(Event::Delete(m)) => {
                    health = Health::Live;
                    if let Some(uid) = m.metadata.uid {
                        fetch.remove(&uid);
                        removed.push(uid);
                    }
                }
            }
        }

        // A failed re-list or fetch leaves rows stale: that is a failed run,
        // whatever the watch said (the restart's list repairs them).
        if relist {
            if let Err(e) = relist_all(shared, src).await {
                health = Health::Failed(src.error_for("list", &e));
            }
        }
        let fetched: Vec<(String, Result<Option<Row>, Fail>)> = futures::stream::iter(fetch)
            .map(|(uid, (ns, name))| async move { (uid, src.get_row(ns.as_deref(), &name).await) })
            .buffer_unordered(FETCH_CONCURRENCY)
            .collect()
            .await;
        if let Some(e) = fetched.iter().find_map(|(_, r)| r.as_ref().err()) {
            health = Health::Failed(src.error_for("get", e));
        }
        match &health {
            Health::Failed(_) => {}
            Health::Live => {
                clear_at = None;
                healthy = true;
            }
            Health::Resynced => clear_at = Some(Instant::now() + RECOVER_GRACE),
            Health::Unknown => {}
        }
        let mut failure = None;
        shared.update(|st| {
            let mut changed = match health {
                Health::Failed(err) => {
                    failure = Some(err);
                    false
                }
                Health::Live => st.error.take().is_some(),
                Health::Resynced | Health::Unknown => false,
            };
            for uid in &removed {
                changed |= st.remove(uid);
            }
            for (uid, res) in fetched {
                match res {
                    Ok(Some(row)) => changed |= st.upsert(row),
                    Ok(None) => changed |= st.remove(&uid),
                    Err(_) => {}
                }
            }
            changed
        });
        if let Some(err) = failure {
            return (healthy, err);
        }
    }
}

enum Health {
    Unknown,
    /// The watch, a fetch or a re-list failed: show it, restart.
    Failed(TableError),
    /// A re-list finished; the watch may be back (confirmed after a grace).
    Resynced,
    /// A watch event arrived: the watch is up.
    Live,
}

async fn until(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// Re-list everything and swap it in at once (after a large desync).
async fn relist_all(shared: &Shared, src: &Source) -> Result<(), Fail> {
    let mut cols = Vec::new();
    let mut all = Vec::new();
    src.pages(|c, rows, first, _| {
        if first {
            cols = c;
        }
        all.extend(rows);
    })
    .await?;
    shared.update(|st| {
        st.columns = cols;
        st.replace_rows(all);
        st.complete = true;
        true
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kube::core::Status;

    fn status(code: u16) -> Box<Status> {
        let mut st = Status::failure("boom", "Reason");
        st.code = code;
        Box::new(st)
    }

    fn configmaps() -> ResourceInfo {
        ResourceInfo {
            id: "v1/configmaps".into(),
            group: String::new(),
            version: "v1".into(),
            kind: "ConfigMap".into(),
            plural: "configmaps".into(),
            namespaced: true,
            verbs: vec![],
            short_names: vec![],
            scalable: false,
        }
    }

    fn source(url: &str) -> Source {
        let client = kube::Client::try_from(kube::Config::new(url.parse().unwrap())).unwrap();
        Source::new(client, configmaps(), "kit", "")
    }

    #[tokio::test]
    async fn api_errors_are_classified() {
        let src = source("http://127.0.0.1:1");
        let e = |code: u16, msg: &str| {
            let mut st = Status::failure(msg, "Reason");
            st.code = code;
            src.error_for("list", &Fail::Kube(kube::Error::Api(Box::new(st))))
        };
        let bad = e(
            400,
            "unable to parse requirement: found '=', expected: identifier",
        );
        assert_eq!(bad.kind, ErrorKind::BadRequest);
        assert_eq!(
            bad.message,
            "Request refused by the cluster: unable to parse requirement: found '=', expected: identifier"
        );
        assert!(bad.raw.contains("unable to parse"));
        assert_eq!(e(422, "invalid").kind, ErrorKind::BadRequest);
        let busy = e(429, "too many requests");
        assert_eq!(busy.kind, ErrorKind::Unreachable);
        assert_eq!(busy.message, "Cluster overloaded, trying again…");
        let boom = e(503, "service unavailable");
        assert_eq!(boom.kind, ErrorKind::Unreachable);
        assert_eq!(boom.message, "Cluster error, trying again…");
        let t = src.error_for("get", &Fail::Timeout(Duration::from_secs(15)));
        assert_eq!(t.kind, ErrorKind::Unreachable);
        assert_eq!(t.message, "Cluster unreachable (no answer in 15 s)");
    }

    /// Fake API server: answers the first `answered` requests with an empty
    /// Table, then accepts connections and never answers.
    async fn fake_server(answered: usize) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        tokio::spawn(async move {
            let mut held = Vec::new();
            let mut n = 0;
            loop {
                let (mut sock, _) = l.accept().await.unwrap();
                if n < answered {
                    n += 1;
                    let mut b = [0u8; 4096];
                    let _ = sock.read(&mut b).await;
                    let body = r#"{"kind":"Table","apiVersion":"meta.k8s.io/v1","metadata":{"resourceVersion":"1"},"columnDefinitions":[{"name":"Name","type":"string","priority":0}],"rows":[]}"#;
                    let r = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(r.as_bytes()).await;
                } else {
                    held.push(sock); // never answer, never close
                }
            }
        });
        url
    }

    async fn first_error(shared: &Shared) -> TableError {
        let p = super::super::rows::Params::default();
        let mut rev = None;
        loop {
            let r = shared.respond(rev, Duration::from_secs(5), &p).await;
            if let Some(e) = r.error {
                return e;
            }
            rev = Some(r.rev);
        }
    }

    #[tokio::test]
    async fn a_list_that_never_answers_is_unreachable_within_the_timeout() {
        let src = source(&fake_server(0).await).with_timeout(Duration::from_millis(300));
        let shared = std::sync::Arc::new(Shared::new());
        let task = tokio::spawn(run(shared.clone(), src));
        let t = Instant::now();
        let e = tokio::time::timeout(Duration::from_secs(5), first_error(&shared))
            .await
            .expect("error within 5 s");
        task.abort();
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert_eq!(e.kind, ErrorKind::Unreachable);
        assert_eq!(e.message, "Cluster unreachable (no answer in 0.3 s)");
        assert!(e.raw.contains("no response within 0.3"), "{}", e.raw);
    }

    #[tokio::test]
    async fn a_watcher_list_that_hangs_after_a_good_load_is_shown() {
        // Table list answers; the watcher's own list then hangs.
        let src = source(&fake_server(1).await).with_timeout(Duration::from_millis(300));
        let shared = std::sync::Arc::new(Shared::new());
        let task = tokio::spawn(run(shared.clone(), src));
        let e = tokio::time::timeout(Duration::from_secs(5), first_error(&shared))
            .await
            .expect("error within 5 s");
        let r = shared
            .respond(None, Duration::ZERO, &Default::default())
            .await;
        task.abort();
        assert!(r.complete, "the initial load succeeded");
        assert_eq!(e.kind, ErrorKind::Unreachable);
        assert!(e.message.starts_with("Cluster unreachable (no answer"));
    }

    #[tokio::test]
    async fn watch_errors_are_classified() {
        let src = source("http://127.0.0.1:1");

        assert!(src
            .watch_error(&watcher::Error::WatchError(status(410)))
            .is_none());

        let e = src
            .watch_error(&watcher::Error::WatchStartFailed(kube::Error::Api(status(
                403,
            ))))
            .unwrap();
        assert_eq!(e.kind, ErrorKind::Forbidden);
        assert_eq!(e.message, "Access denied: watch configmaps in kit");
        assert!(e.raw.contains("watch"), "{}", e.raw);

        let e = src
            .watch_error(&watcher::Error::InitialListFailed(kube::Error::Api(
                status(403),
            )))
            .unwrap();
        assert_eq!(e.message, "Access denied: list configmaps in kit");

        let e = src
            .watch_error(&watcher::Error::WatchError(status(500)))
            .unwrap();
        assert_eq!(e.kind, ErrorKind::Unreachable);
        assert_eq!(e.message, "Cluster error, trying again…");
    }
}
