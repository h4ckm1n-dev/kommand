//! Shells for the terminal window: one on this Mac, kubectl set on the cluster shown, and one in a pod, with a
//! prompt that says where one types. The prompt goes with the command: nothing is written in the container.
#![allow(clippy::result_large_err)]

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
    Json, Router,
};
use k8s_openapi::api::{apps::v1::ReplicaSet, core::v1::Pod};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::OwnerReference;
use kube::api::{Api, ListParams};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    actions::selector_of,
    admin::{client, enter, failed, random_key, refuse, timed, Entered, InPod},
    nodes::{info, main_container},
    objects::{api_for, label, not_found, valid_input, valid_target},
    ops::visible,
    policy::resolve,
    server::{failure, find_resource, known_ctx, AppState},
};

const HELD: &str = include_str!("shell_held.sh");
const IN_POD: &str = include_str!("shell_pod.sh");
const RC: &str = include_str!("shell_rc.bash");
/// $1 the kubeconfig of this terminal, gone with it; then the shell.
const LOCAL: &str =
    r#"f=$1; shift; trap 'rm -f "$f"' EXIT; trap 'exit 129' HUP TERM; trap : INT; "$@""#;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/shell/local", post(local))
        .route("/v1/shell/pod", post(pod))
        .route("/v1/shell/target", get(target))
}

fn argv(head: &[&str], rest: impl IntoIterator<Item = String>) -> Vec<String> {
    head.iter().map(|s| s.to_string()).chain(rest).collect()
}

/// Files whose shell was killed, or never started: no command running names them. A young one may be about to be named.
fn sweep(dir: &Path, running: &str, young: Duration) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let age = f.metadata().and_then(|m| m.modified()).ok();
        let old = age
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a >= young);
        if old && !running.contains(&*f.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

#[derive(Deserialize)]
struct Place {
    /// Empty: kubectl stays on the kubeconfig's own context.
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    ns: String,
}

/// A kubeconfig of names only, put before the user's own: kubectl's default namespace is then `ns`, which
/// `-n` would impose on objects that name another. Its file, and the value of KUBECONFIG.
pub(crate) fn overlaid(
    state: &AppState,
    ctx: &str,
    ns: &str,
) -> Result<(std::path::PathBuf, String), Response> {
    let bad = |e: std::io::Error| failure(StatusCode::INTERNAL_SERVER_ERROR, &e.into());
    let dir = state.config().home.join("kommandd").join("shells");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(bad)?;
    let file = dir.join(format!("{}.yaml", random_key()?));
    let text = serde_yaml::to_string(&state.kube.overlay(ctx, ns))
        .map_err(|e| failure(StatusCode::INTERNAL_SERVER_ERROR, &e.into()))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut out = options.open(&file).map_err(bad)?;
    out.write_all(text.as_bytes()).map_err(bad)?;
    let own = std::env::var("KUBECONFIG").ok().filter(|k| !k.is_empty());
    let own = own.unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/.kube/config")
    });
    let paths = format!("{}:{own}", file.display());
    Ok((file, paths))
}

/// The user's own login shell, with their prompt and their rights: no policy of Kommand applies there.
async fn local(
    State(state): State<AppState>,
    Json(b): Json<Place>,
) -> Result<Json<Value>, Response> {
    let shell = std::env::var("SHELL").ok();
    let shell = shell.filter(|s| Path::new(s).is_absolute() && Path::new(s).is_file());
    let shell = shell.unwrap_or_else(|| "/bin/zsh".into());
    if b.ctx.is_empty() {
        return Ok(Json(json!({"argv": [shell, "-l"]})));
    }
    known_ctx(&state, &b.ctx)?;
    valid_input(&b.ns, "x")?;
    let dir = state.config().home.join("kommandd").join("shells");
    let mut ps = tokio::process::Command::new("/bin/ps");
    if let Ok(o) = ps.args(["-axww", "-o", "command="]).output().await {
        if o.status.success() {
            let running = String::from_utf8_lossy(&o.stdout);
            sweep(&dir, &running, Duration::from_secs(60));
        }
    }
    let (file, paths) = overlaid(&state, &b.ctx, &b.ns)?;
    let env = format!("KUBECONFIG={paths}");
    let file = file.to_string_lossy().into_owned();
    let argv = argv(
        &["sh", "-c", LOCAL, "sh", &file, "env", &env, &shell, "-l"],
        [],
    );
    Ok(Json(json!({"argv": argv, "kubeconfig": file})))
}

