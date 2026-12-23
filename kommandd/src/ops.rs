//! Day-to-day changes under the safety policy: scale, restart, rollout history
//! and undo, and edit (a server-side dry-run diff first, then the replace).
//! A change Argo CD would see answers a `warning` when it manages the object.
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::sync::LazyLock;
use std::time::Duration;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use kube::api::{Api, DynamicObject, Patch, PatchParams, PostParams};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::secrets;
use crate::{
    discovery::ResourceInfo,
    objects::{
        api_failure, api_for, kubectl, label, not_found, plain, valid_input, valid_target,
        API_TIMEOUT,
    },
    policy::{check, resolve, ActionKind, ConfirmGiven},
    server::{bad_request, failure, find_resource, AppState},
};

pub const ROLLOUT_TIMEOUT: Duration = Duration::from_secs(20);
/// Kinds `kubectl rollout` and the restart annotation work on.
pub(crate) const ROLLABLE: [&str; 3] = ["Deployment", "StatefulSet", "DaemonSet"];
pub const MAX_REPLICAS: i32 = 1000;

#[derive(Deserialize)]
pub struct Target {
    pub(crate) ctx: String,
    res: String,
    #[serde(default)]
    pub(crate) ns: String,
    pub(crate) name: String,
    #[serde(default)]
    confirm: ConfirmGiven,
}

/// The plain warning for an object Argo CD manages.
pub fn argo_warning(app: Option<(String, bool)>) -> Option<String> {
    let (app, heal) = app?;
    Some(if heal {
        format!("Managed by the Argo CD application {app} with self-heal: Argo will undo this change. Prefer a PR in the repository.")
    } else {
        format!("Managed by the Argo CD application {app}: this change will put it out of sync. Prefer a PR in the repository.")
    })
}

fn warning(
    state: &AppState,
    ctx: &str,
    res: &ResourceInfo,
    ns: &str,
    name: &str,
) -> Option<String> {
    argo_warning(state.triage.argo_app(ctx, &res.kind, ns, name))
}

pub(crate) fn timeout_failure() -> Response {
    failure(
        StatusCode::GATEWAY_TIMEOUT,
        &anyhow::anyhow!("timed out after 15 s"),
    )
}

/// Policy first (before any cluster call), then the inputs, the kind and the API.
pub(crate) async fn prepare(
    state: &AppState,
    t: &Target,
    kind: ActionKind,
    allowed: &[&str],
    verb: &str,
) -> Result<(ResourceInfo, Api<DynamicObject>), Response> {
    let policy = resolve(&t.ctx, state.config().clusters.get(&t.ctx));
    check(&policy, kind, &t.name, &t.confirm).map_err(IntoResponse::into_response)?;
    valid_input(&t.ns, &t.name)?;
    let res = find_resource(state, &t.ctx, &t.res).await?;
    valid_target(&res, &t.ns, &t.name)?;
    let fits = res.group == "apps" && allowed.contains(&res.kind.as_str());
    if !allowed.is_empty() && !fits {
        return Err(
            bad_request(format!("{verb}: not possible on a {} object", res.kind)).into_response(),
        );
    }
    let client = state
        .kube
        .client(&t.ctx)
        .await
        .map_err(|e| failure(StatusCode::BAD_GATEWAY, &e))?;
    let api = api_for(client, &res, &t.ns)?;
    Ok((res, api))
}

/// Our name in managedFields: without it the cluster writes "unknown", and so would the history.
pub const MANAGER: &str = "kommandd";

pub(crate) fn by_kommand() -> PatchParams {
    PatchParams {
        field_manager: Some(MANAGER.into()),
        ..Default::default()
    }
}

pub(crate) async fn patch(
    api: &Api<DynamicObject>,
    res: &ResourceInfo,
    t: &Target,
    body: Value,
    verb: &str,
) -> Result<(), Response> {
    match tokio::time::timeout(
        API_TIMEOUT,
        api.patch(&t.name, &by_kommand(), &Patch::Merge(&body)),
    )
    .await
    .map_err(|_| timeout_failure())?
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(st)) if st.code == 404 => Err(not_found(format!(
            "Not found: {}",
            label(res, &t.ns, &t.name)
        ))),
        Err(e) => Err(api_failure(e, verb, res, &t.ns)),
    }
}

