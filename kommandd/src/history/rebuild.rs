//! What the cluster and git still remember, for the hours nobody recorded: Argo CD's syncs with
//! their commits, Helm's revisions (labels only, never the payload), the ReplicaSets and
//! ControllerRevisions that rollouts leave behind. Kept in memory, made again at most every
//! `FRESH`; any part that fails leaves a note and the rest shows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use k8s_openapi::api::apps::v1::{ControllerRevision, ReplicaSet};
use k8s_openapi::api::core::v1::Secret;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, ListParams};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};

use super::clean::{self, Change, Masker};
use crate::kube::classify;
use crate::triage::rules::{builtin_res, crd_res, str_at};

pub const FRESH: Duration = Duration::from_secs(300);
const API_TIMEOUT: Duration = Duration::from_secs(20);
const GIT_TIMEOUT: Duration = Duration::from_secs(25);
/// Commits read of a branch.
const DEPTH: usize = 300;
/// Entries kept, the newest ones.
const MAX: usize = 5000;
/// Commits listed for one sync.
const COMMITS: usize = 20;

/// One thing that happened, as the cluster or git tells it.
#[derive(Debug, Clone)]
pub struct Past {
    pub id: String,
    pub at: i64,
    /// "sync", "helm" or "rollout".
    pub what: &'static str,
    pub kind: String,
    pub res: Option<String>,
    pub ns: String,
    pub name: String,
    pub app: String,
    pub actor: Option<String>,
    pub summary: String,
    pub diff: Vec<Change>,
    pub commits: Vec<Commit>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Commit {
    pub sha: String,
    pub at: i64,
    pub author: String,
    pub subject: String,
    /// Not known when read through GitHub's API.
    #[serde(skip)]
    pub files: Option<Vec<String>>,
}

pub struct Gathered {
    pub past: Vec<Past>,
    /// What could not be read, in plain words.
    pub notes: Vec<String>,
}

pub async fn gather(
    client: kube::Client,
    masker: &Masker,
    ctx: &str,
    argo: &[Value],
    git: Option<&Git>,
    cutoff: i64,
) -> Gathered {
    let (rs, cr, helm, (syncs, mut notes)) = tokio::join!(
        replica_sets(client.clone(), masker, ctx, cutoff),
        controller_revisions(client.clone(), masker, ctx, cutoff),
        helm(client, cutoff),
        syncs(argo, git, masker, cutoff),
    );
    let mut past = syncs;
    for (what, r) in [
        ("ReplicaSet", rs),
        ("ControllerRevision", cr),
        ("Helm", helm),
    ] {
        match r {
            Ok(l) => past.extend(l),
            Err(e) => {
                tracing::warn!(what, "history rebuilt: {e:#}");
                notes.push(format!("{what}: {}", classify(e.as_ref()).message()));
            }
        }
    }
    past.sort_by(|a, b| (b.at, &b.id).cmp(&(a.at, &a.id)));
    past.truncate(MAX);
    Gathered { past, notes }
}

fn created(m: &ObjectMeta) -> i64 {
    m.creation_timestamp.as_ref().map_or(0, |t| t.0.as_second())
}

fn time(v: Option<&str>) -> Option<i64> {
    let t = v?.parse::<k8s_openapi::jiff::Timestamp>().ok()?;
    Some(t.as_second())
}

/// Every object of a kind, page by page, each turned into what is kept of it at once.
async fn pages<K, T>(
    api: Api<K>,
    labels: &str,
    mut keep: impl FnMut(K) -> Option<T>,
) -> anyhow::Result<Vec<T>>
where
    K: Clone + serde::de::DeserializeOwned + std::fmt::Debug,
{
    let mut out = Vec::new();
    let mut lp = ListParams::default().limit(250).labels(labels);
    loop {
        let page = tokio::time::timeout(API_TIMEOUT, api.list(&lp)).await??;
        let next = page.metadata.continue_.clone().filter(|c| !c.is_empty());
        out.extend(page.items.into_iter().filter_map(&mut keep));
        match next {
            Some(c) => lp = lp.continue_token(&c),
            None => return Ok(out),
        }
    }
}

// ---- rollouts ----------------------------------------------------------------------------------

/// A pod template the cluster kept, and the workload it belongs to.
struct Revision {
    kind: String,
    ns: String,
    name: String,
    at: i64,
    number: String,
    template: Value,
    app: String,
    uid: String,
}

fn owner(m: &ObjectMeta) -> Option<(String, String)> {
    let o = m
        .owner_references
        .as_ref()?
        .iter()
        .find(|o| o.controller == Some(true))?;
    Some((o.kind.clone(), o.name.clone()))
}

/// Each revision against the one made before it. A template used again (undo) keeps the date it
/// was first made: Kubernetes writes no other.
fn rollouts(mut all: Vec<Revision>, cutoff: i64) -> Vec<Past> {
    all.sort_by(|a, b| (&a.kind, &a.ns, &a.name, a.at).cmp(&(&b.kind, &b.ns, &b.name, b.at)));
    let mut out = Vec::new();
    for (i, r) in all.iter().enumerate() {
        let before = i
            .checked_sub(1)
            .map(|p| &all[p])
            .filter(|p| (&p.kind, &p.ns, &p.name) == (&r.kind, &r.ns, &r.name));
        if r.at < cutoff {
            continue;
        }
        let wrap = |t: &Value| json!({"spec": {"template": t}});
        let diff = before
            .map(|b| clean::diff(&wrap(&b.template), &wrap(&r.template)))
            .unwrap_or_default();
        let what = match before {
            None => "first known".into(),
            Some(_) => clean::tell(&r.kind, &diff).summary,
        };
        out.push(Past {
            id: format!("rollout:{}", r.uid),
            at: r.at,
            what: "rollout",
            res: builtin_res(&r.kind).map(Into::into),
            kind: r.kind.clone(),
            ns: r.ns.clone(),
            name: r.name.clone(),
            app: r.app.clone(),
            actor: None,
            summary: format!("Revision {}: {what}", r.number),
            diff,
            commits: Vec::new(),
        });
    }
    out
}

async fn replica_sets(
    client: kube::Client,
    masker: &Masker,
    ctx: &str,
    cutoff: i64,
) -> anyhow::Result<Vec<Past>> {
    let all = pages(Api::<ReplicaSet>::all(client), "", |rs| {
        let (kind, name) = owner(&rs.metadata)?;
        if kind != "Deployment" {
            return None;
        }
        let ns = rs.metadata.namespace.clone()?;
        let app = crate::apps::own_group(&json!({"metadata": {
            "namespace": ns, "labels": rs.metadata.labels, "annotations": rs.metadata.annotations}})).0;
        let mut t = serde_json::to_value(rs.spec.template?).ok()?;
        if let Some(l) = t.pointer_mut("/metadata/labels").and_then(Value::as_object_mut) {
            l.remove("pod-template-hash");
        }
        let ann = rs.metadata.annotations.as_ref();
        let get = |k: &str| ann.and_then(|a| a.get(k)).cloned();
        // the first number it had: that is the one its date goes with
        let number = get("deployment.kubernetes.io/revision-history")
            .and_then(|h| h.split(',').next().map(String::from))
            .or_else(|| get("deployment.kubernetes.io/revision"));
        Some(Revision {
            template: masker.template(&format!("{ctx}\0{kind}\0{ns}/{name}"), t),
            kind, ns, name, app,
            at: created(&rs.metadata),
            number: number.unwrap_or_else(|| "?".into()),
            uid: rs.metadata.uid?,
        })
    })
    .await?;
    Ok(rollouts(all, cutoff))
}

async fn controller_revisions(
    client: kube::Client,
    masker: &Masker,
    ctx: &str,
    cutoff: i64,
) -> anyhow::Result<Vec<Past>> {
    let all = pages(Api::<ControllerRevision>::all(client), "", |cr| {
        let (kind, name) = owner(&cr.metadata)?;
        if !["StatefulSet", "DaemonSet"].contains(&kind.as_str()) {
            return None;
        }
        let ns = cr.metadata.namespace.clone()?;
        let app = crate::apps::own_group(
            &json!({"metadata": {"namespace": ns, "labels": cr.metadata.labels}}),
        )
        .0;
        let data = serde_json::to_value(cr.data).ok()?;
        let mut t = data.pointer("/spec/template")?.clone();
        t.as_object_mut()?.remove("$patch");
        Some(Revision {
            template: masker.template(&format!("{ctx}\0{kind}\0{ns}/{name}"), t),
            kind,
            ns,
            name,
            app,
            at: created(&cr.metadata),
            number: cr.revision?.to_string(),
            uid: cr.metadata.uid?,
        })
    })
    .await?;
    Ok(rollouts(all, cutoff))
}

// ---- Helm --------------------------------------------------------------------------------------

/// The labels of Helm's release Secrets. Their payload has the chart's values: never asked for.
async fn helm(client: kube::Client, cutoff: i64) -> anyhow::Result<Vec<Past>> {
    let api = Api::<Secret>::all(client);
    let mut lp = ListParams::default().limit(500).labels("owner=helm");
    let mut out = Vec::new();
    loop {
        let page = tokio::time::timeout(API_TIMEOUT, api.list_metadata(&lp)).await??;
        out.extend(page.items.iter().filter_map(|s| {
            let l = s.metadata.labels.as_ref()?;
            let (name, version) = (l.get("name")?, l.get("version")?);
            let ns = s.metadata.namespace.clone()?;
            let status = l.get("status").map(String::as_str).unwrap_or("?");
            let said = match status {
                "deployed" => "installed, live".into(),
                "superseded" => "installed, replaced since".into(),
                "failed" => "failed".into(),
                s => format!("state {s}"),
            };
            Some(Past {
                id: format!("helm:{ns}/{name}:{version}"),
                at: created(&s.metadata),
                what: "helm",
                kind: "Release".into(),
                res: None,
                app: format!("helm:{ns}/{name}"),
                ns,
                name: name.clone(),
                actor: Some("helm".into()),
                summary: format!("Revision {version} {said}"),
                diff: Vec::new(),
                commits: Vec::new(),
            })
        }));
        match page.metadata.continue_.filter(|c| !c.is_empty()) {
            Some(c) => lp = lp.continue_token(&c),
            None => break,
        }
    }
    out.retain(|p| p.at >= cutoff);
    Ok(out)
}

// ---- Argo CD and git ---------------------------------------------------------------------------

/// One source of an app that is a git folder (a chart repository has no commits to read).
fn git_source(holder: &Value) -> Option<(usize, &Value)> {
    let is_git = |s: &&Value| str_at(s, "/chart").is_none() && str_at(s, "/repoURL").is_some();
    match holder
        .get("sources")
        .and_then(Value::as_array)
        .filter(|l| !l.is_empty())
    {
        Some(l) => l
            .iter()
            .enumerate()
            .find(|(_, s)| is_git(s) && str_at(s, "/path").is_some()),
        None => holder.get("source").filter(is_git).map(|s| (0, s)),
    }
}

async fn syncs(
    argo: &[Value],
    git: Option<&Git>,
    masker: &Masker,
    cutoff: i64,
) -> (Vec<Past>, Vec<String>) {
    let mut notes = Vec::new();
    // one read per repository and branch, whatever the number of apps
    let mut logs: HashMap<(String, String), Vec<Commit>> = HashMap::new();
    if let Some(git) = git {
        let wanted: std::collections::BTreeSet<(String, String)> = argo
            .iter()
            .filter_map(|a| {
                let (_, s) = git_source(&a["spec"])?;
                let branch = str_at(s, "/targetRevision").unwrap_or("HEAD");
                Some((str_at(s, "/repoURL")?.to_string(), branch.to_string()))
            })
            .collect();
        let reads = wanted.into_iter().map(|k| async move {
            let r = git.log(&k.0, &k.1, masker).await;
            (k, r)
        });
        for (k, r) in futures::future::join_all(reads).await {
            match r {
                Ok(l) => {
                    logs.insert(k, l);
                }
                Err(e) => notes.push(format!(
                    "Repository {}: {e}, the commits are missing",
                    shown_url(&k.0)
                )),
            }
        }
    }
    let mut out = Vec::new();
    for app in argo {
        let (Some(name), Some(ns)) = (
            str_at(app, "/metadata/name"),
            str_at(app, "/metadata/namespace"),
        ) else {
            continue;
        };
        let mut previous: Option<String> = None;
        for h in app
            .pointer("/status/history")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let source = git_source(h).or_else(|| git_source(&app["spec"]));
            let i = source.map_or(0, |s| s.0);
            let rev = h["revisions"][i]
                .as_str()
                .or(h["revision"].as_str())
                .unwrap_or("")
                .to_string();
            let before = previous.replace(rev.clone());
            let Some(at) = time(str_at(h, "/deployedAt")).filter(|t| *t >= cutoff) else {
                continue;
            };
            let commits = source
                .and_then(|(_, s)| {
                    let branch = str_at(s, "/targetRevision").unwrap_or("HEAD");
                    let log =
                        logs.get(&(str_at(s, "/repoURL")?.to_string(), branch.to_string()))?;
                    Some(brought(
                        log,
                        &rev,
                        before.as_deref(),
                        str_at(s, "/path").unwrap_or(""),
                    ))
                })
                .unwrap_or_default();
            let short: String = if source.is_some() {
                rev.chars().take(7).collect()
            } else {
                rev.clone()
            };
            let mut summary = format!("Synced to {short}");
            match commits.as_slice() {
                [] => {}
                [c] => summary.push_str(&format!(": {}", c.subject)),
                [c, rest @ ..] => summary.push_str(&format!(
                    ": {} (and {} more commits)",
                    c.subject,
                    rest.len()
                )),
            }
            if before.as_deref() == Some(rev.as_str()) {
                summary = format!("Synced again to {short}");
            }
            let by = &h["initiatedBy"];
            out.push(Past {
                id: format!("sync:{ns}/{name}:{}", h["id"]),
                at,
                what: "sync",
                kind: "Application".into(),
                res: crd_res(app, "applications"),
                ns: ns.into(),
                name: name.into(),
                app: format!("argo:{ns}/{name}"),
                actor: match by["username"].as_str().filter(|u| !u.is_empty()) {
                    Some(u) if by["automated"] != true => Some(format!("{u} (Argo CD)")),
                    _ => Some("argocd".into()),
                },
                summary,
                diff: Vec::new(),
                commits,
            });
        }
    }
    (out, notes)
}

