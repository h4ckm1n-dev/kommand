//! Helm releases, through the user's own `helm` (3.13 or later), always as an argument list. Nothing
//! here writes helm's repository configuration. Values and manifests may hold secrets: Secret objects
//! are masked in every manifest and diff, values unless asked (`reveal`), and what the user types goes
//! to helm on stdin, never to an argument or a log. helm's errors, which may quote it, go through a file
//! that has no name (`change`).
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::io::{Read, Seek};
use std::process::{Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::api::core::v1::{PersistentVolume, PersistentVolumeClaim};
use kube::api::{Api, DynamicObject};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{io::AsyncWriteExt, process::Command, sync::watch};

use crate::{
    hygiene,
    objects::{plain, tool, valid_label, valid_subdomain, API_TIMEOUT},
    policy::{check, resolve, ActionKind, ConfirmGiven},
    secrets,
    server::{bad_request, known_ctx, AppState},
    yaml,
};

pub const READ_TIMEOUT: Duration = Duration::from_secs(25);
/// What helm reads before a change, or for a dry run: nobody waits for these on one request.
const WORK_TIMEOUT: Duration = Duration::from_secs(120);
/// From the request's first instant, reads included: the mod's `fetch` gives up at 30 s.
const ANSWER_WITHIN: Duration = Duration::from_secs(25);
/// A finished job's answer is kept this long.
const KEEP_ANSWER: Duration = Duration::from_secs(10 * 60);
const MAX_HISTORY: &str = "50";
/// To find the last revision in service, however many attempts failed since.
const WHOLE_HISTORY: &str = "1000";

// ---- running helm ------------------------------------------------------------------------------

fn args(ctx: &str, ns: &str, rest: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
    a.extend(["--kube-context".into(), ctx.into()]);
    if !ns.is_empty() {
        a.extend(["-n".into(), ns.into()]);
    }
    a
}

/// An interrupted helm leaves its release "pending", and every upgrade is then refused.
const STUCK: &str =
    "If no helm is running any more, the release is stuck: go back to its last live revision (u)";

/// helm's own words, in plain words when the case is known. `hide`: what must not be quoted back.
fn failed(what: &str, out: &Output, hide: &[String]) -> Response {
    let raw = String::from_utf8_lossy(&out.stderr);
    let raw = secrets::hide(raw.trim(), hide.iter().map(String::as_str));
    let has = |s: &str| raw.contains(s);
    let (code, message) = if has("release: not found") {
        (StatusCode::NOT_FOUND, "Release not found".into())
    } else if has("is forbidden") {
        let m = format!("{what}: access denied (Helm keeps its releases in Secrets)");
        (StatusCode::FORBIDDEN, m)
    } else if has("cluster unreachable") {
        (StatusCode::BAD_GATEWAY, "Cluster unreachable".into())
    } else if has("another operation") && has("in progress") {
        (
            StatusCode::CONFLICT,
            format!("Another Helm operation is running on this release. {STUCK}"),
        )
    } else {
        (StatusCode::BAD_GATEWAY, format!("{what}: helm refused"))
    };
    plain(code, &message, &raw)
}

/// A change that failed: unless helm says it never began, part of it may be applied.
fn half_done(what: &str, out: &Output, hide: &[String]) -> Response {
    let r = failed(what, out, hide);
    if [StatusCode::NOT_FOUND, StatusCode::CONFLICT].contains(&r.status()) {
        return r;
    }
    let raw = String::from_utf8_lossy(&out.stderr);
    let raw = secrets::hide(raw.trim(), hide.iter().map(String::as_str));
    let m = format!(
        "{what}: failed, part of it may already be applied. Read the release again before retrying"
    );
    plain(r.status(), &m, &raw)
}

/// What helm wrote of a revision, without the reason of a failure: the cluster's error quotes the values
/// it refuses, and a value mixed into a longer text can't be recognised.
fn without_reason(description: &str) -> String {
    match description.split_once(": ") {
        Some((head, _)) => format!("{head}: reason masked, it may quote a value"),
        None => description.into(),
    }
}

async fn read(what: &str, a: Vec<String>) -> Result<String, Response> {
    let out = tool("helm", &a, None, READ_TIMEOUT, what).await?;
    if !out.status.success() {
        return Err(failed(what, &out, &[]));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn unreadable(what: &str) -> Response {
    // the text itself may hold values: never quoted
    let m = format!("{what}: unreadable answer from helm");
    plain(StatusCode::BAD_GATEWAY, &m, &m)
}

async fn read_json(what: &str, mut a: Vec<String>) -> Result<Value, Response> {
    a.extend(["-o".into(), "json".into()]);
    let text = read(what, a).await?;
    serde_json::from_str(&text).map_err(|_| unreadable(what))
}

/// A file already removed from its folder: nobody else can open it, it goes with its last reader, and
/// unlike a pipe it doesn't break when kommandd stops.
fn unnamed_file() -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|e| std::io::Error::other(e.to_string()))?;
    let name = format!("kommand-{:032x}", u128::from_ne_bytes(id));
    let path = std::env::temp_dir().join(name);
    let mut o = std::fs::OpenOptions::new();
    let f = o.read(true).write(true).create_new(true).mode(0o600);
    let f = f.open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(f)
}

/// Runs a change to its end, on its own: in its own process group and not killed with kommandd, so an
/// update of Kommand doesn't leave the release half changed. helm bounds itself (`--timeout`, 5 min
/// for each wait).
async fn change(
    what: &str,
    bin: &str,
    a: Vec<String>,
    stdin: Option<String>,
) -> Result<Output, Response> {
    let run = async {
        let mut errors = unnamed_file()?;
        let mut child = Command::new(bin)
            .args(&a)
            .stdin(stdin.as_ref().map_or_else(Stdio::null, |_| Stdio::piped()))
            // no pipe: closed with kommandd, it would kill helm at its next line
            .stdout(Stdio::null())
            .stderr(errors.try_clone()?)
            .process_group(0)
            .spawn()?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            // a helm that stops before reading it all says why on stderr
            match pipe.write_all(text.as_bytes()).await {
                Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => return Err(e),
                _ => {}
            }
        }
        let status = child.wait().await?;
        let mut stderr = Vec::new();
        errors.rewind()?;
        errors.read_to_end(&mut stderr)?;
        Ok(Output {
            status,
            stdout: Vec::new(),
            stderr,
        })
    };
    let out = run.await.map_err(|e| {
        let m = format!("Could not start {bin}");
        plain(StatusCode::BAD_GATEWAY, &m, &e.to_string())
    })?;
    tracing::info!(what, code = out.status.code(), "helm finished");
    Ok(out)
}

/// The releases kommandd is changing. Two changes decided on the same revision would else both apply.
static BUSY: Mutex<BTreeSet<[String; 3]>> = Mutex::new(BTreeSet::new());

/// A release held for one change, from its last checks to its end.
#[derive(Debug)]
struct Hold([String; 3]);

impl Hold {
    fn take(r: &Release) -> Result<Self, Response> {
        let key = [&r.ctx, &r.ns, &r.name].map(String::clone);
        if BUSY.lock().unwrap().insert(key.clone()) {
            return Ok(Hold(key));
        }
        Err(plain(
            StatusCode::CONFLICT,
            "Kommand is already changing this release: wait for it to end, then read it again",
            "",
        ))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        BUSY.lock().unwrap().remove(&self.0);
    }
}

// ---- jobs --------------------------------------------------------------------------------------

type Answer = Option<(StatusCode, Value)>;
struct Job {
    id: String,
    started: Instant,
    answer: watch::Receiver<Answer>,
}
/// Work that may outlast a request, for the whole process.
static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());

/// Does the work whoever still waits, and answers before the client gives up: the result, or 202 with
/// the job to ask again (`/v1/helm/jobs/{id}`). `since`: when the request came in.
async fn job<F>(since: Instant, going: String, work: F) -> Response
where
    F: Future<Output = Result<Value, Response>> + Send + 'static,
{
    let (tx, answer) = watch::channel(None);
    tokio::spawn(async move {
        let a = match work.await {
            Ok(v) => (StatusCode::OK, v),
            Err(r) => {
                let status = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await;
                let body = body.ok().and_then(|b| serde_json::from_slice(&b).ok());
                (status, body.unwrap_or(Value::Null))
            }
        };
        let _ = tx.send(Some(a));
    });
    // random: after a restart, an old id must not name another change
    let mut id = [0u8; 16];
    if getrandom::fill(&mut id).is_err() {
        return plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "No randomness available",
            "",
        );
    }
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    {
        let mut l = JOBS.lock().unwrap();
        l.retain(|j| j.answer.borrow().is_none() || j.started.elapsed() < KEEP_ANSWER);
        l.push(Job {
            id: id.clone(),
            started: Instant::now(),
            answer: answer.clone(),
        });
    }
    let left = ANSWER_WITHIN.saturating_sub(since.elapsed());
    wait(&id, answer, left, &going).await
}

