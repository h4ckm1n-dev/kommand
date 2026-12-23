//! What a plugin's page changes: a patch, a deletion or a new object of its own product, nothing else.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use k8s_openapi::jiff::Timestamp;
use kube::api::{DeleteParams, DynamicObject, Patch, PostParams};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{page, read, read::Row, Action, Choice, Plugin};
use crate::actions::deleted_message;
use crate::admin::timed;
use crate::discovery::ResourceInfo;
use crate::objects::{api_failure, api_for, label, plain};
use crate::ops::by_kommand;
use crate::policy::{check, resolve, ConfirmGiven};
use crate::server::{bad_request, find_resource, AppState};

/// `applications.argoproj.io`
pub(super) fn plural(r: &ResourceInfo) -> String {
    if r.group.is_empty() {
        r.plural.clone()
    } else {
        format!("{}.{}", r.plural, r.group)
    }
}

static HOLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}]+)\}").unwrap());

/// The value `{…}` stands for: a field of the row, or an option.
fn hole(name: &str, row: &Row, options: &BTreeMap<String, Value>) -> Option<Value> {
    if name == "null" {
        return Some(Value::Null);
    }
    if name == "." {
        return Some(row.at.clone()); // the element itself, in a list of texts
    }
    if name.starts_with(['.', '^']) {
        let l = row.get(name);
        return match l[..] {
            [] => None,
            [one] => Some(one.clone()),
            _ => Some(Value::Array(l.into_iter().cloned().collect())),
        };
    }
    // `to.revision`: a field of what was chosen
    let (option, field) = name.split_once('.').unwrap_or((name, ""));
    let v = options.get(option)?;
    if field.is_empty() {
        Some(v.clone())
    } else {
        v.get(field).cloned()
    }
}

fn text(s: &str, row: &Row, options: &BTreeMap<String, Value>) -> String {
    HOLE.replace_all(s, |c: &regex::Captures| {
        hole(&c[1], row, options)
            .map(|v| read::say(&v))
            .unwrap_or_default()
    })
    .into_owned()
}

/// A template with its values in place. They stay values: what an object holds can't add a field. `None`: nothing there.
fn fill(t: &toml::Value, row: &Row, options: &BTreeMap<String, Value>) -> Option<Value> {
    match t {
        toml::Value::String(s) => match HOLE.captures(s).filter(|c| c[0].len() == s.len()) {
            Some(c) => hole(&c[1], row, options),
            None => Some(Value::String(text(s, row, options))),
        },
        toml::Value::Table(t) => {
            let kept: Map<String, Value> = t
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), fill(v, row, options)?)))
                .collect();
            Some(Value::Object(kept))
        }
        toml::Value::Array(l) => Some(Value::Array(
            l.iter().filter_map(|v| fill(v, row, options)).collect(),
        )),
        v => serde_json::to_value(v).ok(),
    }
}

/// (how it reads, what it gives) of each element of an option.
fn choices(c: &Choice, row: &Row) -> Vec<(String, Value)> {
    let Some(from) = &c.pick else {
        return Vec::new();
    };
    let mut l: Vec<(String, Value)> = read::elements(row.clone(), from)
        .iter()
        .map(|e| {
            let value = c.value.as_ref().and_then(|v| fill(v, e, &BTreeMap::new()));
            (
                text(&c.show, e, &BTreeMap::new()),
                value.unwrap_or_else(|| e.at.clone()),
            )
        })
        .collect();
    if c.newest_last {
        l.reverse();
    }
    l
}

fn refused<'a>(a: &'a Action, row: &Row) -> Option<&'a str> {
    a.refuse
        .iter()
        .find(|r| row.passes(&r.when))
        .map(|r| r.say.as_str())
}

