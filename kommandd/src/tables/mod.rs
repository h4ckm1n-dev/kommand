//! Live server-side tables. One session per (ctx, res, ns, labels) keeps the
//! rows in memory and follows changes; requests filter/sort/page them and may
//! long-poll on `rev`. A session is dropped after `idle` with no request.

pub mod rows;
pub mod source;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::metrics::{self, Metrics};
use rows::{Column, Params, Row};
use source::Source;

pub const IDLE: Duration = Duration::from_secs(60);
/// Long-poll ceiling: the mod's `fetch` gives up at 30 s.
pub const MAX_WAIT: Duration = Duration::from_secs(25);
/// A new session's first request waits this long for the first page.
pub const FIRST_LOAD_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Forbidden,
    NotFound,
    Unreachable,
    BadFilter,
    /// The cluster refused the request as malformed (400/422), e.g. a bad
    /// label selector.
    BadRequest,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TableError {
    pub kind: ErrorKind,
    /// Plain sentence for the UI.
    pub message: String,
    /// Original error text, one key away in the UI.
    pub raw: String,
}

/// Body of `GET /v1/table`.
#[derive(Debug, Serialize)]
pub struct TableResponse {
    pub rev: u64,
    pub total: usize,
    /// Rows left out for being well (`faults`).
    pub hidden: usize,
    /// Its objects have replicas to change.
    pub scalable: bool,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    /// Every page of the initial list is in.
    pub complete: bool,
    pub error: Option<TableError>,
    /// What the rows lack: a kind of the workloads that couldn't be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread: Option<TableError>,
    /// CPU and memory of the rows above, on pods and nodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<TableMetrics>,
}

#[derive(Debug, Serialize)]
pub struct TableMetrics {
    #[serde(flatten)]
    pub note: metrics::Note,
    /// By row uid; a row without figures isn't there.
    pub items: HashMap<String, metrics::Usage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub ctx: String,
    pub res: String,
    pub ns: String,
    pub labels: String,
}

/// Rows of one session, addressable by uid.
pub struct State {
    pub rev: u64,
    pub columns: Vec<Column>,
    rows: Vec<Row>,
    index: HashMap<String, usize>,
    /// First page or first error arrived.
    pub loaded: bool,
    pub complete: bool,
    pub error: Option<TableError>,
}

impl State {
    fn new(rev: u64) -> State {
        State {
            rev,
            columns: Vec::new(),
            rows: Vec::new(),
            index: HashMap::new(),
            loaded: false,
            complete: false,
            error: None,
        }
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn replace_rows(&mut self, rows: Vec<Row>) {
        self.rows.clear();
        self.index.clear();
        self.extend_rows(rows);
    }

    pub fn extend_rows(&mut self, rows: Vec<Row>) {
        for r in rows {
            self.upsert(r);
        }
    }

    /// Insert or replace by uid. True if anything changed.
    pub fn upsert(&mut self, row: Row) -> bool {
        match self.index.get(&row.uid) {
            Some(&i) if self.rows[i] == row => false,
            Some(&i) => {
                self.rows[i] = row;
                true
            }
            None => {
                self.index.insert(row.uid.clone(), self.rows.len());
                self.rows.push(row);
                true
            }
        }
    }

    /// Set the error; a change only if kind or message differ (raw text
    /// varies between retries of the same failure).
    pub fn set_error(&mut self, err: TableError) -> bool {
        let same = self
            .error
            .as_ref()
            .is_some_and(|e| e.kind == err.kind && e.message == err.message);
        self.error = Some(err);
        !same
    }

    pub fn remove(&mut self, uid: &str) -> bool {
        let Some(i) = self.index.remove(uid) else {
            return false;
        };
        self.rows.swap_remove(i);
        if let Some(moved) = self.rows.get(i) {
            self.index.insert(moved.uid.clone(), i);
        }
        true
    }
}

/// State shared by the session task (writer) and requests (readers).
pub struct Shared {
    state: RwLock<State>,
    rev: watch::Sender<u64>,
}

impl Shared {
    fn new() -> Shared {
        // Start `rev` at the clock (ms) so a client's stale `since` from an
        // older session or daemon run never equals the new one by accident.
        let base = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Shared {
            state: RwLock::new(State::new(base)),
            rev: watch::channel(base).0,
        }
    }