async fn wait(
    id: &str,
    mut answer: watch::Receiver<Answer>,
    left: Duration,
    going: &str,
) -> Response {
    let r = tokio::time::timeout(left, answer.wait_for(Option::is_some)).await;
    match r {
        Err(_) => {
            let b = json!({"running": true, "job": id, "message": going});
            (StatusCode::ACCEPTED, Json(b)).into_response()
        }
        Ok(Ok(a)) => match &*a {
            Some((status, v)) => (*status, Json(v.clone())).into_response(),
            None => plain(StatusCode::INTERNAL_SERVER_ERROR, "Answer lost", ""),
        },
        Ok(Err(e)) => lost(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Kommand was interrupted",
            &e.to_string(),
        ),
    }
}

/// How the work ended can't be told: `lost` sets it apart from a refusal, which says nothing was done.
fn lost(code: StatusCode, message: &str, raw: &str) -> Response {
    (
        code,
        Json(json!({"message": message, "raw": raw, "lost": true})),
    )
        .into_response()
}

/// A job's answer, as the request that started it would have had it; 202 while it goes on.
pub async fn job_of(Path(id): Path<String>) -> Response {
    let found = JOBS
        .lock()
        .unwrap()
        .iter()
        .find(|j| j.id == id)
        .map(|j| j.answer.clone());
    match found {
        Some(a) => wait(&id, a, ANSWER_WITHIN, "Still running").await,
        None => lost(
            StatusCode::NOT_FOUND,
            "kommandd has restarted, or it is too old",
            &id,
        ),
    }
}

// ---- manifests (pure) --------------------------------------------------------------------------

/// One object of a manifest, ready to be shown.
#[derive(Debug, Clone)]
pub struct Doc {
    /// Run by helm around a change (`helm.sh/hook`), not part of the release's objects.
    hook: bool,
    /// Group, kind, namespace, name: the same object in another revision.
    id: (String, String, String, String),
    /// Changes with anything in the object, a Secret's values included, and tells nothing of them.
    print: String,
    api_version: String,
    body: Body,
}

#[derive(Debug, Clone)]
enum Body {
    Object(Value),
    Secret(Box<DynamicObject>),
    /// Not readable as YAML (a duplicate key…): shown as it is, unless it may be a Secret.
    Text(String),
}

fn docs_of(v: Value, out: &mut Vec<Doc>) {
    let at = |p: &str| v.pointer(p).and_then(Value::as_str).unwrap_or("");
    let (kind, api) = (at("/kind").to_string(), at("/apiVersion").to_string());
    if kind.ends_with("List") {
        if let Some(items) = v.get("items").and_then(Value::as_array) {
            for i in items {
                let mut i = i.clone();
                // the items of a SecretList may leave both to the list
                for (key, of_list) in [("kind", &kind[..kind.len() - 4]), ("apiVersion", &api)] {
                    if i[key].as_str().unwrap_or("").is_empty() && i.is_object() {
                        i[key] = json!(of_list);
                    }
                }
                docs_of(i, out);
            }
            return;
        }
    }
    let group = api.split_once('/').map_or("", |(g, _)| g).to_string();
    let id = (
        group,
        kind.clone(),
        at("/metadata/namespace").to_string(),
        at("/metadata/name").to_string(),
    );
    let print = secrets::mark(&v.to_string());
    let body = if kind == "Secret" && !api.contains('/') {
        match serde_json::from_value::<DynamicObject>(v) {
            Ok(o) => Body::Secret(Box::new(o)),
            Err(_) => Body::Text(HIDDEN.into()),
        }
    } else if kind.is_empty() {
        Body::Text(HIDDEN.into())
    } else {
        Body::Object(v)
    };
    out.push(Doc {
        hook: false,
        id,
        print,
        api_version: api,
        body,
    });
}

const HIDDEN: &str = "# unreadable object that may be a Secret: content masked\n";

/// The objects of a rendered manifest. Comments go: they can quote anything.
pub fn parse_manifest(text: &str) -> Vec<Doc> {
    let mut out = Vec::new();
    // one document at a time: a broken one must not hide the next ones
    let mut parts = vec![String::new()];
    for l in text.lines() {
        if l == "---" || l.starts_with("--- ") {
            parts.push(String::new());
        } else {
            let p = parts.last_mut().unwrap();
            p.push_str(l);
            p.push('\n');
        }
    }
    for (i, p) in parts.iter().enumerate() {
        match serde_yaml::from_str::<Value>(p) {
            Ok(Value::Null) => {}
            Ok(v) if v.is_object() => docs_of(v, &mut out),
            _ => out.push(Doc {
                hook: false,
                print: secrets::mark(p),
                id: (String::new(), "?".into(), String::new(), format!("n° {i}")),
                api_version: String::new(),
                body: Body::Text(if p.contains("Secret") {
                    HIDDEN.into()
                } else {
                    p.clone()
                }),
            }),
        }
    }
    out
}

pub fn parse_hooks(text: &str) -> Vec<Doc> {
    let mut l = parse_manifest(text);
    l.iter_mut().for_each(|d| d.hook = true);
    l
}

impl Doc {
    fn annotation(&self, key: &str) -> Option<&str> {
        match &self.body {
            Body::Object(v) => v.get("metadata")?.get("annotations")?.get(key)?.as_str(),
            Body::Secret(o) => o
                .metadata
                .annotations
                .as_ref()?
                .get(key)
                .map(String::as_str),
            Body::Text(_) => None,
        }
    }

    /// As YAML; a Secret masked, with the values of `other` (its other version) too.
    fn text(&self, other: Option<&Doc>) -> String {
        match &self.body {
            Body::Object(v) => yaml::to_string(v),
            Body::Text(t) => t.clone(),
            Body::Secret(o) => {
                let others: Vec<&DynamicObject> = match other.map(|d| &d.body) {
                    Some(Body::Secret(x)) => vec![x],
                    _ => vec![],
                };
                serde_json::to_value(secrets::mask(*o.clone(), &others))
                    .map_or_else(|_| HIDDEN.into(), |v| yaml::to_string(&v))
            }
        }
    }

    fn title(&self) -> String {
        let (_, kind, ns, name) = &self.id;
        let hook = if self.hook { "Hook " } else { "" };
        if ns.is_empty() {
            format!("{hook}{kind} {name}")
        } else {
            format!("{hook}{kind} {ns}/{name}")
        }
    }
}

pub fn manifest_text(docs: &[Doc]) -> String {
    let all: Vec<String> = docs.iter().map(|d| d.text(None)).collect();
    all.join("---\n")
}

/// Object by object: `=== Kind ns/name`, then its hunks. Empty when nothing changes.
pub fn manifest_diff(before: &[Doc], after: &[Doc]) -> String {
    let mut pairs: BTreeMap<_, (Option<&Doc>, Option<&Doc>)> = BTreeMap::new();
    for d in before {
        pairs.entry((d.hook, &d.id)).or_default().0 = Some(d);
    }
    for d in after {
        pairs.entry((d.hook, &d.id)).or_default().1 = Some(d);
    }
    let mut out = String::new();
    for (b, a) in pairs.values() {
        let old = b.map(|d| d.text(*a)).unwrap_or_default();
        let new = a.map(|d| d.text(*b)).unwrap_or_default();
        let h = hunks(&old, &new);
        if h.is_empty() {
            continue;
        }
        let note = match (b, a) {
            (None, _) => " (created)",
            // helm leaves in place what a hook made
            (Some(d), None) if d.hook => " (no longer in the chart)",
            (_, None) => " (deleted)",
            _ => "",
        };
        let title = a.or(*b).map(Doc::title).unwrap_or_default();
        out.push_str(&format!("=== {title}{note}\n{h}"));
    }
    out
}

/// What each object is, to know later whether the chart still renders the same.
pub fn prints(docs: &[Doc]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::<String, String>::new();
    for d in docs {
        out.entry(d.title()).or_default().push_str(&d.print);
    }
    out
}

