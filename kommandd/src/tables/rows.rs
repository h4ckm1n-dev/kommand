//! Pure table view: filter, sort and page rows. No I/O.

use std::borrow::Cow;
use std::cmp::Ordering;

use regex::{Regex, RegexBuilder};
use regex_syntax::ast::ErrorKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A page never holds more rows than this (mod `fetch` caps bodies at 8 MiB).
pub const MAX_LIMIT: usize = 500;
pub const DEFAULT_LIMIT: usize = 200;

/// One server column, as given by the Table format (`columnDefinitions`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub r#type: String,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Row {
    pub uid: String,
    pub name: String,
    /// `None` for cluster-scoped objects.
    pub namespace: Option<String>,
    pub cells: Vec<Value>,
    /// `metadata.creationTimestamp`, Unix seconds: the `Age` column sorts on it.
    #[serde(skip)]
    pub created: Option<i64>,
    /// When the server wrote the cells, Unix seconds.
    #[serde(skip)]
    pub read_at: i64,
    /// `metadata.resourceVersion`: lets the watcher skip unchanged objects.
    #[serde(skip)]
    pub resource_version: String,
}

/// Raw view parameters, as found in the query string.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Params {
    pub filter: Option<String>,
    pub sort: Option<String>,
    pub desc: Option<String>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    /// "1" or "true": only the rows that say something is wrong.
    pub faults: Option<String>,
}

/// What the filter field asks for.
#[derive(Debug, Clone)]
pub enum Match {
    Is(Regex),
    /// `!x`: the rows without it.
    Not(Regex),
    /// `-f x`: its letters in that order in the name, whatever stands between.
    Loose(Vec<char>),
}

/// How a column tells that something is wrong.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sign {
    /// `1/3`
    Ratio,
    /// A word: `Running`, `CrashLoopBackOff`.
    State,
    /// `True`, `False`: a condition.
    True,
    /// An event's type.
    Warning,
    /// Less than the column of this index: AVAILABLE against DESIRED.
    Below(usize),
}

/// A checked view request.
#[derive(Debug, Clone)]
pub struct Query {
    /// Case-insensitive, matched against every cell, the name and the namespace.
    pub filter: Option<Match>,
    /// The columns that say whether a row is well; `None`: every row.
    pub faults: Option<Vec<(usize, Sign)>>,
    /// (column index, descending).
    pub sort: Option<(usize, bool)>,
    /// Index of the `Age` column, sorted by creation time instead of its text.
    pub age: Option<usize>,
    pub offset: usize,
    /// Already clamped to `MAX_LIMIT`.
    pub limit: usize,
}

/// The filter is not a valid regex: plain-words `message`, original `raw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadFilter {
    pub message: String,
    pub raw: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// Rows matching the filter, before paging.
    pub total: usize,
    /// Rows left out for being well, when only the faults are asked.
    pub hidden: usize,
    pub rows: Vec<Row>,
}

impl Query {
    /// Parse `filter=..&sort=..&desc=..&offset=..&limit=..` against `columns`.
    pub fn parse(qs: &str, columns: &[Column]) -> Result<Query, BadFilter> {
        let p: Params = serde_urlencoded::from_str(qs).unwrap_or_default();
        p.query(columns)
    }
}

impl Params {
    /// Unknown sort columns are ignored; only a bad regex is an error.
    pub fn query(&self, columns: &[Column]) -> Result<Query, BadFilter> {
        let filter = match self.filter.as_deref() {
            None | Some("") => None,
            Some(f) => Some(wanted(f)?),
        };
        let desc = matches!(self.desc.as_deref(), Some("1" | "true"));
        let sort = self.sort.as_deref().and_then(|s| {
            columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(s))
                .map(|i| (i, desc))
        });
        Ok(Query {
            filter,
            faults: matches!(self.faults.as_deref(), Some("1" | "true")).then(|| signs(columns)),
            sort,
            age: columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case("age")),
            offset: self.offset.unwrap_or(0),
            limit: self.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT),
        })
    }
}

/// The columns every kind that runs pods can fill.
pub fn workload_columns() -> Vec<Column> {
    let c = |name: &str| Column {
        name: name.into(),
        r#type: "string".into(),
        priority: 0,
    };
    ["Kind", "Name", "Ready", "Status", "Age"].map(c).into()
}