/// The actions on one object, those not possible now with why.
pub(super) fn offered(p: &Plugin, res: &ResourceInfo, row: &Row) -> Vec<Value> {
    let kind = plural(res);
    let of_kind = p.actions.iter().filter(|a| a.on.contains(&kind));
    of_kind
        .map(|a| {
            let options = a.options.iter().map(|o| {
                let items: Vec<String> = choices(o, row).into_iter().map(|(t, _)| t).collect();
                json!({"name": o.name, "label": o.label, "on": o.on, "pick": o.pick.is_some(), "many": o.many, "items": items})
            });
            let nothing = a.options.iter().any(|o| o.pick.is_some() && !o.many && choices(o, row).is_empty());
            let why = refused(a, row).or(nothing.then_some("There is nothing to choose from."));
            json!({"name": a.name, "key": a.key, "tag": a.tag, "does": a.does, "disabled": why, "options": options.collect::<Vec<_>>()})
        })
        .collect()
}

/// What was chosen, by option: true or false for a switch, the texts taken for a list.
type Chosen = BTreeMap<String, Value>;

fn options(a: &Action, row: &Row, chosen: &Chosen) -> Result<BTreeMap<String, Value>, String> {
    let mut out = BTreeMap::new();
    for o in &a.options {
        let given = chosen.get(&o.name);
        if o.pick.is_none() {
            let v = given
                .map_or(Some(o.on), Value::as_bool)
                .ok_or_else(|| format!("{} is yes or no", o.label))?;
            out.insert(o.name.clone(), json!(v));
            continue;
        }
        let there = choices(o, row);
        let texts: Vec<&str> = match given {
            Some(Value::String(s)) => vec![s],
            Some(Value::Array(l)) => l.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        // compared one by one: as many as there are now may still leave some of them out
        let every = || {
            there
                .iter()
                .all(|(shown, _)| texts.contains(&shown.as_str()))
        };
        let gone = |t: &&str| !there.iter().any(|(shown, _)| shown == t);
        if o.many && (given.is_none() || (every() && !texts.iter().any(gone) && !there.is_empty()))
        {
            continue; // all: said by saying nothing, so what git added meanwhile is in too
        }
        let mut taken = Vec::new();
        for t in &texts {
            // the object moved on since the list was shown
            let l: Vec<&Value> = there
                .iter()
                .filter(|(shown, _)| shown == t)
                .map(|x| &x.1)
                .collect();
            if l.is_empty() {
                return Err(format!("{t:?} is no longer there: open the action again"));
            }
            taken.extend(l.into_iter().cloned()); // two that read the same: both, or a refusal below
        }
        match (o.many, taken.len()) {
            (_, 0) => return Err(format!("{}: choose at least one", o.label)),
            (true, _) => _ = out.insert(o.name.clone(), Value::Array(taken)),
            (false, 1) => _ = out.insert(o.name.clone(), taken.remove(0)),
            _ => return Err(format!("{}: choose only one", o.label)),
        }
    }
    Ok(out)
}

/// What an action sends.
#[derive(Debug, Default, PartialEq)]
struct Plan {
    patch: Option<Value>,
    delete: bool,
    create: Option<Value>,
    /// A patch of its status, with the resourceVersion read: for a condition, the whole list of them.
    status: Option<Value>,
    /// Only the last of these conditions is new: the others are sent as they are.
    one_condition: bool,
}

/// `now`: what `{now}` stands for, the time when it is sent, a word when it is shown.
fn plan(a: &Action, row: &Row, chosen: &Chosen, now: &str) -> Result<Plan, String> {
    if let Some(why) = refused(a, row) {
        return Err(why.into());
    }
    let mut values = options(a, row, chosen)?;
    values.insert("now".into(), json!(now));
    let mut patch = a.patch.as_ref().and_then(|t| fill(t, row, &values));
    if !a.add_finalizers.is_empty() || !a.remove_finalizers.is_empty() {
        let mut l: Vec<String> = row
            .get(".metadata.finalizers[*]")
            .into_iter()
            .map(read::say)
            .collect();
        let before = l.clone();
        l.retain(|f| !a.remove_finalizers.contains(f));
        for f in &a.add_finalizers {
            if !l.contains(f) {
                l.push(f.clone());
            }
        }
        if l != before {
            patch.get_or_insert_with(|| json!({}))["metadata"]["finalizers"] = json!(l);
        }
    }
    if let Some(p) = &mut patch {
        // the version read: what was changed since makes this a 409, not a silent overwrite
        p["metadata"]["resourceVersion"] = row.at["metadata"]["resourceVersion"].clone();
    }
    let mut create = a.create.as_ref().and_then(|t| fill(t, row, &values));
    if let Some(c) = &mut create {
        c["metadata"]["namespace"] = row.at["metadata"]["namespace"].clone();
    }
    let version = json!({"resourceVersion": row.at["metadata"]["resourceVersion"]});
    let status = a.status.as_ref().and_then(|t| fill(t, row, &values));
    let status = status.map(|s| json!({"metadata": version, "status": s}));
    let condition = a.condition.as_ref().map(|c| {
        let mut l: Vec<Value> = row.get(".status.conditions[*]").into_iter().cloned().collect();
        l.retain(|x| x["type"] != c.kind.as_str());
        let mut new = json!({"type": c.kind, "status": c.status, "reason": c.reason, "message": c.message,
            "lastTransitionTime": Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()});
        if let Some(g) = row.at["metadata"].get("generation") {
            new["observedGeneration"] = g.clone();
        }
        l.push(new);
        json!({"metadata": version, "status": {"conditions": l}})
    });
    Ok(Plan {
        patch,
        delete: a.delete,
        create,
        status: status.or(condition),
        one_condition: a.condition.is_some(),
    })
}

impl Plan {
    /// Exactly what goes to the cluster, for the dialog: a plugin's own words are not proof.
    fn said(&self, what: &str) -> Vec<String> {
        let shown = |v: &Value| {
            let mut v = v.clone();
            if let Some(m) = v["metadata"].as_object_mut() {
                m.remove("resourceVersion");
            }
            if v["metadata"].as_object().is_none_or(Map::is_empty) {
                v.as_object_mut().map(|o| o.remove("metadata"));
            }
            serde_yaml::to_string(&v).unwrap_or_default()
        };
        let mut out = Vec::new();
        out.extend(
            self.patch
                .iter()
                .map(|p| format!("Changes {what}:\n{}", shown(p).trim_end())),
        );
        out.extend(
            self.create
                .iter()
                .map(|c| format!("Creates:\n{}", shown(c).trim_end())),
        );
        if let Some(c) = self
            .status
            .as_ref()
            .filter(|_| self.one_condition)
            .and_then(|s| s["status"]["conditions"].as_array()?.last())
        {
            let mut c = c.clone();
            c.as_object_mut().map(|o| o.remove("lastTransitionTime")); // now
            let c = serde_yaml::to_string(&c).unwrap_or_default();
            out.push(format!("Sets on {what}:\n{}", c.trim_end()));
        } else if let Some(s) = &self.status {
            out.push(format!("Changes {what}:\n{}", shown(s).trim_end()));
        }
        if self.delete {
            out.push(format!("Deletes {what}"));
        }
        out
    }
}

#[derive(Deserialize)]
pub struct ActBody {
    ctx: String,
    /// The plugin, and its action by name.
    id: String,
    action: String,
    res: String,
    #[serde(default)]
    ns: String,
    name: String,
    #[serde(default)]
    options: Chosen,
    /// Say what would be sent, and send nothing.
    #[serde(default)]
    dry: bool,
    /// What the dialog showed: nothing else is sent.
    #[serde(default)]
    shown: Vec<String>,
    #[serde(default)]
    confirm: ConfirmGiven,
}

pub async fn act(
    State(state): State<AppState>,
    Json(b): Json<ActBody>,
) -> Result<Json<Value>, Response> {
    let refuse = |m: String| bad_request(m).into_response();
    let p = page::find(&state, &b.id)?;
    let res = find_resource(&state, &b.ctx, &b.res).await?;
    let kinds = state
        .kube
        .resources(&b.ctx, false)
        .await
        .map_err(read::down)?;
    let mut of_kind = p
        .actions
        .iter()
        .filter(|a| page::is_for(&a.on, &res, &kinds));
    let Some(a) = of_kind.find(|a| a.name == b.action) else {
        return Err(refuse(format!(
            "{} has no action {:?} on a {}",
            p.name, b.action, res.kind
        )));
    };
    if !super::may_change(&p, &res) {
        return Err(refuse(format!("{} can't change a {}", p.name, res.kind)));
    }
    if !b.dry {
        let policy = resolve(&b.ctx, state.config().clusters.get(&b.ctx));
        check(&policy, a.tag.into(), &b.name, &b.confirm).map_err(IntoResponse::into_response)?;
    }
    let at = page::live(&state, &b.ctx, &res, &b.ns, &b.name).await?;
    let row = Row {
        at,
        parent: None,
        res: None,
    };
    let planned =
        |now: &str| plan(a, &row, &b.options, now).map_err(|m| plain(StatusCode::CONFLICT, &m, &m));
    let what = label(&res, &b.ns, &b.name);
    let sends = planned("the time it is sent")?.said(&what);
    if b.dry {
        let managed = state
            .triage
            .argo_app(&b.ctx, &res.kind, &b.ns, &b.name)
            .filter(|_| a.create.is_none());
        let warning = managed.map(|(app, heals)| {
            format!(
                "Argo CD manages this object ({app}): {}",
                if heals {
                    "it puts back what git says at once."
                } else {
                    "the next sync puts back what git says."
                }
            )
        });
        let theirs = p.file.as_ref().map(|f| {
            format!("This action comes from {f}, not from Kommand: trust what is written below, not its description.")
        });
        let warning: Vec<String> = theirs.into_iter().chain(warning).collect();
        let warning = (!warning.is_empty()).then(|| warning.join(" "));
        return Ok(Json(json!({"sends": sends, "warning": warning})));
    }
    if b.shown != sends {
        let m = "What would be sent is no longer what was shown: open the action again. Nothing was sent.";
        return Err(plain(StatusCode::CONFLICT, m, m));
    }

    // with fractions: some products only see a request whose date differs from the last one
    let plan = planned(&Timestamp::now().to_string())?;
    let client = state.kube.client(&b.ctx).await.map_err(read::down)?;
    let api = api_for(client.clone(), &res, &b.ns)?;
    if let Some(patch) = &plan.patch {
        let (pp, patch) = (by_kommand(), Patch::Merge(patch));
        timed(api.patch(&b.name, &pp, &patch))
            .await?
            .map_err(|e| api_failure(e, "change", &res, &b.ns))?;
    }
    if let Some(status) = &plan.status {
        let (pp, patch) = (by_kommand(), Patch::Merge(status));
        let r = timed(api.patch_status(&b.name, &pp, &patch)).await?;
        r.map_err(|e| api_failure(e, "change", &res, &b.ns))?;
    }
    let mut message = format!("{}: {what} on {}", a.name, b.ctx);
    if plan.delete {
        let r = timed(api.delete(&b.name, &DeleteParams::background())).await?;
        let r = r.map_err(|e| api_failure(e, "delete", &res, &b.ns))?;
        message = deleted_message(r.left().as_ref(), &what, &b.ctx);
    }
    if let Some(c) = plan.create {
        let (api_version, kind) = (read::say(&c["apiVersion"]), read::say(&c["kind"]));
        let made = kinds
            .iter()
            .find(|r| r.kind == kind && r.id.starts_with(&format!("{api_version}/")));
        let Some(made) = made else {
            return Err(refuse(format!(
                "This cluster has no {kind} in {api_version}"
            )));
        };
        if !super::may_change(&p, made) {
            return Err(refuse(format!("{} can't create a {kind}", p.name)));
        }
        let o: DynamicObject =
            serde_json::from_value(c).map_err(|e| refuse(format!("{}: {e}", a.name)))?;
        let api = api_for(client, made, &b.ns)?;
        let pp = PostParams {
            field_manager: by_kommand().field_manager,
            ..Default::default()
        };
        let o = timed(api.create(&pp, &o))
            .await?
            .map_err(|e| api_failure(e, "create", made, &b.ns))?;
        message = format!(
            "{}: {} on {}",
            a.name,
            label(made, &b.ns, o.metadata.name.as_deref().unwrap_or("?")),
            b.ctx
        );
    }
    Ok(Json(json!({"message": message})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{all, parse};

    fn argo(action: &str) -> Action {
        let p = parse("argocd", include_str!("../../plugins/argocd.toml")).unwrap();
        p.actions
            .into_iter()
            .find(|a| a.name == action)
            .unwrap_or_else(|| panic!("no action {action}"))
    }

    fn app(more: Value) -> Row {
        let mut at = json!({"metadata": {"name": "shop", "namespace": "argocd", "resourceVersion": "7", "finalizers": ["other.dev/x"]},
            "spec": {"syncPolicy": {"syncOptions": ["ServerSideApply=true"], "retry": {"limit": 3}}},
            "status": {
                "resources": [{"kind": "Deployment", "group": "apps", "namespace": "shop", "name": "web"}, {"kind": "Service", "namespace": "shop", "name": "web"}],
                "history": [{"id": 1, "revision": "aaaaaaaaaa", "deployedAt": "2025-12-01T00:00:00Z", "source": {"repoURL": "r", "path": "p"}},
                            {"id": 2, "revision": "bbbbbbbbbb", "deployedAt": "2025-12-02T00:00:00Z", "source": {"repoURL": "r", "path": "p"}}]}});
        fn merge(a: &mut Value, b: Value) {
            match b {
                Value::Object(b) if a.is_object() => {
                    b.into_iter().for_each(|(k, v)| merge(&mut a[k], v))
                }
                b => *a = b,
            }
        }
        merge(&mut at, more);
        Row {
            at,
            parent: None,
            res: None,
        }
    }

    fn plan(a: &Action, row: &Row, chosen: &Chosen) -> Result<Plan, String> {
        super::plan(a, row, chosen, "2026-01-02T03:04:05Z")
    }

    fn chosen(v: Value) -> Chosen {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_sync_keeps_the_app_s_own_options_and_takes_what_was_chosen() {
        let sync = argo("Sync");
        let p = plan(&sync, &app(json!({})), &chosen(json!({})))
            .unwrap()
            .patch
            .unwrap();
        assert_eq!(p["metadata"]["resourceVersion"], "7");
        let op = &p["operation"];
        assert_eq!(op["sync"]["prune"], false);
        assert_eq!(op["sync"]["syncOptions"], json!(["ServerSideApply=true"]));
        assert_eq!(op["retry"], json!({"limit": 3}));
        assert!(
            op["sync"].get("resources").is_none(),
            "everything: not said, as Argo CD wants it"
        );
        let one = chosen(json!({"prune": true, "resources": ["Service shop/web"]}));
        let p = plan(&sync, &app(json!({})), &one).unwrap().patch.unwrap();
        assert_eq!(
            p["operation"]["sync"]["resources"],
            json!([{"kind": "Service", "name": "web", "namespace": "shop"}])
        );
        assert_eq!(p["operation"]["sync"]["prune"], true);
        assert!(plan(&sync, &app(json!({})), &chosen(json!({"resources": []}))).is_err());
        assert!(plan(
            &sync,
            &app(json!({})),
            &chosen(json!({"resources": ["Service shop/gone"]}))
        )
        .unwrap_err()
        .contains("no longer there"));
        // as many as there are now, one of them gone: not "all"
        let two = chosen(json!({"resources": ["Service shop/web", "Service shop/gone"]}));
        assert!(plan(&sync, &app(json!({})), &two)
            .unwrap_err()
            .contains("no longer there"));
        assert!(plan(
            &sync,
            &app(json!({"status": {"operationState": {"phase": "Running"}}})),
            &chosen(json!({}))
        )
        .is_err());
    }

    #[test]
    fn a_rollback_needs_automatic_sync_off_and_takes_the_old_source() {
        let back = argo("Roll back");
        let to = |r: &Row| {
            let shown = choices(back.options.iter().find(|o| o.pick.is_some()).unwrap(), r);
            shown.into_iter().map(|x| x.0).collect::<Vec<_>>()
        };
        let row = app(json!({}));
        let l = to(&row);
        assert!(l[0].contains("bbbbbbbbbb"), "the latest first: {l:?}");
        let p = plan(&back, &row, &chosen(json!({"to": l[1]})))
            .unwrap()
            .patch
            .unwrap();
        assert_eq!(p["operation"]["sync"]["revision"], "aaaaaaaaaa");
        assert_eq!(
            p["operation"]["sync"]["source"],
            json!({"repoURL": "r", "path": "p"})
        );
        assert!(
            plan(&back, &row, &chosen(json!({}))).is_err(),
            "one must be chosen"
        );
        assert!(plan(
            &back,
            &app(json!({"spec": {"syncPolicy": {"automated": {}}}})),
            &chosen(json!({"to": l[1]}))
        )
        .is_err());
    }

    #[test]
    fn deleting_an_app_says_what_goes_with_it_and_keeps_other_finalizers() {
        const CASCADE: &str = "resources-finalizer.argocd.argoproj.io";
        let p = plan(
            &argo("Delete with its objects"),
            &app(json!({})),
            &chosen(json!({})),
        )
        .unwrap();
        assert!(p.delete);
        assert_eq!(
            p.patch.unwrap()["metadata"]["finalizers"],
            json!(["other.dev/x", CASCADE])
        );
        let had = app(json!({"metadata": {"finalizers": ["other.dev/x", CASCADE]}}));
        let p = plan(
            &argo("Delete the application only"),
            &had,
            &chosen(json!({})),
        )
        .unwrap();
        assert_eq!(
            p.patch.as_ref().unwrap()["metadata"]["finalizers"],
            json!(["other.dev/x"])
        );
        assert_eq!(p.said("Application shop").len(), 2);
    }

    #[test]
    fn a_condition_is_set_next_to_the_others() {
        let p = parse(
            "certmanager",
            include_str!("../../plugins/certmanager.toml"),
        )
        .unwrap();
        let cert = |issuing: &str| Row {
            at: json!({"metadata": {"resourceVersion": "7", "generation": 2}, "status": {"conditions": [
                {"type": "Issuing", "status": issuing}, {"type": "Ready", "status": "True"}]}}),
            parent: None,
            res: None,
        };
        let s = plan(&p.actions[0], &cert("False"), &chosen(json!({})))
            .unwrap()
            .status
            .unwrap();
        let l = s["status"]["conditions"].as_array().unwrap();
        assert_eq!(
            (
                l.len(),
                &l[0]["type"],
                &l[1]["status"],
                &l[1]["observedGeneration"]
            ),
            (2, &json!("Ready"), &json!("True"), &json!(2))
        );
        assert_eq!(s["metadata"]["resourceVersion"], "7");
        assert!(plan(&p.actions[0], &cert("True"), &chosen(json!({}))).is_err());
    }

    #[test]
    fn a_status_is_changed_and_shown_whole_and_now_is_a_date() {
        let p = parse("rollouts", include_str!("../../plugins/rollouts.toml")).unwrap();
        let find = |n: &str| p.actions.iter().find(|a| a.name == n).unwrap();
        let row = |status: Value| Row {
            at: json!({"metadata": {"resourceVersion": "7"}, "spec": {}, "status": status}),
            parent: None,
            res: None,
        };
        let paused =
            row(json!({"phase": "Paused", "pauseConditions": [{"reason": "CanaryPauseStep"}]}));
        let s = plan(find("Promote"), &paused, &chosen(json!({}))).unwrap();
        assert_eq!(
            s.status,
            Some(
                json!({"metadata": {"resourceVersion": "7"}, "status": {"pauseConditions": null}})
            )
        );
        assert!(s.said("Rollout web")[0].contains("pauseConditions: null"));
        assert!(plan(
            find("Promote"),
            &row(json!({"phase": "Healthy"})),
            &chosen(json!({}))
        )
        .is_err());
        // a list of conditions in a `status` is shown whole, not its last one
        let mut a = find("Promote").clone();
        a.status =
            Some(toml::from_str("conditions = [{ type = \"A\" }, { type = \"B\" }]").unwrap());
        let said = plan(&a, &paused, &chosen(json!({}))).unwrap().said("x");
        assert!(said[0].contains("type: A") && said[0].contains("type: B"));
        let r = plan(find("Restart the pods"), &paused, &chosen(json!({}))).unwrap();
        assert_eq!(
            r.patch.unwrap()["spec"]["restartAt"],
            "2026-01-02T03:04:05Z"
        );
    }

    #[test]
    fn a_second_test_must_pass_too() {
        let p = parse("eso", include_str!("../../plugins/externalsecrets.toml")).unwrap();
        let can = |spec: Value| {
            let at = json!({"metadata": {"resourceVersion": "7"}, "spec": spec});
            let row = Row {
                at,
                parent: None,
                res: None,
            };
            plan(&p.actions[0], &row, &chosen(json!({}))).is_ok()
        };
        assert!(can(json!({"refreshInterval": "1h"})));
        assert!(
            !can(json!({"refreshInterval": "0s"})),
            "it would do nothing"
        );
        assert!(can(
            json!({"refreshInterval": "0s", "refreshPolicy": "OnChange"})
        ));
        assert!(!can(
            json!({"refreshInterval": "1h", "refreshPolicy": "CreatedOnce"})
        ));
    }

    #[test]
    fn automatic_sync_off_removes_it() {
        let on = app(json!({"spec": {"syncPolicy": {"automated": {"prune": true}}}}));
        let p = plan(&argo("Automatic sync off"), &on, &chosen(json!({})))
            .unwrap()
            .patch
            .unwrap();
        assert_eq!(p["spec"]["syncPolicy"]["automated"], Value::Null);
        assert!(
            p["spec"]["syncPolicy"]
                .as_object()
                .unwrap()
                .contains_key("automated"),
            "null is sent, not left out"
        );
    }

    #[test]
    fn a_value_of_the_cluster_stays_a_value() {
        let t: toml::Value =
            toml::from_str("a = \"{.x}\"\nb = \"to {.x}\"\nc = \"{.gone}\"").unwrap();
        let row = Row {
            at: json!({"x": "\"}, \"evil\": {\""}),
            parent: None,
            res: None,
        };
        assert_eq!(
            fill(&t, &row, &BTreeMap::new()).unwrap(),
            json!({"a": "\"}, \"evil\": {\"", "b": "to \"}, \"evil\": {\""})
        );
    }

    #[test]
    fn every_shipped_action_can_be_planned() {
        let (l, bad) = all(std::path::Path::new("/nowhere"));
        assert!(bad.is_empty());
        for (p, a) in l.iter().flat_map(|p| p.actions.iter().map(move |a| (p, a))) {
            let holes = a
                .patch
                .iter()
                .chain(&a.create)
                .chain(&a.status)
                .map(|t| t.to_string())
                .collect::<String>();
            for c in HOLE
                .captures_iter(&holes)
                .filter(|c| !c[1].contains(['"', '=', ' ']))
            {
                let known = c[1].starts_with(['.', '^'])
                    || ["null", "now"].contains(&&c[1])
                    || a.options
                        .iter()
                        .any(|o| o.name == c[1].split('.').next().unwrap());
                assert!(
                    known,
                    "{} · {}: {{{}}} is neither a field nor an option",
                    p.name, a.name, &c[1]
                );
            }
        }
    }
}