/// The objects that are no longer those shown.
pub fn moved(shown: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Vec<String> {
    let all: std::collections::BTreeSet<&String> = shown.keys().chain(now.keys()).collect();
    all.into_iter()
        .filter(|k| shown.get(*k) != now.get(*k))
        .cloned()
        .collect()
}

/// What becomes of a claim's data once it is deleted. `policy`: its volume's, when it could be read.
fn data_fate(policy: Option<&str>) -> String {
    match policy {
        Some("Delete") => "its data is destroyed with its volume (reclaimPolicy Delete)".into(),
        Some("Retain") => "its volume and its data stay, detached (reclaimPolicy Retain)".into(),
        Some(p) => format!("fate of its data: reclaimPolicy {p}"),
        None => "its data may be destroyed (reclaimPolicy unknown)".into(),
    }
}

/// What an uninstall leaves behind, and what it takes that can't be made again from the chart.
/// `policies`: the reclaim policy of a claim, by its title.
pub fn leftovers(docs: &[Doc], policies: &HashMap<String, String>) -> (Vec<String>, Vec<String>) {
    let (mut stays, mut takes) = (Vec::new(), Vec::new());
    for d in docs {
        if d.hook {
            let gone = d
                .annotation("helm.sh/hook-delete-policy")
                .is_some_and(|p| p.contains("hook-succeeded"));
            if !gone {
                stays.push(format!(
                    "{} (Helm does not delete what its hooks create)",
                    d.title()
                ));
            }
            continue;
        }
        if d.annotation("helm.sh/resource-policy")
            .is_some_and(|p| p.trim().eq_ignore_ascii_case("keep"))
        {
            stays.push(format!("{} (the chart asks to keep it)", d.title()));
            continue;
        }
        let Body::Object(v) = &d.body else { continue };
        match d.id.1.as_str() {
            "CustomResourceDefinition" => takes.push(format!(
                "{}: deleting this type deletes ALL its objects, in the whole cluster",
                d.title()
            )),
            "Namespace" => takes.push(format!(
                "{}: deleting it deletes EVERYTHING it contains, even outside this release, and even what is said to stay",
                d.title()
            )),
            "PersistentVolumeClaim" => takes.push(format!(
                "{}: {}",
                d.title(),
                data_fate(policies.get(&d.title()).map(String::as_str))
            )),
            "StatefulSet" => {
                let deleted = v.pointer("/spec/persistentVolumeClaimRetentionPolicy/whenDeleted");
                let claims = v
                    .pointer("/spec/volumeClaimTemplates")
                    .and_then(Value::as_array);
                let gone = deleted.and_then(Value::as_str) == Some("Delete");
                for c in claims.into_iter().flatten() {
                    let c = c.pointer("/metadata/name").and_then(Value::as_str);
                    let pvc = format!("PVC {}-{}-*", c.unwrap_or("?"), d.id.3);
                    if gone {
                        takes.push(format!("{pvc}: {}", data_fate(None)));
                    } else {
                        stays.push(format!("{pvc}, with their data"));
                    }
                }
            }
            _ => {}
        }
    }
    (stays, takes)
}

/// A unified diff without its two header lines.
pub(crate) fn hunks(old: &str, new: &str) -> String {
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .to_string()
}

// ---- values (pure) -----------------------------------------------------------------------------

/// A value's mark says its type too: "1" and 1 are not the same value.
fn value_mark(v: &Value) -> String {
    secrets::mark(&v.to_string())
}

/// Values with a mark for each text and number: which are secrets, nobody can tell.
pub fn mask_values(v: &Value) -> Value {
    match v {
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| (k.clone(), mask_values(v)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(a) => a.iter().map(mask_values).collect(),
        Value::String(_) | Value::Number(_) => value_mark(v).into(),
        Value::Bool(_) | Value::Null => v.clone(),
    }
}

fn leaves<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(m) => m.values().for_each(|v| leaves(v, out)),
        Value::Array(a) => a.iter().for_each(|v| leaves(v, out)),
        Value::String(_) | Value::Number(_) => out.push(v),
        _ => {}
    }
}

/// The values a mark stands for put back in the parsed edit. A mark is a whole value or nothing: inside
/// a longer text it would come back quoted, as another text.
fn put_back(
    v: serde_yaml::Value,
    known: &HashMap<String, &Value>,
) -> Result<serde_yaml::Value, String> {
    use serde_yaml::Value as Y;
    Ok(match v {
        Y::String(s) if s.contains(secrets::MARK.trim_end()) => match known.get(&s) {
            Some(v) => serde_yaml::to_value(v).map_err(|_| "Unreadable value".to_string())?,
            None => return Err("A masked value was changed, or placed inside a longer text: leave it alone and as is, or replace it entirely".into()),
        },
        Y::Sequence(l) => Y::Sequence(l.into_iter().map(|v| put_back(v, known)).collect::<Result<_, _>>()?),
        Y::Mapping(m) => {
            let mut out = serde_yaml::Mapping::new();
            for (k, v) in m {
                if k.as_str().is_some_and(|k| k.contains(secrets::MARK.trim_end())) {
                    return Err("A masked value can't be used as a key".into());
                }
                out.insert(k, put_back(v, known)?);
            }
            Y::Mapping(out)
        }
        Y::Tagged(mut t) => {
            t.value = put_back(t.value, known)?;
            Y::Tagged(t)
        }
        v => v,
    })
}

/// The edited YAML with the release's values back in place of their marks. Done on the text, so helm
/// reads what the user wrote (`yes`, `0o644`…) with its own rules, then read again: it must say
/// exactly the edit with those values, and nothing else.
pub fn unmask_values(edit: &str, live: &Value) -> Result<String, String> {
    let parse = |t: &str| match serde_yaml::from_str::<serde_yaml::Value>(t) {
        Ok(v @ (serde_yaml::Value::Null | serde_yaml::Value::Mapping(_))) => Ok(v),
        Ok(_) => Err("Values must be \"key: value\" pairs".to_string()),
        // serde_yaml's message may quote the text: only where it is
        Err(e) => Err(match e.location() {
            Some(l) => format!("Invalid YAML, line {}, column {}", l.line(), l.column()),
            None => "Invalid YAML".into(),
        }),
    };
    let mut list = Vec::new();
    leaves(live, &mut list);
    let known: HashMap<String, &Value> = list.into_iter().map(|v| (value_mark(v), v)).collect();
    let want = put_back(parse(edit)?, &known)?;
    let mut text = edit.to_string();
    for (m, v) in &known {
        let clear = match v {
            Value::String(s) => yaml::quoted(s),
            v => v.to_string(),
        };
        for form in [format!("\"{m}\""), format!("'{m}'"), m.clone()] {
            text = text.replace(&form, &clear);
        }
    }
    if parse(&text).ok() != Some(want) {
        return Err("A masked value is written in a way Kommand can't put back (a | or > block): put it alone, on the line of its key".into());
    }
    Ok(text)
}

fn to_yaml(v: &Value) -> String {
    if v.is_null() || v.as_object().is_some_and(|m| m.is_empty()) {
        return String::new();
    }
    yaml::to_string(v)
}

/// Every text and number of these values, for `failed` to hide.
fn hidden(of: &[&Value]) -> Vec<String> {
    let mut l = Vec::new();
    of.iter().for_each(|v| leaves(v, &mut l));
    l.into_iter()
        .map(|v| v.as_str().map_or_else(|| v.to_string(), Into::into))
        .collect()
}

/// A chart as `helm upgrade` takes it: `repo/name`, an absolute path, `oci://` or `https://`.
pub fn valid_chart(c: &str) -> Result<(), String> {
    let url = c.starts_with("oci://") || c.starts_with("https://");
    if url && c.contains(['?', '#']) {
        // never quoted: this is where a signed address has its token
        return Err("This address has parameters (\"?\" or \"#\"), which may be a token that any program on this Mac would see during the operation: download the chart, then give its path".into());
    }
    let named =
        c.split('/').count() == 2 && c.split('/').all(|p| !p.is_empty()) && !c.contains(':');
    if without_login(c) != c {
        return Err("This address contains a credential, which any program on this Mac would see during the operation: add the repository with helm repo add or helm registry login, then give the address without it".into());
    }
    let clean = !c.starts_with(['-', '.']) && !c.chars().any(|c| c.is_control());
    if clean && (url || c.starts_with('/') || named) {
        return Ok(());
    }
    Err(format!(
        "Invalid chart: {c:?} (expected: repo/chart, oci://…, https://… or an absolute path)"
    ))
}

fn valid_version(v: &str) -> Result<(), String> {
    let ok = v.len() <= 100
        && !v.starts_with('-')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+-_".contains(c));
    ok.then_some(())
        .ok_or_else(|| format!("Invalid chart version: {v:?}"))
}

// ---- reads -------------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ListQuery {
    ctx: String,
    #[serde(default)]
    ns: String,
}