#[derive(Deserialize)]
struct PodBody {
    #[serde(flatten)]
    t: InPod,
    /// `#rrggbb`: production's colour in the theme shown.
    #[serde(default)]
    ink: Option<String>,
    /// The container's own main process, instead of a shell beside it.
    #[serde(default)]
    attach: bool,
}

fn rgb(ink: &str) -> Option<String> {
    let h = ink
        .strip_prefix('#')
        .filter(|h| h.len() == 6 && h.is_ascii())?;
    let n = u32::from_str_radix(h, 16).ok()?;
    Some(format!("38;2;{};{};{}", n >> 16, n >> 8 & 255, n & 255))
}

/// The start of the prompt: where one types. `ink`: on production.
fn head(ctx: &str, ns: &str, pod: &str, container: Option<&str>, prod: Option<&str>) -> String {
    let (colour, word) = match prod {
        Some(ink) => (rgb(ink).unwrap_or_else(|| "33".into()), " · prod"),
        None => ("36".into(), ""),
    };
    let ctx = visible(ctx, false);
    let container = container.map(|c| format!("/{c}")).unwrap_or_default();
    format!(
        "\x1b[1;{colour}m\u{f10fe} {ctx}{word}\x1b[0m ({ns}) on \x1b[1;34m{pod}{container}\x1b[0m"
    )
}

async fn pod(
    State(state): State<AppState>,
    Json(b): Json<PodBody>,
) -> Result<Json<Value>, Response> {
    let Entered {
        container,
        alone,
        stdin,
        tty,
    } = enter(&state, &b.t).await?;
    let t = &b.t;
    let prod = resolve(&t.ctx, state.config().clusters.get(&t.ctx)).prod;
    let ink = prod.then(|| b.ink.as_deref().unwrap_or(""));
    let head = head(&t.ctx, &t.ns, &t.name, (!alone).then_some(&*container), ink);
    let key = random_key()?;
    if b.attach {
        if !stdin {
            return Err(refuse(format!(
                "The main process of {container} reads nothing (stdin is off in its spec): its logs show all it says, s opens a shell beside it"
            )));
        }
        let how = if tty { "-it" } else { "-i" };
        #[rustfmt::skip]
        let argv = argv(&[
            "sh", "-c", HELD, "sh", &key,
            "kubectl", "--context", &t.ctx, "-n", &t.ns, "attach", how, &t.name, "-c", &container,
        ], []);
        return Ok(Json(
            json!({"argv": argv, "key": key, "container": container}),
        ));
    }
    #[rustfmt::skip]
    let argv = argv(&[
        "sh", "-c", HELD, "sh", &key,
        "kubectl", "--context", &t.ctx, "-n", &t.ns, "exec", "-it", &t.name, "-c", &container, "--",
        "sh", "-c", IN_POD, "sh", &key, &head, RC,
    ], []);
    Ok(Json(
        json!({"argv": argv, "key": key, "container": container}),
    ))
}

#[derive(Deserialize)]
struct TargetQuery {
    ctx: String,
    res: String,
    ns: String,
    name: String,
}

fn running(p: &Pod) -> Vec<(String, bool)> {
    let status = p.status.as_ref();
    let up = |name: &str| {
        let all = status.and_then(|s| s.container_statuses.as_ref());
        all.into_iter()
            .flatten()
            .any(|c| c.name == name && c.state.as_ref().is_some_and(|s| s.running.is_some()))
    };
    let all = p.spec.iter().flat_map(|s| s.containers.iter());
    all.map(|c| (c.name.clone(), up(&c.name))).collect()
}

fn ready(p: &Pod) -> bool {
    let all = p.status.as_ref().and_then(|s| s.conditions.as_ref());
    all.into_iter()
        .flatten()
        .any(|c| c.type_ == "Ready" && c.status == "True")
}

/// The pod of a workload to enter: ready first, then the newest; never one that is ending.
fn best(pods: Vec<Pod>) -> Option<Pod> {
    let open = |p: &Pod| p.metadata.deletion_timestamp.is_none() && running(p).iter().any(|c| c.1);
    let age = |p: &Pod| p.metadata.creation_timestamp.as_ref().map(|t| t.0);
    pods.into_iter()
        .filter(open)
        .max_by_key(|p| (ready(p), age(p)))
}

fn controller(all: Option<&Vec<OwnerReference>>) -> Option<&OwnerReference> {
    all?.iter().find(|o| o.controller == Some(true))
}