/// The commits a sync brought: from the revision synced before (excluded) to this one, those that
/// touch the app's folder; none does (a shared base): the revision itself.
fn brought(log: &[Commit], rev: &str, before: Option<&str>, path: &str) -> Vec<Commit> {
    let Some(start) = log.iter().position(|c| c.sha == rev) else {
        return Vec::new();
    };
    let own = || vec![log[start].clone()];
    let Some(end) = before.and_then(|b| log.iter().position(|c| c.sha == b)) else {
        return own();
    };
    let dir = format!("{}/", path.trim_matches(['/', '.']));
    let touches = |c: &&Commit| {
        c.files
            .as_ref()
            .is_some_and(|f| dir == "/" || f.iter().any(|f| f.starts_with(&dir)))
    };
    let mine: Vec<Commit> = log[start..end.max(start)]
        .iter()
        .filter(touches)
        .take(COMMITS)
        .cloned()
        .collect();
    if mine.is_empty() {
        own()
    } else {
        mine
    }
}

/// A repository's address without the login it may carry.
pub fn shown_url(url: &str) -> String {
    static LOGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://)[^/@]*@").unwrap());
    LOGIN.replace(url, "$1").into_owned()
}

type Log = Result<Vec<Commit>, String>;

/// Read-only access to the repositories Argo CD deploys from, with the user's own git (keys,
/// credential helper), then `gh` for GitHub. Only commits and folder listings are fetched, never
/// a file's content: a manifest may hold a Secret.
pub struct Git {
    pub dir: PathBuf,
    cache: Mutex<HashMap<String, (Instant, Log)>>,
    /// One reader at a time per folder: two clusters are often deployed from one repository.
    busy: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// A repository not read for this long is deleted.
const UNUSED: Duration = Duration::from_secs(7 * 86400);
/// The server sent, or would send, more than commits and folder listings.
pub const SENDS_FILES: &str =
    "this server also sends the content of the files: repository not read, a manifest may contain a Secret";

impl Git {
    pub fn new(dir: PathBuf) -> Git {
        Git {
            dir,
            cache: Mutex::default(),
            busy: Mutex::default(),
        }
    }