pub async fn releases(
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, Response> {
    known_ctx(&state, &q.ctx)?;
    // every state by name: helm 3 needs `--all` for that, which helm 4 no longer has
    let mut rest = vec!["list", "--max", "0", "--deployed", "--failed", "--pending"];
    rest.extend(["--uninstalled", "--uninstalling"]);
    if q.ns.is_empty() {
        rest.push("--all-namespaces");
    } else {
        valid_label("Namespace", &q.ns)?;
    }
    let list = read_json("List of releases", args(&q.ctx, &q.ns, &rest)).await?;
    Ok(Json(json!({ "releases": list })))
}

#[derive(Deserialize)]
pub struct ReleaseQuery {
    ctx: String,
    ns: String,
    name: String,
    /// 0: the current one.
    #[serde(default)]
    revision: u32,
    /// For a diff: the revision it is compared to (0: the current one).
    #[serde(default)]
    to: u32,
    #[serde(default)]
    reveal: bool,
}

fn valid_release(state: &AppState, ctx: &str, ns: &str, name: &str) -> Result<(), Response> {
    known_ctx(state, ctx)?;
    valid_label("Namespace", ns)?;
    valid_subdomain("Release", name)
}

async fn history_of(ctx: &str, ns: &str, name: &str, max: &str) -> Result<Value, Response> {
    let a = args(ctx, ns, &["history", name, "--max", max]);
    read_json("History", a).await
}

pub async fn history(
    State(state): State<AppState>,
    Query(q): Query<ReleaseQuery>,
) -> Result<Json<Value>, Response> {
    valid_release(&state, &q.ctx, &q.ns, &q.name)?;
    let mut h = history_of(&q.ctx, &q.ns, &q.name, MAX_HISTORY).await?;
    for r in h.as_array_mut().into_iter().flatten() {
        if let Some(d) = r["description"].as_str().map(without_reason) {
            r["description"] = json!(d);
        }
    }
    Ok(Json(json!({ "revisions": h })))
}

fn get_args(q: (&str, &str, &str), what: &str, revision: u32) -> Vec<String> {
    let mut a = args(q.0, q.1, &["get", what, q.2]);
    if revision > 0 {
        a.extend(["--revision".into(), revision.to_string()]);
    }
    a
}

async fn values_of(ctx: &str, ns: &str, name: &str, revision: u32) -> Result<Value, Response> {
    read_json("Values", get_args((ctx, ns, name), "values", revision)).await
}

/// What the user gave (not the chart's defaults), masked unless `reveal`.
pub async fn values(
    State(state): State<AppState>,
    Query(q): Query<ReleaseQuery>,
) -> Result<Json<Value>, Response> {
    valid_release(&state, &q.ctx, &q.ns, &q.name)?;
    let v = values_of(&q.ctx, &q.ns, &q.name, q.revision).await?;
    let shown = if q.reveal { v } else { mask_values(&v) };
    Ok(Json(json!({ "text": to_yaml(&shown) })))
}

async fn objects(ctx: &str, ns: &str, name: &str, revision: u32) -> Result<Vec<Doc>, Response> {
    let text = read("Manifest", get_args((ctx, ns, name), "manifest", revision)).await?;
    Ok(parse_manifest(&text))
}

/// The objects, and the hooks: helm keeps them apart, and shows neither with the other.
async fn docs(ctx: &str, ns: &str, name: &str, revision: u32) -> Result<Vec<Doc>, Response> {
    let hooks = read("Hooks", get_args((ctx, ns, name), "hooks", revision));
    let (mut all, hooks) = tokio::try_join!(objects(ctx, ns, name, revision), hooks)?;
    all.extend(parse_hooks(&hooks));
    Ok(all)
}

/// The manifest, and its objects written in an API version Kubernetes removed: the next upgrade
/// fails on those.
pub async fn manifest(
    State(state): State<AppState>,
    Query(q): Query<ReleaseQuery>,
) -> Result<Json<Value>, Response> {
    valid_release(&state, &q.ctx, &q.ns, &q.name)?;
    let docs = objects(&q.ctx, &q.ns, &q.name, q.revision).await?;
    let old: Vec<String> = docs
        .iter()
        .filter_map(|d| {
            let r = hygiene::removed(&d.api_version, &d.id.1)?;
            Some(format!(
                "{}: {} was removed in Kubernetes {}, use {}",
                d.title(),
                d.api_version,
                r.gone,
                r.now
            ))
        })
        .collect();
    Ok(Json(
        json!({ "text": manifest_text(&docs), "warnings": old }),
    ))
}

/// Whether a revision was in service one day. A failed one can end up "superseded" too: only its
/// description still tells.
fn served(r: &Value) -> bool {
    let d = r["description"].as_str().unwrap_or("");
    match r["status"].as_str() {
        Some("deployed") => true,
        Some("superseded") => {
            !d.contains(" failed: ") && !d.starts_with("Preparing ") && !d.contains("underway")
        }
        _ => false,
    }
}

fn number(r: &Value) -> u32 {
    r["revision"].as_u64().unwrap_or(0) as u32
}

/// What a change is compared to.
#[derive(Debug, PartialEq)]
struct Base {
    /// `None`: no revision was ever in service.
    revision: Option<u32>,
    chart: Value,
    /// Helm starts from this revision too. With none deployed it starts from the last attempt.
    deployed: bool,
    /// What the comparison can't tell, when the last revision isn't in service.
    note: Option<String>,
}

/// The last revision in service, as helm itself does: a failed attempt says what was wanted, not what
/// the cluster has. The live objects are not read: the server's own defaults would bury the change.
fn base(history: &Value) -> Base {
    let mut l: Vec<&Value> = history.as_array().into_iter().flatten().collect();
    l.sort_by_key(|r| std::cmp::Reverse(number(r)));
    let deployed = l.iter().find(|r| r["status"] == "deployed");
    let found = deployed.or_else(|| l.iter().find(|r| served(r)));
    let note = match (l.first(), found) {
        (Some(last), Some(f)) if number(last) == number(f) && deployed.is_some() => None,
        (Some(last), Some(f)) => {
            let what = if deployed.is_some() {
                "the last live one"
            } else {
                "the last one that was live (none is any more)"
            };
            Some(format!(
                "Revision {} is not live ({}), but may have been partly applied. Compared with revision {}, {what}: the cluster may differ from it",
                number(last), last["status"].as_str().unwrap_or("?"), number(f)
            ))
        }
        _ => Some("No revision was ever live: everything is shown as created, even what an attempt has already installed".into()),
    };
    Base {
        revision: found.map(|r| number(r)),
        deployed: deployed.is_some(),
        chart: found.map_or(Value::Null, |r| r["chart"].clone()),
        note,
    }
}

/// What a comparison of two revisions doesn't prove about the cluster.
fn doubts(history: &Value, compared: [u32; 2]) -> Vec<String> {
    let list = history.as_array().map(Vec::as_slice).unwrap_or(&[]);
    list.iter()
        .filter(|r| compared.contains(&number(r)) && !served(r))
        .map(|r| {
            let state = r["status"].as_str().unwrap_or("?");
            format!("Revision {} was not fully applied ({state}): what is shown is what it asked for, not necessarily what the cluster has", number(r))
        })
        .collect()
}

/// What going from `revision` to `to` changes in the objects and the hooks.
pub async fn diff(
    State(state): State<AppState>,
    Query(q): Query<ReleaseQuery>,
) -> Result<Json<Value>, Response> {
    valid_release(&state, &q.ctx, &q.ns, &q.name)?;
    let (from, to, h) = tokio::try_join!(
        docs(&q.ctx, &q.ns, &q.name, q.revision),
        docs(&q.ctx, &q.ns, &q.name, q.to),
        history_of(&q.ctx, &q.ns, &q.name, WHOLE_HISTORY)
    )?;
    let last = h.as_array().into_iter().flatten().map(number).max();
    let compared = [q.revision, q.to].map(|r| if r == 0 { last.unwrap_or(0) } else { r });
    Ok(Json(
        json!({ "text": manifest_diff(&from, &to), "warnings": doubts(&h, compared) }),
    ))
}

/// The reclaim policy of each claim the release declares, by title; those that can't be read are absent.
async fn policies(state: &AppState, q: &ReleaseQuery, docs: &[Doc]) -> HashMap<String, String> {
    let claims = docs
        .iter()
        .filter(|d| !d.hook && d.id.1 == "PersistentVolumeClaim");
    let claims: Vec<&Doc> = claims.collect();
    if claims.is_empty() {
        return HashMap::new();
    }
    let Ok(client) = state.kube.client(&q.ctx).await else {
        return HashMap::new();
    };
    let one = |d: &Doc| {
        let ns = if d.id.2.is_empty() { &q.ns } else { &d.id.2 };
        let pvcs: Api<PersistentVolumeClaim> = Api::namespaced(client.clone(), ns);
        let pvs: Api<PersistentVolume> = Api::all(client.clone());
        let (title, name) = (d.title(), d.id.3.clone());
        async move {
            let read = async {
                let volume = pvcs.get(&name).await.ok()?.spec?.volume_name?;
                pvs.get(&volume)
                    .await
                    .ok()?
                    .spec?
                    .persistent_volume_reclaim_policy
            };
            let policy = tokio::time::timeout(API_TIMEOUT, read).await.ok()??;
            Some((title, policy))
        }
    };
    let all = futures::future::join_all(claims.into_iter().map(one)).await;
    all.into_iter().flatten().collect()
}

/// What an uninstall would leave, and what it would take with it.
pub async fn leftovers_of(
    State(state): State<AppState>,
    Query(q): Query<ReleaseQuery>,
) -> Result<Json<Value>, Response> {
    valid_release(&state, &q.ctx, &q.ns, &q.name)?;
    let docs = docs(&q.ctx, &q.ns, &q.name, q.revision).await?;
    let (mut stays, takes) = leftovers(&docs, &policies(&state, &q, &docs).await);
    stays.push("The types (CRDs) in the chart's crds/ folder, if it has one".into());
    Ok(Json(json!({ "stays": stays, "takes": takes })))
}

/// The user's repositories, without any login their URL may hold.
pub async fn repos() -> Result<Json<Value>, Response> {
    let a = ["repo", "list", "-o", "json"].map(String::from);
    let out = tool("helm", &a, None, READ_TIMEOUT, "Helm repositories").await?;
    if !out.status.success() {
        if String::from_utf8_lossy(&out.stderr).contains("no repositories") {
            return Ok(Json(json!({ "repos": [] })));
        }
        return Err(failed("Helm repositories", &out, &[]));
    }
    let mut list: Value =
        serde_json::from_slice(&out.stdout).map_err(|_| unreadable("Helm repositories"))?;
    for r in list.as_array_mut().into_iter().flatten() {
        if let Some(u) = r["url"].as_str().map(without_login) {
            r["url"] = u.into();
        }
    }
    Ok(Json(json!({ "repos": list })))
}

fn without_login(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.split('/').next().unwrap_or("");
            match host.rfind('@') {
                Some(i) => format!("{scheme}://{}", &rest[i + 1..]),
                None => url.into(),
            }
        }
        None => url.into(),
    }
}