/// A row of `kind`'s own table as one of all workloads: READY is `up/wanted`, STATUS what that means.
pub fn workload(kind: &str, columns: &[Column], mut r: Row) -> Row {
    let get = |name: &str| {
        let at = columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name));
        at.and_then(|i| r.cells.get(i))
            .map(|v| text(v).into_owned())
            .unwrap_or_default()
    };
    let short = |ready: &str| match ready.split_once('/') {
        Some((a, b)) if a == b => "Running",
        _ => "Not ready",
    };
    let (ready, status) = match kind {
        "DaemonSet" => {
            let ready = format!("{}/{}", get("ready"), get("desired"));
            let status = short(&ready).to_string();
            (ready, status)
        }
        "CronJob" => {
            let off = matches!(&*get("suspend"), "True" | "true");
            let last = get("last schedule");
            // asleep or awaited: neither is wrong
            let status = if off { "Suspended" } else { "Scheduled" };
            (
                String::new(),
                match last.as_str() {
                    "" | "<none>" => status.into(),
                    l => format!("{status}, last run {l} ago"),
                },
            )
        }
        "Job" => {
            let (done, said) = (get("completions"), get("status"));
            let over = done.split_once('/').is_some_and(|(a, b)| a == b);
            let status = match (&*said, over) {
                ("", true) => "Complete".into(),
                ("", false) => "Running".into(),
                _ => said,
            };
            // under way: not "0 of 1 ready"
            let ready = if over { done } else { String::new() };
            (ready, status)
        }
        _ => {
            let ready = get("ready");
            let status = if ready.ends_with("/0") {
                "Stopped"
            } else {
                short(&ready)
            };
            (ready.clone(), status.to_string())
        }
    };
    let age = get("age");
    r.cells = [kind, &r.name, &ready, &status, &age]
        .map(|s| Value::String(s.into()))
        .into();
    r
}

fn wanted(f: &str) -> Result<Match, BadFilter> {
    if let Some(letters) = f.strip_prefix("-f ") {
        let kept = letters.chars().filter(|c| !c.is_whitespace());
        return Ok(Match::Loose(kept.flat_map(char::to_lowercase).collect()));
    }
    Ok(match f.strip_prefix('!') {
        Some("") => Match::Loose(Vec::new()), // still being typed
        Some(re) => Match::Not(compile(re)?),
        None => Match::Is(compile(f)?),
    })
}

fn signs(columns: &[Column]) -> Vec<(usize, Sign)> {
    let at = |name: &str| {
        columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
    };
    let of = |(i, c): (usize, &Column)| {
        let sign = match c.name.to_ascii_lowercase().as_str() {
            "ready" if at("desired").is_none() => Sign::Ratio,
            "completions" if at("status").is_none() => Sign::Ratio,
            "ready" | "available" | "up-to-date" => Sign::Below(at("desired")?),
            "status" | "phase" | "state" | "health status" | "sync status" | "health" => {
                Sign::State
            }
            "synced" | "healthy" => Sign::True,
            "type" if at("reason").is_some() && at("object").is_some() => Sign::Warning,
            _ => return None,
        };
        Some((i, sign))
    };
    columns.iter().enumerate().filter_map(of).collect()
}

/// Whether a row says that something is wrong, or not well yet. With no column to tell, it doesn't.
fn faulty(r: &Row, signs: &[(usize, Sign)]) -> bool {
    let cell = |i: usize| r.cells.get(i).map(text).unwrap_or_default();
    let ends = signs.iter().any(|(i, s)| {
        *s == Sign::State && matches!(&*cell(*i), "Completed" | "Succeeded" | "Complete")
    });
    signs.iter().any(|(i, sign)| {
        let t = cell(*i);
        match sign {
            // a CRD's READY is a condition, a workload's a ratio
            Sign::Ratio | Sign::True => match t.split_once('/') {
                Some((a, b)) => !ends && a.trim() != b.trim(),
                None => matches!(&*t, "False" | "false" | "Unknown"),
            },
            Sign::State => {
                let fine = [
                    "",
                    "Running",
                    "Active",
                    "Bound",
                    "Ready",
                    "Succeeded",
                    "Completed",
                    "Complete",
                    "Available",
                    "True",
                    "Healthy",
                    "Synced",
                    "deployed",
                ];
                let resting = ["Stopped", "Suspended", "Scheduled"]
                    .iter()
                    .any(|s| t.starts_with(s));
                !resting && !fine.contains(&&*t)
            }
            Sign::Warning => t == "Warning",
            Sign::Below(want) => {
                r.cells.get(*i).and_then(number) < r.cells.get(*want).and_then(number)
            }
        }
    })
}

