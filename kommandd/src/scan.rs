//! Image scans with the user's `trivy`, else `grype`: only when asked, one at a time, in the
//! background; the UI polls. It runs on the Mac and asks the cluster nothing (the image comes from its
//! registry, with the user's own docker login). Results stay in memory.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::task::AbortHandle;

use crate::{
    objects::{api_failure, api_for, not_found, plain, valid_target, API_TIMEOUT},
    ops::timeout_failure,
    server::{bad_request, failure, find_resource, AppState},
};

const SCAN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Scans remembered.
const KEEP: usize = 20;
/// Vulnerabilities given per scan, the worst first.
const MAX_LISTED: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Vuln {
    pub id: String,
    pub package: String,
    pub installed: String,
    /// The version that repairs it, when there is one.
    pub fixed: Option<String>,
    /// `critical` | `high` | `medium` | `low` | `unknown`
    pub severity: String,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Report {
    /// The tool found packages it knows how to check. Otherwise no vulnerability means nothing.
    pub analysed: bool,
    /// The image's system was recognised: its packages were checked, not only the languages'.
    pub system: bool,
    /// critical, high, medium, low, unknown
    pub counts: [usize; 5],
    pub fixable: usize,
    /// The image's system no longer gets security notices: finding nothing proves nothing.
    pub end_of_life: bool,
    pub vulns: Vec<Vuln>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Scan {
    pub id: u64,
    pub image: String,
    pub tool: &'static str,
    pub state: ScanState,
    pub started: u64,
    pub ended: Option<u64>,
    /// The tool's last line.
    pub progress: String,
    pub error: Option<String>,
    pub report: Option<Report>,
}

struct Slot {
    scan: Scan,
    task: Option<AbortHandle>,
}

/// One list for the whole process: one scan at a time is about this Mac, not about a cluster.
static SCANS: Mutex<Vec<Slot>> = Mutex::new(Vec::new());

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn update(id: u64, f: impl FnOnce(&mut Scan)) {
    let mut l = SCANS.lock().unwrap();
    // a cancelled scan stays so
    if let Some(s) = l
        .iter_mut()
        .find(|s| s.scan.id == id && s.scan.state == ScanState::Running)
    {
        f(&mut s.scan);
        if s.scan.state != ScanState::Running {
            s.scan.ended = Some(now());
            s.scan.progress.clear();
        }
    }
}

fn in_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

fn installed() -> Option<&'static str> {
    ["trivy", "grype"].into_iter().find(|t| in_path(t))
}

fn scan_args(tool: &str, image: &str) -> Vec<String> {
    let from_registry = format!("registry:{image}");
    match tool {
        "trivy" => vec![
            "image",
            "--format",
            "json",
            "--scanners",
            "vuln",
            "--timeout",
            "15m",
            // the registry's, as the cluster pulls it: not a local build of the same name
            "--image-src",
            "remote",
            image,
        ],
        _ => vec![&from_registry, "-o", "json"],
    }
    .into_iter()
    .map(String::from)
    .collect()
}

/// Where syft and grype look for an image when it starts with one of these: `dir:/etc` is a folder.
const SCHEMES: [&str; 17] = [
    "dir",
    "file",
    "docker",
    "podman",
    "containerd",
    "registry",
    "docker-archive",
    "oci-archive",
    "oci-dir",
    "oci-model",
    "singularity",
    "sbom",
    "pkg",
    "purl",
    "cpe",
    "snap",
    "local-directory",
];

/// The image to give the tool, or `None` when it isn't one: `[host[:port]/]path[:tag][@digest]`.
pub fn reference(i: &str) -> Option<String> {
    static IMAGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([A-Za-z0-9][A-Za-z0-9.-]*(:[0-9]+)?/)?[a-z0-9][a-z0-9._-]*(/[a-z0-9][a-z0-9._-]*)*(:[A-Za-z0-9_][A-Za-z0-9_.-]*)?(@[a-z0-9]+:[a-f0-9]+)?$").expect("valid regex")
    });
    if i.len() > 500 || !IMAGE.is_match(i) {
        return None;
    }
    match i.split_once(':') {
        Some((s, _)) if SCHEMES.contains(&s) => {
            // `registry:2` is also an image of Docker Hub: its full name can't be misread
            (!i.contains('/')).then(|| format!("docker.io/library/{i}"))
        }
        _ => Some(i.into()),
    }
}