#[derive(Deserialize)]
pub struct ChartQuery {
    name: String,
}

/// Where a chart of this name can come from, newest first, in helm's local index of the
/// repositories (no network; `helm repo update` refreshes it).
pub async fn charts(Query(q): Query<ChartQuery>) -> Result<Json<Value>, Response> {
    valid_label("Chart", &q.name)?;
    let a = ["search", "repo", &q.name, "--versions", "-o", "json"].map(String::from);
    let out = tool("helm", &a, None, READ_TIMEOUT, "Chart search").await?;
    // no repository configured is an error for helm, not here
    let list: Value = serde_json::from_slice(&out.stdout).unwrap_or(json!([]));
    let suffix = format!("/{}", q.name);
    let found: Vec<&Value> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["name"].as_str().is_some_and(|n| n.ends_with(&suffix)))
        .take(100)
        .collect();
    Ok(Json(json!({ "charts": found })))
}

// ---- changes -----------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Release {
    ctx: String,
    ns: String,
    name: String,
    #[serde(default)]
    confirm: ConfirmGiven,
}

impl Release {
    /// Policy first, before helm or the cluster is asked anything.
    fn allow(&self, state: &AppState, kind: ActionKind) -> Result<(), Response> {
        let policy = resolve(&self.ctx, state.config().clusters.get(&self.ctx));
        check(&policy, kind, &self.name, &self.confirm).map_err(IntoResponse::into_response)?;
        valid_release(state, &self.ctx, &self.ns, &self.name)
    }

    fn label(&self) -> String {
        format!("release {}/{} on {}", self.ns, self.name, self.ctx)
    }
}

/// 409 unless the release is still at the revision the user was looking at.
fn still_at(history: &Value, seen: u32) -> Result<(), Response> {
    let list = history.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let now = list.iter().filter_map(|r| r["revision"].as_u64()).max();
    if now == Some(seen.into()) {
        return Ok(());
    }
    Err(plain(
        StatusCode::CONFLICT,
        "The release has changed in the meantime: reload it, then start again",
        &format!("expected revision {seen}, current {now:?}"),
    ))
}

fn seen(revision: u32) -> Result<(), Response> {
    (revision > 0).then_some(()).ok_or_else(|| {
        bad_request("Current revision not given: it proves that nothing has changed".into())
            .into_response()
    })
}

fn going(what: &str) -> String {
    format!("{what}: still running, and continues even if Kommand closes. {STUCK}")
}

#[derive(Deserialize)]
pub struct RollbackBody {
    #[serde(flatten)]
    r: Release,
    revision: u32,
    /// The revision in service when this was decided.
    #[serde(default)]
    current: u32,
}

pub async fn rollback(
    State(state): State<AppState>,
    Json(b): Json<RollbackBody>,
) -> Result<Response, Response> {
    let since = Instant::now();
    b.r.allow(&state, ActionKind::Danger)?;
    seen(b.current)?;
    if b.revision == 0 {
        return Err(bad_request("Revision to go back to not given".into()).into_response());
    }
    let what = "Rollback";
    let hold = Hold::take(&b.r)?;
    let work = async move {
        let _hold = hold;
        let (ctx, ns, name) = (&b.r.ctx, &b.r.ns, &b.r.name);
        let (now, then) = tokio::try_join!(
            values_of(ctx, ns, name, 0),
            values_of(ctx, ns, name, b.revision)
        )?;
        // helm may quote a value of either in an error
        let hide = hidden(&[&now, &then]);
        still_at(&history_of(ctx, ns, name, "1").await?, b.current)?;
        let rev = b.revision.to_string();
        let out = change(what, "helm", args(ctx, ns, &["rollback", name, &rev]), None).await?;
        if !out.status.success() {
            return Err(half_done(what, &out, &hide));
        }
        Ok(json!({"message": format!("Back to revision {rev}: {}", b.r.label())}))
    };
    Ok(job(since, going(what), work).await)
}

#[derive(Deserialize)]
pub struct UninstallBody {
    #[serde(flatten)]
    r: Release,
    #[serde(default)]
    current: u32,
}

pub async fn uninstall(
    State(state): State<AppState>,
    Json(b): Json<UninstallBody>,
) -> Result<Response, Response> {
    let since = Instant::now();
    b.r.allow(&state, ActionKind::Danger)?;
    seen(b.current)?;
    let what = "Uninstall";
    let hold = Hold::take(&b.r)?;
    let work = async move {
        let _hold = hold;
        let (ctx, ns, name) = (&b.r.ctx, &b.r.ns, &b.r.name);
        // a delete hook's refusal may quote a value; unread values don't block, their error then stays unsaid
        let values = values_of(ctx, ns, name, 0).await;
        still_at(&history_of(ctx, ns, name, "1").await?, b.current)?;
        let mut out = change(what, "helm", args(ctx, ns, &["uninstall", name]), None).await?;
        if !out.status.success() {
            let hide = values.map(|v| hidden(&[&v])).unwrap_or_else(|_| {
                out.stderr = b"reason unsaid: the values to mask could not be read".to_vec();
                Vec::new()
            });
            return Err(half_done(what, &out, &hide));
        }
        Ok(json!({"message": format!("Uninstalled: {}", b.r.label())}))
    };
    Ok(job(since, going(what), work).await)
}

#[derive(Deserialize)]
pub struct UpgradeBody {
    #[serde(flatten)]
    r: Release,
    chart: String,
    /// Empty: the latest.
    #[serde(default)]
    version: String,
    /// All the user's values (they replace the release's); a mark keeps the current value.
    values: String,
    /// The revision the edit started from: another one since is a conflict.
    revision: u32,
    #[serde(default)]
    dry_run: bool,
    /// The dry run's `prints`: the upgrade must render the same objects.
    #[serde(default)]
    prints: BTreeMap<String, String>,
}