    /// Deletes the copies of repositories no app has been read from lately.
    pub fn sweep(&self) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let lock = self.busy.lock().unwrap().get(&name).cloned();
            let free = lock.as_ref().map(|l| l.try_lock());
            if matches!(free, Some(Err(_))) {
                continue; // being read
            }
            let used = [e.path().join("FETCH_HEAD"), e.path()]
                .iter()
                .find_map(|p| p.metadata().ok()?.modified().ok());
            if used.is_none_or(|t| t.elapsed().is_ok_and(|d| d > UNUSED)) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    async fn log(&self, url: &str, branch: &str, masker: &Masker) -> Result<Vec<Commit>, String> {
        let url = shown_url(url);
        // the folder's name tells nothing about the repository
        let name = masker.digest(&format!("git\0{url}\0{branch}"));
        let known = || {
            let cache = self.cache.lock().unwrap();
            let (at, r) = cache.get(&name)?;
            (at.elapsed() < FRESH).then(|| r.clone())
        };
        if let Some(r) = known() {
            return r;
        }
        let lock = self
            .busy
            .lock()
            .unwrap()
            .entry(name.clone())
            .or_default()
            .clone();
        let _alone = lock.lock().await;
        if let Some(r) = known() {
            return r; // read while we waited
        }
        let r = self.read(&url, branch, &self.dir.join(&name)).await;
        // a failure is not an answer: the next one asks again
        if r.as_ref().err().is_none_or(|e| e == SENDS_FILES) {
            let mut cache = self.cache.lock().unwrap();
            cache.insert(name, (Instant::now(), r.clone()));
        }
        r
    }