#[derive(Deserialize)]
pub struct ScaleBody {
    #[serde(flatten)]
    t: Target,
    replicas: i32,
}

pub async fn scale(
    State(state): State<AppState>,
    Json(b): Json<ScaleBody>,
) -> Result<Json<Value>, Response> {
    if !(0..=MAX_REPLICAS).contains(&b.replicas) {
        return Err(bad_request(format!(
            "Invalid number of replicas: {} (0 to {MAX_REPLICAS})",
            b.replicas
        ))
        .into_response());
    }
    let (res, api) = prepare(&state, &b.t, ActionKind::Write, &[], "Scaling").await?;
    let body = json!({"spec": {"replicas": b.replicas}});
    if res.group == "apps" && res.kind != "DaemonSet" {
        patch(&api, &res, &b.t, body, "change").await?;
    } else if res.scalable {
        let (by, body) = (by_kommand(), Patch::Merge(&body));
        let sent = api.patch_scale(&b.t.name, &by, &body);
        tokio::time::timeout(API_TIMEOUT, sent)
            .await
            .map_err(|_| timeout_failure())?
            .map_err(|e| api_failure(e, "change", &res, &b.t.ns))?;
    } else {
        return Err(
            bad_request(format!("Scaling: not possible on a {} object", res.kind)).into_response(),
        );
    }
    Ok(Json(json!({
        "message": format!("{}: {} replica{} requested on {}", label(&res, &b.t.ns, &b.t.name), b.replicas,
            if b.replicas == 1 { "" } else { "s" }, b.t.ctx),
        "warning": warning(&state, &b.t.ctx, &res, &b.t.ns, &b.t.name),
    })))
}

/// The pod template annotation `kubectl rollout restart` sets.
pub fn restart_patch(now: &str) -> Value {
    json!({"spec": {"template": {"metadata": {"annotations": {"kubectl.kubernetes.io/restartedAt": now}}}}})
}

pub async fn restart(
    State(state): State<AppState>,
    Json(t): Json<Target>,
) -> Result<Json<Value>, Response> {
    let (res, api) = prepare(&state, &t, ActionKind::Write, &ROLLABLE, "Restart").await?;
    let now = k8s_openapi::jiff::Timestamp::now().to_string();
    patch(&api, &res, &t, restart_patch(&now), "change").await?;
    Ok(Json(json!({
        // no Argo CD warning: it only compares what git declares, and git has no such annotation
        "message": format!("Rolling restart started: {} on {}", label(&res, &t.ns, &t.name), t.ctx),
    })))
}

/// `kubectl rollout <args> <plural.group>/<name>`.
fn rollout_args(ctx: &str, res: &ResourceInfo, ns: &str, name: &str, verb: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = ["--context", ctx, "-n", ns, "rollout"]
        .map(String::from)
        .into();
    a.extend(verb.iter().map(|s| s.to_string()));
    a.push(format!("{}.{}/{name}", res.plural, res.group));
    a
}

#[derive(Deserialize)]
pub struct UndoBody {
    #[serde(flatten)]
    t: Target,
    /// None: the revision before.
    #[serde(default)]
    to_revision: Option<std::num::NonZeroU32>,
}

pub async fn undo(
    State(state): State<AppState>,
    Json(UndoBody { t, to_revision }): Json<UndoBody>,
) -> Result<Json<Value>, Response> {
    let (res, _) = prepare(&state, &t, ActionKind::Danger, &ROLLABLE, "Rollback").await?;
    let to = to_revision.map(|r| format!("--to-revision={r}"));
    let verb: Vec<&str> = ["undo"].into_iter().chain(to.as_deref()).collect();
    let out = kubectl(
        &rollout_args(&t.ctx, &res, &t.ns, &t.name, &verb),
        None,
        ROLLOUT_TIMEOUT,
        "kubectl rollout undo",
    )
    .await?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if !out.status.success() {
        return Err(plain(
            StatusCode::BAD_GATEWAY,
            "Rollback refused",
            &text(&out.stderr),
        ));
    }
    Ok(Json(json!({
        "message": format!("Back to {}: {} on {}", to_revision.map_or("the previous revision".into(), |r| format!("revision {r}")), label(&res, &t.ns, &t.name), t.ctx),
        "raw": text(&out.stdout),
        "warning": warning(&state, &t.ctx, &res, &t.ns, &t.name),
    })))
}