const SEVERITIES: [&str; 5] = ["critical", "high", "medium", "low", "unknown"];

/// Either tool's JSON as one report; `None` when it is not theirs.
pub fn parse(tool: &str, out: &Value) -> Option<Report> {
    let s = |v: &Value, p: &str| {
        v.pointer(p)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let some = |v: String| (!v.is_empty()).then_some(v);
    let (analysed, system);
    let mut vulns: Vec<Vuln> = if tool == "trivy" {
        out.get("SchemaVersion")?;
        // an image it can't read gives no `Results`; one without a flaw still names what it looked at
        let results = out.get("Results").and_then(Value::as_array);
        let class = |c: &str| results.is_some_and(|l| l.iter().any(|r| r["Class"] == c));
        system = class("os-pkgs");
        analysed = system || class("lang-pkgs");
        results
            .into_iter()
            .flatten()
            .filter_map(|r| r.get("Vulnerabilities")?.as_array())
            .flatten()
            .map(|v| Vuln {
                id: s(v, "/VulnerabilityID"),
                package: s(v, "/PkgName"),
                installed: s(v, "/InstalledVersion"),
                fixed: some(s(v, "/FixedVersion")),
                severity: s(v, "/Severity").to_lowercase(),
                title: s(v, "/Title"),
            })
            .collect()
    } else {
        let matches = out.get("matches")?.as_array()?;
        // it doesn't say how many packages it saw: without a system nor a match, nothing proves it saw any
        system = out
            .pointer("/distro/name")
            .and_then(Value::as_str)
            .is_some_and(|n| !n.is_empty());
        analysed = system || !matches.is_empty();
        matches
            .iter()
            .map(|m| Vuln {
                id: s(m, "/vulnerability/id"),
                package: s(m, "/artifact/name"),
                installed: s(m, "/artifact/version"),
                fixed: some(s(m, "/vulnerability/fix/versions/0")),
                severity: match s(m, "/vulnerability/severity").to_lowercase().as_str() {
                    "negligible" => "low".into(),
                    x => x.into(),
                },
                title: s(m, "/vulnerability/description")
                    .chars()
                    .take(200)
                    .collect(),
            })
            .collect()
    };
    let rank = |v: &Vuln| {
        SEVERITIES
            .iter()
            .position(|x| *x == v.severity)
            .unwrap_or(4)
    };
    let mut rep = Report {
        analysed,
        system,
        end_of_life: out.pointer("/Metadata/OS/EOSL") == Some(&Value::Bool(true)),
        ..Default::default()
    };
    for v in &mut vulns {
        let r = rank(v);
        v.severity = SEVERITIES[r].into();
        rep.counts[r] += 1;
        rep.fixable += usize::from(v.fixed.is_some());
    }
    // those one can repair first
    vulns.sort_by(|a, b| {
        (rank(a), a.fixed.is_none(), &a.package, &a.id).cmp(&(
            rank(b),
            b.fixed.is_none(),
            &b.package,
            &b.id,
        ))
    });
    vulns.truncate(MAX_LISTED);
    rep.vulns = vulns;
    Some(rep)
}

/// What the tool is doing, from the end of its stderr: how far a download is (a progress bar redraws
/// itself without ending its line), else its last log line without date and level.
fn progress_of(tail: &str) -> String {
    static BAR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([\d.]+ \w+) / ([\d.]+ \w+)[^%/]*?(\d+)[\d.]*%").expect("valid regex")
    });
    let last = |l: &&str| !l.trim().is_empty();
    let line = tail.split(['\n', '\r']).rfind(last).unwrap_or("");
    if let Some(c) = BAR.captures_iter(line).last() {
        return format!("downloading: {} of {} ({}%)", &c[1], &c[2], &c[3]);
    }
    let text = line.rsplit('\t').next().unwrap_or("").trim();
    text.chars().filter(|c| !c.is_control()).take(160).collect()
}