    async fn read(&self, url: &str, branch: &str, dir: &Path) -> Result<Vec<Commit>, String> {
        let on_disk = cfg!(test) && url.starts_with("file:///"); // see PROTOCOLS
        if !on_disk && !safe(url, branch) {
            return Err("address or branch refused".into());
        }
        let why = match clone_within(GIT_TIMEOUT, dir, url, branch).await {
            Ok(l) => return Ok(l),
            Err(e) => e,
        };
        tracing::info!("git: {why}");
        match github(url) {
            Some(repo) => github_log(&repo, branch).await,
            None if why == SENDS_FILES => Err(why),
            None => Err("not readable with your git".into()),
        }
    }
}

/// The address and branch come from the cluster: no option, no other transport, no odd character.
fn safe(url: &str, branch: &str) -> bool {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(https://[\w.-]+(:\d+)?/|ssh://([\w.-]+@)?\w[\w.-]*(:\d+)?/|[\w.-]+@\w[\w.-]*:)[\w./~+%-]+$").unwrap()
    });
    static BRANCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\w[\w./+-]*$").unwrap());
    URL.is_match(url) && !url.starts_with('-') && BRANCH.is_match(branch) && !branch.contains("..")
}

/// `owner/repo` of a GitHub address.
fn github(url: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:https://github\.com/|(?:ssh://)?git@github\.com[:/])([\w.-]+/[\w.-]+?)(?:\.git)?/?$").unwrap()
    });
    Some(RE.captures(url)?[1].to_string())
}

