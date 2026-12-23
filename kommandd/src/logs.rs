//! Live logs of a pod, a workload or a whole application, for the Logs view: one session per view
//! follows every container of every matching pod (pods that appear later too) into a bounded ring in
//! memory, read by long poll with a cursor. Nothing is ever written to disk. A session nobody asks
//! for ends, and its streams with it.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

mod filter;
mod fuzzy;
pub mod text;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    extract::{Path, Query, State as Ax},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use futures::{AsyncBufRead, AsyncBufReadExt, StreamExt};
use k8s_openapi::api::core::v1::{ContainerStateTerminated, ContainerStatus, Pod, PodStatus};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;
use k8s_openapi::jiff::Timestamp;
use kube::api::{Api, LogParams};
use kube::runtime::watcher::{self, watcher, Event};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{timeout, timeout_at, Instant};

use crate::{
    actions::{keep_open, selector_of},
    app_ops::{logs_script, pods_of},
    kube::Kube,
    objects::{
        api_failure, api_for, label, plain, valid_input, valid_label, valid_subdomain, API_TIMEOUT,
    },
    policy::{check, resolve, ActionKind, ConfirmGiven},
    server::{bad_request, failure, find_resource, AppState},
    tables::MAX_WAIT,
};
use filter::{Filter, Seen, Verdict};
use text::{Follows, Level, Styles};

/// The ring: whichever is reached first drops the oldest lines.
pub const MAX_LINES: usize = 50_000;
pub const MAX_BYTES: usize = 16 << 20;
/// Past this a line is cut, and says so.
const MAX_LINE: usize = 16 << 10;
/// Read of a line before it is cut: a long JSON line says its level only once whole.
const MAX_READ: usize = 256 << 10;
/// What a stored line costs besides its text.
const LINE_COST: usize = 96;
/// Connections one session holds; the other containers wait for one of them to end.
pub const MAX_STREAMS: usize = 30;
/// Likewise for all the pods of a cluster or of some namespaces.
pub const WIDE_STREAMS: usize = 200;
/// Past this many in all, a new wide session gets fewer.
const ALL_STREAMS: usize = 600;
/// Namespaces chosen, each followed by its own watch, and pods or workloads chosen among theirs.
const MAX_CHOSEN: usize = 100;
/// Workloads of an application followed, each by its own watch.
const MAX_WATCHES: usize = 20;
const MAX_SESSIONS: usize = 12;
/// Containers named over a session's life (rollouts add some).
const MAX_SOURCES: usize = 1000;
/// One answer: escaping can double it, and the mod's `fetch` takes 8 MiB.
const ANSWER_LINES: usize = 5000;
const ANSWER_BYTES: usize = 3 << 20;
/// Steps counted for the histogram: 10 s each over a day, longer ones over more.
const MAX_STEPS: usize = 8640;
/// The longest period: 30 days.
const MAX_SINCE: i64 = 30 * 86_400;
/// Lines shown around those a search finds, at most.
const MAX_AROUND: usize = 50;
/// What a loose search gives, and how much of a line.
const FOUND: usize = 200;
const EXCERPT: usize = 400;

const IDLE: Duration = Duration::from_secs(120);
/// Lines close together leave in one answer.
const BATCH: Duration = Duration::from_millis(50);
/// A stream silent this long has given its past lines, once it gave one.
const QUIET: Duration = Duration::from_millis(300);
/// A stream that gave nothing for this long has nothing to give.
const NOTHING: Duration = Duration::from_secs(3);
/// Past lines are not told apart from new ones for longer: a node's clock may be far behind.
const PAST_MAX_NS: i64 = 30_000_000_000;
/// The first answer waits this long for past lines, to give them in order of time.
const SETTLE: Duration = Duration::from_secs(3);
/// A stream silent this long is opened again: a connection that died alone never says so.
const SILENT: Duration = Duration::from_secs(120);
/// A deleted pod's stream ends by itself, unless its connection is dead.
const LAST_WORDS: Duration = Duration::from_secs(5);
/// The API server is asked this often whether it still answers: open streams wouldn't tell.
const PROBE: Duration = Duration::from_secs(20);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// A line older than the newest by more than this comes late, and is shown as such.
const LATE_NS: i64 = 2_000_000_000;
/// How far ahead of this Mac a node's clock may be before a cut period goes unnoticed.
const SKEW_NS: i64 = 2_000_000_000;
const RETRY_MAX: Duration = Duration::from_secs(30);

// ---- the ring ----------------------------------------------------------------------------------

struct Line {
    seq: u64,
    ts: i64,
    src: usize,
    level: Level,
    /// Its level, or for a stack trace's lines the level of the entry they belong to.
    under: Level,
    late: Late,
    /// It is the rest of the entry above.
    rest: bool,
    /// The same for lines that say the same thing, see `text::shape`.
    shape: u32,
    styles: Styles,
    text: String,
}

impl Line {
    fn cost(&self) -> usize {
        self.text.len() + self.styles.len() * 12 + LINE_COST
    }
}

/// Older than lines already given: a queued container's past, a stream cut then opened again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Late {
    No,
    /// The first of its container's run of them.
    First,
    Yes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    /// Nothing to read yet (image pull, init).
    Starting,
    /// It won't start, or keeps crashing, and its note says why.
    Stuck,
    /// Every connection is taken.
    Queued,
    Open,
    Ended,
    Failed,
}

#[derive(Serialize)]
struct Source {
    ns: String,
    pod: String,
    container: String,
    previous: bool,
    status: Status,
    /// It has lines that were asked for and have not all come.
    reading: bool,
    /// Older lines of the period exist that were not asked for: all is here since then only (ms).
    cut: Option<i64>,
    /// It ran before in the period, and what it said until then (ms) isn't here.
    restarted: Option<i64>,
    /// Some of what it said can't be asked for any more: Kubernetes keeps one run besides the current one,
    /// and nothing of a deleted pod.
    lost: bool,
    note: Option<String>,
    #[serde(skip)]
    last: Level,
    #[serde(skip)]
    late: bool,
}

impl Source {
    fn new(ns: &str, pod: &str, container: &str, previous: bool) -> Source {
        Source {
            ns: ns.into(),
            pod: pod.into(),
            container: container.into(),
            previous,
            status: Status::Starting,
            reading: false,
            cut: None,
            restarted: None,
            lost: false,
            note: None,
            last: Level::Unknown,
            late: false,
        }
    }
}

#[derive(Default)]
struct Step {
    by_level: [u32; 5],
    seq: u64,
}

#[derive(Clone, Serialize)]
struct Problem {
    message: String,
    raw: String,
}

struct State {
    ring: VecDeque<Line>,
    bytes: usize,
    /// Of the last line stored; the ring's are contiguous.
    seq: u64,
    dropped: u64,
    /// Time of the newest line dropped: late ones make it another than the ring's first.
    dropped_to: Option<i64>,
    /// By time divided by `step` (ns).
    steps: BTreeMap<i64, Step>,
    step: i64,
    sources: Vec<Source>,
    containers: BTreeSet<String>,
    pods: usize,
    /// Anything but lines changed.
    rev: u64,
    problems: BTreeMap<usize, Problem>,
    notes: BTreeSet<String>,
    /// Past lines of all streams, until they can be put in order of time.
    backlog: Option<Vec<Line>>,
    /// Streams still giving past lines, and pod lists not read yet.
    behind: usize,
    /// Time of the newest line stored.
    newest: i64,
    /// Since when (ms) the API server no longer answers, and what it was asked.
    offline: Option<Offline>,
}

#[derive(Clone, Serialize)]
struct Offline {
    since: i64,
    raw: String,
}

impl State {
    fn new(since: i64) -> State {
        State {
            ring: VecDeque::new(),
            bytes: 0,
            seq: 0,
            dropped: 0,
            dropped_to: None,
            steps: BTreeMap::new(),
            step: (since / MAX_STEPS as i64 / 60 * 60).max(10) * 1_000_000_000,
            sources: Vec::new(),
            containers: BTreeSet::new(),
            pods: 0,
            rev: 1,
            problems: BTreeMap::new(),
            notes: BTreeSet::new(),
            backlog: Some(Vec::new()),
            behind: 0,
            newest: i64::MIN,
            offline: None,
        }
    }

    fn push(&mut self, line: Line) {
        match &mut self.backlog {
            Some(b) => {
                self.bytes += line.cost();
                b.push(line);
                if b.len() >= 2 * MAX_LINES || self.bytes >= 2 * MAX_BYTES {
                    self.settle();
                }
            }
            None => self.append(line),
        }
    }

    fn settle(&mut self) {
        let Some(mut b) = self.backlog.take() else {
            return;
        };
        self.bytes = 0;
        self.rev += 1;
        b.sort_by_key(|l| l.ts); // stable: a container's own order is kept
        for l in b {
            self.append(l);
        }
    }

    fn append(&mut self, mut l: Line) {
        self.seq += 1;
        l.seq = self.seq;
        let source = &mut self.sources[l.src];
        let above = source.last;
        let rest = l.level == Level::Unknown
            && match text::follows(&l.text) {
                Follows::Always => true,
                Follows::AnError => matches!(above, Level::Error | Level::Warn),
                Follows::No => false,
            };
        l.rest = rest;
        if rest {
            l.under = above;
        } else {
            source.last = l.level;
        }
        let late = l.ts < self.newest.saturating_sub(LATE_NS);
        l.late = match (late, std::mem::replace(&mut source.late, late)) {
            (false, _) => Late::No,
            (true, false) => Late::First,
            (true, true) => Late::Yes,
        };
        self.newest = self.newest.max(l.ts);
        let m = self.steps.entry(l.ts.div_euclid(self.step)).or_default();
        m.by_level[l.level as usize] += 1;
        m.seq = l.seq;
        if self.steps.len() > MAX_STEPS {
            self.steps.pop_first();
        }
        self.bytes += l.cost();
        self.ring.push_back(l);
        while self.ring.len() > MAX_LINES || self.bytes > MAX_BYTES {
            let old = self.ring.pop_front().expect("over a bound: not empty");
            self.bytes -= old.cost();
            self.dropped += 1;
            self.dropped_to = self.dropped_to.max(Some(old.ts));
        }
    }

    /// Since when (ms) nothing is missing, in what was read and in what is kept. None: the whole period.
    fn whole_since(&self) -> (Option<i64>, Option<i64>) {
        let from = self.sources.iter().filter_map(|x| x.cut.max(x.restarted));
        let from = from.max();
        let dropped = self.dropped_to.map(|t| t.div_euclid(1_000_000));
        (from, dropped.max(from))
    }

    fn seen<'a>(&'a self, l: &'a Line) -> Seen<'a> {
        let s = &self.sources[l.src];
        Seen {
            ns: &s.ns,
            pod: &s.pod,
            container: &s.container,
            ts: l.ts,
            under: l.under,
            text: &l.text,
        }
    }