async fn run(id: u64, tool: &'static str, image: &str) -> Result<Report, String> {
    let mut child = Command::new(tool)
        .args(scan_args(tool, image))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not start {tool}: {e}"))?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("{tool} gives no output"));
    };
    let read = async {
        let mut b = Vec::new();
        stdout.read_to_end(&mut b).await.map(|_| b)
    };
    let watch = async {
        // by chunks: a progress bar never ends its line
        let (mut last, mut buf, mut tail) = (String::new(), [0u8; 4096], String::new());
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            tail.push_str(&String::from_utf8_lossy(&buf[..n]));
            last = progress_of(&tail);
            update(id, |s| s.progress = last.clone());
            // the end is enough, and a bar never ends its line
            if let Some((at, _)) = tail.char_indices().rev().nth(4096) {
                tail.drain(..at);
            }
        }
        last
    };
    let work = async { tokio::join!(read, watch, child.wait()) };
    let (out, last, status) = tokio::time::timeout(SCAN_TIMEOUT, work)
        .await
        .map_err(|_| "The scan took more than 15 minutes".to_string())?;
    let ok = status.is_ok_and(|s| s.success());
    if !ok {
        return Err(if last.is_empty() {
            format!("{tool} failed")
        } else {
            last
        });
    }
    out.ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| parse(tool, &v))
        .ok_or_else(|| format!("Unreadable answer from {tool}"))
}

#[derive(Deserialize)]
pub struct StartBody {
    image: String,
}

pub async fn start(Json(b): Json<StartBody>) -> Result<Json<Scan>, Response> {
    let Some(image) = reference(&b.image) else {
        return Err(bad_request(format!("Invalid image: {:?}", b.image)).into_response());
    };
    let Some(tool) = installed() else {
        return Err(not_found(
            "Neither trivy nor grype in the PATH: install one of them (brew install trivy)".into(),
        ));
    };
    let mut l = SCANS.lock().unwrap();
    if let Some(s) = l.iter().find(|s| s.scan.state == ScanState::Running) {
        let m = format!("A scan is already running: {}", s.scan.image);
        return Err(plain(StatusCode::CONFLICT, &m, ""));
    }
    let id = l.last().map_or(1, |s| s.scan.id + 1);
    let scan = Scan {
        id,
        image: b.image.clone(),
        tool,
        state: ScanState::Running,
        started: now(),
        ended: None,
        progress: String::new(),
        error: None,
        report: None,
    };
    if l.len() >= KEEP {
        l.remove(0);
    }
    // listed before it runs: its first update finds it
    l.push(Slot {
        scan: scan.clone(),
        task: None,
    });
    let task = tokio::spawn(async move {
        let r = run(id, tool, &image).await;
        tracing::info!(tool, ok = r.is_ok(), "scan finished");
        update(id, |s| match r {
            Ok(rep) => {
                s.state = ScanState::Done;
                s.report = Some(rep);
            }
            Err(e) => {
                s.state = ScanState::Failed;
                s.error = Some(e);
            }
        });
    });
    l.last_mut().unwrap().task = Some(task.abort_handle());
    Ok(Json(scan))
}

/// Every scan remembered, the last first, and the tool there is to make one.
pub async fn list() -> Json<Value> {
    let l = SCANS.lock().unwrap();
    let scans: Vec<&Scan> = l.iter().rev().map(|s| &s.scan).collect();
    Json(json!({"tool": installed(), "scans": scans}))
}