    /// Mutate; if `f` reports a change, bump `rev` and wake long-polls.
    pub fn update(&self, f: impl FnOnce(&mut State) -> bool) {
        let mut st = self.state.write().unwrap();
        if f(&mut st) {
            st.rev += 1;
            self.rev.send_replace(st.rev);
        }
    }

    /// Unknown uid, or a different resourceVersion than the stored row.
    pub fn is_stale(&self, uid: &str, rv: Option<&str>) -> bool {
        let st = self.state.read().unwrap();
        match st.index.get(uid) {
            Some(&i) => rv != Some(st.rows[i].resource_version.as_str()),
            None => true,
        }
    }

    pub fn uids_not_in(&self, seen: &HashSet<String>) -> Vec<String> {
        let st = self.state.read().unwrap();
        st.rows
            .iter()
            .filter(|r| !seen.contains(&r.uid))
            .map(|r| r.uid.clone())
            .collect()
    }

    /// Long-poll then render one page.
    pub async fn respond(
        &self,
        since: Option<u64>,
        wait: Duration,
        params: &Params,
    ) -> TableResponse {
        self.respond_with(since, wait, params, None).await
    }

    /// Waits as `respond_with` does, on several tables: until one is no longer at its `since`.
    pub async fn changed(all: &[Arc<Session>], since: Option<u64>, wait: Duration) {
        let mut subs: Vec<_> = all.iter().map(|s| s.shared.rev.subscribe()).collect();
        let firsts = subs.iter_mut().zip(all).map(|(rx, s)| async move {
            let (loaded, rev) = {
                let st = s.shared.state.read().unwrap();
                (st.loaded, st.rev)
            };
            if !loaded {
                let _ = tokio::time::timeout(FIRST_LOAD_WAIT, rx.wait_for(|r| *r != rev)).await;
            }
        });
        futures::future::join_all(firsts).await;
        if since != Some(Shared::rev_of(all)) || subs.is_empty() {
            return;
        }
        let any = subs.iter_mut().map(|rx| {
            let now = *rx.borrow_and_update();
            Box::pin(async move { rx.wait_for(|r| *r != now).await.is_ok() })
        });
        let _ = tokio::time::timeout(wait.min(MAX_WAIT), futures::future::select_all(any)).await;
    }

    /// One revision for several tables: each only grows, so any change changes the sum.
    pub fn rev_of(all: &[Arc<Session>]) -> u64 {
        let revs = all.iter().map(|s| s.shared.state.read().unwrap().rev);
        // the clock in ms, five times: far under 2^53, which JavaScript keeps exactly
        revs.sum()
    }

    /// (columns, rows, complete, error) as they are.
    pub fn now(&self) -> (Vec<Column>, Vec<Row>, bool, Option<TableError>) {
        let st = self.state.read().unwrap();
        (
            st.columns.clone(),
            st.rows.clone(),
            st.complete,
            st.error.clone(),
        )
    }