/// Tests read a repository of this disk.
const PROTOCOLS: &str = if cfg!(test) { "file" } else { "https:ssh" };

async fn run(program: &str, args: &[&str], dir: Option<&Path>) -> Result<Vec<u8>, String> {
    output(program, args, dir, &[]).await.map(|o| o.stdout)
}

async fn output(
    program: &str,
    args: &[&str],
    dir: Option<&Path>,
    env: &[(&str, &str)],
) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new(program);
    if let Some(d) = dir {
        cmd.arg("-C").arg(d);
    }
    let out = cmd
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GIT_ALLOW_PROTOCOL", PROTOCOLS)
        .envs(env.iter().copied())
        .env("GIT_NO_LAZY_FETCH", "1")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=5",
        )
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        return Ok(out);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(format!(
        "{program}: {}",
        err.lines().last().unwrap_or("failure")
    ))
}

/// `clone_log`, with nothing left behind that must not be: a killed git leaves its locks, which
/// would refuse every later read.
async fn clone_within(
    limit: Duration,
    dir: &Path,
    url: &str,
    branch: &str,
) -> Result<Vec<Commit>, String> {
    if dir.join("shallow.lock").exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
    let r = tokio::time::timeout(limit, clone_log(dir, url, branch))
        .await
        .unwrap_or_else(|_| Err("timed out".into()));
    if r.is_err() {
        let _ = std::fs::remove_dir_all(dir);
    }
    r
}