/// Stops a scan in progress: aborting its task kills the tool.
pub async fn cancel(Path(id): Path<u64>) -> Result<Json<Value>, Response> {
    let task = {
        let mut l = SCANS.lock().unwrap();
        l.iter_mut()
            .find(|s| s.scan.id == id && s.scan.state == ScanState::Running)
            .map(|s| s.task.take())
    };
    let Some(task) = task else {
        return Err(not_found("No scan running".into()));
    };
    update(id, |s| s.state = ScanState::Cancelled);
    if let Some(t) = task {
        t.abort();
    }
    Ok(Json(json!({"message": "Scan stopped"})))
}

#[derive(Deserialize)]
pub struct ImagesQuery {
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
}

/// The images of a pod or of what makes pods, main containers first.
pub fn images(o: &Value) -> Vec<String> {
    let specs = [
        "/spec/jobTemplate/spec/template/spec",
        "/spec/template/spec",
        "/spec",
    ];
    let mut out: Vec<String> = Vec::new();
    let spec = specs
        .iter()
        .filter_map(|p| o.pointer(p))
        .find(|s| s.get("containers").is_some());
    for k in ["containers", "initContainers"] {
        let list = spec.and_then(|s| s.get(k)).and_then(Value::as_array);
        for i in list
            .into_iter()
            .flatten()
            .filter_map(|c| c["image"].as_str())
        {
            if !out.iter().any(|x| x == i) {
                out.push(i.into());
            }
        }
    }
    out
}