    /// `measured`: where the CPU and MEM columns come from (PODS or NODES).
    pub async fn respond_with(
        &self,
        since: Option<u64>,
        wait: Duration,
        params: &Params,
        measured: Option<(&Metrics, usize)>,
    ) -> TableResponse {
        let start = Instant::now();
        let mut rx = self.rev.subscribe();
        let (loaded, rev) = {
            let st = self.state.read().unwrap();
            (st.loaded, st.rev)
        };
        if !loaded {
            let _ = tokio::time::timeout(FIRST_LOAD_WAIT, rx.wait_for(|r| *r != rev)).await;
        }
        let bad_filter = params.query(&[]).err();
        if let (Some(since), None) = (since, &bad_filter) {
            let deadline = start + wait.min(MAX_WAIT);
            let _ = tokio::time::timeout_at(deadline, rx.wait_for(|r| *r != since)).await;
        }

        let st = self.state.read().unwrap();
        // read after the wait: a table that doesn't change still answers with fresh figures
        let now = crate::triage::now_s();
        let figures = measured.and_then(|(m, kind)| m.all(kind, now));
        let own = st.columns.len();
        let mut columns = st.columns.clone();
        if figures.is_some() && own > 0 {
            columns.extend(["CPU", "MEM"].map(|name| Column {
                name: name.into(),
                r#type: name.to_lowercase(),
                priority: 0,
            }));
        }
        let key = |r: &Row| (r.namespace.clone().unwrap_or_default(), r.name.clone());
        let (query, bad_filter) = match params.query(&columns) {
            Ok(q) => (q, None),
            Err(b) => {
                let p = Params {
                    filter: None,
                    ..params.clone()
                };
                (p.query(&columns).expect("no filter, no error"), Some(b))
            }
        };
        let mut page = rows::view_with(&st.rows, &query, &|r, col| {
            let v = figures.as_ref()?.get(&key(r))?;
            v.get(col.checked_sub(own)?).copied()
        });
        let metrics = measured.map(|(m, kind)| TableMetrics {
            note: m.note(kind),
            items: page
                .rows
                .iter()
                .filter_map(|r| Some((r.uid.clone(), m.one(kind, &key(r), now, metrics::SPARK)?)))
                .collect(),
        });
        rows::refresh_ago(&mut page.rows, now);
        if let Some(col) = query.age {
            rows::refresh_age(&mut page.rows, col, now);
        }
        let error = st.error.clone().or(bad_filter.map(|b| TableError {
            kind: ErrorKind::BadFilter,
            message: b.message,
            raw: b.raw,
        }));
        TableResponse {
            rev: st.rev,
            total: page.total,
            hidden: page.hidden,
            scalable: false,
            unread: None,
            columns,
            rows: page.rows,
            complete: st.complete,
            error,
            metrics,
        }
    }
}

pub struct Session {
    pub shared: Arc<Shared>,
    last_seen: Mutex<Instant>,
    task: AbortHandle,
}

impl Session {
    fn touch(&self) {
        *self.last_seen.lock().unwrap() = Instant::now();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Sessions = Mutex<HashMap<Key, Arc<Session>>>;

/// Session registry.
pub struct Tables {
    sessions: Arc<Sessions>,
    idle: Duration,
    reaper: AtomicBool,
}

impl Default for Tables {
    fn default() -> Self {
        Tables::new(IDLE)
    }
}

impl Tables {
    pub fn new(idle: Duration) -> Tables {
        Tables {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            idle,
            reaper: AtomicBool::new(false),
        }
    }

    pub fn len(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The context was renamed or taken out: its name may soon mean another cluster.
    pub fn forget(&self, ctx: &str) {
        self.sessions.lock().unwrap().retain(|k, _| k.ctx != ctx);
    }

    /// Existing session (marked as used).
    pub fn get(&self, key: &Key) -> Option<Arc<Session>> {
        let s = self.sessions.lock().unwrap().get(key).cloned()?;
        s.touch();
        Some(s)
    }

    /// Existing session, or a new one reading from `src`. Needs a Tokio runtime.
    pub fn open(&self, key: Key, src: Source) -> Arc<Session> {
        self.start_reaper();
        let mut map = self.sessions.lock().unwrap();
        if let Some(s) = map.get(&key) {
            s.touch();
            return s.clone();
        }
        let shared = Arc::new(Shared::new());
        let task = tokio::spawn(source::run(shared.clone(), src)).abort_handle();
        let s = Arc::new(Session {
            shared,
            last_seen: Mutex::new(Instant::now()),
            task,
        });
        map.insert(key, s.clone());
        s
    }

    fn start_reaper(&self) {
        if self.reaper.swap(true, Ordering::SeqCst) {
            return;
        }
        let sessions: Weak<Sessions> = Arc::downgrade(&self.sessions);
        let idle = self.idle;
        let every = (idle / 4).clamp(Duration::from_millis(100), Duration::from_secs(15));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(sessions) = sessions.upgrade() else {
                    return;
                };
                // Dropped outside the lock; `Drop` aborts each session task.
                let expired: Vec<Arc<Session>> = {
                    let mut map = sessions.lock().unwrap();
                    let keys: Vec<Key> = map
                        .iter()
                        .filter(|(_, s)| s.last_seen.lock().unwrap().elapsed() >= idle)
                        .map(|(k, _)| k.clone())
                        .collect();
                    keys.iter().filter_map(|k| map.remove(k)).collect()
                };
                drop(expired);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(uid: &str, rv: &str) -> Row {
        Row {
            uid: uid.into(),
            name: uid.into(),
            namespace: None,
            cells: vec![serde_json::json!(uid)],
            created: None,
            read_at: 0,
            resource_version: rv.into(),
        }
    }

    #[test]
    fn upsert_and_remove_keep_the_uid_index_right() {
        let mut st = State::new(0);
        st.replace_rows(vec![row("a", "1"), row("b", "1"), row("c", "1")]);
        assert!(!st.upsert(row("b", "1")), "same row is not a change");
        assert!(st.upsert(row("b", "2")));
        assert!(st.remove("a")); // swap_remove moves "c" into slot 0
        assert!(!st.remove("a"));
        assert!(st.upsert(row("c", "9")));
        let uids: Vec<_> = st.rows().iter().map(|r| r.uid.as_str()).collect();
        assert_eq!(uids, ["c", "b"]);
        assert_eq!(st.rows()[0].resource_version, "9");
        assert!(st.remove("c") && st.remove("b") && st.rows().is_empty());
    }

    #[test]
    fn same_error_again_is_not_a_change() {
        let err = |msg: &str, raw: &str| TableError {
            kind: ErrorKind::Forbidden,
            message: msg.into(),
            raw: raw.into(),
        };
        let mut st = State::new(0);
        assert!(st.set_error(err("a", "1")));
        assert!(!st.set_error(err("a", "2")), "raw text alone changed");
        assert_eq!(st.error.as_ref().unwrap().raw, "2");
        assert!(st.set_error(err("b", "2")));
    }

    #[tokio::test]
    async fn long_poll_returns_on_bump_or_after_wait() {
        let shared = Arc::new(Shared::new());
        shared.update(|st| {
            st.loaded = true;
            st.complete = true;
            st.columns = vec![Column {
                name: "Name".into(),
                r#type: "string".into(),
                priority: 0,
            }];
            true
        });
        let p = Params::default();
        let rev = shared.respond(None, Duration::ZERO, &p).await.rev;

        // nothing changes: same rev after the wait
        let t = Instant::now();
        let r = shared
            .respond(Some(rev), Duration::from_millis(200), &p)
            .await;
        assert_eq!(r.rev, rev);
        assert!(t.elapsed() >= Duration::from_millis(200));

        // a change wakes the waiter early
        let s2 = shared.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            s2.update(|st| st.upsert(row("x", "1")));
        });
        let t = Instant::now();
        let r = shared.respond(Some(rev), Duration::from_secs(10), &p).await;
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!((r.rev, r.total), (rev + 1, 1));

        // an unchanged update does not bump
        shared.update(|st| st.upsert(row("x", "1")));
        assert_eq!(shared.respond(None, Duration::ZERO, &p).await.rev, rev + 1);

        // a `since` that is no longer current returns at once
        let t = Instant::now();
        let r = shared
            .respond(Some(rev), Duration::from_secs(600), &p)
            .await;
        assert!(t.elapsed() < Duration::from_secs(1));
        assert_eq!(r.rev, rev + 1);
    }

    #[tokio::test(start_paused = true)]
    async fn wait_is_clamped_to_25_s() {
        let shared = Shared::new();
        shared.update(|st| {
            st.loaded = true;
            true
        });
        let rev = shared
            .respond(None, Duration::ZERO, &Params::default())
            .await
            .rev;
        let t = Instant::now();
        shared
            .respond(Some(rev), Duration::from_secs(600), &Params::default())
            .await;
        assert_eq!(t.elapsed().as_secs(), 25);
    }

    #[tokio::test]
    async fn responses_re_render_the_age_cell() {
        let shared = Shared::new();
        let two_hours_ago = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            - 2 * 3600;
        shared.update(|st| {
            st.loaded = true;
            st.columns = ["Name", "Age"]
                .map(|n| Column {
                    name: n.into(),
                    r#type: "string".into(),
                    priority: 0,
                })
                .to_vec();
            let mut r = row("x", "1");
            r.cells = vec![serde_json::json!("x"), serde_json::json!("5s")];
            r.created = Some(two_hours_ago);
            st.upsert(r)
        });
        let r = shared
            .respond(None, Duration::ZERO, &Params::default())
            .await;
        assert_eq!(r.rows[0].cells[1], serde_json::json!("120m"));
    }

    #[test]
    fn errors_serialize_with_snake_case_kind() {
        let e = TableError {
            kind: ErrorKind::BadFilter,
            message: "m".into(),
            raw: "r".into(),
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            serde_json::json!({"kind": "bad_filter", "message": "m", "raw": "r"})
        );
    }
}