/// What makes this pod again: its Deployment rather than a ReplicaSet, which a rollout leaves empty.
async fn maker(client: &kube::Client, p: &Pod, ns: &str) -> Option<Value> {
    let o = controller(p.metadata.owner_references.as_ref())?;
    let apps = |kind: &str, name: &str| {
        let res = format!("apps/v1/{}s", kind.to_lowercase());
        Some(json!({"res": res, "kind": kind, "name": name}))
    };
    match o.kind.as_str() {
        "ReplicaSet" => {
            let api = Api::<ReplicaSet>::namespaced(client.clone(), ns);
            let rs = timed(api.get(&o.name)).await.ok().and_then(Result::ok);
            let up = rs.as_ref().and_then(|r| {
                controller(r.metadata.owner_references.as_ref()).filter(|o| o.kind == "Deployment")
            });
            match up {
                Some(d) => apps("Deployment", &d.name),
                None => apps("ReplicaSet", &o.name),
            }
        }
        "StatefulSet" | "DaemonSet" => apps(&o.kind, &o.name),
        _ => None,
    }
}

/// The pod and the container a shell would open in, for a pod or a workload, and what would replace it.
async fn target(
    State(state): State<AppState>,
    Query(q): Query<TargetQuery>,
) -> Result<Json<Value>, Response> {
    valid_input(&q.ns, &q.name)?;
    let res = find_resource(&state, &q.ctx, &q.res).await?;
    valid_target(&res, &q.ns, &q.name)?;
    let client = client(&state, &q.ctx).await?;
    let pods = Api::<Pod>::namespaced(client.clone(), &q.ns);
    let of_pods = info("Pod", "pods", true);
    let pod = if res.kind == "Pod" && res.group.is_empty() {
        timed(pods.get(&q.name))
            .await?
            .map_err(|e| failed(e, "read", &of_pods, &q.ns, &q.name))?
    } else {
        let what = label(&res, &q.ns, &q.name);
        let live = timed(api_for(client.clone(), &res, &q.ns)?.get(&q.name))
            .await?
            .map_err(|e| failed(e, "read", &res, &q.ns, &q.name))?;
        let sel = selector_of(&live.data)
            .ok_or_else(|| refuse(format!("{what}: no simple pod selector (matchLabels)")))?;
        let list = timed(pods.list(&ListParams::default().labels(&sel)))
            .await?
            .map_err(|e| failed(e, "list", &of_pods, &q.ns, ""))?;
        best(list.items).ok_or_else(|| not_found(format!("No running pod for {what}")))?
    };
    let name = pod.metadata.name.clone().unwrap_or_default();
    let all = running(&pod);
    let main = main_container(&pod);
    let up = |c: &&(String, bool)| c.1;
    let ending = pod.metadata.deletion_timestamp.is_some();
    let chosen = all
        .iter()
        .find(|c| c.1 && Some(&c.0) == main.as_ref())
        .or_else(|| all.iter().find(up))
        .map(|c| c.0.clone())
        .or_else(|| ending.then(String::new)) // its end is what the window must know
        .ok_or_else(|| {
            refuse(format!(
                "No container of {name} is running: its logs say more"
            ))
        })?;
    let policy = resolve(&q.ctx, state.config().clusters.get(&q.ctx));
    Ok(Json(json!({
        "pod": name, "uid": pod.metadata.uid, "container": chosen,
        "containers": all.iter().filter(up).map(|c| &c.0).collect::<Vec<_>>(),
        "ending": ending,
        "owner": maker(&client, &pod, &q.ns).await, "prod": policy.prod,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_left_by_a_killed_shell_goes_and_one_in_use_stays() {
        let dir = std::env::temp_dir().join(format!("kommand-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["used.yaml", "left.yaml"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let running = format!("sh -c … {}/used.yaml env", dir.display());
        sweep(&dir, &running, Duration::from_secs(60));
        assert!(dir.join("left.yaml").exists(), "too young to tell");
        sweep(&dir, &running, Duration::ZERO);
        assert!(dir.join("used.yaml").exists() && !dir.join("left.yaml").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_prompt_says_production_and_keeps_only_a_real_colour() {
        let h = head("live", "shop", "web-1", Some("api"), Some("#fab387"));
        assert!(h.contains("38;2;250;179;135m") && h.contains("live · prod"));
        assert!(h.contains("(shop) on") && h.contains("web-1/api"));
        let bad = head("a\x1b]0;x\x07", "s", "p", None, Some("#1234567;5m"));
        assert!(
            bad.starts_with("\x1b[1;33m") && !bad.contains("\x1b]"),
            "{bad:?}"
        );
        assert!(!head("dev", "s", "p", None, None).contains("prod"));
    }
}