    /// The lines after `cursor` that `f` keeps, and up to `around` lines each side of those a search
    /// finds, moving `cursor` past all it looked at. With no cursor, the last `tail` of them, and how
    /// many it leaves behind. `given`: the last line this client has.
    fn page(
        &self,
        cursor: &mut Option<u64>,
        given: u64,
        f: &Filter,
        tail: usize,
        around: usize,
    ) -> Page {
        let first = self.seq + 1 - self.ring.len() as u64;
        let mut p = Page {
            by: vec![0; f.len()],
            ..Page::default()
        };
        // sources whose late run began in a line not given: the next one says it
        // ponytail: forgotten between two answers, where a filter may lose the notice
        let mut late = BTreeSet::new();
        let test = |l: &Line| f.test(&self.seen(l));
        let start = match *cursor {
            Some(c) => {
                p.missed = first.saturating_sub(c.saturating_add(1));
                (c.saturating_add(1).max(first) - first) as usize
            }
            None if tail >= self.ring.len() => 0,
            None => {
                let mut kept = 0;
                let mut start = self.ring.len();
                for (i, l) in self.ring.iter().enumerate().rev() {
                    match test(l) {
                        Verdict::Kept { .. } if kept < tail => {
                            kept += 1;
                            start = i;
                        }
                        Verdict::Kept { hit } => {
                            p.older += 1;
                            p.older_hits += usize::from(hit);
                        }
                        _ => {}
                    }
                }
                for l in self.ring.iter().take(start) {
                    p.leave_out(test(l));
                    match l.late {
                        Late::First => _ = late.insert(l.src),
                        Late::No => _ = late.remove(&l.src),
                        Late::Yes => {}
                    }
                }
                start
            }
        };
        let start = start.min(self.ring.len());
        // how many more lines the last one found still brings: it may be of the answer before
        let mut after = 0;
        if around > 0 && cursor.is_some() {
            let mut near = 0;
            for l in self.ring.range(..start).rev().take(MAX_AROUND * 20) {
                match test(l) {
                    Verdict::Kept { .. } => {
                        after = around - near;
                        break;
                    }
                    Verdict::NotFound if near + 1 == around => break,
                    Verdict::NotFound => near += 1,
                    _ => {}
                }
            }
        }
        let mut bytes = 0;
        let mut at = first + start as u64 - 1;
        let mut given = given.max(first.saturating_sub(1));
        for (i, l) in self.ring.iter().enumerate().skip(start) {
            let verdict = test(l);
            let mut out = Vec::new();
            match verdict {
                Verdict::Kept { .. } => {
                    if around > 0 && f.searches_only() {
                        let fresh = self.ring.range(..i).rev().take_while(|b| b.seq > given);
                        out.extend(fresh.filter(|b| test(b) == Verdict::NotFound).take(around));
                        out.reverse();
                        p.found_nothing -= out.len() as i64;
                        after = around;
                    }
                    out.push(l);
                }
                Verdict::NotFound if after > 0 => {
                    after -= 1;
                    out.push(l);
                }
                v => {
                    p.leave_out(v);
                    if l.late == Late::First {
                        late.insert(l.src);
                    }
                }
            }
            let size: usize = out.iter().map(|l| l.text.len()).sum();
            if !out.is_empty()
                && (p.lines.len() + out.len() > ANSWER_LINES || bytes + size > ANSWER_BYTES)
            {
                p.more = true;
                break;
            }
            bytes += size;
            for o in out {
                let first = late.remove(&o.src) && o.late == Late::Yes || o.late == Late::First;
                let hit = o.seq == l.seq && verdict == Verdict::Kept { hit: true };
                p.lines.push(LineOut(
                    o.seq,
                    o.ts.div_euclid(1_000_000),
                    o.src,
                    o.level.letter(),
                    u8::from(hit) | u8::from(first) << 1 | u8::from(o.rest) << 2,
                    o.text.clone(),
                    o.shape,
                    o.styles.clone(),
                    if hit { f.marks(&o.text) } else { Vec::new() },
                ));
                given = o.seq;
            }
            at = l.seq;
        }
        *cursor = Some(at);
        p
    }

    /// The lines `f` keeps that `q` loosely matches, the best first, the latest before the others.
    fn find(&self, q: &fuzzy::Query, f: &Filter) -> Value {
        let (mut all, mut buf, mut read) = (Vec::new(), Vec::new(), 0);
        for (i, l) in self.ring.iter().enumerate() {
            if !matches!(f.test(&self.seen(l)), Verdict::Kept { .. }) {
                continue;
            }
            read += 1;
            if let Some(x) = q.find(&l.text, &mut buf) {
                all.push((x.score, i, x.at));
            }
        }
        all.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let ms = |l: Option<&Line>| l.map(|l| l.ts.div_euclid(1_000_000));
        json!({
            "total": all.len(),
            "read": read,
            "from": ms(self.ring.front()),
            "to": ms(self.ring.back()),
            "items": all.iter().take(FOUND).map(|(_, i, at)| {
                let l = &self.ring[*i];
                let (text, at) = excerpt(&l.text, at);
                json!([l.seq, ms(Some(l)), l.src, l.level.letter(), text, at])
            }).collect::<Vec<_>>(),
        })
    }
}

/// The part of a long line where the letters were found, and where they are in it (UTF-16).
fn excerpt(text: &str, at: &[usize]) -> (String, Vec<usize>) {
    let first = at.first().copied().unwrap_or(0);
    let from = if first > 80 { first - 40 } else { 0 };
    let mut out = String::from(if from > 0 { "…" } else { "" });
    let (mut units, mut places) = (out.encode_utf16().count(), Vec::new());
    for (i, c) in text.chars().enumerate().skip(from).take(EXCERPT) {
        if at.binary_search(&i).is_ok() {
            places.push(units);
        }
        units += c.len_utf16();
        out.push(c);
    }
    (out, places)
}

/// seq, time (ms), source, level, bits (1: the search matches, 2: its container's older lines start
/// here, 4: the rest of the entry above), text, shape, its own colours,
/// where the search matches.
#[derive(Serialize)]
struct LineOut(
    u64,
    i64,
    usize,
    &'static str,
    u8,
    String,
    u32,
    Styles,
    Vec<(u32, u32)>,
);

#[derive(Default)]
struct Page {
    lines: Vec<LineOut>,
    more: bool,
    /// Dropped from the ring before this client read them.
    missed: u64,
    older: usize,
    older_hits: usize,
    /// Left out by each filter, by the levels, by the levels only for want of one, by the search. The
    /// last is what to add to the count before: a line may be shown after all, around one found later.
    by: Vec<usize>,
    by_level: usize,
    no_level: usize,
    found_nothing: i64,
}

impl Page {
    fn leave_out(&mut self, v: Verdict) {
        match v {
            Verdict::By(i) => self.by[i] += 1,
            Verdict::Level => self.by_level += 1,
            Verdict::NoLevel => self.no_level += 1,
            Verdict::NotFound => self.found_nothing += 1,
            Verdict::Kept { .. } => {}
        }
    }

    /// With what an answer that wasn't sent had already counted.
    fn add_left_out(&mut self, o: &Page) {
        self.by.iter_mut().zip(&o.by).for_each(|(a, b)| *a += b);
        self.by_level += o.by_level;
        self.no_level += o.no_level;
        self.found_nothing += o.found_nothing;
    }
}

// ---- a session ---------------------------------------------------------------------------------

/// What to follow, and from when.
struct Spec {
    ctx: String,
    title: String,
    /// When the period begins (ns): it doesn't slide while a container waits for its turn.
    start: i64,
    /// Namespace, and either one pod's name or a label selector.
    targets: Vec<(String, Pods)>,
    /// Connections held at most.
    streams: usize,
    since: i64,
    container: Option<String>,
    init: bool,
    previous: bool,
    /// As far back as the ring can hold.
    deep: bool,
}

#[derive(Clone)]
enum Pods {
    Named(String),
    Selected(String),
    /// Every pod of the namespace, or of the cluster when it has no name.
    All,
    /// Those with one of these names, or made by a workload with one of them.
    Among(BTreeSet<String>),
}

impl Pods {
    fn holds(&self, p: &Pod) -> bool {
        let Pods::Among(names) = self else {
            return true;
        };
        let mine = p.metadata.name.as_ref();
        mine.is_some_and(|n| names.contains(n)) || maker(p).is_some_and(|(_, n)| names.contains(&n))
    }
}

/// The workload a pod comes from, as its own metadata tells it: a ReplicaSet's name less its hash is its Deployment's.
fn maker(p: &Pod) -> Option<(String, String)> {
    let o = p.metadata.owner_references.iter().flatten();
    let o = o.into_iter().find(|o| o.controller == Some(true))?;
    let hash = p.metadata.labels.as_ref()?.get("pod-template-hash");
    let of = hash.and_then(|h| o.name.strip_suffix(h.as_str())?.strip_suffix('-'));
    Some(match (o.kind.as_str(), of) {
        ("ReplicaSet", Some(d)) => ("Deployment".into(), d.into()),
        _ => (o.kind.clone(), o.name.clone()),
    })
}

struct Shared {
    state: Mutex<State>,
    tick: watch::Sender<()>,
    spec: Spec,
    kube: Arc<Kube>,
    /// Replaced when its connections may be dead.
    client: Mutex<kube::Client>,
    gate: Arc<Gate>,
    /// Told when connections opened before now can't be trusted: all are opened again.
    kick: watch::Sender<()>,
    /// Streams open now in the whole registry.
    live: Arc<AtomicUsize>,
}

impl Shared {
    fn client(&self) -> kube::Client {
        self.client.lock().unwrap().clone()
    }

    fn update<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let r = f(&mut self.state.lock().unwrap());
        self.tick.send_replace(());
        r
    }

    fn source(&self, i: usize, f: impl FnOnce(&mut Source)) {
        self.update(|st| {
            f(&mut st.sources[i]);
            st.rev += 1;
        });
    }

    /// A stream or a pod list has given what it had from before.
    fn caught_up(&self) {
        self.update(|st| {
            st.behind = st.behind.saturating_sub(1);
            if st.behind == 0 {
                st.settle();
            }
        });
    }

    async fn respond(&self, q: &ReadQuery, f: &Filter) -> Value {
        let deadline = Instant::now() + Duration::from_secs(q.wait).min(MAX_WAIT);
        let mut rx = self.tick.subscribe();
        let mut cursor = q.cursor;
        let mut left_out: Option<Page> = None;
        loop {
            rx.borrow_and_update();
            {
                let st = self.state.lock().unwrap();
                let settled = st.backlog.is_none();
                let mut page = if settled {
                    let (tail, around) = (q.tail.clamp(1, MAX_LINES), q.around.min(MAX_AROUND));
                    st.page(&mut cursor, q.given, f, tail, around)
                } else {
                    Page::default()
                };
                if let Some(o) = &left_out {
                    page.add_left_out(o);
                }
                let news = settled && (q.rev != Some(st.rev) || page.missed > 0);
                if news || !page.lines.is_empty() || Instant::now() >= deadline {
                    return self.answer(&st, page, q.cursor, cursor);
                }
                left_out = settled.then_some(page);
            }
            let _ = timeout_at(deadline, rx.changed()).await;
            tokio::time::sleep_until(deadline.min(Instant::now() + BATCH)).await;
        }
    }

    fn answer(&self, st: &State, p: Page, from: Option<u64>, cursor: Option<u64>) -> Value {
        // a step is sent again when a line was added to it: the client replaces its count
        let steps: Vec<_> = st
            .steps
            .iter()
            .filter(|(_, m)| from.is_none_or(|c| m.seq > c))
            .map(|(k, m)| (k, m.by_level))
            .collect();
        let (cut, held) = st.whole_since();
        let count = |s: Status| st.sources.iter().filter(|x| x.status == s).count();
        json!({
            "cursor": cursor,
            "rev": st.rev,
            "loading": st.backlog.is_some(),
            "lines": p.lines,
            "more": p.more,
            "missed": p.missed,
            "older": p.older,
            "older_hits": p.older_hits,
            "left_out": {"filters": p.by, "level": p.by_level, "no_level": p.no_level, "search": p.found_nothing},
            // since when nothing is missing (null: the whole period), in what was read and in what is kept
            "start": self.spec.start / 1_000_000,
            "from": cut,
            "held_from": held,
            "offline": st.offline,
            "held": st.ring.len(),
            "dropped": st.dropped,
            "steps": steps,
            "step": st.step / 1_000_000,
            "pods": st.pods,
            "sources": st.sources,
            "containers": st.containers,
            "streams": {"open": count(Status::Open), "queued": count(Status::Queued), "max": self.spec.streams},
            "notes": st.notes,
            "error": st.problems.values().next(),
        })
    }
}

/// The connections of a session. Those that wait get one by rank, then in order of arrival.
struct Gate(Mutex<Places>);

struct Places {
    free: usize,
    next: u64,
    waiting: BTreeMap<u64, (u8, oneshot::Sender<Slot>)>,
}

/// One connection, given back when dropped.
struct Slot(Option<Arc<Gate>>);

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(g) = self.0.take() {
            g.release();
        }
    }
}

impl Gate {
    fn new(free: usize) -> Arc<Gate> {
        Arc::new(Gate(Mutex::new(Places {
            free,
            next: 0,
            waiting: BTreeMap::new(),
        })))
    }

    fn try_take(self: &Arc<Self>) -> Option<Slot> {
        let mut p = self.0.lock().unwrap();
        p.free = p.free.checked_sub(1)?;
        Some(Slot(Some(self.clone())))
    }

    /// A place in the queue: dropping the receiver leaves it.
    fn wait(self: &Arc<Self>, rank: u8) -> (u64, oneshot::Receiver<Slot>) {
        let (tx, rx) = oneshot::channel();
        let mut p = self.0.lock().unwrap();
        p.next += 1;
        let id = p.next;
        p.waiting.insert(id, (rank, tx));
        drop(p);
        // one may have been given back since the caller looked
        drop(self.try_take());
        (id, rx)
    }

    fn rerank(&self, id: u64, rank: u8) {
        if let Some(w) = self.0.lock().unwrap().waiting.get_mut(&id) {
            w.0 = rank;
        }
    }

    fn release(self: Arc<Self>) {
        loop {
            let mut p = self.0.lock().unwrap();
            let first = p.waiting.iter().map(|(id, w)| (w.0, *id)).min();
            let Some((_, id)) = first else {
                p.free += 1;
                return;
            };
            let (_, tx) = p.waiting.remove(&id).expect("just found");
            drop(p);
            // refused by one that left the queue: the next
            match tx.send(Slot(Some(self.clone()))) {
                Ok(()) => return,
                Err(mut slot) => slot.0 = None,
            }
        }
    }
}