#[derive(Deserialize)]
pub struct ObjQuery {
    ctx: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
}

impl ObjQuery {
    fn target(self) -> Target {
        Target {
            ctx: self.ctx,
            res: self.res,
            ns: self.ns,
            name: self.name,
            confirm: ConfirmGiven::default(),
        }
    }
}

/// `kubectl rollout history`, as text.
pub async fn history(
    State(state): State<AppState>,
    Query(q): Query<ObjQuery>,
) -> Result<Json<Value>, Response> {
    let t = q.target();
    let (res, _) = prepare(&state, &t, ActionKind::Read, &ROLLABLE, "History").await?;
    let out = kubectl(
        &rollout_args(&t.ctx, &res, &t.ns, &t.name, &["history"]),
        None,
        ROLLOUT_TIMEOUT,
        "kubectl rollout history",
    )
    .await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(plain(
            StatusCode::BAD_GATEWAY,
            "kubectl rollout history failed",
            &err,
        ));
    }
    Ok(Json(json!({"text": String::from_utf8_lossy(&out.stdout)})))
}

/// What a change to this object will trigger, before it is made (confirm dialog).
pub async fn managed(
    State(state): State<AppState>,
    Query(q): Query<ObjQuery>,
) -> Result<Json<Value>, Response> {
    valid_input(&q.ns, &q.name)?;
    let res = find_resource(&state, &q.ctx, &q.res).await?;
    Ok(Json(
        json!({"warning": warning(&state, &q.ctx, &res, &q.ns, &q.name)}),
    ))
}

/// The edited YAML as an object, refused unless it is the object the
/// confirmation names (same kind, apiVersion, name and namespace).
pub fn parse_edit(
    yaml: &str,
    res: &ResourceInfo,
    ns: &str,
    name: &str,
) -> Result<DynamicObject, String> {
    let obj: DynamicObject =
        serde_yaml::from_str(yaml).map_err(|e| format!("Invalid YAML: {e}"))?;
    let api_version = res.api_resource().api_version;
    let tm = obj.types.as_ref();
    if tm.map(|t| (t.api_version.as_str(), t.kind.as_str()))
        != Some((api_version.as_str(), res.kind.as_str()))
    {
        return Err(format!("The YAML must stay a {} {api_version}", res.kind));
    }
    if obj.metadata.name.as_deref() != Some(name) {
        return Err(format!("The name must stay \"{name}\""));
    }
    let obj_ns = obj.metadata.namespace.as_deref().unwrap_or("");
    if res.namespaced && !obj_ns.is_empty() && obj_ns != ns {
        return Err(format!("The namespace must stay \"{ns}\""));
    }
    Ok(obj)
}

/// Annotations controllers keep up to date by themselves.
const CONTROLLER_ANNOTATIONS: [&str; 3] = [
    "deployment.kubernetes.io/revision",
    "deployment.kubernetes.io/desired-replicas",
    "deployment.kubernetes.io/max-replicas",
];

/// YAML for a diff: without the fields the server and controllers rewrite.
pub(crate) fn diffable(mut o: DynamicObject) -> String {
    if let Some(a) = o.metadata.annotations.as_mut() {
        a.retain(|k, _| !CONTROLLER_ANNOTATIONS.contains(&k.as_str()));
        if a.is_empty() {
            o.metadata.annotations = None;
        }
    }
    o.metadata.managed_fields = None;
    o.metadata.resource_version = None;
    o.metadata.generation = None;
    if let Some(m) = o.data.as_object_mut() {
        m.remove("status");
    }
    serde_yaml::to_string(&o).unwrap_or_default()
}