pub async fn images_of(
    State(state): State<AppState>,
    Query(q): Query<ImagesQuery>,
) -> Result<Json<Value>, Response> {
    let res = find_resource(&state, &q.ctx, &q.res).await?;
    valid_target(&res, &q.ns, &q.name)?;
    let client = state
        .kube
        .client(&q.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let api = api_for(client, &res, &q.ns)?;
    let o = tokio::time::timeout(API_TIMEOUT, api.get(&q.name))
        .await
        .map_err(|_| timeout_failure())?
        .map_err(|e| api_failure(e, "read", &res, &q.ns))?;
    let v = serde_json::to_value(o).unwrap_or_default();
    Ok(Json(json!({"images": images(&v), "tool": installed()})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_image_of_the_same_name_is_not_scanned_instead() {
        assert_eq!(scan_args("grype", "a:1")[0], "registry:a:1");
        let t = scan_args("trivy", "a:1").join(" ");
        assert!(
            t.contains("--image-src remote") && t.ends_with(" a:1"),
            "{t}"
        );
    }

    #[test]
    fn both_tools_give_the_same_report() {
        let trivy = json!({"SchemaVersion": 2, "Results": [{"Target": "os", "Class": "os-pkgs"}, {"Vulnerabilities": [
            {"VulnerabilityID": "CVE-1", "PkgName": "a", "InstalledVersion": "1", "Severity": "LOW", "Title": "t"},
            {"VulnerabilityID": "CVE-2", "PkgName": "b", "InstalledVersion": "1", "FixedVersion": "2", "Severity": "CRITICAL"},
            {"VulnerabilityID": "CVE-3", "PkgName": "a", "InstalledVersion": "1", "Severity": "CRITICAL"}]}]});
        let r = parse("trivy", &trivy).unwrap();
        assert_eq!((r.counts, r.fixable), ([2, 0, 0, 1, 0], 1));
        assert_eq!(
            r.vulns.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            ["CVE-2", "CVE-3", "CVE-1"]
        );
        let grype = json!({"distro": {"name": "alpine"}, "matches": [
            {"vulnerability": {"id": "CVE-2", "severity": "High", "fix": {"versions": ["2"]}}, "artifact": {"name": "b", "version": "1"}},
            {"vulnerability": {"id": "CVE-4", "severity": "Negligible", "fix": {"versions": []}}, "artifact": {"name": "c", "version": "1"}}]});
        let r = parse("grype", &grype).unwrap();
        assert_eq!((r.counts, r.fixable), ([0, 1, 0, 1, 0], 1));
        assert_eq!(r.vulns[0].fixed.as_deref(), Some("2"));
        assert_eq!(
            parse("trivy", &json!({"SchemaVersion": 2})),
            Some(Report::default())
        );
        assert_eq!(parse("grype", &json!({})), None);
        let old = json!({"SchemaVersion": 2, "Metadata": {"OS": {"EOSL": true}}});
        assert!(parse("trivy", &old).unwrap().end_of_life);
    }

    #[test]
    fn an_image_the_tool_cannot_read_is_not_a_clean_one() {
        // trivy's answers for hello-world, alpine without a flaw, and a Go binary alone
        let r = |v: Value| parse("trivy", &v).map(|r| (r.analysed, r.system)).unwrap();
        assert_eq!(
            r(json!({"SchemaVersion": 2, "Metadata": {}})),
            (false, false)
        );
        assert_eq!(
            r(json!({"SchemaVersion": 2, "Results": [{"Class": "os-pkgs", "Packages": []}]})),
            (true, true)
        );
        assert_eq!(
            r(json!({"SchemaVersion": 2, "Results": [{"Class": "lang-pkgs"}]})),
            (true, false)
        );
        assert_eq!(
            r(json!({"SchemaVersion": 2, "Results": [{"Class": "secret"}]})),
            (false, false)
        );
        let g = |v: Value| parse("grype", &v).unwrap().analysed;
        assert!(
            !g(json!({"matches": [], "distro": {"name": ""}}))
                && g(json!({"matches": [], "distro": {"name": "alpine"}}))
        );
    }

    #[test]
    fn an_image_is_never_a_flag_nor_a_place_on_this_mac() {
        for ok in [
            "alpine:3.20",
            "ghcr.io/a/b@sha256:00",
            "localhost:5000/x",
            "a/b_c/d:V1.0",
            "nginx",
        ] {
            assert_eq!(reference(ok).as_deref(), Some(ok));
        }
        for bad in [
            "",
            "--config=x",
            "a b",
            "a;b",
            "/etc/passwd",
            "$(x)",
            "dir:/etc",
            "dir:a/b",
            "file:8080/x",
            "docker-archive:x/y",
            "sbom:./x",
            "a:b:c",
            "../x",
        ] {
            assert_eq!(reference(bad), None, "{bad}");
        }
        for (i, full) in [
            ("registry:2", "docker.io/library/registry:2"),
            ("dir:x", "docker.io/library/dir:x"),
        ] {
            assert_eq!(
                reference(i).as_deref(),
                Some(full),
                "never read as a scheme"
            );
        }
    }

    #[test]
    fn images_of_a_pod_a_workload_and_a_cronjob() {
        let c = json!({"initContainers": [{"image": "i"}], "containers": [{"image": "a"}, {"image": "a"}]});
        assert_eq!(images(&json!({"spec": c})), ["a", "i"]);
        assert_eq!(
            images(&json!({"spec": {"template": {"spec": c}}})),
            ["a", "i"]
        );
        assert_eq!(
            images(&json!({"spec": {"jobTemplate": {"spec": {"template": {"spec": c}}}}})),
            ["a", "i"]
        );
        assert!(images(&json!({"spec": {}})).is_empty());
    }

    #[test]
    fn progress_keeps_the_message_only() {
        assert_eq!(
            progress_of("2026-12-22T10:00:00Z\tINFO\t[vulndb] Downloading"),
            "[vulndb] Downloading"
        );
        assert_eq!(progress_of(""), "");
        let bar = "1.2 KiB / 146.81 MiB [>____] 0.11% ? p/s ?59.25 MiB / 146.81 MiB [->___] 40.36% ? p/s ?";
        assert_eq!(
            progress_of(&format!("x\n{bar}")),
            "downloading: 59.25 MiB of 146.81 MiB (40%)"
        );
    }
}