/// A container as its pod's status tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Life {
    restarts: i32,
    /// Start (ns) of the run its log is of now.
    began: Option<i64>,
    /// Start and end of the one before, when its log can be asked for.
    before: Option<(Option<i64>, i64)>,
    running: bool,
    /// It ran at least once: there is a log.
    readable: bool,
    /// Who is followed first when connections run out: 0 crashing or stuck, 1 not ready, 2 the others.
    rank: u8,
    /// Why it doesn't run.
    why: Option<String>,
    /// And it won't without help.
    stuck: bool,
}

/// `what`, and what Kubernetes adds to it: cluster text, cleaned and bounded.
fn because(what: &str, more: Option<&String>) -> String {
    let more = more.map(|m| text::clean(&m.replace('\n', " ")).0);
    match more.filter(|m| !m.trim().is_empty()) {
        Some(m) if m.chars().count() > 200 => {
            format!("{what}: {}…", m.chars().take(200).collect::<String>())
        }
        Some(m) => format!("{what}: {m}"),
        None => what.into(),
    }
}

fn exit(t: &ContainerStateTerminated) -> String {
    match (t.exit_code, t.reason.as_deref()) {
        (0, _) => "finished".into(),
        (_, Some("OOMKilled")) => "killed: out of memory".into(),
        (n, _) => format!("stopped with code {n}"),
    }
}

fn life(s: &ContainerStatus) -> Life {
    let state = s.state.as_ref();
    let ended = state.and_then(|s| s.terminated.as_ref());
    let before = s.last_state.as_ref().and_then(|s| s.terminated.as_ref());
    let running = state.is_some_and(|s| s.running.is_some());
    let waiting = state.and_then(|s| s.waiting.as_ref());
    let (why, stuck) = match (waiting, ended) {
        (Some(w), _) => {
            let more = w.message.as_ref();
            match w.reason.as_deref().unwrap_or_default() {
                "" => ("not started yet".into(), false),
                "ContainerCreating" => ("container being created".into(), false),
                "PodInitializing" => ("waiting for the initialization to end".into(), false),
                "CrashLoopBackOff" => {
                    let how = before.map_or("stops at startup".into(), exit);
                    (format!("keeps crashing, {how}"), true)
                }
                "ErrImagePull" | "ImagePullBackOff" | "InvalidImageName" | "ErrImageNeverPull" => {
                    (because("can't pull the image", more), true)
                }
                "CreateContainerConfigError" => (because("configuration refused", more), true),
                "CreateContainerError" | "RunContainerError" => {
                    (because("can't start", more), true)
                }
                other => (because(&text::clean(other).0, more), false),
            }
        }
        (None, Some(t)) => (exit(t), false),
        (None, None) if running => (String::new(), false),
        (None, None) => ("not started yet".into(), false),
    };
    let failed = ended.or(before).is_some_and(|t| t.exit_code != 0);
    let ns = |t: &Option<Time>| t.as_ref().map(|t| t.0.as_nanosecond() as i64);
    // while it waits, its log is that of the run that ended last, and the one before is gone
    let (began, earlier) = match (state.and_then(|s| s.running.as_ref()), ended) {
        (Some(r), _) => (ns(&r.started_at), before),
        (_, Some(t)) => (ns(&t.started_at), before),
        _ => (before.and_then(|t| ns(&t.started_at)), None),
    };
    Life {
        restarts: s.restart_count,
        began,
        before: earlier.and_then(|t| Some((ns(&t.started_at), ns(&t.finished_at)?))),
        running,
        readable: running || ended.is_some() || before.is_some(),
        rank: match (stuck || failed && !s.ready, ended) {
            (true, _) => 0,
            (_, Some(_)) => 2, // it has finished
            _ => u8::from(s.ready) + 1,
        },
        why: Some(why).filter(|w| !w.is_empty()),
        stuck,
    }
}

/// What `l` said since `start` in runs that won't be read (`previous`: the one before will): until when,
/// and whether it can't be read at all.
fn unread(l: &Life, start: i64, previous: bool) -> Option<(i64, bool)> {
    let within = |t: Option<i64>, runs: i32| t.filter(|t| *t >= start && l.restarts >= runs);
    match l.before {
        Some((_, ended)) if !previous => {
            (ended >= start).then(|| (l.began.unwrap_or(ended), false))
        }
        Some((began, _)) => within(began, 2).map(|t| (t, true)),
        None => within(l.began, 1).map(|t| (t, true)),
    }
}

fn life_of(pod: &Pod, container: &str) -> Option<Life> {
    let st = pod.status.as_ref()?;
    let all = [&st.init_container_statuses, &st.container_statuses];
    let mut all = all.into_iter().flatten().flatten();
    all.find(|s| s.name == container).map(life)
}

/// A container of a pod whose status doesn't name it yet.
fn unborn(st: Option<&PodStatus>) -> Life {
    let unplaced = st
        .and_then(|s| s.conditions.as_ref())
        .and_then(|c| {
            c.iter()
                .find(|c| c.type_ == "PodScheduled" && c.status == "False")
        })
        .map(|c| because("pod not placed on a node yet", c.message.as_ref()));
    let failed = st
        .filter(|s| s.phase.as_deref() == Some("Failed"))
        .map(|s| because("pod failed", s.message.as_ref().or(s.reason.as_ref())));
    let stuck = unplaced.is_some() || failed.is_some();
    Life {
        restarts: 0,
        began: None,
        before: None,
        running: false,
        readable: false,
        rank: u8::from(!stuck),
        why: failed
            .or(unplaced)
            .or_else(|| Some("not started yet".into())),
        stuck,
    }
}

/// The containers of `pod` this session follows, and the names of all it could.
fn containers(pod: &Pod, spec: &Spec) -> (Vec<(String, Life)>, Vec<String>) {
    let Some(ps) = &pod.spec else {
        return Default::default();
    };
    let st = pod.status.as_ref();
    let init = st.and_then(|s| s.init_container_statuses.as_deref());
    let main = st.and_then(|s| s.container_statuses.as_deref());
    let status = |of: Option<&[ContainerStatus]>, name: &str| {
        let s = of.unwrap_or_default().iter().find(|s| s.name == name);
        s.map_or_else(|| unborn(st), life)
    };
    // an init container that failed is why the others wait
    let blocked = init.unwrap_or_default().iter().find_map(|s| {
        let l = life(s);
        let why = l.why.filter(|_| l.rank == 0 && !l.running)?;
        Some(format!("waiting for the initialization: {} {why}", s.name))
    });
    let mut all: Vec<(String, Life)> = ps
        .init_containers
        .iter()
        .flatten()
        // one that always restarts is a sidecar: it runs along the others
        .filter(|c| spec.init || c.restart_policy.as_deref() == Some("Always"))
        .map(|c| (c.name.clone(), status(init, &c.name)))
        .collect();
    all.extend(ps.containers.iter().map(|c| {
        let mut l = status(main, &c.name);
        if let Some(b) = blocked.as_ref().filter(|_| !l.readable && !l.stuck) {
            (l.why, l.stuck, l.rank) = (Some(b.clone()), true, 0);
        }
        (c.name.clone(), l)
    }));
    let names = all.iter().map(|c| c.0.clone()).collect();
    all.retain(|c| spec.container.as_ref().is_none_or(|n| *n == c.0));
    (all, names)
}

enum PodEvent {
    /// A target's pods, listed (again).
    Listed(usize, Vec<Pod>),
    Applied(usize, Box<Pod>),
    Deleted(String),
    Failed(usize, Problem),
}