/// Cluster or model text to show a person: a character that can't be seen, or that makes the text
/// read otherwise (control, bidi, zero width), as ⟨U+202E⟩. `spaces`: the unusual ones too, for a
/// diff; prose may have some. The UI does the same (`logic/text.js`).
pub fn visible(text: &str, spaces: bool) -> String {
    static ODD: LazyLock<Regex> = LazyLock::new(|| {
        // an emoji's own joiners and selectors stay
        Regex::new(r"(?P<emoji>\p{Extended_Pictographic}\x{FE0F}?(?:\x{200D}\p{Extended_Pictographic}\x{FE0F}?)*)|[\p{Cc}\p{Cf}\p{Zs}\p{Zl}\p{Zp}\x{34F}\x{115F}\x{1160}\x{17B4}\x{17B5}\x{180B}-\x{180F}\x{2800}\x{3164}\x{FE00}-\x{FE0F}\x{FFA0}\x{E0100}-\x{E01EF}]").expect("fixed")
    });
    let shown = ODD.replace_all(text, |c: &regex::Captures| {
        let found = &c[0];
        let ch = found.chars().next().unwrap_or(' ');
        let space =
            ch.is_whitespace() && !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}');
        let plain = matches!(ch, ' ' | '\n' | '\t') || (space && !spaces);
        match c.name("emoji").is_some() || plain {
            true => found.to_string(),
            false => format!("⟨U+{:04X}⟩", ch as u32),
        }
    });
    shown.into_owned()
}

/// Unified diff, 3 lines of context; empty when nothing changes.
pub fn unified(before: &str, after: &str) -> String {
    similar::TextDiff::from_lines(before, after)
        .unified_diff()
        .context_radius(3)
        .header("live", "after")
        .to_string()
}