/// Whether the server knows how to leave file contents out. Asked before anything is fetched:
/// one that doesn't ignores the request and sends them all.
async fn can_filter(dir: &Path) -> Result<bool, String> {
    let args = [
        "-c",
        "protocol.version=2",
        "ls-remote",
        "-q",
        "origin",
        "HEAD",
    ];
    let out = output("git", &args, Some(dir), &[("GIT_TRACE_PACKET", "1")]).await?;
    Ok(String::from_utf8_lossy(&out.stderr)
        .lines()
        .filter_map(|l| l.split_once("< fetch="))
        .any(|(_, can)| can.split_whitespace().any(|c| c == "filter")))
}

/// Whether a file's content is there after all.
async fn has_files(dir: &Path) -> Result<bool, String> {
    let args = [
        "cat-file",
        "--batch-all-objects",
        "--unordered",
        "--batch-check=%(objecttype)",
    ];
    let out = run("git", &args, Some(dir)).await?;
    Ok(out.split(|b| *b == b'\n').any(|l| l == b"blob"))
}

async fn clone_log(dir: &Path, url: &str, branch: &str) -> Result<Vec<Commit>, String> {
    use std::os::unix::fs::DirBuilderExt;
    if !dir.join("HEAD").exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| e.to_string())?;
        run("git", &["init", "-q", "--bare", "."], Some(dir)).await?;
        run("git", &["remote", "add", "origin", url], Some(dir)).await?;
    }
    if !can_filter(dir).await? {
        return Err(SENDS_FILES.into());
    }
    let depth = format!("--depth={DEPTH}");
    let spec = format!("+{branch}:refs/kommand/head");
    run(
        "git",
        &[
            "-c",
            "gc.auto=0",
            "-c",
            "core.hooksPath=/dev/null",
            "fetch",
            "-q",
            "--no-tags",
            "--filter=blob:none",
            &depth,
            "origin",
            &spec,
        ],
        Some(dir),
    )
    .await?;
    if has_files(dir).await? {
        return Err(SENDS_FILES.into());
    }
    let out = run(
        "git",
        &[
            "log",
            "--no-renames",
            "--no-show-signature",
            "--name-only",
            "--format=%x1e%H%x1f%ct%x1f%an%x1f%s",
            "refs/kommand/head",
        ],
        Some(dir),
    )
    .await?;
    // where the history is cut, a commit looks like it adds every file
    let cut = std::fs::read_to_string(dir.join("shallow")).unwrap_or_default();
    let mut log = parse_log(&String::from_utf8_lossy(&out));
    for c in log.iter_mut().filter(|c| cut.contains(&c.sha)) {
        c.files = None;
    }
    Ok(log)
}

fn parse_log(text: &str) -> Vec<Commit> {
    text.split('\x1e')
        .filter_map(|e| {
            let (head, files) = e.split_once('\n').unwrap_or((e, ""));
            let mut f = head.split('\x1f');
            Some(Commit {
                sha: f.next().filter(|s| !s.is_empty())?.into(),
                at: f.next()?.parse().ok()?,
                author: f.next()?.into(),
                subject: f.next()?.chars().take(200).collect(),
                files: Some(
                    files
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(Into::into)
                        .collect(),
                ),
            })
        })
        .collect()
}