/// The letters of `want` in this order in `name`.
fn loosely(want: &[char], name: &str) -> bool {
    let mut left = want.iter().peekable();
    for c in name.chars().flat_map(char::to_lowercase) {
        left.next_if(|w| **w == c);
    }
    left.peek().is_none()
}

fn compile(pattern: &str) -> Result<Regex, BadFilter> {
    let bad = |reason: &str, raw: String| BadFilter {
        message: format!("Invalid filter: {reason}"),
        raw,
    };
    // The AST parser gives a typed reason; `regex` only gives English text.
    if let Err(e) = regex_syntax::ast::parse::Parser::new().parse(pattern) {
        return Err(bad(reason(e.kind()), e.to_string()));
    }
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| bad("pattern not recognized", e.to_string()))
}

fn reason(kind: &ErrorKind) -> &'static str {
    use ErrorKind::*;
    match kind {
        ClassUnclosed => "unclosed bracket",
        GroupUnclosed => "unclosed parenthesis",
        GroupUnopened => "closing parenthesis without an opening one",
        RepetitionMissing => "repetition with nothing to repeat",
        RepetitionCountInvalid | RepetitionCountUnclosed | RepetitionCountDecimalEmpty => {
            "invalid number of repetitions"
        }
        ClassRangeInvalid | ClassRangeLiteral => "invalid range between brackets",
        EscapeUnexpectedEof => "backslash at the end of the filter",
        EscapeUnrecognized | ClassEscapeInvalid => "unknown escape sequence",
        UnsupportedBackreference | UnsupportedLookAround => "construct not supported",
        _ => "pattern not recognized",
    }
}

/// Text of a cell for filtering and text sorting.
fn text(v: &Value) -> Cow<'_, str> {
    match v {
        Value::String(s) => Cow::Borrowed(s),
        Value::Null => Cow::Borrowed(""),
        other => Cow::Owned(other.to_string()),
    }
}

/// `10`, `"10"` or `"2 (5m ago)"` (pod restarts) → a number.
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.split_whitespace().next()?.parse().ok(),
        _ => None,
    }
}

fn matches(m: &Match, r: &Row) -> bool {
    match m {
        Match::Is(re) => found(re, r),
        Match::Not(re) => !found(re, r),
        Match::Loose(want) => loosely(want, &r.name),
    }
}

fn found(re: &Regex, r: &Row) -> bool {
    re.is_match(&r.name)
        || r.namespace.as_deref().is_some_and(|ns| {
            re.is_match(ns) || re.is_match(&format!("{ns}/{}", r.name)) // one object among namesakes
        })
        || r.cells.iter().any(|c| re.is_match(&text(c)))
}

/// Sort key. Numbers sort before text so the order stays total (mixed
/// columns like `"10"`, `"9"`, `"1x"` would otherwise make a cycle).
enum Key<'a> {
    Num(f64),
    Text(Cow<'a, str>),
}

impl Key<'_> {
    fn cmp(&self, other: &Key<'_>) -> Ordering {
        match (self, other) {
            (Key::Num(a), Key::Num(b)) => a.total_cmp(b),
            (Key::Num(_), Key::Text(_)) => Ordering::Less,
            (Key::Text(_), Key::Num(_)) => Ordering::Greater,
            (Key::Text(a), Key::Text(b)) => a
                .chars()
                .flat_map(char::to_lowercase)
                .cmp(b.chars().flat_map(char::to_lowercase)),
        }
    }
}

/// A number kommandd adds to a row in column `col` (CPU, memory), to sort on.
pub type Added<'a> = &'a dyn Fn(&Row, usize) -> Option<f64>;

fn key<'a>(r: &'a Row, col: usize, age: bool, added: Added) -> Key<'a> {
    if col >= r.cells.len() {
        // unknown comes last when the biggest is asked first
        return Key::Num(added(r, col).unwrap_or(-1.0));
    }
    if age {
        // Ascending age = most recently created first.
        if let Some(t) = r.created {
            return Key::Num(-(t as f64));
        }
    }
    let cell = r.cells.get(col).unwrap_or(&Value::Null);
    match number(cell) {
        Some(n) => Key::Num(n),
        None => Key::Text(text(cell)),
    }
}

fn by_location(a: &Row, b: &Row) -> Ordering {
    (&a.namespace, &a.name, &a.uid).cmp(&(&b.namespace, &b.name, &b.uid))
}