#[derive(Deserialize)]
pub struct ApplyBody {
    #[serde(flatten)]
    t: Target,
    yaml: String,
    /// The YAML the edit started from. When given, a live object that differs
    /// from it only in status and server bookkeeping (a controller's status
    /// update) is not a conflict; any other change is, with its diff.
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

/// Makes `edit` (of `base`) apply over `live`: takes live's resourceVersion and
/// controller annotations when live differs from base only in what the server
/// and controllers rewrite; else the diff of what someone else changed.
pub fn rebase(
    edit: &mut DynamicObject,
    base: &DynamicObject,
    live: &DynamicObject,
) -> Result<(), String> {
    let (b, l) = (diffable(base.clone()), diffable(live.clone()));
    if b == l {
        edit.metadata.resource_version = live.metadata.resource_version.clone();
        let live_ann = live.metadata.annotations.clone().unwrap_or_default();
        let ann = edit
            .metadata
            .annotations
            .get_or_insert_with(Default::default);
        for k in CONTROLLER_ANNOTATIONS {
            match live_ann.get(k) {
                Some(v) => ann.insert(k.to_string(), v.clone()),
                None => ann.remove(k),
            };
        }
        if ann.is_empty() {
            edit.metadata.annotations = None;
        }
        Ok(())
    } else {
        Err(unified(&b, &l).replace("--- live\n+++ after", "--- when the edit began\n+++ live"))
    }
}

/// `dry_run`: the server-side dry-run result diffed against the live object
/// (a read: allowed on read-only clusters). Otherwise the replace itself; a
/// concurrent change makes it fail with 409 instead of overwriting it.
pub async fn apply(
    State(state): State<AppState>,
    Json(b): Json<ApplyBody>,
) -> Result<Json<Value>, Response> {
    let kind = if b.dry_run {
        ActionKind::Read
    } else {
        ActionKind::Write
    };
    let (res, api) = prepare(&state, &b.t, kind, &[], "Edit").await?;
    let edit = parse_edit(&b.yaml, &res, &b.t.ns, &b.t.name)
        .map_err(|m| bad_request(m).into_response())?;
    let base = match &b.base {
        Some(y) => Some(
            parse_edit(y, &res, &b.t.ns, &b.t.name).map_err(|m| bad_request(m).into_response())?,
        ),
        None => None,
    };
    let secret = secrets::is_secret(&res);
    // what may be compared, shown or answered: never a Secret's values
    let shown = |o: &DynamicObject, others: &[&DynamicObject]| {
        if secret {
            secrets::mask(o.clone(), others)
        } else {
            o.clone()
        }
    };
    let base = base.map(|o| shown(&o, &[]));
    let what = label(&res, &b.t.ns, &b.t.name);
    let warn = warning(&state, &b.t.ctx, &res, &b.t.ns, &b.t.name);
    let pp = PostParams {
        dry_run: b.dry_run,
        field_manager: Some(MANAGER.into()),
    };
    let get = || async {
        tokio::time::timeout(API_TIMEOUT, api.get(&b.t.name))
            .await
            .map_err(|_| timeout_failure())?
            .map_err(|e| api_failure(e, "read", &res, &b.t.ns))
    };
    // With a base, a controller writing between our read and the replace (a
    // rollout in progress) is retried; a change by someone else is a conflict.
    let mut attempt = 0;
    let (live, after) = loop {
        attempt += 1;
        let live = get().await?;
        let mut obj = edit.clone();
        if let Some(base) = &base {
            rebase(&mut obj, base, &shown(&live, &[])).map_err(|diff| {
                plain(
                    StatusCode::CONFLICT,
                    &format!("{what} has changed since the edit began: reload the YAML"),
                    &diff,
                )
            })?;
        }
        if secret {
            secrets::unmask(&mut obj, &live).map_err(|m| bad_request(m).into_response())?;
        }
        if res.group.is_empty() && res.kind == "Node" && evicts_more(&live, &obj) {
            return Err(bad_request("A NoExecute taint would drive the pods out at once, with no plan and no PodDisruptionBudget: drain the node instead (ctrl-o)".into()).into_response());
        }
        let replaced = tokio::time::timeout(API_TIMEOUT, api.replace(&b.t.name, &pp, &obj))
            .await
            .map_err(|_| timeout_failure())?;
        match replaced {
            Ok(o) => break (live, o),
            Err(kube::Error::Api(st)) if st.code == 404 => {
                return Err(not_found(format!("Not found: {what}")))
            }
            Err(kube::Error::Api(st)) if st.code == 409 && base.is_some() && attempt < 5 => {
                // a rollout writes several times in a row
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            Err(kube::Error::Api(st)) if st.code == 409 => {
                return Err(plain(
                    StatusCode::CONFLICT,
                    &format!(
                        "{what} has changed in the meantime: reload the YAML and edit it again"
                    ),
                    &st.message,
                ))
            }
            Err(e) => return Err(api_failure(e, "change", &res, &b.t.ns)),
        }
    };
    if !b.dry_run {
        return Ok(Json(
            json!({"message": format!("Changed: {what} on {}", b.t.ctx), "warning": warn}),
        ));
    }
    let result = diffable(shown(&after, &[&live]));
    let diff = unified(&diffable(shown(&live, &[&after])), &result);
    Ok(Json(
        json!({"diff": diff, "changed": !diff.is_empty(), "warning": warn, "result": result}),
    ))
}

/// Whether an edit gives a node a NoExecute taint it didn't have: a drain without its safeguards.
fn evicts_more(live: &DynamicObject, edit: &DynamicObject) -> bool {
    let taints = |o: &DynamicObject| -> Vec<(Value, Value)> {
        (o.data["spec"]["taints"].as_array().into_iter().flatten())
            .filter(|t| t["effect"] == "NoExecute")
            .map(|t| (t["key"].clone(), t["value"].clone()))
            .collect()
    };
    let had = taints(live);
    taints(edit).iter().any(|t| !had.contains(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deploy() -> ResourceInfo {
        ResourceInfo {
            id: "apps/v1/deployments".into(),
            group: "apps".into(),
            version: "v1".into(),
            kind: "Deployment".into(),
            plural: "deployments".into(),
            namespaced: true,
            verbs: vec![],
            short_names: vec![],
            scalable: false,
        }
    }

    const WEB: &str = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n  namespace: shop\nspec:\n  replicas: 2\n";

    #[test]
    fn an_edit_may_keep_or_remove_a_no_execute_taint_never_add_one() {
        let node = |taints: Value| -> DynamicObject {
            serde_json::from_value(serde_json::json!({"apiVersion": "v1", "kind": "Node",
                "metadata": {"name": "a"}, "spec": {"taints": taints}}))
            .unwrap()
        };
        let t = |key: &str, effect: &str| serde_json::json!({"key": key, "effect": effect});
        let live = node(serde_json::json!([
            t("old", "NoExecute"),
            t("x", "NoSchedule")
        ]));
        assert!(!evicts_more(&live, &live));
        assert!(!evicts_more(&live, &node(Value::Null)));
        assert!(!evicts_more(
            &live,
            &node(serde_json::json!([t("y", "NoSchedule")]))
        ));
        assert!(evicts_more(
            &live,
            &node(serde_json::json!([t("x", "NoExecute")]))
        ));
    }

    #[test]
    fn an_edit_must_stay_the_named_object() {
        let r = deploy();
        assert!(parse_edit(WEB, &r, "shop", "web").is_ok());
        assert_eq!(
            parse_edit(WEB, &r, "shop", "api").unwrap_err(),
            "The name must stay \"api\""
        );
        assert_eq!(
            parse_edit(WEB, &r, "prod", "web").unwrap_err(),
            "The namespace must stay \"prod\""
        );
        let other = WEB.replace("kind: Deployment", "kind: StatefulSet");
        assert_eq!(
            parse_edit(&other, &r, "shop", "web").unwrap_err(),
            "The YAML must stay a Deployment apps/v1"
        );
        assert!(parse_edit("{", &r, "shop", "web")
            .unwrap_err()
            .starts_with("Invalid YAML"));
    }

    #[test]
    fn diff_ignores_server_bookkeeping_and_shows_the_change() {
        let mut a: DynamicObject = serde_yaml::from_str(WEB).unwrap();
        a.metadata.resource_version = Some("1".into());
        a.data["status"] = json!({"replicas": 2});
        let mut b = a.clone();
        b.metadata.resource_version = Some("2".into());
        b.metadata.generation = Some(5);
        assert_eq!(
            unified(&diffable(a.clone()), &diffable(b.clone())),
            "",
            "bookkeeping only"
        );
        b.data["spec"]["replicas"] = json!(3);
        let d = unified(&diffable(a), &diffable(b));
        assert!(d.contains("-  replicas: 2\n+  replicas: 3"), "{d}");
        assert!(d.starts_with("--- live\n+++ after"), "{d}");
    }

    #[test]
    fn a_status_update_is_not_a_conflict_a_spec_change_is() {
        let base: DynamicObject = serde_yaml::from_str(WEB).unwrap();
        let mut edit = base.clone();
        edit.data["spec"]["replicas"] = json!(3);
        let mut live = base.clone();
        live.metadata.resource_version = Some("9".into());
        live.metadata.annotations = Some(
            [(
                "deployment.kubernetes.io/revision".to_string(),
                "2".to_string(),
            )]
            .into(),
        );
        live.data["status"] = json!({"readyReplicas": 2});
        assert_eq!(rebase(&mut edit, &base, &live), Ok(()));
        assert_eq!(edit.metadata.resource_version.as_deref(), Some("9"));
        assert_eq!(
            edit.metadata.annotations.as_ref().unwrap()["deployment.kubernetes.io/revision"],
            "2"
        );
        assert_eq!(edit.data["spec"]["replicas"], 3, "the edit itself is kept");
        live.data["spec"]["replicas"] = json!(5);
        let d = rebase(&mut edit, &base, &live).unwrap_err();
        assert!(d.contains("-  replicas: 2\n+  replicas: 5"), "{d}");
        assert!(d.starts_with("--- when the edit began\n+++ live"), "{d}");
    }

    #[test]
    fn what_cannot_be_seen_is_shown() {
        assert_eq!(
            visible("a\u{202e}b\u{200b}\x1b[0m\r", false),
            "a⟨U+202E⟩b⟨U+200B⟩⟨U+001B⟩[0m⟨U+000D⟩"
        );
        assert_eq!(
            visible("é ⚠\u{fe0f}\t👩\u{200d}💻\n", true),
            "é ⚠\u{fe0f}\t👩\u{200d}💻\n"
        );
        assert_eq!(visible("a\u{a0}: b", false), "a\u{a0}: b");
        assert_eq!(visible("a\u{a0}: b", true), "a⟨U+00A0⟩: b");
    }

    #[test]
    fn argo_warning_says_what_will_happen() {
        assert_eq!(argo_warning(None), None);
        assert!(argo_warning(Some(("shop".into(), true)))
            .unwrap()
            .contains("Argo will undo this change"));
        assert!(argo_warning(Some(("shop".into(), false)))
            .unwrap()
            .contains("out of sync"));
    }

    #[test]
    fn restart_sets_the_kubectl_annotation_and_rollout_names_the_group() {
        assert_eq!(
            restart_patch("T")["spec"]["template"]["metadata"]["annotations"]
                ["kubectl.kubernetes.io/restartedAt"],
            "T"
        );
        assert_eq!(
            rollout_args("c", &deploy(), "shop", "web", &["undo"]),
            [
                "--context",
                "c",
                "-n",
                "shop",
                "rollout",
                "undo",
                "deployments.apps/web"
            ]
        );
    }
}