fn upgrade_args(b: &UpgradeBody, dry_run: bool) -> Vec<String> {
    let mut a = args(&b.r.ctx, &b.r.ns, &["upgrade", &b.r.name, &b.chart]);
    a.extend(["--reset-values", "-f", "-"].map(String::from));
    if !b.version.is_empty() {
        a.extend(["--version".into(), b.version.clone()]);
    }
    if dry_run {
        a.extend(["--dry-run=server", "-o", "json"].map(String::from));
    }
    a
}

/// What a dry run says the upgrade would make.
struct Rendered {
    version: String,
    docs: Vec<Doc>,
    /// The values as helm read them, the chart's defaults apart.
    config: Value,
    /// Hooks an upgrade runs, changed or not.
    runs: Vec<String>,
    /// Files of the chart's `crds/`, which an upgrade ignores.
    crds: Vec<String>,
}

fn rendered(rel: &Value) -> Option<Rendered> {
    let mut docs = parse_manifest(rel["manifest"].as_str()?);
    let mut runs = Vec::new();
    for h in rel["hooks"].as_array().into_iter().flatten() {
        let list = parse_hooks(h["manifest"].as_str()?);
        let events: Vec<&str> = h["events"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .filter(|e| e.ends_with("-upgrade"))
            .collect();
        if !events.is_empty() {
            runs.extend(
                list.iter()
                    .map(|d| format!("{} ({})", d.title(), events.join(", "))),
            );
        }
        docs.extend(list);
    }
    let files = rel.pointer("/chart/files").and_then(Value::as_array);
    let crds = files
        .into_iter()
        .flatten()
        .filter_map(|f| f["name"].as_str())
        .filter(|n| n.starts_with("crds/"))
        .map(String::from)
        .collect();
    Some(Rendered {
        version: rel.pointer("/chart/metadata/version")?.as_str()?.into(),
        docs,
        config: rel.get("config").cloned().unwrap_or_default(),
        runs,
        crds,
    })
}

/// `dry_run`: what the cluster would get, as a diff with the last revision in service (a read).
/// Otherwise the upgrade, which needs that answer's chart version and `prints`.
pub async fn upgrade(
    State(state): State<AppState>,
    Json(b): Json<UpgradeBody>,
) -> Result<Response, Response> {
    let since = Instant::now();
    let kind = if b.dry_run {
        ActionKind::Read
    } else {
        ActionKind::Write
    };
    b.r.allow(&state, kind)?;
    let refuse = |m: String| bad_request(m).into_response();
    valid_chart(&b.chart).map_err(refuse)?;
    valid_version(&b.version).map_err(refuse)?;
    seen(b.revision)?;
    if !b.dry_run && (b.version.is_empty() || b.prints.is_empty()) {
        return Err(refuse(
            "Chart version or fingerprints not given: they must be those of the diff".into(),
        ));
    }
    let (what, going) = if b.dry_run {
        (
            "Upgrade dry run",
            "Dry run still running: nothing is changed".into(),
        )
    } else {
        ("Upgrade", going("Upgrade"))
    };
    let hold = if b.dry_run {
        None
    } else {
        Some(Hold::take(&b.r)?)
    };
    let work = async move {
        let _hold = hold;
        upgrade_work(what, b).await
    };
    Ok(job(since, going, work).await)
}

async fn upgrade_work(what: &'static str, b: UpgradeBody) -> Result<Value, Response> {
    let refuse = |m: String| bad_request(m).into_response();
    let (ctx, ns, name) = (&b.r.ctx, &b.r.ns, &b.r.name);
    let (history, live) = tokio::try_join!(
        history_of(ctx, ns, name, WHOLE_HISTORY),
        values_of(ctx, ns, name, 0)
    )?;
    still_at(&history, b.revision)?;
    let base = base(&history);
    let text = unmask_values(&b.values, &live).map_err(refuse)?;
    let typed: Value = serde_yaml::from_str(&text).unwrap_or(Value::Null);
    let mut hide = hidden(&[&typed, &live]);
    // the values and objects compared to, and those of the last attempt when it is another
    let before = async {
        let mut old = (Value::Null, vec![], vec![]);
        if b.dry_run {
            if let Some(r) = base.revision {
                (old.0, old.1) =
                    tokio::try_join!(values_of(ctx, ns, name, r), docs(ctx, ns, name, r))?;
            }
            if base.note.is_some() {
                old.2 = docs(ctx, ns, name, 0).await?;
            }
        }
        Ok(old)
    };
    let dry = upgrade_args(&b, true);
    let ((old_values, mut before, attempt), out) =
        tokio::try_join!(before, tool("helm", &dry, Some(&text), WORK_TIMEOUT, what))?;
    hide.extend(hidden(&[&old_values]));
    if !out.status.success() {
        return Err(failed(what, &out, &hide));
    }
    let rel: Value = serde_json::from_slice(&out.stdout).map_err(|_| unreadable(what))?;
    let new = rendered(&rel).ok_or_else(|| unreadable(what))?;
    if b.dry_run {
        // from what helm read, not from what was typed: `yes` is true for it
        let values = hunks(
            &to_yaml(&mask_values(&old_values)),
            &to_yaml(&mask_values(&new.config)),
        );
        // made by the attempt alone: helm deletes them only when it starts from it
        let mut note = base.note;
        let alone: Vec<Doc> = attempt
            .into_iter()
            .filter(|d| {
                !d.hook && !(new.docs.iter().chain(&before)).any(|x| !x.hook && x.id == d.id)
            })
            .collect();
        if !base.deployed {
            before.extend(alone);
        } else if let (Some(n), false) = (&mut note, alone.is_empty()) {
            let l: Vec<String> = alone.iter().map(Doc::title).collect();
            n.push_str(&format!(
                ". Helm won't remove what only this attempt may have created: {}",
                l.join(", ")
            ));
        }
        return Ok(json!({
            "note": note,
            "objects": manifest_diff(&before, &new.docs),
            "values": values,
            "version": new.version,
            "from": base.chart,
            "revision": b.revision,
            "prints": prints(&new.docs),
            "runs": new.runs,
            "crds": new.crds,
        }));
    }
    let moved = moved(&b.prints, &prints(&new.docs));
    if !moved.is_empty() || new.version != b.version {
        return Err(plain(
            StatusCode::CONFLICT,
            "The chart no longer gives what the diff showed: run the diff again. If it changes every time, the chart draws random values: no diff can describe it, use helm in a terminal",
            &moved.join(", "),
        ));
    }
    hide.extend(hidden(&[&new.config]));
    // the dry run took its time
    still_at(&history_of(ctx, ns, name, "1").await?, b.revision)?;
    let out = change(what, "helm", upgrade_args(&b, false), Some(text)).await?;
    if !out.status.success() {
        return Err(half_done(what, &out, &hide));
    }
    Ok(json!({"message": format!("Upgraded: {} ({} {})", b.r.label(), b.chart, b.version)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REV1: &str = "---\n# Source: x/secret.yaml password hunter22\napiVersion: v1\nkind: Secret\nmetadata:\n  name: db\n  annotations: {dsn: 'pg://hunter22@db'}\nstringData:\n  url: hunter22\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata: {name: web}\nspec: {replicas: 1}\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: gone}\n";

    #[test]
    fn a_manifest_never_shows_a_secret_even_in_a_comment_a_list_or_broken_yaml() {
        let t = manifest_text(&parse_manifest(REV1));
        assert!(!t.contains("hunter22"), "{t}");
        assert!(
            t.contains("url: <masked") && t.contains("replicas: 1"),
            "{t}"
        );
        let list = "apiVersion: v1\nkind: List\nitems:\n- apiVersion: v1\n  kind: Secret\n  metadata: {name: a}\n  data: {k: aHVudGVyMjI=}\n";
        let t = manifest_text(&parse_manifest(list));
        assert!(!t.contains("aHVudGVyMjI="), "{t}");
        let broken = "kind: Secret\nkind: Secret\nstringData: {k: hunter22}\n---\nkind: ConfigMap\nkind: ConfigMap\n";
        let t = manifest_text(&parse_manifest(broken));
        assert!(!t.contains("hunter22"), "{t}");
        assert!(t.contains("ConfigMap"), "the harmless one stays: {t}");
    }

    #[test]
    fn a_list_of_secrets_is_masked_whatever_its_items_leave_out() {
        for list in [
            "apiVersion: v1\nkind: SecretList\nitems:\n- metadata: {name: a}\n  stringData: {k: hunter22}\n",
            "apiVersion: v1\nkind: List\nitems:\n- metadata: {name: a}\n  stringData: {k: hunter22}\n",
        ] {
            let shown = manifest_text(&parse_manifest(list));
            assert!(!shown.contains("hunter22"), "{shown}");
        }
        let typed = "apiVersion: v1\nkind: ConfigMapList\nitems:\n- metadata: {name: a}\n  data: {k: plain}\n";
        assert!(manifest_text(&parse_manifest(typed)).contains("plain"));
    }

    #[test]
    fn a_failed_revision_doesn_t_quote_the_value_the_cluster_refused() {
        let d = "Upgrade \"web\" failed: Service \"web\" is invalid: metadata.labels: Invalid value: \"hunter22 bad!\"";
        let shown = without_reason(d);
        assert!(!shown.contains("hunter22"), "{shown}");
        // the mod tells a failed revision by these words
        assert!(shown.starts_with("Upgrade \"web\" failed: "), "{shown}");
        assert_eq!(without_reason("Rollback to 2"), "Rollback to 2");
    }

    #[test]
    fn a_diff_goes_object_by_object_and_hides_both_values_of_a_secret() {
        let rev2 = REV1
            .replace("  url: hunter22", "  url: correct-horse")
            .replace("replicas: 1", "replicas: 2")
            .replace("name: gone", "name: new");
        let (a, b) = (parse_manifest(REV1), parse_manifest(&rev2));
        let d = manifest_diff(&a, &b);
        assert!(
            !d.contains("hunter22") && !d.contains("correct-horse"),
            "{d}"
        );
        assert!(d.contains("=== Secret db\n"), "{d}");
        assert!(
            d.contains("=== Deployment web\n") && d.contains("-  replicas: 1\n+  replicas: 2"),
            "{d}"
        );
        assert!(
            d.contains("=== ConfigMap gone (deleted)") && d.contains("=== ConfigMap new (created)"),
            "{d}"
        );
        assert_eq!(manifest_diff(&a, &a), "");
    }

    #[test]
    fn values_come_back_from_their_marks_with_their_type() {
        let live = json!({"pw": "a \"b\": c", "port": 80, "text": "80", "on": true, "list": [{"k": "v1"}]});
        let shown = to_yaml(&mask_values(&live));
        assert!(
            !shown.contains("a \"b\"") && shown.contains("port: <masked"),
            "{shown}"
        );
        let back = unmask_values(&shown, &live).unwrap();
        assert_eq!(serde_yaml::from_str::<Value>(&back).unwrap(), live);
        // quoted by hand, moved to another key, and one new value
        let m = value_mark(&json!(80));
        let back = unmask_values(&format!("a: \"{m}\"\nb: '{m}'\nc: new\n"), &live).unwrap();
        assert_eq!(back, "a: 80\nb: 80\nc: new\n");
    }

    #[test]
    fn values_sent_back_as_shown_change_nothing_for_a_yaml_1_1_reader() {
        // the keys a YAML 1.1 reader renames
        let live =
            json!({"no": 1, "on": 2, "y": "yes", "0777": {"off": "012"}, "1_0": [null, true]});
        let shown = to_yaml(&mask_values(&live));
        assert!(
            shown.contains("\"no\": <masked") && shown.contains("\"on\": <masked"),
            "{shown}"
        );
        let back = unmask_values(&shown, &live).unwrap();
        for special in [
            "\"no\": 1\n",
            "\"on\": 2\n",
            "\"y\": \"yes\"\n",
            "\"off\": \"012\"\n",
            "\"0777\":\n",
            "\"1_0\":\n",
        ] {
            assert!(back.contains(special), "{special}: {back}");
        }
        // what the user writes is left to helm, as written
        assert_eq!(
            unmask_values("a: yes\nb: 0777\n", &live).unwrap(),
            "a: yes\nb: 0777\n"
        );
    }

    #[test]
    fn a_mark_that_is_not_the_whole_value_is_refused() {
        let live = json!({"pw": "s3cret", "n": 5});
        let m = value_mark(&json!("s3cret"));
        for bad in [
            format!("url: pg://u:{m}@h"),
            format!("url: \"pg://u:{m}@h\""),
            format!("a: |\n  {m}\n  x\n"),
            format!("a: |-\n  {m}\n"),
            format!("{m}: 1"),
            format!("a: [x, 'y {m}']"),
        ] {
            let e = unmask_values(&bad, &live).unwrap_err();
            assert!(!e.contains("s3cret"), "{e}");
        }
        assert_eq!(
            unmask_values(&format!("a: [{m}] # {m}\n"), &live).unwrap(),
            "a: [\"s3cret\"] # \"s3cret\"\n"
        );
    }

    #[test]
    fn hooks_are_in_the_diff_and_those_an_upgrade_runs_are_named() {
        let hook = |image: &str| {
            format!("apiVersion: batch/v1\nkind: Job\nmetadata: {{name: j}}\nspec: {{image: {image}}}\n")
        };
        let rel = json!({"manifest": "apiVersion: batch/v1\nkind: Job\nmetadata: {name: j}\n",
            "chart": {"metadata": {"version": "1.0.0"}, "files": [{"name": "crds/x.yaml"}, {"name": "README.md"}]},
            "hooks": [{"manifest": hook("b"), "events": ["pre-upgrade", "pre-install"]},
                {"manifest": "kind: Pod\nmetadata: {name: t}\n", "events": ["test"]}]});
        let r = rendered(&rel).unwrap();
        assert_eq!(r.runs, ["Hook Job j (pre-upgrade)"]);
        assert_eq!(r.crds, ["crds/x.yaml"]);
        let mut before = parse_manifest(rel["manifest"].as_str().unwrap());
        before.extend(parse_hooks(&hook("a")));
        let d = manifest_diff(&before, &r.docs);
        assert!(
            d.contains("=== Hook Job j\n") && d.contains("-  image: a\n+  image: b"),
            "{d}"
        );
        assert!(
            !d.contains("=== Job j"),
            "the object of the same name did not change: {d}"
        );
        assert!(d.contains("=== Hook Pod t (created)"), "{d}");
    }

    #[test]
    fn another_render_is_told_by_its_objects_even_in_a_secret() {
        let a = prints(&parse_manifest(REV1));
        assert!(moved(&a, &prints(&parse_manifest(REV1))).is_empty());
        let b = prints(&parse_manifest(
            &REV1
                .replace("url: hunter22", "url: other-value")
                .replace("name: gone", "name: new"),
        ));
        assert_eq!(
            moved(&a, &b),
            ["ConfigMap gone", "ConfigMap new", "Secret db"]
        );
        assert!(!format!("{a:?}").contains("hunter22"));
    }

    #[test]
    fn an_uninstall_says_what_stays_and_what_goes_with_it() {
        let keep = "{name: k, annotations: {helm.sh/resource-policy: keep}}";
        let m = format!("kind: ConfigMap\nmetadata: {keep}\n---\nkind: Secret\napiVersion: v1\nmetadata: {keep}\n---\nkind: CustomResourceDefinition\nmetadata: {{name: x.io}}\n---\nkind: CustomResourceDefinition\nmetadata: {keep}\n---\nkind: StatefulSet\nmetadata: {{name: db}}\nspec: {{volumeClaimTemplates: [{{metadata: {{name: data}}}}]}}\n---\nkind: StatefulSet\nmetadata: {{name: tmp}}\nspec: {{persistentVolumeClaimRetentionPolicy: {{whenDeleted: Delete}}, volumeClaimTemplates: [{{metadata: {{name: data}}}}]}}\n");
        let mut docs = parse_manifest(&m);
        docs.extend(parse_hooks("kind: Job\nmetadata: {name: left}\n---\nkind: Job\nmetadata: {name: gone, annotations: {helm.sh/hook-delete-policy: hook-succeeded}}\n"));
        let (stays, takes) = leftovers(&docs, &HashMap::new());
        assert_eq!(
            stays
                .iter()
                .map(|s| s.split(" (").next().unwrap())
                .collect::<Vec<_>>(),
            [
                "ConfigMap k",
                "Secret k",
                "CustomResourceDefinition k",
                "PVC data-db-*, with their data",
                "Hook Job left"
            ]
        );
        assert!(
            takes.len() == 2 && takes[0].contains("x.io") && takes[0].contains("ALL"),
            "{takes:?}"
        );
        assert!(takes[1].starts_with("PVC data-tmp-*"), "{takes:?}");
    }

    #[test]
    fn an_uninstall_says_which_data_and_which_namespace_it_deletes() {
        let one = |kind: &str, name: &str, more: &str| {
            format!("---\napiVersion: v1\nkind: {kind}\nmetadata: {{name: {name}{more}}}\n")
        };
        let keep = ", annotations: {helm.sh/resource-policy: keep}";
        let docs = parse_manifest(
            &[
                one("PersistentVolumeClaim", "a", ""),
                one("PersistentVolumeClaim", "b", ", namespace: x"),
                one("PersistentVolumeClaim", "c", ""),
                one("PersistentVolumeClaim", "kept", keep),
                one("Namespace", "n", ""),
                one("Namespace", "n2", keep),
            ]
            .concat(),
        );
        let known = [
            ("PersistentVolumeClaim a", "Delete"),
            ("PersistentVolumeClaim x/b", "Retain"),
        ];
        let known = known.map(|(k, v)| (k.to_string(), v.to_string())).into();
        let (stays, takes) = leftovers(&docs, &known);
        assert_eq!((stays.len(), takes.len()), (2, 4), "{stays:?} {takes:?}");
        assert!(
            takes[0].contains("Claim a: its data is destroyed"),
            "{takes:?}"
        );
        assert!(
            takes[1].contains("Retain") && takes[2].contains("unknown"),
            "{takes:?}"
        );
        assert!(
            takes[3].contains("Namespace n:") && takes[3].contains("EVERYTHING"),
            "{takes:?}"
        );
    }

    #[test]
    fn a_change_is_compared_to_what_was_last_in_service() {
        let r = |n: u32, status: &str, d: &str| json!({"revision": n, "status": status, "chart": format!("c-{n}"), "description": d});
        let at = |l: Vec<Value>| base(&json!(l));
        let ok = at(vec![
            r(1, "superseded", "Install complete"),
            r(2, "deployed", "Upgrade complete"),
        ]);
        assert_eq!((ok.revision, ok.note), (Some(2), None));
        for state in ["failed", "pending-upgrade"] {
            let b = at(vec![
                r(2, "deployed", ""),
                r(3, "failed", "x"),
                r(4, state, "x"),
            ]);
            assert_eq!((b.revision, b.chart), (Some(2), json!("c-2")));
            let n = b.note.unwrap();
            assert!(
                n.contains("Revision 4") && n.contains("partly") && n.contains("revision 2"),
                "{n}"
            );
        }
        // a failed rollback leaves none in service; a failed upgrade it started from was never either
        let b = at(vec![
            r(1, "superseded", "Install complete"),
            r(2, "superseded", "Upgrade \"web\" failed: x"),
            r(3, "failed", "Rollback \"web\" failed: x"),
        ]);
        assert_eq!(b.revision, Some(1));
        assert!(b.note.unwrap().contains("none is any more"));
        let b = at(vec![r(1, "failed", "Release \"web\" failed: x")]);
        assert_eq!(b.revision, None);
        assert!(b.note.unwrap().contains("ever live"));
        let h = json!([
            r(1, "superseded", ""),
            r(2, "deployed", ""),
            r(3, "failed", "")
        ]);
        assert!(doubts(&h, [1, 2]).is_empty());
        assert!(doubts(&h, [2, 3])[0].contains("Revision 3"));
    }

    #[test]
    fn a_release_is_changed_once_at_a_time() {
        let r = |name: &str| Release {
            ctx: "hold".into(),
            ns: "n".into(),
            name: name.into(),
            confirm: Default::default(),
        };
        let one = Hold::take(&r("a")).unwrap();
        assert_eq!(
            Hold::take(&r("a")).unwrap_err().status(),
            StatusCode::CONFLICT
        );
        let _other = Hold::take(&r("b")).unwrap();
        drop(one);
        assert!(Hold::take(&r("a")).is_ok(), "free again");
    }

    #[tokio::test]
    async fn helm_s_errors_come_back_from_the_file_and_it_leaves_no_name() {
        let a = ["-c", "echo one >&2; echo two >&2; exit 3"].map(String::from);
        let out = change("x", "sh", a.to_vec(), None).await.unwrap();
        assert_eq!(
            (out.status.code(), &out.stderr[..]),
            (Some(3), &b"one\ntwo\n"[..])
        );
        use std::os::unix::fs::MetadataExt;
        let m = unnamed_file().unwrap().metadata().unwrap();
        assert_eq!((m.nlink(), m.mode() & 0o777), (0, 0o600));
    }

    #[test]
    fn a_moved_revision_is_a_conflict() {
        let h = json!([{"revision": 3}, {"revision": 4}]);
        assert!(still_at(&h, 4).is_ok());
        assert_eq!(still_at(&h, 3).unwrap_err().status(), StatusCode::CONFLICT);
        assert_eq!(
            still_at(&json!([]), 1).unwrap_err().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(seen(0).unwrap_err().status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_reads_count_in_the_deadline_and_the_job_gives_the_end() {
        let work = async {
            tokio::time::sleep(Duration::from_secs(40)).await;
            Err::<Value, _>(plain(StatusCode::CONFLICT, "too late", ""))
        };
        let t = tokio::time::Instant::now();
        let r = job(Instant::now(), "running".into(), work).await;
        assert_eq!(r.status(), StatusCode::ACCEPTED);
        assert!(
            t.elapsed() < Duration::from_secs(29),
            "before the client gives up"
        );
        let b = axum::body::to_bytes(r.into_body(), 9999).await.unwrap();
        let b: Value = serde_json::from_slice(&b).unwrap();
        let id = b["job"].as_str().unwrap().to_string();
        assert_eq!(
            job_of(Path(id.clone())).await.status(),
            StatusCode::CONFLICT,
            "the real end"
        );
        assert_eq!(
            job_of(Path(id)).await.status(),
            StatusCode::CONFLICT,
            "asked again"
        );
        assert_eq!(
            job_of(Path("x".into())).await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn a_change_outlives_kommandd() {
        let f = std::env::temp_dir().join(format!("kommand-outlives-{}", std::process::id()));
        let script = "echo $$ $(ps -o pgid= -p $$) > \"$0\"; sleep 1; echo Warning: PodSecurity >&2; echo done >> \"$0\"";
        let rt = tokio::runtime::Runtime::new().unwrap();
        let a = ["-c", script, f.to_str().unwrap()]
            .map(String::from)
            .to_vec();
        rt.spawn(change("x", "sh", a, None));
        std::thread::sleep(Duration::from_millis(500));
        drop(rt); // kommandd stops
        std::thread::sleep(Duration::from_millis(1200));
        let t = std::fs::read_to_string(&f).unwrap();
        let _ = std::fs::remove_file(&f);
        let mut ids = t.split_whitespace();
        assert_eq!(
            ids.next(),
            ids.next(),
            "its own group: launchd kills kommandd's"
        );
        assert!(t.ends_with("done\n"), "{t}");
    }

    #[test]
    fn a_damaged_mark_or_a_bad_yaml_is_refused_without_quoting_it() {
        let live = json!({"pw": "s3cret"});
        assert!(unmask_values("pw: <masked 00>", &live).is_err());
        let e = unmask_values("pw: [s3cret", &live).unwrap_err();
        assert!(!e.contains("s3cret") && e.contains("line"), "{e}");
        assert!(unmask_values("- a", &live).is_err());
        assert_eq!(unmask_values("", &live).unwrap(), "");
    }

    #[test]
    fn charts_and_versions_never_pass_for_a_flag() {
        for ok in [
            "bitnami/nginx",
            "oci://ghcr.io/x/y",
            "https://x.io/a-1.tgz",
            "/tmp/chart",
        ] {
            assert!(valid_chart(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "--post-renderer=x",
            "nginx",
            "./x",
            "../x/y",
            "a/b/c",
            "http://x/y",
            "a/",
        ] {
            assert!(valid_chart(bad).is_err(), "{bad}");
        }
        assert!(valid_chart("oci://ghcr.io/x/y@sha256:00").is_ok());
        for secret in [
            "https://u:s3cret@x.io/a.tgz",
            "oci://s3cret@x.io/a",
            "http://u:s3cret@x.io/a",
        ] {
            let e = valid_chart(secret).unwrap_err();
            assert!(e.contains("credential") && !e.contains("s3cret"), "{e}");
        }
        for signed in [
            "https://x.io/c.tgz?X-Amz-Signature=s3cret",
            "https://x.io/c.tgz?private_token=s3cret",
            "oci://x.io/c#s3cret",
        ] {
            assert!(!valid_chart(signed).unwrap_err().contains("s3cret"));
        }
        assert!(valid_version("1.2.3-rc.1+b").is_ok() && valid_version("").is_ok());
        assert!(valid_version("--x").is_err() && valid_version("1 2").is_err());
    }

    #[test]
    fn a_repository_url_loses_its_login() {
        assert_eq!(without_login("https://u:p@h.io/c@1"), "https://h.io/c@1");
        assert_eq!(without_login("https://h.io/c@1"), "https://h.io/c@1");
    }
}