/// Filter, sort (default: namespace then name) and cut one page. Sorts
/// references, clones only the returned page.
pub fn view(rows: &[Row], q: &Query) -> Page {
    view_with(rows, q, &|_, _| None)
}

/// `view`, able to sort on columns after the server's own.
pub fn view_with(rows: &[Row], q: &Query, added: Added) -> Page {
    let mut hits: Vec<&Row> = match &q.filter {
        Some(re) => rows.iter().filter(|r| matches(re, r)).collect(),
        None => rows.iter().collect(),
    };
    let all = hits.len();
    if let Some(signs) = &q.faults {
        hits.retain(|r| faulty(r, signs));
    }
    let hidden = all - hits.len();
    match q.sort {
        Some((col, desc)) => {
            let age = q.age == Some(col);
            let mut keyed: Vec<(Key, &Row)> =
                hits.iter().map(|r| (key(r, col, age, added), *r)).collect();
            keyed.sort_by(|(ka, a), (kb, b)| {
                let o = ka.cmp(kb);
                let o = if desc { o.reverse() } else { o };
                o.then_with(|| by_location(a, b))
            });
            hits = keyed.into_iter().map(|(_, r)| r).collect();
        }
        None => hits.sort_by(|a, b| by_location(a, b)),
    }
    let total = hits.len();
    let rows = hits
        .into_iter()
        .skip(q.offset)
        .take(q.limit)
        .cloned()
        .collect();
    Page {
        total,
        hidden,
        rows,
    }
}

/// kubectl's age format (`HumanDuration` in k8s.io/apimachinery
/// util/duration), the one the server uses for `Age` cells. A small negative
/// age (clock skew between the Mac and the cluster) shows `0s`.
pub fn human_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 120 {
        return format!("{s}s");
    }
    let m = s / 60;
    if m < 10 {
        return match s % 60 {
            0 => format!("{m}m"),
            r => format!("{m}m{r}s"),
        };
    }
    if m < 180 {
        return format!("{m}m");
    }
    let h = s / 3600;
    if h < 8 {
        return match m % 60 {
            0 => format!("{h}h"),
            r => format!("{h}h{r}m"),
        };
    }
    if h < 48 {
        return format!("{h}h");
    }
    if h < 24 * 8 {
        return match h % 24 {
            0 => format!("{}d", h / 24),
            r => format!("{}d{r}h", h / 24),
        };
    }
    if h < 24 * 365 * 2 {
        return format!("{}d", h / 24);
    }
    if h < 24 * 365 * 8 {
        let (y, d) = (h / 24 / 365, (h / 24) % 365);
        return match d {
            0 => format!("{y}y"),
            d => format!("{y}y{d}d"),
        };
    }
    format!("{}y", h / 24 / 365)
}

/// `4h9m` → seconds.
fn seconds(text: &str) -> Option<i64> {
    let mut total = 0i64;
    let mut n: Option<i64> = None;
    for c in text.chars() {
        if let Some(d) = c.to_digit(10) {
            n = Some(n.unwrap_or(0).checked_mul(10)?.checked_add(d.into())?);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            'y' => 365 * 86400,
            _ => return None,
        };
        total = n.take()?.checked_mul(unit)?.checked_add(total)?;
    }
    n.is_none().then_some(total)
}

/// Move `7 (5m ago)` (pod restarts) on to `now`: like `Age`, the server's text freezes.
pub fn refresh_ago(rows: &mut [Row], now: i64) {
    for r in rows {
        let since = now - r.read_at;
        for cell in &mut r.cells {
            let Some((n, ago)) = cell
                .as_str()
                .and_then(|c| c.strip_suffix(" ago)")?.split_once(" ("))
            else {
                continue;
            };
            if let (Ok(_), Some(s)) = (n.parse::<u64>(), seconds(ago)) {
                *cell = Value::String(format!(
                    "{n} ({} ago)",
                    human_duration(s.saturating_add(since))
                ));
            }
        }
    }
}

/// Re-render the `Age` cell (index `col`) from `created` as of `now` (Unix
/// seconds): unchanged objects are never re-fetched, so the server's text
/// would freeze.
pub fn refresh_age(rows: &mut [Row], col: usize, now: i64) {
    for r in rows {
        if let (Some(t), Some(cell)) = (r.created, r.cells.get_mut(col)) {
            *cell = Value::String(human_duration(now - t));
        }
    }
}