/// One target's pods. Starts again from a fresh list after any failure: kube's watcher alone would
/// not tell when a refused watch works again.
async fn watch_pods(
    target: usize,
    sh: Arc<Shared>,
    pods: Pods,
    ns: String,
    tx: mpsc::Sender<PodEvent>,
) {
    let cfg = match &pods {
        Pods::Named(n) => watcher::Config::default().fields(&format!("metadata.name={n}")),
        Pods::Selected(s) => watcher::Config::default().labels(s),
        Pods::All | Pods::Among(_) => watcher::Config::default(),
    };
    let whose = if ns.is_empty() {
        "every namespace"
    } else {
        &ns
    };
    let mut kick = sh.kick.subscribe();
    let mut wait = Duration::from_secs(1);
    loop {
        let api: Api<Pod> = if ns.is_empty() {
            Api::all(sh.client())
        } else {
            Api::namespaced(sh.client(), &ns)
        };
        let mut events = watcher(api, cfg.clone()).boxed();
        let mut listed = Vec::new();
        loop {
            let e = tokio::select! {
                e = events.next() => e,
                _ = kick.changed() => break,
            };
            let Some(e) = e else { break };
            let ev = match e {
                Ok(Event::Init) => {
                    listed.clear();
                    continue;
                }
                Ok(Event::InitApply(p) | Event::Apply(p)) if !pods.holds(&p) => continue,
                Ok(Event::InitApply(p)) => {
                    listed.push(p);
                    continue;
                }
                Ok(Event::InitDone) => {
                    wait = Duration::from_secs(1);
                    PodEvent::Listed(target, std::mem::take(&mut listed))
                }
                Ok(Event::Apply(p)) => PodEvent::Applied(target, Box::new(p)),
                Ok(Event::Delete(p)) => PodEvent::Deleted(p.metadata.uid.unwrap_or_default()),
                Err(e) => {
                    let refused = matches!(&e, watcher::Error::InitialListFailed(kube::Error::Api(s))
                        | watcher::Error::WatchStartFailed(kube::Error::Api(s)) if s.code == 403);
                    let message = if refused {
                        format!("Access denied: follow the pods of {whose}")
                    } else {
                        format!("Pods of {whose} unreadable, trying again")
                    };
                    let raw = format!("{:#}", anyhow::Error::from(e));
                    let _ = tx
                        .send(PodEvent::Failed(target, Problem { message, raw }))
                        .await;
                    break;
                }
            };
            if tx.send(ev).await.is_err() {
                return;
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(RETRY_MAX);
    }
}

/// Says when the API server stops answering, which streams that wait for a line can't tell, and has
/// everything opened again when it answers anew, or after the Mac slept.
async fn probe(sh: Arc<Shared>) {
    let mut seen = SystemTime::now();
    loop {
        tokio::time::sleep(PROBE).await;
        // timers stop while the Mac sleeps, its clock doesn't
        let slept = seen.elapsed().unwrap_or_default() > 2 * PROBE;
        let mut r = answers(&sh.client()).await;
        let again = slept || r.is_err();
        if again {
            // on new connections: those there may be dead without a word
            r = match sh.kube.reconnect(&sh.spec.ctx).await {
                Ok(c) => {
                    *sh.client.lock().unwrap() = c.clone();
                    answers(&c).await
                }
                Err(e) => Err(format!("{e:#}")),
            };
        }
        match r {
            Err(raw) => {
                tracing::debug!(%raw, "logs: the API server no longer answers");
                let since = seen.duration_since(UNIX_EPOCH).unwrap_or_default();
                let since = since.as_millis() as i64;
                sh.update(|st| {
                    st.offline = Some(Offline { since, raw });
                    st.rev += 1;
                });
            }
            Ok(()) => {
                if again {
                    sh.kick.send_replace(());
                    sh.update(|st| {
                        st.offline = None;
                        st.rev += 1;
                    });
                }
                seen = SystemTime::now();
            }
        }
    }
}

async fn answers(client: &kube::Client) -> Result<(), String> {
    match timeout(PROBE_TIMEOUT, client.apiserver_version()).await {
        Ok(Ok(_)) => Ok(()),
        // a refusal is an answer; 5xx comes from what stands before a server that is down
        Ok(Err(kube::Error::Api(s))) if s.code < 500 => Ok(()),
        Ok(Err(e)) => Err(format!("{:#}", anyhow::Error::from(e))),
        Err(_) => Err("GET /version: timed out after 5 s".into()),
    }
}

struct Followed {
    target: usize,
    containers: HashMap<String, watch::Sender<Life>>,
}

/// The session: watches the pods and keeps one task per container. Dropping it stops them all.
async fn run(sh: Arc<Shared>) {
    let mut tasks = JoinSet::new();
    let (tx, mut rx) = mpsc::channel(64);
    sh.update(|st| st.behind = sh.spec.targets.len());
    for (i, (ns, pods)) in sh.spec.targets.iter().enumerate() {
        tasks.spawn(watch_pods(
            i,
            sh.clone(),
            pods.clone(),
            ns.clone(),
            tx.clone(),
        ));
    }
    tasks.spawn(probe(sh.clone()));
    let mut listed = BTreeSet::new();
    let mut pods: HashMap<String, Followed> = HashMap::new();
    let mut settle_by = None;
    loop {
        let event = tokio::select! {
            e = rx.recv() => e,
            _ = async { tokio::time::sleep_until(settle_by.unwrap()).await }, if settle_by.is_some() => {
                settle_by = None;
                sh.update(State::settle);
                continue;
            }
            // finished tasks are let go as they end
            Some(_) = tasks.join_next() => continue,
        };
        let Some(event) = event else { return };
        let (target, applied) = match event {
            PodEvent::Failed(t, p) => {
                tracing::debug!(raw = %p.raw, "logs: following the pods was interrupted");
                sh.update(|st| {
                    st.problems.insert(t, p);
                    st.rev += 1;
                });
                (t, None)
            }
            PodEvent::Deleted(uid) => {
                pods.remove(&uid);
                sh.update(|st| {
                    st.pods = pods.len();
                    st.rev += 1;
                });
                continue;
            }
            PodEvent::Listed(t, l) => {
                let uids: BTreeSet<_> = l.iter().filter_map(|p| p.metadata.uid.as_ref()).collect();
                pods.retain(|uid, p| p.target != t || uids.contains(uid));
                sh.update(|st| {
                    if st.problems.remove(&t).is_some() {
                        st.rev += 1;
                    }
                });
                (t, Some(l))
            }
            PodEvent::Applied(t, p) => (t, Some(vec![*p])),
        };
        if let Some(applied) = applied {
            follow_pods(&sh, &mut tasks, &mut pods, target, applied);
        }
        // the first list of a target, or its failure: one thing less to wait for
        if listed.insert(target) {
            sh.caught_up();
        }
        settle_by.get_or_insert_with(|| Instant::now() + SETTLE);
    }
}

fn follow_pods(
    sh: &Arc<Shared>,
    tasks: &mut JoinSet<()>,
    pods: &mut HashMap<String, Followed>,
    target: usize,
    mut applied: Vec<Pod>,
) {
    // the newest first: when connections run out, the current rollout has them
    applied.sort_by_key(|p| std::cmp::Reverse(p.metadata.creation_timestamp.as_ref().map(|t| t.0)));
    let mut found: Vec<_> = applied
        .into_iter()
        .map(|p| {
            let (c, names) = containers(&p, &sh.spec);
            (p.metadata, c, names)
        })
        .collect();
    let readable = found
        .iter()
        .flat_map(|(_, c, _)| c)
        .filter(|(_, l)| l.readable)
        .count();
    // but a pod in trouble before any other
    found.sort_by_key(|(_, c, _)| c.iter().map(|(_, l)| l.rank).min());
    // the past is shared between streams, so that together they fit in the ring
    let share = if sh.spec.deep { 1 } else { 5 };
    let tail = (MAX_LINES / readable.max(share)).max(500);
    for (meta, wanted, names) in found {
        let (Some(uid), Some(name)) = (meta.uid, meta.name) else {
            continue;
        };
        // overlapping selectors: followed once
        let pod = pods.entry(uid.clone()).or_insert_with(|| Followed {
            target,
            containers: HashMap::new(),
        });
        sh.update(|st| st.containers.extend(names));
        for (container, now) in wanted {
            if let Some(tx) = pod.containers.get(&container) {
                tx.send_if_modified(|l| {
                    let new = *l != now;
                    *l = now;
                    new
                });
                continue;
            }
            let tx = watch::Sender::new(now.clone());
            let ns = meta.namespace.clone().unwrap_or_default();
            let mut runs = vec![false];
            if sh.spec.previous && now.before.is_some() {
                runs.push(true);
            }
            for previous in runs {
                let slot = now.readable.then(|| sh.gate.try_take()).flatten();
                let src = sh.update(|st| {
                    st.rev += 1;
                    if st.sources.len() == MAX_SOURCES {
                        st.notes.insert(format!("More than {MAX_SOURCES} containers: the next ones are ignored, open the view again"));
                        return None;
                    }
                    if slot.is_some() && st.backlog.is_some() {
                        st.behind += 1;
                    }
                    let mut s = Source::new(&ns, &name, &container, previous);
                    s.reading = now.readable;
                    st.sources.push(s);
                    Some(st.sources.len() - 1)
                });
                let Some(src) = src else { continue };
                let f = Follow {
                    sh: sh.clone(),
                    ns: ns.clone(),
                    pod: name.clone(),
                    uid: uid.clone(),
                    container: container.clone(),
                    src,
                    tail,
                    behind: slot.is_some(),
                    unread: now.readable,
                    first: None,
                    last: None,
                    got: 0,
                    asked: None,
                    run: None,
                    broken: false,
                };
                let life = tx.subscribe();
                tasks.spawn(async move {
                    if previous {
                        f.previous(life, slot).await
                    } else {
                        f.follow(life, slot).await
                    }
                });
            }
            pod.containers.insert(container, tx);
        }
    }
    sh.update(|st| {
        st.pods = pods.len();
        st.rev += 1;
    });
}

// ---- a container's stream ----------------------------------------------------------------------

struct Follow {
    sh: Arc<Shared>,
    ns: String,
    pod: String,
    /// Another pod may take the name (a StatefulSet's): its lines aren't this one's.
    uid: String,
    container: String,
    src: usize,
    tail: usize,
    /// The first answer waits for its past lines.
    behind: bool,
    /// The same as its source's `reading`.
    unread: bool,
    first: Option<i64>,
    /// Time of the last line read: where to take up again.
    last: Option<i64>,
    got: usize,
    /// When its past was asked for.
    asked: Option<i64>,
    /// The run read last (its restarts), and whether that stream stopped before the container did.
    run: Option<i32>,
    broken: bool,
}

/// Counts an open stream, whatever way it ends (an aborted task included).
struct Live(Arc<AtomicUsize>);
impl Live {
    fn new(n: &Arc<AtomicUsize>) -> Live {
        n.fetch_add(1, Ordering::SeqCst);
        Live(n.clone())
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Follow {
    fn reading(&mut self) {
        if !std::mem::replace(&mut self.unread, true) {
            self.sh.source(self.src, |s| s.reading = true);
        }
    }

    fn caught_up(&mut self) {
        if std::mem::take(&mut self.unread) {
            self.sh.source(self.src, |s| s.reading = false);
        }
        self.let_answer();
    }

    /// The first answer waits for it no more.
    fn let_answer(&mut self) {
        if std::mem::take(&mut self.behind) {
            self.sh.caught_up();
        }
    }

    fn status(&self, status: Status, note: Option<String>) {
        self.sh.update(|st| {
            let s = &mut st.sources[self.src];
            if s.status != status || s.note != note {
                (s.status, s.note) = (status, note);
                st.rev += 1;
            }
        });
    }

    /// A connection, waited for if need be. None: the pod went meanwhile, and its place in the queue too.
    async fn slot(&self, held: Option<Slot>, life: &mut watch::Receiver<Life>) -> Option<Slot> {
        if let Some(s) = held.or_else(|| self.sh.gate.try_take()) {
            return Some(s);
        }
        self.status(Status::Queued, None);
        let rank = life.borrow_and_update().rank;
        let (id, mut turn) = self.sh.gate.wait(rank);
        loop {
            tokio::select! {
                s = &mut turn => return s.ok(),
                c = life.changed() => {
                    c.ok()?;
                    let rank = life.borrow_and_update().rank;
                    self.sh.gate.rerank(id, rank);
                }
            }
        }
    }

    fn params(&self) -> LogParams {
        LogParams {
            container: Some(self.container.clone()),
            ..read_from(self.last, self.sh.spec.start, self.tail)
        }
    }

    /// The crashed container's last lines, whenever that was.
    async fn previous(mut self, mut life: watch::Receiver<Life>, slot: Option<Slot>) {
        let Some(_slot) = self.slot(slot, &mut life).await else {
            return self.status(Status::Ended, None);
        };
        let lp = LogParams {
            previous: true,
            since_time: None,
            ..self.params()
        };
        let until = life.borrow().began;
        let r = self.read(&lp, &mut life).await;
        self.caught_up();
        match r {
            // often purged by the node already
            End::Failed(e) => {
                self.lost(until);
                let note = format!("earlier logs unavailable: {e}");
                self.status(Status::Failed, Some(note))
            }
            _ => self.status(Status::Ended, None),
        }
    }

    /// What it said before the run that began at `t` (ns) can't be read any more.
    fn lost(&self, t: Option<i64>) {
        self.sh.source(self.src, |s| {
            s.lost = true;
            s.restarted = t.map(|t| t.div_euclid(1_000_000)).or(s.restarted);
        });
    }

    /// It started again (`now`) since the last stream: first what the run before said after `last`.
    async fn catch_up(&mut self, now: Life, life: &mut watch::Receiver<Life>) -> End {
        self.reading();
        let run = self.run.unwrap_or(now.restarts);
        // the first run not read to its end, and the oldest whose log is still there
        let unread = if self.broken { run } else { run + 1 };
        let mut oldest = now.restarts;
        if now.before.is_some() {
            let lp = LogParams {
                previous: true,
                ..self.params()
            };
            match self.read(&lp, life).await {
                End::Done => oldest -= 1,
                End::Failed(raw) => tracing::debug!(%raw, "logs: previous run unreadable"),
                other => return other,
            }
        }
        if unread < oldest {
            self.lost(now.began);
        }
        (self.run, self.broken) = (Some(now.restarts), false);
        self.reading(); // the run of now
        End::Again
    }

    async fn follow(mut self, mut life: watch::Receiver<Life>, mut held: Option<Slot>) {
        const GONE: &str = "pod deleted";
        let mut wait = Duration::from_secs(1);
        loop {
            // cloned: a `Ref` must not live across an await
            let now = life.borrow_and_update().clone();
            if !now.readable {
                let status = if now.stuck {
                    Status::Stuck
                } else {
                    Status::Starting
                };
                self.status(status, now.why);
                if life.changed().await.is_err() {
                    return self.status(Status::Ended, Some(GONE.into()));
                }
                continue;
            }
            // else opened again after a silence: nothing is known to be missing
            if held.is_none() {
                self.reading();
            }
            let Some(slot) = self.slot(held.take(), &mut life).await else {
                return self.status(Status::Ended, Some(GONE.into()));
            };
            let opened = life.borrow_and_update().restarts;
            let before = self.last;
            let lp = LogParams {
                follow: true,
                ..self.params()
            };
            let r = match self.read(&lp, &mut life).await {
                End::Restarted(now) => self.catch_up(*now, &mut life).await,
                End::Gone => End::Gone, // `broken` says how it was before
                r => {
                    self.broken = matches!(r, End::Again | End::Failed(_));
                    r
                }
            };
            // opened again at once: what was still to read is still to read
            if matches!(r, End::Again) {
                self.let_answer();
            } else {
                self.caught_up();
            }
            // its sender dropped: what the name gives from now on is another pod's
            if matches!(r, End::Gone) || life.has_changed().is_err() {
                if self.broken && self.run.is_some() {
                    self.sh.source(self.src, |s| s.lost = true);
                    let note = "pod deleted during an interruption, its last lines are missing";
                    return self.status(Status::Ended, Some(note.into()));
                }
                return self.status(Status::Ended, Some(GONE.into()));
            }
            if matches!(r, End::Again) {
                held = Some(slot);
                continue;
            }
            drop(slot);
            let failed = match r {
                End::Refused => {
                    return self.status(Status::Failed, Some("access denied (pods/log)".into()))
                }
                End::Failed(e) => Some(e),
                _ => None,
            };
            if failed.is_none() || self.last != before {
                wait = Duration::from_secs(1);
            }
            let over = |l: &Life| l.restarts == opened && !l.running;
            let mut now = life.borrow_and_update().clone();
            if over(&now) {
                // only news can start another run
                while over(&now) {
                    match &failed {
                        Some(e) => self.status(Status::Failed, Some(e.clone())),
                        None if now.stuck => self.status(Status::Stuck, now.why),
                        None => self.status(Status::Ended, now.why),
                    }
                    if life.changed().await.is_err() {
                        return self.status(Status::Ended, Some(GONE.into()));
                    }
                    now = life.borrow_and_update().clone();
                }
            } else {
                // cut while running, or the status is late: take up where it stopped
                match failed {
                    Some(e) => self.status(Status::Failed, Some(e)),
                    None => {
                        self.reading();
                        self.status(Status::Starting, None)
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = closed(&mut life) => return self.status(Status::Ended, Some(GONE.into())),
                }
                wait = (wait * 2).min(RETRY_MAX);
            }
        }
    }

    async fn read(&mut self, lp: &LogParams, life: &mut watch::Receiver<Life>) -> End {
        const SLOW: &str = "timed out after 15 s";
        let _live = Live::new(&self.sh.live);
        let mut kick = self.sh.kick.subscribe();
        let api: Api<Pod> = Api::namespaced(self.sh.client(), &self.ns);
        let opened = Timestamp::now().as_nanosecond() as i64;
        let asked = *self.asked.get_or_insert(opened);
        let stream = match timeout(API_TIMEOUT, api.log_stream(&self.pod, lp)).await {
            Ok(Ok(s)) => s,
            Ok(Err(kube::Error::Api(s))) if s.code == 403 => return End::Refused,
            Ok(Err(kube::Error::Api(s))) => return End::Failed(text::clean(&s.message).0),
            Ok(Err(e)) => return End::Failed(format!("{:#}", anyhow::Error::from(e))),
            Err(_) => return End::Failed(SLOW.into()),
        };
        // asked once the stream is open: still this pod now, so it was when the stream opened
        let now = match timeout(API_TIMEOUT, api.get_opt(&self.pod)).await {
            Ok(Ok(Some(p))) if p.metadata.uid.as_ref() == Some(&self.uid) => {
                life_of(&p, &self.container)
            }
            Ok(Ok(_)) => return End::Gone,
            // logs may be read without the right to get pods
            Ok(Err(kube::Error::Api(s))) if s.code == 403 => None,
            Ok(Err(e)) => return End::Failed(format!("{:#}", anyhow::Error::from(e))),
            Err(_) => return End::Failed(SLOW.into()),
        };
        if !lp.previous {
            // the watch may not have told yet
            let now = now.unwrap_or_else(|| life.borrow().clone());
            match self.run {
                Some(run) if now.restarts > run => return End::Restarted(Box::new(now)),
                Some(_) => {}
                None => {
                    self.run = Some(now.restarts);
                    let spec = &self.sh.spec;
                    if let Some((t, lost)) = unread(&now, spec.start, spec.previous) {
                        self.sh.source(self.src, |s| {
                            (s.restarted, s.lost) = (Some(t.div_euclid(1_000_000)), lost);
                        });
                    }
                }
            }
        }
        self.status(Status::Open, None);
        let mut lines = Lines::new(Box::pin(stream));
        let resume = self.last;
        let (mut deleted, mut heard) = (false, false);
        loop {
            let quiet = match (self.unread, deleted) {
                (true, _) if heard || self.behind => QUIET,
                (true, _) => NOTHING,
                (_, true) => LAST_WORDS,
                _ => SILENT,
            };
            let next = tokio::select! {
                l = timeout(quiet, lines.next()) => l,
                _ = closed(life), if !deleted => {
                    deleted = true;
                    continue;
                }
                _ = kick.changed() => {
                    self.reading();
                    return End::Again;
                }
            };
            match next {
                Err(_) if self.behind && !heard => self.let_answer(),
                Err(_) if self.unread => self.caught_up(),
                Err(_) if deleted => return End::Done,
                Err(_) => return End::Again,
                Ok(Err(e)) => return End::Failed(e.to_string()),
                Ok(Ok(None)) => return End::Done,
                Ok(Ok(Some((raw, over)))) => {
                    heard = true;
                    let now = Timestamp::now().as_nanosecond() as i64;
                    let (time, level, text, styles) = entry(&raw, over);
                    // `sinceTime` counts in seconds: some lines come twice
                    if time.is_some_and(|t| resume.is_some_and(|r| t <= r)) {
                        continue;
                    }
                    let ts = time.or(self.last).unwrap_or(now);
                    self.last = Some(ts);
                    let first = *self.first.get_or_insert(ts);
                    self.got += 1;
                    let line = Line {
                        seq: 0,
                        ts,
                        src: self.src,
                        level,
                        under: level,
                        late: Late::No,
                        rest: false,
                        shape: text::shape(&text),
                        styles,
                        text,
                    };
                    self.sh.update(|st| st.push(line));
                    if is_cut(self.got, self.tail, ts, asked) {
                        self.sh
                            .source(self.src, |s| s.cut = Some(first.div_euclid(1_000_000)));
                    }
                    // written since this was asked: the past is all here
                    if self.unread && (ts >= opened || now - opened > PAST_MAX_NS) {
                        self.caught_up();
                    }
                }
            }
        }
    }
}

/// How a stream ended.
enum End {
    /// The container stopped, or the kubelet let go.
    Done,
    /// Nothing says so, but it may be dead: to open again at once.
    Again,
    /// The name is another pod's now, or nobody's.
    Gone,
    /// What was opened is another run than the one read before, `Life` as it is now.
    Restarted(Box<Life>),
    Refused,
    Failed(String),
}

/// From the last line read (all that follows), or from where the period starts (its last `tail` lines). A time, never
/// "since n seconds": opened again later, that would leave out the start of the period.
fn read_from(last: Option<i64>, start: i64, tail: usize) -> LogParams {
    LogParams {
        since_time: Timestamp::from_nanosecond(last.unwrap_or(start).into()).ok(),
        timestamps: true,
        tail_lines: last.is_none().then_some(tail as i64),
        ..Default::default()
    }
}

/// All the lines asked for came, the last from before they were asked: the period has older ones.
/// (Whatever its age: a pod that never stops talking has its last line of a moment ago.)
fn is_cut(got: usize, tail: usize, ts: i64, asked: i64) -> bool {
    got == tail && ts < asked + SKEW_NS
}

/// Its pod is no longer followed.
async fn closed(life: &mut watch::Receiver<Life>) {
    while life.changed().await.is_ok() {}
}

/// Time, level and text of a line of which `over` bytes were not read. The level is looked for before
/// the line is cut to what is kept.
fn entry(raw: &str, mut over: usize) -> (Option<i64>, Level, String, Styles) {
    let (time, body) = text::split_time(raw);
    let (mut text, mut styles) = text::clean(body);
    let level = text::level(&text);
    if text.len() > MAX_LINE {
        let at = text.floor_char_boundary(MAX_LINE);
        over += text.len() - at;
        text.truncate(at);
        text.shrink_to_fit();
        let end = text.encode_utf16().count() as u32;
        styles.retain(|s| s.0 < end);
        styles.iter_mut().for_each(|s| s.1 = s.1.min(end));
    }
    if over > 0 {
        text.push_str(&format!(" … [cut: {over} more bytes]"));
    }
    (time, level, text, styles)
}

/// Lines of at most `MAX_READ` bytes from an endless stream; `next` can be dropped and called again
/// without losing any.
struct Lines<R> {
    from: Pin<Box<R>>,
    buf: Vec<u8>,
    over: usize,
}

impl<R: AsyncBufRead> Lines<R> {
    fn new(from: Pin<Box<R>>) -> Self {
        Lines {
            from,
            buf: Vec::new(),
            over: 0,
        }
    }

    /// The line, and how many bytes were cut from it.
    async fn next(&mut self) -> std::io::Result<Option<(String, usize)>> {
        loop {
            let chunk = self.from.fill_buf().await?;
            if chunk.is_empty() && self.buf.is_empty() {
                return Ok(None);
            }
            let end = chunk.iter().position(|b| *b == b'\n');
            let part = &chunk[..end.unwrap_or(chunk.len())];
            let take = part.len().min(MAX_READ - self.buf.len());
            self.buf.extend_from_slice(&part[..take]);
            self.over += part.len() - take;
            let (done, used) = (chunk.is_empty(), part.len() + usize::from(end.is_some()));
            self.from.as_mut().consume(used);
            if end.is_some() || done {
                let line = String::from_utf8_lossy(&self.buf).into_owned();
                self.buf.clear();
                self.buf.shrink_to(MAX_LINE);
                return Ok(Some((line, std::mem::take(&mut self.over))));
            }
        }
    }
}

// ---- sessions ----------------------------------------------------------------------------------

struct Session {
    shared: Arc<Shared>,
    last_seen: Mutex<Instant>,
    task: AbortHandle,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Sessions = Mutex<HashMap<String, Arc<Session>>>;

pub struct Logs {
    sessions: Arc<Sessions>,
    idle: Duration,
    reaper: AtomicBool,
    next: AtomicU64,
    live: Arc<AtomicUsize>,
}

impl Default for Logs {
    fn default() -> Self {
        Logs::new(IDLE)
    }
}

impl Logs {
    pub fn new(idle: Duration) -> Logs {
        Logs {
            sessions: Arc::default(),
            idle,
            reaper: AtomicBool::new(false),
            next: AtomicU64::new(0),
            live: Arc::default(),
        }
    }

    pub fn sessions(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    /// Log streams open now, all sessions together.
    pub fn streams(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    fn get(&self, id: &str) -> Option<Arc<Session>> {
        let s = self.sessions.lock().unwrap().get(id).cloned()?;
        *s.last_seen.lock().unwrap() = Instant::now();
        Some(s)
    }

    fn open(
        &self,
        kube: Arc<Kube>,
        client: kube::Client,
        spec: Spec,
        notes: BTreeSet<String>,
    ) -> Option<String> {
        self.start_reaper();
        let mut map = self.sessions.lock().unwrap();
        if map.len() >= MAX_SESSIONS {
            return None;
        }
        let mut state = State::new(spec.since);
        state.notes = notes;
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            tick: watch::channel(()).0,
            gate: Gate::new(spec.streams),
            spec,
            kube,
            client: Mutex::new(client),
            kick: watch::channel(()).0,
            live: self.live.clone(),
        });
        let task = tokio::spawn(run(shared.clone())).abort_handle();
        // unlike any of an earlier kommandd's
        let ms = SystemTime::now().duration_since(UNIX_EPOCH);
        let ms = ms.map(|d| d.as_millis()).unwrap_or(0);
        let id = format!("{ms:x}-{}", self.next.fetch_add(1, Ordering::Relaxed));
        map.insert(
            id.clone(),
            Arc::new(Session {
                shared,
                last_seen: Mutex::new(Instant::now()),
                task,
            }),
        );
        Some(id)
    }

    /// Ends it now, even while a long poll still holds it.
    fn close(&self, id: &str) {
        if let Some(s) = self.sessions.lock().unwrap().remove(id) {
            s.task.abort();
        }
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
                let mut map = sessions.lock().unwrap();
                map.retain(|_, s| s.last_seen.lock().unwrap().elapsed() < idle);
            }
        });
    }
}

// ---- HTTP --------------------------------------------------------------------------------------

pub fn routes(logs: Arc<Logs>) -> Router<AppState> {
    Router::new()
        .route("/v1/logs", post(open))
        .route("/v1/logs/pods", get(choice))
        .route("/v1/logs/{id}", get(read).delete(close))
        .route("/v1/logs/{id}/find", get(find))
        .route("/v1/logs/{id}/keep", post(keep))
        .route("/v1/logs/{id}/terminal", post(terminal))
        .layer(Extension(logs))
}

#[derive(Deserialize)]
struct OpenBody {
    ctx: String,
    /// All the pods of the cluster, or those chosen; wins over what follows.
    #[serde(default)]
    scope: Option<Scope>,
    /// An application's id in `/v1/apps`, or else an object: `res`, `ns`, `name`.
    #[serde(default)]
    app: String,
    #[serde(default)]
    res: String,
    #[serde(default)]
    ns: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    since: Since,
    /// Any other period, in seconds; wins over `since`.
    #[serde(default)]
    seconds: Option<i64>,
    #[serde(default)]
    container: String,
    /// Init containers too.
    #[serde(default)]
    init: bool,
    /// What restarted containers said before they stopped, too.
    #[serde(default)]
    previous: bool,
    /// Read as far back as can be held.
    #[serde(default)]
    deep: bool,
}

#[derive(Deserialize)]
struct Scope {
    /// None: all of them.
    #[serde(default)]
    namespaces: Vec<String>,
    /// "namespace/name" of pods or of workloads. None: every pod of these namespaces.
    #[serde(default)]
    pods: Vec<String>,
}

impl Scope {
    fn targets(&self) -> Result<Vec<(String, Pods)>, Response> {
        if self.namespaces.len().max(self.pods.len()) > MAX_CHOSEN {
            let m = format!("{MAX_CHOSEN} namespaces or pods at most: choose fewer, or all");
            return Err(bad_request(m).into_response());
        }
        for ns in &self.namespaces {
            valid_label("Namespace", ns)?;
        }
        let mut among: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for p in &self.pods {
            let (ns, name) = p.split_once('/').unwrap_or(("", p));
            valid_label("Namespace", ns)?;
            valid_subdomain("Pod", name)?;
            among.entry(ns.into()).or_default().insert(name.into());
        }
        if !among.is_empty() {
            return Ok(among
                .into_iter()
                .map(|(n, p)| (n, Pods::Among(p)))
                .collect());
        }
        let all: BTreeSet<_> = self.namespaces.iter().cloned().collect();
        if all.is_empty() {
            return Ok(vec![(String::new(), Pods::All)]);
        }
        Ok(all.into_iter().map(|n| (n, Pods::All)).collect())
    }
}

#[derive(Deserialize, Default, Clone, Copy)]
enum Since {
    #[serde(rename = "1m")]
    Minute,
    #[default]
    #[serde(rename = "15m")]
    Quarter,
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "24h")]
    Day,
}

async fn open(
    Ax(state): Ax<AppState>,
    Extension(logs): Extension<Arc<Logs>>,
    Json(b): Json<OpenBody>,
) -> Result<Json<Value>, Response> {
    let policy = resolve(&b.ctx, state.config().clusters.get(&b.ctx));
    let name = if b.app.is_empty() { &b.name } else { &b.app };
    check(&policy, ActionKind::Read, name, &ConfirmGiven::default())
        .map_err(IntoResponse::into_response)?;
    if !b.container.is_empty() {
        valid_label("Container", &b.container)?;
    }
    if !state.kube.contexts().contains(&b.ctx) {
        return Err(bad_request(format!("Unknown context: {}", b.ctx)).into_response());
    }
    let client = state
        .kube
        .client(&b.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let mut notes = BTreeSet::new();
    let wide = b.scope.is_some();
    let (title, targets) = if let Some(scope) = &b.scope {
        ("All logs".to_string(), scope.targets()?)
    } else if !b.app.is_empty() {
        let (name, mut of, left) = pods_of(&state, &b.ctx, &b.app).await?;
        if of.is_empty() {
            let m = format!("{name}: no workload whose logs can be followed");
            return Err(bad_request(m).into_response());
        }
        let (jobs, others): (Vec<_>, Vec<_>) = left.into_iter().partition(|(k, _)| k == "CronJob");
        if !jobs.is_empty() {
            notes.insert(format!("CronJobs not followed: {}", jobs.len()));
        }
        if !others.is_empty() {
            let names: Vec<_> = others.iter().map(|(k, n)| format!("{k} {n}")).collect();
            let names = names.join(", ");
            notes.insert(format!(
                "Not followed, for lack of a simple selector (matchLabels): {names}"
            ));
        }
        if of.len() > MAX_WATCHES {
            let n = of.len() - MAX_WATCHES;
            notes.insert(format!(
                "{MAX_WATCHES} workloads followed at most: {n} left out"
            ));
            of.truncate(MAX_WATCHES);
        }
        let of = of.into_iter().map(|(ns, s)| (ns, Pods::Selected(s)));
        (name, of.collect())
    } else if b.res == "v1/pods" {
        valid_label("Namespace", &b.ns)?;
        valid_subdomain("Pod", &b.name)?;
        let one = (b.ns.clone(), Pods::Named(b.name.clone()));
        (format!("Pod {}/{}", b.ns, b.name), vec![one])
    } else {
        valid_input(&b.ns, &b.name)?;
        let res = find_resource(&state, &b.ctx, &b.res).await?;
        let api = api_for(client.clone(), &res, &b.ns)?;
        let what = label(&res, &b.ns, &b.name);
        let obj = timeout(API_TIMEOUT, api.get(&b.name))
            .await
            .map_err(|_| {
                let e = anyhow::anyhow!("timed out after 15 s");
                failure(StatusCode::GATEWAY_TIMEOUT, &e)
            })?
            .map_err(|e| api_failure(e, "read", &res, &b.ns))?;
        let Some(sel) = selector_of(&obj.data).filter(|_| res.namespaced) else {
            let m = format!("{what}: no simple pod selector (matchLabels)");
            return Err(bad_request(m).into_response());
        };
        (what, vec![(b.ns.clone(), Pods::Selected(sel))])
    };
    let since = match (b.seconds, b.since) {
        (Some(s), _) => s.clamp(10, MAX_SINCE),
        (_, Since::Minute) => 60,
        (_, Since::Quarter) => 900,
        (_, Since::Hour) => 3600,
        (_, Since::Day) => 86400,
    };
    let spec = Spec {
        ctx: b.ctx,
        title: title.clone(),
        start: Timestamp::now().as_nanosecond() as i64 - since * 1_000_000_000,
        targets,
        streams: if wide {
            let left = ALL_STREAMS.saturating_sub(logs.streams());
            left.clamp(MAX_STREAMS, WIDE_STREAMS)
        } else {
            MAX_STREAMS
        },
        since,
        container: Some(b.container).filter(|c| !c.is_empty()),
        init: b.init,
        previous: b.previous,
        deep: b.deep,
    };
    let Some(id) = logs.open(state.kube.clone(), client, spec, notes) else {
        let m = format!("{MAX_SESSIONS} log views are already open: close one");
        return Err(plain(StatusCode::TOO_MANY_REQUESTS, &m, &m));
    };
    Ok(Json(json!({"id": id, "title": title})))
}

fn gone() -> Response {
    let m = "Log session ended";
    plain(StatusCode::NOT_FOUND, m, m)
}

#[derive(Deserialize)]
struct ReadQuery {
    /// The last answer's; none: start from the last `tail` lines.
    cursor: Option<u64>,
    rev: Option<u64>,
    #[serde(default)]
    wait: u64,
    #[serde(default = "tail")]
    tail: usize,
    /// Search, case ignored: plain text, or a regex with `re`.
    #[serde(default)]
    q: String,
    #[serde(default)]
    re: bool,
    #[serde(default)]
    only: bool,
    /// Lines shown each side of those found, with `only`.
    #[serde(default)]
    around: usize,
    /// The last line the client has: what comes around a new one may be older than `cursor`.
    #[serde(default)]
    given: u64,
    #[serde(default)]
    levels: String,
    /// See `filter::Filter::new`.
    #[serde(default)]
    filters: String,
}

#[derive(Deserialize)]
struct FindQuery {
    /// Letters of words, loosely.
    q: String,
    #[serde(default)]
    levels: String,
    #[serde(default)]
    filters: String,
}

fn refused((message, raw): filter::Refused) -> Response {
    plain(StatusCode::BAD_REQUEST, &message, &raw)
}

/// Loose search in the lines held, among those the levels and filters keep.
async fn find(
    Extension(logs): Extension<Arc<Logs>>,
    Path(id): Path<String>,
    Query(q): Query<FindQuery>,
) -> Result<Json<Value>, Response> {
    let f = Filter::new("", false, false, &q.levels, &q.filters).map_err(refused)?;
    let session = logs.get(&id).ok_or_else(gone)?;
    let st = session.shared.state.lock().unwrap();
    Ok(Json(st.find(&fuzzy::Query::new(&q.q), &f)))
}

fn tail() -> usize {
    ANSWER_LINES
}

async fn read(
    Extension(logs): Extension<Arc<Logs>>,
    Path(id): Path<String>,
    Query(q): Query<ReadQuery>,
) -> Result<Json<Value>, Response> {
    let filter = Filter::new(&q.q, q.re, q.only, &q.levels, &q.filters).map_err(refused)?;
    let session = logs.get(&id).ok_or_else(gone)?;
    Ok(Json(session.shared.respond(&q, &filter).await))
}

async fn close(Extension(logs): Extension<Arc<Logs>>, Path(id): Path<String>) -> StatusCode {
    logs.close(&id);
    StatusCode::NO_CONTENT
}

/// Keeps the session of a view that can't be seen now, without giving it anything.
async fn keep(
    Extension(logs): Extension<Arc<Logs>>,
    Path(id): Path<String>,
) -> Result<StatusCode, Response> {
    logs.get(&id).ok_or_else(gone)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ChoiceQuery {
    ctx: String,
    /// Asked one by one, comma-separated, when the whole cluster may not be listed.
    #[serde(default)]
    ns: String,
}

/// The pods one can choose from, by namespace then workload.
async fn choice(
    Ax(state): Ax<AppState>,
    Query(q): Query<ChoiceQuery>,
) -> Result<Json<Value>, Response> {
    let policy = resolve(&q.ctx, state.config().clusters.get(&q.ctx));
    check(&policy, ActionKind::Read, "", &ConfirmGiven::default())
        .map_err(IntoResponse::into_response)?;
    if !state.kube.contexts().contains(&q.ctx) {
        return Err(bad_request(format!("Unknown context: {}", q.ctx)).into_response());
    }
    let bad = |e: &anyhow::Error| failure(StatusCode::BAD_GATEWAY, e);
    let client = state.kube.client(&q.ctx).await.map_err(|e| bad(&e))?;
    let list = |api: Api<Pod>| async move {
        timeout(API_TIMEOUT, api.list(&Default::default()))
            .await
            .map_err(|_| anyhow::anyhow!("timed out after 15 s"))?
            .map_err(anyhow::Error::from)
    };
    let mut found = list(Api::all(client.clone())).await.map(|l| l.items);
    if found.is_err() && !q.ns.is_empty() {
        let mut some = Vec::new();
        for ns in q.ns.split(',').take(MAX_CHOSEN) {
            valid_label("Namespace", ns)?;
            match list(Api::namespaced(client.clone(), ns)).await {
                Ok(l) => some.extend(l.items),
                Err(e) => return Err(bad(&e)),
            }
        }
        found = Ok(some);
    }
    let mut pods: Vec<_> = found
        .map_err(|e| bad(&e))?
        .iter()
        .map(|p| {
            let (kind, of) = maker(p).unwrap_or_default();
            let phase = p.status.as_ref().and_then(|s| s.phase.clone());
            let of = (p.metadata.namespace.clone().unwrap_or_default(), of, kind);
            (of, p.metadata.name.clone().unwrap_or_default(), phase)
        })
        .collect();
    pods.sort();
    let pods: Vec<_> = pods
        .into_iter()
        .map(|((ns, of, kind), name, phase)| {
            json!({"ns": ns, "name": name, "of": of, "kind": kind, "phase": phase})
        })
        .collect();
    Ok(Json(json!({"pods": pods, "max": WIDE_STREAMS})))
}

#[derive(Deserialize)]
struct TerminalQuery {
    /// The whole period at once in nvim, instead of followed.
    #[serde(default)]
    page: bool,
}

/// The same lines through `kubectl logs`, for a terminal.
async fn terminal(
    Extension(logs): Extension<Arc<Logs>>,
    Path(id): Path<String>,
    Query(q): Query<TerminalQuery>,
) -> Result<Json<Value>, Response> {
    let session = logs.get(&id).ok_or_else(gone)?;
    let s = &session.shared.spec;
    if s.targets
        .iter()
        .any(|(_, p)| matches!(p, Pods::All | Pods::Among(_)))
    {
        let m = "kubectl can't follow a choice of pods: open the logs of one pod or workload";
        return Err(bad_request(m.into()).into_response());
    }
    let title = format!("Logs · {} · {}", s.title, s.ctx);
    Ok(Json(json!({"argv": argv(s, q.page), "title": title})))
}

/// Read from a pipe, so no file is written; nothing nvim would keep of it either.
const NVIM: &str = "\"$@\" 2>&1 | nvim -n -i NONE \
    --cmd 'set nomodeline noundofile nobackup nowritebackup' -c 'set nomodified' -R -";

fn argv(s: &Spec, page: bool) -> Vec<String> {
    let which = match &s.container {
        Some(c) => format!("--container={c}"), // a checked label: safe in the script too
        None => "--all-containers".into(),
    };
    let since = format!("--since={}s", s.since);
    let to_nvim = |a: Vec<String>| {
        let mut out = ["sh", "-c", NVIM, "sh"].map(String::from).to_vec();
        out.extend(a);
        out
    };
    if let [(ns, pods)] = &s.targets[..] {
        let mut a = ["kubectl", "--context", &s.ctx, "-n", ns, "logs", &which]
            .map(String::from)
            .to_vec();
        a.push(if page { "--timestamps" } else { "-f" }.into());
        match pods {
            Pods::Named(n) if s.previous => {
                a.pop();
                a.extend(["--previous".into(), "--tail=500".into(), n.clone()]);
                return if page { to_nvim(a) } else { keep_open(a) };
            }
            Pods::Named(n) => a.extend([since, n.clone()]),
            Pods::Selected(l) => a.extend(
                [
                    &since,
                    "--tail=-1",
                    "--prefix",
                    "--max-log-requests=50",
                    "-l",
                    l,
                ]
                .map(String::from),
            ),
            Pods::All | Pods::Among(_) => {} // refused before, see `terminal`
        }
        return if page { to_nvim(a) } else { a };
    }
    let of: Vec<(&str, &str)> = s
        .targets
        .iter()
        .filter_map(|(ns, p)| match p {
            Pods::Selected(l) => Some((ns.as_str(), l.as_str())),
            _ => None,
        })
        .collect();
    let lines = format!("{since} --tail=-1 {which}");
    let script = |follow| logs_script(&s.ctx, &of, &lines, follow);
    let sh = |script| vec!["sh".into(), "-c".into(), script];
    if page {
        to_nvim(sh(script(false)))
    } else {
        sh(script(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut st = State::new(900);
        for _ in 0..2 {
            st.sources.push(Source::new("n", "p", "c", false));
        }
        st
    }

    fn line(src: usize, sec: i64, text: &str) -> Line {
        let level = text::level(text);
        Line {
            seq: 0,
            ts: sec * 1_000_000_000,
            src,
            level,
            under: level,
            late: Late::No,
            rest: false,
            shape: text::shape(text),
            styles: Styles::new(),
            text: text.into(),
        }
    }

    fn filter(q: &str, only: bool, levels: &str) -> Filter {
        Filter::new(q, false, only, levels, "").unwrap()
    }

    fn read(st: &State, cursor: &mut Option<u64>, f: &Filter, tail: usize) -> Page {
        st.page(cursor, 0, f, tail, 0)
    }

    fn texts(p: &Page) -> Vec<&str> {
        p.lines.iter().map(|l| l.5.as_str()).collect()
    }

    #[test]
    fn past_lines_of_several_pods_come_in_order_of_time_then_live_ones_as_they_arrive() {
        let mut st = state();
        for (s, t, x) in [(0, 1, "a1"), (0, 3, "a3"), (1, 2, "b2"), (1, 3, "b3")] {
            st.push(line(s, t, x));
        }
        assert!(st.ring.is_empty());
        st.settle();
        st.push(line(1, 1, "late"));
        let p = read(&st, &mut None, &filter("", false, ""), 10);
        assert_eq!(texts(&p), ["a1", "b2", "a3", "b3", "late"]);
    }

    #[test]
    fn the_ring_is_bounded_in_lines_and_in_bytes_and_a_late_reader_is_told_what_it_missed() {
        let mut st = state();
        st.settle();
        for i in 0..MAX_LINES as i64 + 10 {
            st.push(line(0, i, "x"));
        }
        assert_eq!((st.ring.len(), st.dropped), (MAX_LINES, 10));
        let mut cursor = Some(4);
        let p = read(&st, &mut cursor, &filter("", false, ""), 10);
        assert_eq!((p.missed, p.lines.len(), p.more), (6, ANSWER_LINES, true));
        assert_eq!(cursor, Some(10 + ANSWER_LINES as u64));
        assert!(st.steps.len() <= MAX_STEPS);

        let big = "x".repeat(MAX_LINE);
        for i in 0..2000 {
            st.push(line(0, i, &big));
        }
        assert!(
            st.bytes <= MAX_BYTES && st.ring.len() < 1100,
            "{}",
            st.ring.len()
        );
        let p = read(&st, &mut None, &filter("", false, ""), MAX_LINES);
        assert!(p.more && p.lines.len() * MAX_LINE <= ANSWER_BYTES);
    }

    #[test]
    fn search_marks_or_keeps_and_a_level_keeps_its_stack_trace() {
        let mut st = state();
        st.settle();
        for (s, x) in [
            (0, "INFO start"),
            (0, "ERROR Boom"),
            (1, "INFO other pod"),
            (0, "\tat a.b.C"),
            (0, "plain"),
        ] {
            st.push(line(s, 1, x));
        }
        let p = read(&st, &mut None, &filter("", false, "error"), 10);
        assert_eq!(texts(&p), ["ERROR Boom", "\tat a.b.C"]);
        assert_eq!(p.lines[1].3, "", "its own level stays unknown");
        assert_eq!((p.lines[0].4, p.lines[1].4), (0, 4), "the rest of it");
        let p = read(&st, &mut None, &filter("boom", false, ""), 10);
        assert_eq!(
            p.lines.iter().map(|l| l.4 & 1).collect::<Vec<_>>(),
            [0, 1, 0, 0, 0]
        );
        // nothing matches: the cursor still moves past what was looked at
        let mut c = Some(2);
        assert!(read(&st, &mut c, &filter("boom", true, ""), 10)
            .lines
            .is_empty());
        assert_eq!(c, Some(5));
        // the tail counts kept lines only, and says how many are older (case is ignored: INFO has an o)
        let p = read(&st, &mut None, &filter("o", true, ""), 2);
        assert_eq!(
            (texts(&p), p.older),
            (vec!["ERROR Boom", "INFO other pod"], 1)
        );
        let p = read(&st, &mut None, &filter("o", true, ""), 1);
        assert_eq!((p.older, p.older_hits), (2, 2));
        assert_eq!(st.steps[&0].by_level, [1, 0, 2, 0, 2]);
    }

    #[test]
    fn an_exception_goes_with_its_error_and_the_level_filter_says_what_it_leaves_out() {
        let mut st = state();
        st.settle();
        for x in [
            "10:00:00.123 [main] ERROR c.f.X - boom",
            "java.lang.IllegalStateException: no",
            "\tat a.b.C",
            "Caused by: java.io.IOException",
            "ERROR:root:py",
            "Traceback (most recent call last):",
            "  File \"x.py\"",
            "ValueError: x",
            "INFO fine",
            "ValueError: only named",
            "plain",
        ] {
            st.push(line(0, 1, x));
        }
        let mut c = None;
        let p = read(&st, &mut c, &filter("", false, "error"), 100);
        assert_eq!((p.lines.len(), p.no_level), (8, 2));
        // the older lines a short tail leaves are counted too, and only once
        let p = read(&st, &mut None, &filter("", false, "error"), 1);
        assert_eq!((p.lines.len(), p.older, p.no_level), (1, 7, 2));
        st.push(line(1, 1, "plain"));
        assert_eq!(
            read(&st, &mut c, &filter("", false, "error"), 1).no_level,
            1
        );
        let p = read(&st, &mut None, &filter("", false, "error,unknown"), 100);
        assert_eq!(p.no_level, 0);
        assert_eq!(
            read(&st, &mut None, &filter("", false, ""), 100).no_level,
            0
        );
    }

    #[test]
    fn a_run_of_the_period_that_is_not_read_is_told_and_whether_it_can_be() {
        let at = |s: &str| format!("2026-12-22T12:{s}Z");
        let ns = |s: &str| at(s).parse::<Timestamp>().unwrap().as_nanosecond() as i64;
        let ended = |a: &str, b: &str| json!({"terminated": {"exitCode": 1, "startedAt": at(a), "finishedAt": at(b)}});
        let of = |restarts: i32, state: Value, last: Value| {
            let s = json!({"name": "c", "image": "", "imageID": "", "ready": false, "restartCount": restarts, "state": state, "lastState": last});
            life(&serde_json::from_value(s).unwrap())
        };
        let running = |a: &str| json!({"running": {"startedAt": at(a)}});
        let waiting = json!({"waiting": {"reason": "CrashLoopBackOff"}});
        let start = ns("10:00");
        let twice = of(1, running("20:05"), ended("05:00", "20:00"));
        assert_eq!(unread(&twice, start, false), Some((ns("20:05"), false)));
        assert_eq!(unread(&twice, start, true), None, "both are read");
        assert_eq!(
            unread(&twice, ns("20:01"), false),
            None,
            "before the period"
        );
        // only one run besides the current one is kept
        let often = of(3, running("20:05"), ended("15:00", "20:00"));
        assert_eq!(unread(&often, start, true), Some((ns("15:00"), true)));
        let looping = of(3, waiting, ended("15:00", "20:00"));
        assert_eq!(unread(&looping, start, true), Some((ns("15:00"), true)));
        assert_eq!(
            unread(&of(0, running("20:00"), json!({})), start, false),
            None
        );
    }

    #[test]
    fn a_stream_opened_again_starts_at_the_same_time() {
        let p = read_from(None, 7_000_000_000, 100);
        let at = |p: &LogParams| p.since_time.map(|t| t.as_nanosecond());
        assert_eq!(
            (at(&p), p.since_seconds, p.tail_lines),
            (Some(7_000_000_000), None, Some(100))
        );
        let p = read_from(Some(9_000_000_001), 7_000_000_000, 100);
        assert_eq!((at(&p), p.tail_lines), (Some(9_000_000_001), None));
    }

    #[test]
    fn what_is_kept_is_whole_since_the_newest_line_dropped() {
        let mut st = state();
        st.settle();
        st.push(line(0, 500, "x"));
        st.push(line(1, 10, "late: older than what is dropped before it"));
        assert_eq!(st.whole_since(), (None, None));
        for _ in 0..MAX_LINES - 1 {
            st.push(line(0, 600, "x"));
        }
        assert_eq!(st.ring[0].ts, 10_000_000_000);
        assert_eq!(st.whole_since(), (None, Some(500_000)));
        st.push(line(0, 601, "x"));
        assert_eq!(st.ring[0].ts, 600_000_000_000, "the late line went too");
        assert_eq!(st.whole_since(), (None, Some(500_000)));
        st.sources[0].restarted = Some(550_000);
        assert_eq!(st.whole_since(), (Some(550_000), Some(550_000)));
    }

    #[test]
    fn older_lines_that_come_late_are_announced_once_a_run() {
        let mut st = state();
        st.settle();
        for (s, t, x) in [
            (0, 100, "now"),
            (0, 99, "a second is nothing"),
            (1, 10, "INFO late1"),
            (0, 101, "now2"),
            (1, 11, "ERROR late2"),
            (1, 101, "caught up"),
            (1, 20, "late again"),
        ] {
            st.push(line(s, t, x));
        }
        let bits = |p: &Page| p.lines.iter().map(|l| l.4).collect::<Vec<_>>();
        let p = read(&st, &mut None, &filter("", false, ""), 100);
        assert_eq!(bits(&p), [0, 0, 2, 0, 0, 0, 2]);
        // a filter that drops the first leaves the notice to the next
        let p = read(&st, &mut None, &filter("", false, "error"), 100);
        assert_eq!((texts(&p), bits(&p)), (vec!["ERROR late2"], vec![2]));
    }

    /// One error, then 30,000 lines without a pause: the last line read is of a moment ago, or of just
    /// after the request, and the period is cut all the same.
    #[test]
    fn a_pod_that_never_stops_talking_has_its_period_cut_too() {
        const S: i64 = 1_000_000_000;
        assert!(is_cut(100, 100, 50 * S, 1000 * S));
        assert!(is_cut(100, 100, 1000 * S - 1, 1000 * S));
        assert!(is_cut(100, 100, 1001 * S, 1000 * S), "the node's clock");
        assert!(!is_cut(99, 100, 50 * S, 1000 * S));
        assert!(!is_cut(100, 100, 1010 * S, 1000 * S), "live lines");
    }

    #[test]
    fn a_long_json_line_has_its_level_and_is_cut_after() {
        let raw = format!(
            r#"2026-12-22T10:00:00Z {{"msg":"{}","level":"error"}}"#,
            "é".repeat(MAX_LINE)
        );
        let (time, level, text, _) = entry(&raw, 0);
        assert!(time.is_some() && level == Level::Error);
        assert!(text.len() < MAX_LINE + 60 && text.contains("[cut: "));
        assert_eq!(entry("x", 0).2, "x");
        assert!(entry("x", 7).2.ends_with("[cut: 7 more bytes]"));
    }

    #[tokio::test]
    async fn a_place_goes_to_the_one_in_trouble_then_by_order_of_arrival() {
        let g = Gate::new(1);
        let slot = g.try_take().unwrap();
        assert!(g.try_take().is_none());
        let (_, mut healthy) = g.wait(2);
        let (later, mut changed) = g.wait(2);
        let (_, crashing) = g.wait(0);
        let (_, left) = g.wait(0);
        let (_, mut young) = g.wait(1);
        g.rerank(later, 0);
        drop(left); // its pod was deleted: holds no place
        drop(slot);
        let slot = changed.try_recv().unwrap(); // the oldest of rank 0
        assert!(healthy.try_recv().is_err() && young.try_recv().is_err());
        drop(slot);
        drop(crashing); // given a place it never took: passed on
        let slot = young.try_recv().unwrap();
        drop(slot);
        drop(healthy.try_recv().unwrap());
        // all given back, and one given back between a look and a wait isn't lost
        let (_, mut rx) = g.wait(2);
        drop(rx.try_recv().unwrap());
        assert!(g.try_take().is_some());
    }

    #[test]
    fn a_container_that_does_not_run_says_why() {
        let of = |status: Value| {
            let pod: Pod = serde_json::from_value(json!({
                "metadata": {"name": "p"},
                "spec": {"containers": [{"name": "app"}], "initContainers": [{"name": "migrate"}]},
                "status": status
            }))
            .unwrap();
            let spec = Spec {
                ctx: String::new(),
                title: String::new(),
                targets: vec![],

                streams: MAX_STREAMS,
                start: 0,
                since: 60,
                container: None,
                init: false,
                previous: false,
                deep: false,
            };
            let (mut c, _) = containers(&pod, &spec);
            assert_eq!(c.len(), 1);
            let l = c.remove(0).1;
            (l.why.unwrap_or_default(), l.stuck, l.rank)
        };
        let st = |name: &str, ready: bool, state: Value, last: Value| json!({"name": name, "image": "", "imageID": "", "ready": ready, "restartCount": 0, "state": state, "lastState": last});
        let app =
            |ready, state, last| json!({"containerStatuses": [st("app", ready, state, last)]});
        let waiting = |r: &str, m: &str| json!({"waiting": {"reason": r, "message": m}});
        let (why, stuck, rank) = of(app(
            false,
            waiting("ImagePullBackOff", "Back-off pulling \"x:1\"\n\u{1b}[31m"),
            json!({}),
        ));
        assert_eq!(
            (why.as_str(), stuck, rank),
            ("can't pull the image: Back-off pulling \"x:1\" ", true, 0)
        );
        let (why, stuck, rank) = of(app(false, waiting("ContainerCreating", ""), json!({})));
        assert_eq!(
            (why.as_str(), stuck, rank),
            ("container being created", false, 1)
        );
        let oom = json!({"terminated": {"exitCode": 137, "reason": "OOMKilled"}});
        let (why, stuck, rank) = of(app(false, waiting("CrashLoopBackOff", "x"), oom));
        assert_eq!(
            (why.as_str(), stuck, rank),
            ("keeps crashing, killed: out of memory", true, 0)
        );
        let done = json!({"terminated": {"exitCode": 0}});
        assert_eq!(
            of(app(false, done, json!({}))),
            ("finished".into(), false, 2)
        );
        let run = json!({"running": {}});
        assert_eq!(of(app(true, run.clone(), json!({}))).2, 2);
        assert_eq!(of(app(false, run, json!({}))).2, 1);
        // no status yet: from the pod's own
        let unplaced = json!({"conditions": [{"type": "PodScheduled", "status": "False", "message": "0/1 nodes"}]});
        let (why, stuck, _) = of(unplaced);
        assert!(stuck && why.ends_with("a node yet: 0/1 nodes"), "{why}");
        // an init container that fails is named, though it isn't followed
        let mut blocked = app(false, waiting("PodInitializing", ""), json!({}));
        blocked["initContainerStatuses"] = json!([st(
            "migrate",
            false,
            waiting("CrashLoopBackOff", ""),
            json!({"terminated": {"exitCode": 3}})
        )]);
        let (why, stuck, rank) = of(blocked);
        assert_eq!(
            (why.as_str(), stuck, rank),
            (
                "waiting for the initialization: migrate keeps crashing, stopped with code 3",
                true,
                0
            )
        );
    }

    #[test]
    fn a_choice_is_read_by_namespace_and_a_workload_stands_for_its_pods() {
        let of = |ns: &[&str], pods: &[&str]| {
            let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
            let s = Scope {
                namespaces: own(ns),
                pods: own(pods),
            };
            s.targets()
        };
        assert!(matches!(&of(&[], &[]).unwrap()[..], [(n, Pods::All)] if n.is_empty()));
        let two = of(&["b", "a", "a"], &[]).unwrap();
        assert!(matches!(&two[..], [(a, Pods::All), (b, Pods::All)] if a == "a" && b == "b"));
        for bad in [&["web"][..], &["a/../b"], &["a/b/c"], &["A/web"]] {
            assert!(of(&[], bad).is_err(), "{bad:?}");
        }
        assert!(of(&["a,b"], &[]).is_err());
        assert!(of(&vec!["a"; MAX_CHOSEN + 1], &[]).is_err());
        // pods chosen say themselves where to look
        let some = of(&["b"], &["a/web", "a/db-0"]).unwrap();
        let [(ns, among)] = &some[..] else {
            panic!("one namespace")
        };
        assert_eq!(ns, "a");
        let pod = |name: &str, kind: &str, by: &str| -> Pod {
            serde_json::from_value(json!({"metadata": {"name": name, "labels": {"pod-template-hash": "7d9f"},
                "ownerReferences": [{"apiVersion": "apps/v1", "kind": kind, "name": by, "uid": "u", "controller": true}]}}))
            .unwrap()
        };
        assert!(among.holds(&pod("web-7d9f-x", "ReplicaSet", "web-7d9f")));
        assert!(among.holds(&pod("db-0", "StatefulSet", "db")));
        assert!(!among.holds(&pod("db-1", "StatefulSet", "db")));
        assert!(!among.holds(&pod("web-api-7d9f-x", "ReplicaSet", "web-api-7d9f")));
    }

    #[test]
    fn nvim_gets_the_whole_period_through_a_pipe_names_as_arguments() {
        let spec = |targets| Spec {
            ctx: "a'b".into(),
            title: String::new(),
            targets,
            streams: MAX_STREAMS,
            start: 0,
            since: 60,
            container: None,
            init: false,
            previous: false,
            deep: false,
        };
        let one = argv(&spec(vec![("n".into(), Pods::Named("p".into()))]), true);
        assert_eq!(one[..4], ["sh", "-c", NVIM, "sh"]);
        assert_eq!(one[4..7], ["kubectl", "--context", "a'b"]);
        assert!(!one.contains(&"-f".into()) && one.last().unwrap() == "p");
        let sel = |s: &str| ("n".to_string(), Pods::Selected(s.into()));
        let all = argv(&spec(vec![sel("app=a"), sel("app=b")]), true);
        let script = all.last().unwrap();
        assert!(
            !script.contains(" -f ") && !script.contains('&'),
            "one after the other: {script}"
        );
        assert!(script.contains(r"--context 'a'\''b'"));
    }

    #[tokio::test]
    async fn a_line_without_end_is_cut_and_the_next_one_is_whole() {
        let raw = format!("{}\nnext\nlast", "é".repeat(MAX_READ));
        let mut l = Lines::new(Box::pin(futures::io::BufReader::with_capacity(
            7,
            raw.as_bytes(),
        )));
        let (cut, over) = l.next().await.unwrap().unwrap();
        assert_eq!((cut.len(), over), (MAX_READ, MAX_READ));
        assert_eq!(l.next().await.unwrap(), Some(("next".into(), 0)));
        assert_eq!(l.next().await.unwrap(), Some(("last".into(), 0)));
        assert_eq!(l.next().await.unwrap(), None);
    }

    #[test]
    fn a_sidecar_is_followed_and_an_init_container_only_on_request() {
        let pod: Pod = serde_json::from_value(json!({
            "metadata": {"name": "p"},
            "spec": {"containers": [{"name": "app"}], "initContainers": [
                {"name": "migrate"}, {"name": "proxy", "restartPolicy": "Always"}]},
            "status": {
                "containerStatuses": [{"name": "app", "image": "", "imageID": "", "ready": false, "restartCount": 3,
                    "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                    "lastState": {"terminated": {"exitCode": 1}}}],
                "initContainerStatuses": [
                    {"name": "migrate", "image": "", "imageID": "", "ready": true, "restartCount": 0, "state": {"terminated": {"exitCode": 0}}},
                    {"name": "proxy", "image": "", "imageID": "", "ready": true, "restartCount": 0, "state": {"waiting": {}}}]}
        }))
        .unwrap();
        let mut spec = Spec {
            ctx: "a b".into(),
            title: String::new(),
            targets: vec![("n".into(), Pods::Named("p".into()))],
            streams: MAX_STREAMS,
            start: 0,
            since: 60,
            container: None,
            init: false,
            previous: false,
            deep: false,
        };
        let names = |s: &Spec| {
            containers(&pod, s)
                .0
                .into_iter()
                .map(|c| c.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&spec), ["proxy", "app"]);
        let (c, _) = containers(&pod, &spec);
        assert!(!c[0].1.readable && c[1].1.readable && !c[1].1.running);
        spec.init = true;
        assert_eq!(names(&spec), ["migrate", "proxy", "app"]);
        spec.container = Some("app".into());
        assert_eq!(names(&spec), ["app"]);
        assert_eq!(containers(&pod, &spec).1.len(), 3, "all are still offered");
        assert_eq!(
            argv(&spec, false),
            [
                "kubectl",
                "--context",
                "a b",
                "-n",
                "n",
                "logs",
                "--container=app",
                "-f",
                "--since=60s",
                "p"
            ]
        );
    }

    #[test]
    fn lines_around_what_a_search_finds_and_every_line_left_out_counted_once() {
        let mut st = state();
        st.settle();
        for i in 1..=20 {
            let text = if i == 5 || i == 15 { "boom" } else { "x" };
            st.push(line(usize::from(i == 6), i, text));
        }
        let web = r#"[{"on":"pod","v":"n/p"},{"on":"container","v":"c"}]"#;
        let f = Filter::new("boom", false, true, "", web).unwrap();
        let seqs = |p: &Page| p.lines.iter().map(|l| l.0).collect::<Vec<_>>();
        let mut c = None;
        let p = st.page(&mut c, 0, &f, 100, 2);
        assert_eq!(seqs(&p), [3, 4, 5, 6, 7, 13, 14, 15, 16, 17]);
        assert_eq!((p.found_nothing, p.by.len()), (10, 2));
        // the next answer: what was left out before comes with the line that needs it
        st.push(line(0, 21, "x"));
        assert!(st.page(&mut c, 17, &f, 100, 2).lines.is_empty());
        st.push(line(0, 22, "boom"));
        let p = st.page(&mut c, 17, &f, 100, 2);
        assert_eq!((seqs(&p), p.found_nothing), (vec![20, 21, 22], -2));
        st.push(line(0, 23, "x"));
        assert_eq!(seqs(&st.page(&mut c, 22, &f, 100, 2)), [23]);
        // nothing given twice
        let mut c = Some(3);
        assert_eq!(seqs(&st.page(&mut c, 4, &f, 100, 2))[..2], [5, 6]);
    }

    #[test]
    fn a_loose_search_gives_the_best_then_the_latest_and_where_it_looked() {
        let mut st = state();
        st.settle();
        for (i, x) in ["conn timeout", "a t-i-m-e-o-u-t", "conn timeout", "INFO no"]
            .iter()
            .enumerate()
        {
            st.push(line(0, i as i64 + 1, x));
        }
        let v = st.find(&fuzzy::Query::new("tmout"), &filter("", false, ""));
        let seqs: Vec<_> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i[0].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, [3, 1, 2]);
        assert_eq!(
            (&v["total"], &v["read"], &v["from"], &v["to"]),
            (&json!(3), &json!(4), &json!(1000), &json!(4000))
        );
        assert_eq!(v["items"][0][5], json!([5, 7, 9, 10, 11]));
        let v = st.find(&fuzzy::Query::new("no"), &filter("", false, "info"));
        assert_eq!((&v["total"], &v["read"]), (&json!(1), &json!(1)));
        // far in a long line: the part that matters, places in UTF-16
        let (text, at) = excerpt(&format!("{}🙂boom", "é".repeat(200)), &[201, 202]);
        assert!(text.starts_with("…é") && text.ends_with("boom"));
        let units: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(at.iter().map(|i| units[*i]).collect::<Vec<_>>(), [98, 111]);
    }

    /// The figures of docs/reference.md: `cargo test --lib logs::tests::speed -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn speed_over_a_full_ring() {
        let mut st = state();
        st.settle();
        let t = std::time::Instant::now();
        for i in 0..MAX_LINES as i64 {
            let raw = format!(
                r#"2026-12-22T10:00:00Z {{"level":"info","ts":"2026-12-22T10:00:00.{i:06}Z","msg":"request done","method":"GET","path":"/api/orders/{i}","status":{},"ms":{},"req":"r-{i}"}}"#,
                if i % 500 == 0 { 502 } else { 200 },
                i % 90
            );
            let (_, level, text, styles) = entry(&raw, 0);
            st.push(Line {
                seq: 0,
                ts: i * 1_000_000,
                src: 0,
                level,
                under: level,
                late: Late::No,
                rest: false,
                shape: text::shape(&text),
                styles,
                text,
            });
        }
        println!("{} lines taken in {:?}", st.ring.len(), t.elapsed());
        for (what, f) in [
            ("nothing", Filter::new("", false, false, "", "")),
            ("text", Filter::new("orders/49", false, true, "", "")),
            ("regex", Filter::new("orders/4.*502", true, true, "", "")),
            (
                "a heavy regex",
                Filter::new(r"(\w+\W+){1,6}[#@]", true, true, "", ""),
            ),
            (
                "pod, exclusion, level",
                Filter::new(
                    "",
                    false,
                    false,
                    "info",
                    r#"[{"on":"pod","v":"n/p"},{"on":"text","v":"orders/1","not":true}]"#,
                ),
            ),
            (
                "JSON field",
                Filter::new(
                    "",
                    false,
                    false,
                    "",
                    r#"[{"on":"field","k":"status","v":"502"}]"#,
                ),
            ),
        ] {
            let (t, mut c, mut n) = (std::time::Instant::now(), None, 0);
            let f = f.unwrap();
            loop {
                let p = st.page(&mut c, 0, &f, MAX_LINES, 0);
                n += p.lines.len();
                if !p.more {
                    break;
                }
            }
            println!("{what}: {n} lines in {:?}", t.elapsed());
        }
        for q in ["tmout", "ord 502", "requestdone"] {
            let t = std::time::Instant::now();
            let v = st.find(&fuzzy::Query::new(q), &filter("", false, ""));
            println!("loose {q}: {} in {:?}", v["total"], t.elapsed());
        }
    }
}