async fn github_log(repo: &str, branch: &str) -> Result<Vec<Commit>, String> {
    let path = format!("repos/{repo}/commits?per_page=100&sha={branch}");
    let out = tokio::time::timeout(GIT_TIMEOUT, run("gh", &["api", &path], None))
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| {
            tracing::info!("{e}");
            "not readable with your git nor gh".to_string()
        })?;
    let list: Vec<Value> = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
    Ok(list
        .iter()
        .filter_map(|c| {
            Some(Commit {
                sha: str_at(c, "/sha")?.into(),
                at: time(str_at(c, "/commit/committer/date"))?,
                author: str_at(c, "/commit/author/name").unwrap_or("?").into(),
                subject: str_at(c, "/commit/message")?
                    .lines()
                    .next()?
                    .chars()
                    .take(200)
                    .collect(),
                files: None,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(sha: &str, files: &[&str]) -> Commit {
        Commit {
            sha: sha.into(),
            at: 1,
            author: "a".into(),
            subject: format!("s{sha}"),
            files: Some(files.iter().map(|f| f.to_string()).collect()),
        }
    }

    #[test]
    fn only_plain_https_and_ssh_addresses_reach_git() {
        for u in [
            "git@github.com:o/r.git",
            "https://git.example.com:8443/o/r",
            "ssh://git@h.la:22/o/r.git",
        ] {
            assert!(safe(u, "production"), "{u}");
        }
        for u in [
            "ext::sh -c id",
            "--upload-pack=x",
            "file:///etc",
            "http://h/o",
            "git@-oProxyCommand=x:r",
            "ssh://-oProxyCommand=x/r",
            "https://h/o r",
        ] {
            assert!(!safe(u, "main"), "{u}");
        }
        for b in ["--help", "a b", "a:b", "a..b", "+x"] {
            assert!(!safe("git@github.com:o/r.git", b), "{b}");
        }
        assert_eq!(github("git@github.com:o/r.x.git").as_deref(), Some("o/r.x"));
        assert_eq!(github("https://github.com.evil.la/o/r"), None);
        assert_eq!(shown_url("https://me:tok@h/o"), "https://h/o");
    }

    /// A repository on this disk, one commit with a Secret in it; `filter`: its server knows how
    /// to leave contents out.
    async fn served(name: &str, filter: bool) -> (PathBuf, String) {
        let root = std::env::temp_dir().join(format!("kommand-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("s.yaml"), "password: hunter2").unwrap();
        for args in [
            &["init", "-q", "-b", "main", "."][..],
            &[
                "config",
                "uploadpack.allowFilter",
                if filter { "true" } else { "false" },
            ],
            &["add", "."],
            &[
                "-c",
                "user.name=a",
                "-c",
                "user.email=a@b",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "one",
            ],
        ] {
            run("git", args, Some(&src)).await.unwrap();
        }
        let url = format!("file://{}", src.display());
        (root, url)
    }

    #[tokio::test]
    async fn a_server_that_sends_file_contents_is_not_read() {
        let limit = Duration::from_secs(20);
        let (root, url) = served("plain", false).await;
        let dir = root.join("copy");
        let r = clone_within(limit, &dir, &url, "main").await;
        assert_eq!(r.unwrap_err(), SENDS_FILES);
        assert!(!dir.exists(), "nothing of it stays");
        // known before anything is fetched
        let src = root.join("src");
        run("git", &["remote", "add", "origin", &url], Some(&src))
            .await
            .unwrap();
        assert!(!can_filter(&src).await.unwrap());
        // should one lie about it, its files are seen in what came
        assert!(has_files(&root.join("src")).await.unwrap());
        let _ = std::fs::remove_dir_all(root);

        let (root, url) = served("filter", true).await;
        let dir = root.join("copy");
        let l = clone_within(limit, &dir, &url, "main").await.unwrap();
        assert_eq!(l[0].subject, "one");
        assert!(!has_files(&dir).await.unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_clusters_of_one_repository_read_it_in_turn() {
        let (root, url) = served("two", true).await;
        let read = |dir: PathBuf, url: String| async move {
            let git = Arc::new(Git::new(dir));
            let m = Arc::new(Masker::new(b"k"));
            let one = || {
                let (git, m, url) = (git.clone(), m.clone(), url.clone());
                tokio::spawn(async move { git.log(&url, "main", &m).await })
            };
            let (a, b) = tokio::join!(one(), one());
            (git, a.unwrap(), b.unwrap())
        };
        for i in 0..5 {
            let (_, a, b) = read(root.join(format!("repos{i}")), url.clone()).await;
            assert_eq!(a.unwrap()[0].subject, "one");
            assert_eq!(b.unwrap()[0].subject, "one");
        }
        // a failure is asked again at once, not kept as an answer
        let src = root.join("src");
        let away = root.join("away");
        std::fs::rename(&src, &away).unwrap();
        let (git, a, _) = read(root.join("later"), url.clone()).await;
        assert!(a.is_err());
        std::fs::rename(&away, &src).unwrap();
        assert!(git.log(&url, "main", &Masker::new(b"k")).await.is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_read_cut_short_leaves_nothing_that_blocks_the_next() {
        let (root, url) = served("cut", true).await;
        let dir = root.join("copy");
        let limit = Duration::from_secs(20);
        clone_within(limit, &dir, &url, "main").await.unwrap();
        // as a killed git leaves it
        std::fs::write(dir.join("shallow.lock"), "").unwrap();
        assert!(clone_within(limit, &dir, &url, "main").await.is_ok());
        let cut = clone_within(Duration::from_millis(1), &dir, &url, "main").await;
        assert_eq!(cut.unwrap_err(), "timed out");
        assert!(!dir.exists());
        // the sweep: only what was not read lately
        let g = Git::new(root.join("repos"));
        let old = root.join("repos/old");
        let new = root.join("repos/new");
        for d in [&old, &new] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("FETCH_HEAD"), "").unwrap();
        }
        let f = std::fs::File::options()
            .write(true)
            .open(old.join("FETCH_HEAD"))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() - UNUSED * 2)
            .unwrap();
        g.sweep();
        assert!(!old.exists() && new.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_sync_names_the_commits_of_its_folder_since_the_one_before() {
        let log = [
            commit("4", &["apps/blog/x.yaml"]),
            commit("3", &["apps/shop/a.yaml", "x"]),
            commit("2", &["apps/shop2/a.yaml"]),
            commit("1", &["apps/shop/b.yaml"]),
        ];
        let shas = |rev, before| {
            brought(&log, rev, before, "apps/shop")
                .iter()
                .map(|c| c.sha.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(shas("4", Some("1")), ["3"]);
        assert_eq!(
            shas("2", Some("1")),
            ["2"],
            "none in the folder: the revision itself"
        );
        assert_eq!(shas("3", None), ["3"]);
        assert!(shas("zz", Some("1")).is_empty());
        let l =
            parse_log("\x1eabc\x1f12\x1fJo\x1ffix: a\n\na/b\nc\n\x1edef\x1f11\x1fJo\x1fmerge\n");
        assert_eq!(
            (
                l.len(),
                l[0].files.as_ref().unwrap().len(),
                l[1].subject.as_str()
            ),
            (2, 2, "merge")
        );
    }

    #[tokio::test]
    async fn argo_syncs_become_entries_with_who_and_which_revision() {
        let app: Value = serde_yaml::from_str(r#"
apiVersion: argoproj.io/v1alpha1
metadata: {name: shop, namespace: argocd}
spec: {source: {repoURL: "git@github.com:o/r.git", path: apps/shop, targetRevision: main}}
status:
  history:
  - {id: 1, revision: aaaaaaaaaa, deployedAt: "2026-12-01T10:00:00Z", initiatedBy: {automated: true}}
  - {id: 2, revision: bbbbbbbbbb, deployedAt: "2026-12-02T10:00:00Z", initiatedBy: {username: admin}}
"#).unwrap();
        let (l, notes) = syncs(&[app], None, &Masker::new(b"k"), 0).await;
        assert!(notes.is_empty());
        assert_eq!(l[0].actor.as_deref(), Some("argocd"));
        assert_eq!(
            (
                l[1].id.as_str(),
                l[1].summary.as_str(),
                l[1].actor.as_deref()
            ),
            (
                "sync:argocd/shop:2",
                "Synced to bbbbbbb",
                Some("admin (Argo CD)")
            )
        );
        assert_eq!(l[1].app, "argo:argocd/shop");
    }

    #[test]
    fn a_revision_is_told_against_the_one_before_it() {
        let rev = |at, img: &str, name: &str| Revision {
            kind: "Deployment".into(),
            ns: "s".into(),
            name: name.into(),
            at,
            number: at.to_string(),
            template: json!({"spec": {"containers": [{"image": img}]}}),
            app: "ns:s".into(),
            uid: format!("{name}{at}"),
        };
        let l = rollouts(
            vec![
                rev(2, "a:2", "web"),
                rev(1, "a:1", "web"),
                rev(3, "b:1", "zed"),
            ],
            2,
        );
        let s: Vec<_> = l.iter().map(|p| p.summary.as_str()).collect();
        assert_eq!(
            s,
            ["Revision 2: image a:1 → a:2", "Revision 3: first known"]
        );
    }
}
